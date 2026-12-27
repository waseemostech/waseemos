//! Global agent-run concurrency regression (W-P1-02): a real gateway, real
//! `/ws` sockets, and an instrumented local provider fixture that records the
//! peak number of concurrent provider calls.
use axum::{
    body::Body, extract::State, http::header, response::Response, routing::post, Json, Router,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::{
    convert::Infallible,
    net::SocketAddr,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{
    net::TcpListener,
    sync::{mpsc, oneshot, Semaphore},
    task::JoinSet,
};
use tokio_tungstenite::{connect_async, tungstenite::Message};
use waseemos_config::{schema::ProviderConfig, WaseemosConfig};
use waseemos_gateway::{runtime::GatewayState, GatewayServer};

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

struct Fixture {
    in_flight: AtomicUsize,
    max_in_flight: AtomicUsize,
    calls: AtomicUsize,
    hold_calls: usize,
    started: mpsc::UnboundedSender<usize>,
    release: Semaphore,
}

struct InFlightGuard<'a>(&'a AtomicUsize);

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

async fn completion(State(fixture): State<Arc<Fixture>>, Json(_request): Json<Value>) -> Response {
    let call = fixture.calls.fetch_add(1, Ordering::SeqCst);
    let current = fixture.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
    fixture.max_in_flight.fetch_max(current, Ordering::SeqCst);
    let _guard = InFlightGuard(&fixture.in_flight);
    let _ = fixture.started.send(call);
    if call < fixture.hold_calls {
        let _ = fixture.release.acquire().await;
    }
    let body = "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\r\n\r\ndata: [DONE]\r\n\r\n";
    let chunks = body
        .bytes()
        .map(|byte| Ok::<_, Infallible>(vec![byte]))
        .collect::<Vec<_>>();
    Response::builder()
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(Body::from_stream(futures_util::stream::iter(chunks)))
        .unwrap()
}

struct TestGateway {
    _dir: tempfile::TempDir,
    address: SocketAddr,
    state: Arc<GatewayState>,
    fixture: Arc<Fixture>,
    started: mpsc::UnboundedReceiver<usize>,
    stop: Option<oneshot::Sender<()>>,
    gateway: tokio::task::JoinHandle<()>,
    provider: tokio::task::JoinHandle<()>,
}

impl TestGateway {
    async fn start(max_runs: usize, hold_calls: usize) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("workspace");
        tokio::fs::create_dir_all(&workspace).await.unwrap();
        let (started_tx, started_rx) = mpsc::unbounded_channel();
        let fixture = Arc::new(Fixture {
            in_flight: AtomicUsize::new(0),
            max_in_flight: AtomicUsize::new(0),
            calls: AtomicUsize::new(0),
            hold_calls,
            started: started_tx,
            release: Semaphore::new(0),
        });
        let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let upstream_address = upstream.local_addr().unwrap();
        let app = Router::new()
            .route("/v1/chat/completions", post(completion))
            .with_state(fixture.clone());
        let provider = tokio::spawn(async move {
            axum::serve(upstream, app).await.unwrap();
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut config = WaseemosConfig::default();
        config.gateway.port = address.port();
        config.gateway.auth.mode = Some("token".into());
        config.gateway.auth.token = Some("concurrency-secret".into());
        config.agent.model = "openai/concurrency-fixture".into();
        config.agents.defaults.workspace = workspace.to_string_lossy().into();
        config.agents.defaults.max_concurrent_runs = max_runs;
        config.providers.insert(
            "openai".into(),
            ProviderConfig {
                api_format: Some(waseemos_types::model::ProviderKind::OpenAi),
                api_key: Some("fixture-credential".into()),
                base_url: Some(format!("http://{upstream_address}/v1")),
                region: None,
                ..Default::default()
            },
        );
        let state = GatewayState::new(config, dir.path().join("data"))
            .await
            .unwrap();
        let (stop, stopped) = oneshot::channel();
        let server_state = state.clone();
        let gateway = tokio::spawn(async move {
            GatewayServer::serve(listener, server_state, async {
                let _ = stopped.await;
            })
            .await
            .unwrap();
        });
        Self {
            _dir: dir,
            address,
            state,
            fixture,
            started: started_rx,
            stop: Some(stop),
            gateway,
            provider,
        }
    }

    fn url(&self) -> String {
        format!("ws://{}/ws", self.address)
    }

    async fn shutdown(mut self) {
        let _ = self.stop.take().unwrap().send(());
        tokio::time::timeout(Duration::from_secs(10), self.gateway)
            .await
            .unwrap()
            .unwrap();
        self.provider.abort();
        let _ = self.provider.await;
    }
}

async fn send_raw(socket: &mut Socket, frame: Value) {
    socket
        .send(Message::Text(frame.to_string().into()))
        .await
        .unwrap();
}

async fn next_frame(socket: &mut Socket) -> Value {
    loop {
        let frame = tokio::time::timeout(Duration::from_secs(10), socket.next())
            .await
            .expect("timed out waiting for websocket frame")
            .expect("websocket closed unexpectedly")
            .expect("websocket frame error");
        if let Message::Text(text) = frame {
            return serde_json::from_str(&text).unwrap();
        }
    }
}

async fn connect_socket(url: &str) -> Socket {
    let (mut socket, _) = connect_async(url).await.unwrap();
    send_raw(
        &mut socket,
        json!({"id":"connect","method":"connect","params":{"token":"concurrency-secret"}}),
    )
    .await;
    let reply = next_frame(&mut socket).await;
    assert_eq!(reply["ok"], true, "connect failed: {reply}");
    socket
}

async fn wait_reply(socket: &mut Socket, id: &str) -> Value {
    for _ in 0..256 {
        let frame = next_frame(socket).await;
        if frame.get("method").is_none() && frame["id"] == id {
            return frame;
        }
    }
    panic!("no reply for request {id}");
}

async fn send_agent(socket: &mut Socket, session: &str, id: &str) -> Value {
    send_raw(
        socket,
        json!({"id":id,"method":"agent.send","params":{"session_id":session,"message":"hello"}}),
    )
    .await;
    wait_reply(socket, id).await
}

async fn control_rpc(socket: &mut Socket, id: &str, method: &str, params: Value) -> Value {
    send_raw(socket, json!({"id":id,"method":method,"params":params})).await;
    wait_reply(socket, id).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn global_limit_caps_concurrent_runs_and_rejects_overflow_with_busy() {
    let mut gateway = TestGateway::start(2, 2).await;
    assert_eq!(gateway.state.max_concurrent_runs(), 2);
    assert_eq!(gateway.state.available_run_slots(), 2);
    let url = gateway.url();
    let mut tasks = JoinSet::new();
    for index in 0..8 {
        let url = url.clone();
        tasks.spawn(async move {
            let mut socket = connect_socket(&url).await;
            let frame = send_agent(
                &mut socket,
                &format!("conc-{index}"),
                &format!("send-{index}"),
            )
            .await;
            (index, frame)
        });
    }
    // The first two runs reach the provider and block there, holding both permits.
    let mut started_calls = Vec::with_capacity(2);
    for _ in 0..2 {
        let call = tokio::time::timeout(Duration::from_secs(10), gateway.started.recv())
            .await
            .unwrap()
            .unwrap();
        started_calls.push(call);
    }
    started_calls.sort_unstable();
    assert_eq!(started_calls, [0, 1]);
    // The other six are rejected immediately with BUSY while the permits are held.
    let mut busy = Vec::new();
    while busy.len() < 6 {
        let (index, frame) = tokio::time::timeout(Duration::from_secs(10), tasks.join_next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(
            frame["ok"], false,
            "run {index} should be rejected while saturated: {frame}"
        );
        assert_eq!(frame["error"]["code"], "BUSY");
        assert_eq!(
            frame["error"]["message"],
            "Maximum concurrent agent runs reached"
        );
        busy.push(index);
    }
    assert_eq!(gateway.fixture.max_in_flight.load(Ordering::SeqCst), 2);
    assert_eq!(gateway.fixture.in_flight.load(Ordering::SeqCst), 2);
    assert_eq!(gateway.state.available_run_slots(), 0);

    // Release the two provider calls; the accepted runs complete successfully.
    gateway.fixture.release.add_permits(2);
    let mut completed = Vec::new();
    while let Some(joined) = tokio::time::timeout(Duration::from_secs(10), tasks.join_next())
        .await
        .unwrap()
    {
        let (index, frame) = joined.unwrap();
        assert_eq!(frame["ok"], true, "run {index} should complete: {frame}");
        assert_eq!(frame["result"]["session_id"], format!("conc-{index}"));
        completed.push(index);
    }
    assert_eq!(completed.len(), 2);
    assert_eq!(gateway.fixture.max_in_flight.load(Ordering::SeqCst), 2);
    assert_eq!(gateway.fixture.in_flight.load(Ordering::SeqCst), 0);
    assert_eq!(gateway.state.available_run_slots(), 2);

    // A later run succeeds, proving every permit was released after completion.
    let mut socket = connect_socket(&url).await;
    let frame = send_agent(&mut socket, "conc-after", "after-1").await;
    assert_eq!(frame["ok"], true, "post-saturation run failed: {frame}");
    assert_eq!(frame["result"]["session_id"], "conc-after");
    assert_eq!(gateway.state.available_run_slots(), 2);
    gateway.shutdown().await;
}

/// Sustained independent sockets exercise read-only controls alongside
/// serialized SQLite-backed cron create/update/delete operations. Every RPC
/// and the whole workload has a hard timeout so a lock regression cannot hang
/// the normal workspace suite (`W-P2-05`).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sustained_control_rpc_and_cron_mutation_stress_is_bounded() {
    let gateway = TestGateway::start(4, 0).await;
    let url = gateway.url();
    let workers = 8usize;
    let rounds = 10usize;
    let started = std::time::Instant::now();
    let work = async {
        let mut tasks = JoinSet::new();
        for worker in 0..workers {
            let url = url.clone();
            tasks.spawn(async move {
                let mut socket = connect_socket(&url).await;
                for round in 0..rounds {
                    let prefix = format!("stress-{worker}-{round}");
                    for (suffix, method) in [
                        ("status", "gateway.status"),
                        ("config", "config.get"),
                        ("providers", "providers.list"),
                        ("sessions", "sessions.list"),
                        ("cron-list", "cron.list"),
                    ] {
                        let reply = control_rpc(
                            &mut socket,
                            &format!("{prefix}-{suffix}"),
                            method,
                            json!({}),
                        )
                        .await;
                        assert_eq!(reply["ok"], true, "{method} failed: {reply}");
                    }

                    let created = control_rpc(
                        &mut socket,
                        &format!("{prefix}-create"),
                        "cron.create",
                        json!({
                            "name": format!("{prefix}-job"),
                            "schedule": "0 0 1 1 *",
                            "prompt": "stress fixture; never execute",
                            "model": "openai/concurrency-fixture"
                        }),
                    )
                    .await;
                    assert_eq!(created["ok"], true, "cron.create failed: {created}");
                    let job_id = created["result"]["id"]
                        .as_str()
                        .expect("cron.create did not return an ID")
                        .to_owned();
                    let updated = control_rpc(
                        &mut socket,
                        &format!("{prefix}-update"),
                        "cron.update",
                        json!({"job_id": job_id, "name": format!("{prefix}-renamed")}),
                    )
                    .await;
                    assert_eq!(updated["ok"], true, "cron.update failed: {updated}");
                    let deleted = control_rpc(
                        &mut socket,
                        &format!("{prefix}-delete"),
                        "cron.delete",
                        json!({"job_id": job_id}),
                    )
                    .await;
                    assert_eq!(deleted["ok"], true, "cron.delete failed: {deleted}");
                }
                worker
            });
        }
        let mut completed = Vec::with_capacity(workers);
        while let Some(result) = tasks.join_next().await {
            completed.push(result.expect("control stress worker panicked"));
        }
        assert_eq!(completed.len(), workers);
        completed
    };
    let completed = tokio::time::timeout(Duration::from_secs(45), work)
        .await
        .expect("control RPC stress exceeded 45 seconds");
    let elapsed_ms = started.elapsed().as_millis();
    println!(
        "bounded control stress passed: workers={workers}, rounds_per_worker={rounds}, \
         control_reads={}, cron_crud={}, total_rpcs={}, elapsed_ms={elapsed_ms}",
        workers * rounds * 5,
        workers * rounds * 3,
        workers * rounds * 8,
    );
    assert_eq!(completed.len(), workers);
    gateway.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disconnect_mid_run_releases_permit_without_leak() {
    let mut gateway = TestGateway::start(1, 1).await;
    let url = gateway.url();
    // Socket A starts the only allowed run; provider call 0 blocks on the fixture gate.
    let mut socket_a = connect_socket(&url).await;
    send_raw(
        &mut socket_a,
        json!({"id":"leak-a-send","method":"agent.send","params":{"session_id":"leak-a","message":"hello"}}),
    )
    .await;
    let call = tokio::time::timeout(Duration::from_secs(10), gateway.started.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(call, 0);
    assert_eq!(gateway.state.available_run_slots(), 0);
    assert!(gateway.state.is_running("leak-a").await);

    // Socket B is rejected while the single permit is held.
    let mut socket_b = connect_socket(&url).await;
    let frame = send_agent(&mut socket_b, "leak-b", "leak-b-send").await;
    assert_eq!(frame["error"]["code"], "BUSY");
    assert_eq!(
        frame["error"]["message"],
        "Maximum concurrent agent runs reached"
    );

    // Drop the active socket mid-run (browser Cancel/close or client timeout).
    drop(socket_a);
    let mut accepted = None;
    for attempt in 0..200 {
        let id = format!("after-disconnect-{attempt}");
        let frame = send_agent(&mut socket_b, &format!("leak-retry-{attempt}"), &id).await;
        if frame["ok"].as_bool() == Some(true) {
            accepted = Some(frame);
            break;
        }
        assert_eq!(frame["error"]["code"], "BUSY", "unexpected error: {frame}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let accepted = accepted.expect("permit was not released after client disconnect");
    assert!(accepted["result"]["session_id"]
        .as_str()
        .unwrap()
        .starts_with("leak-retry-"));
    assert_eq!(gateway.state.available_run_slots(), 1);
    // The abandoned session must not stay stuck in `is_running`.
    assert!(
        !gateway.state.is_running("leak-a").await,
        "dropped run left a stale run registration"
    );

    // Let the abandoned provider handler finish so the fixture shuts down cleanly.
    gateway.fixture.release.add_permits(1);
    gateway.shutdown().await;
}
