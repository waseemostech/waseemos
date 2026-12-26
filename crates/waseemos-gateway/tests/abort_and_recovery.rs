//! W-P0-02 integration proofs: cooperative `agent.abort`, dropped-future
//! finalization on disconnect, durable partial-turn persistence, and in-memory
//! convergence with disk. The provider is a local SSE fixture that emits real
//! OpenAI-compatible tool-call frames; the gateway, agent loop, `write` tool,
//! session store and WebSocket protocol are all the real implementations.
use axum::{
    body::Body, extract::State, http::header, response::Response, routing::post, Json, Router,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    convert::Infallible,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::{oneshot, Mutex},
};
use tokio_tungstenite::{connect_async, tungstenite::Message, MaybeTlsStream, WebSocketStream};
use waseemos_config::{schema::ProviderConfig, WaseemosConfig};
use waseemos_gateway::{client::GatewayClient, runtime::GatewayState, GatewayServer};

struct Fixture {
    marker: String,
    calls: AtomicUsize,
    requests: Mutex<Vec<Value>>,
}

async fn completion(State(fixture): State<Arc<Fixture>>, Json(request): Json<Value>) -> Response {
    fixture.requests.lock().await.push(request.clone());
    let turn = fixture.calls.fetch_add(1, Ordering::SeqCst);
    let (chunks, delay): (Vec<String>, Duration) = if turn == 0 {
        let args = json!({"path": fixture.marker, "content": "side-effect-done"}).to_string();
        (
            vec![
                format!(
                    "data: {}\r\n\r\n",
                    json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"write_1","function":{"name":"write","arguments":args}}]},"finish_reason":"tool_calls"}]})
                ),
                "data: [DONE]\r\n\r\n".into(),
            ],
            Duration::ZERO,
        )
    } else {
        let messages = request["messages"].as_array().unwrap();
        assert!(
            messages.iter().any(|message| message["role"] == "tool"
                && message["tool_call_id"] == "write_1"
                && message["content"]
                    .as_str()
                    .is_some_and(|content| content.contains("\"created\":true"))),
            "second turn must carry the real tool result"
        );
        let mut chunks = Vec::new();
        for index in 0..60 {
            chunks.push(format!(
                "data: {}\r\n\r\n",
                json!({"choices":[{"delta":{"content": format!("chunk-{index} ")}}]})
            ));
        }
        chunks.push(format!(
            "data: {}\r\n\r\n",
            json!({"choices":[{"delta":{},"finish_reason":"stop"}]})
        ));
        chunks.push("data: [DONE]\r\n\r\n".into());
        (chunks, Duration::from_millis(120))
    };
    let stream = futures_util::stream::unfold(
        (chunks.into_iter(), delay),
        |(mut chunks, delay)| async move {
            let item = chunks.next()?;
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            Some((Ok::<_, Infallible>(item.into_bytes()), (chunks, delay)))
        },
    );
    Response::builder()
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(Body::from_stream(stream))
        .unwrap()
}

struct Gateway {
    url: String,
    state: Arc<GatewayState>,
    data_dir: std::path::PathBuf,
    stop: Option<oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<()>,
    provider: tokio::task::JoinHandle<()>,
}

async fn start_gateway(dir: &std::path::Path) -> Gateway {
    let marker = dir.join("marker.txt");
    let fixture = Arc::new(Fixture {
        marker: marker.to_string_lossy().into(),
        calls: AtomicUsize::new(0),
        requests: Mutex::new(Vec::new()),
    });
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = upstream.local_addr().unwrap();
    let app = Router::new()
        .route("/v1/chat/completions", post(completion))
        .with_state(fixture);
    let provider = tokio::spawn(async move {
        axum::serve(upstream, app).await.unwrap();
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let mut config = WaseemosConfig::default();
    config.gateway.port = address.port();
    config.gateway.auth.mode = Some("token".into());
    config.gateway.auth.token = Some("abort-regression-secret".into());
    config.agent.model = "openai/abort-fixture".into();
    config.agents.defaults.workspace = dir.join("workspace").to_string_lossy().into();
    config.providers.insert(
        "openai".into(),
        ProviderConfig {
            api_format: Some(waseemos_types::model::ProviderKind::OpenAi),
            api_key: Some("fixture-credential".into()),
            base_url: Some(format!("http://{upstream_addr}/v1")),
            region: None,
            ..Default::default()
        },
    );
    let data_dir = dir.join("data");
    let state = GatewayState::new(config, data_dir.clone()).await.unwrap();
    let (stop, stopped) = oneshot::channel();
    let server_state = state.clone();
    let task = tokio::spawn(async move {
        GatewayServer::serve(listener, server_state, async {
            let _ = stopped.await;
        })
        .await
        .unwrap();
    });
    Gateway {
        url: format!("ws://{address}/ws"),
        state,
        data_dir,
        stop: Some(stop),
        task,
        provider,
    }
}

impl Gateway {
    async fn shutdown(mut self) {
        let _ = self.stop.take().unwrap().send(());
        tokio::time::timeout(Duration::from_secs(10), self.task)
            .await
            .unwrap()
            .unwrap();
        self.provider.abort();
        let _ = self.provider.await;
    }
}

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn connect(url: &str) -> Socket {
    let (mut socket, _) = connect_async(url).await.unwrap();
    socket
        .send(Message::Text(
            json!({"id":"connect-1","method":"connect","params":{"token":"abort-regression-secret"}})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    let reply = next_json(&mut socket).await;
    assert_eq!(reply["ok"], true, "connect failed: {reply}");
    socket
}

async fn next_json(socket: &mut Socket) -> Value {
    loop {
        let frame = tokio::time::timeout(Duration::from_secs(15), socket.next())
            .await
            .expect("timed out waiting for gateway frame")
            .expect("socket closed")
            .expect("socket error");
        if let Message::Text(text) = frame {
            return serde_json::from_str(&text).unwrap();
        }
    }
}

async fn wait_for_file(path: &std::path::Path) {
    for _ in 0..200 {
        if path.exists() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("marker file {} was never created", path.display());
}

async fn wait_finalized(
    state: &GatewayState,
    session: &str,
) -> waseemos_types::session::SessionState {
    for _ in 0..200 {
        let entry = state.sessions.get(session).await;
        let current = entry.lock().await.clone();
        if !current.is_processing && current.interrupted {
            return current;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("session {session} was not finalized after interruption");
}

fn disk_state(data_dir: &std::path::Path, session: &str) -> Value {
    let path = data_dir
        .join("sessions")
        .join(format!("{:x}.json", Sha256::digest(session.as_bytes())));
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    serde_json::from_slice(&bytes).unwrap()
}

fn assert_turn_persisted(messages: &[Value], expect_partial: bool) {
    let user = messages
        .iter()
        .find(|m| m["role"] == "user")
        .expect("user message missing");
    assert!(user["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("Write the marker"));
    let tool_use_ids: Vec<String> = messages
        .iter()
        .flat_map(|m| m["content"].as_array().cloned().unwrap_or_default())
        .filter(|b| b["type"] == "tool_use")
        .filter_map(|b| b["id"].as_str().map(str::to_owned))
        .collect();
    assert!(
        tool_use_ids.iter().any(|id| id == "write_1"),
        "tool call missing"
    );
    let tool_result_ids: Vec<String> = messages
        .iter()
        .flat_map(|m| m["content"].as_array().cloned().unwrap_or_default())
        .filter(|b| b["type"] == "tool_result")
        .filter_map(|b| b["tool_use_id"].as_str().map(str::to_owned))
        .collect();
    for id in &tool_use_ids {
        assert!(
            tool_result_ids.iter().any(|result| result == id),
            "orphaned tool_use {id}"
        );
    }
    assert!(
        !tool_use_ids.is_empty(),
        "expected at least one tool call in history"
    );
    let result = messages
        .iter()
        .flat_map(|m| m["content"].as_array().cloned().unwrap_or_default())
        .find(|b| b["type"] == "tool_result" && b["tool_use_id"] == "write_1")
        .expect("write tool result missing");
    assert_eq!(result["is_error"], false, "write tool should succeed");
    if expect_partial {
        let partial = messages.iter().any(|m| {
            m["role"] == "assistant"
                && m["content"].as_array().is_some_and(|blocks| {
                    blocks.iter().any(|b| {
                        b["type"] == "text"
                            && b["text"]
                                .as_str()
                                .is_some_and(|text| text.contains("chunk-"))
                    })
                })
        });
        assert!(partial, "partial assistant output missing from history");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_abort_over_same_socket_persists_turn_and_partial_output() {
    let dir = tempfile::tempdir().unwrap();
    let gateway = start_gateway(dir.path()).await;
    let marker = dir.path().join("marker.txt");

    // Without an active run, abort reports false.
    let client =
        GatewayClient::new(&gateway.url).with_auth(Some("abort-regression-secret".into()), None);
    let idle = client
        .request("agent.abort", json!({"session_id": "aborted"}))
        .await
        .unwrap();
    assert_eq!(idle["aborted"], false);

    let mut socket = connect(&gateway.url).await;
    socket
        .send(Message::Text(
            json!({"jsonrpc":"2.0","id":"send-1","method":"agent.send","params":{"session_id":"aborted","message":"Write the marker then talk slowly"}})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    wait_for_file(&marker).await;
    // Wait for streamed output and at least one throttled partial checkpoint.
    let mut saw_delta = false;
    while !saw_delta {
        let frame = next_json(&mut socket).await;
        if frame["method"] == "agent.delta"
            && frame["params"]["delta"]
                .as_str()
                .is_some_and(|d| d.contains("chunk-"))
        {
            saw_delta = true;
        }
    }
    tokio::time::sleep(Duration::from_millis(450)).await;
    socket
        .send(Message::Text(
            json!({"jsonrpc":"2.0","id":"abort-1","method":"agent.abort","params":{"session_id":"aborted"}})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    let mut abort_reply = None;
    let mut send_reply = None;
    while abort_reply.is_none() || send_reply.is_none() {
        let frame = next_json(&mut socket).await;
        match frame["id"].as_str() {
            Some("abort-1") => abort_reply = Some(frame),
            Some("send-1") if frame.get("ok").is_some() => send_reply = Some(frame),
            _ => {}
        }
    }
    let abort_reply = abort_reply.unwrap();
    assert_eq!(abort_reply["ok"], true, "abort reply: {abort_reply}");
    assert_eq!(abort_reply["result"]["aborted"], true);
    let send_reply = send_reply.unwrap();
    assert_eq!(send_reply["ok"], false);
    assert_eq!(send_reply["error"]["code"], "AGENT_FAILED");
    assert!(send_reply["error"]["message"]
        .as_str()
        .unwrap()
        .contains("Run aborted by operator"));

    let session = wait_finalized(&gateway.state, "aborted").await;
    assert_eq!(session.total_tokens, 0);
    let history = client
        .request("sessions.history", json!({"session_id":"aborted"}))
        .await
        .unwrap();
    let messages = history.as_array().unwrap();
    assert_turn_persisted(messages, true);
    let on_disk = disk_state(&gateway.data_dir, "aborted");
    assert_eq!(on_disk["version"], 2);
    assert_eq!(on_disk["state"]["is_processing"], false);
    assert_eq!(on_disk["state"]["interrupted"], true);
    assert_turn_persisted(on_disk["state"]["messages"].as_array().unwrap(), true);
    // The marker proves the real write tool executed before the abort.
    assert_eq!(
        tokio::fs::read_to_string(&marker).await.unwrap(),
        "side-effect-done"
    );
    gateway.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disconnect_finalizes_partial_turn_and_rejects_concurrent_mutation() {
    let dir = tempfile::tempdir().unwrap();
    let gateway = start_gateway(dir.path()).await;
    let marker = dir.path().join("marker.txt");
    let mut socket = connect(&gateway.url).await;
    socket
        .send(Message::Text(
            json!({"jsonrpc":"2.0","id":"send-2","method":"agent.send","params":{"session_id":"dropped","message":"Write the marker then talk slowly"}})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    wait_for_file(&marker).await;
    let mut saw_delta = false;
    while !saw_delta {
        let frame = next_json(&mut socket).await;
        if frame["method"] == "agent.delta"
            && frame["params"]["delta"]
                .as_str()
                .is_some_and(|d| d.contains("chunk-"))
        {
            saw_delta = true;
        }
    }
    tokio::time::sleep(Duration::from_millis(450)).await;
    // A second operator connection cannot delete or patch a session mid-run.
    let client =
        GatewayClient::new(&gateway.url).with_auth(Some("abort-regression-secret".into()), None);
    let delete = client
        .request("sessions.delete", json!({"session_id":"dropped"}))
        .await
        .unwrap_err();
    assert!(
        delete.to_string().contains("session write conflict"),
        "unexpected delete error: {delete}"
    );
    let patch = client
        .request(
            "sessions.patch",
            json!({"session_id":"dropped","thinking":"low"}),
        )
        .await
        .unwrap_err();
    assert!(
        patch.to_string().contains("session write conflict"),
        "unexpected patch error: {patch}"
    );
    // Drop the socket abruptly without agent.abort: the server future is dropped.
    drop(socket);
    let session = wait_finalized(&gateway.state, "dropped").await;
    assert!(!session.is_processing);
    let history = client
        .request("sessions.history", json!({"session_id":"dropped"}))
        .await
        .unwrap();
    assert_turn_persisted(history.as_array().unwrap(), true);
    let on_disk = disk_state(&gateway.data_dir, "dropped");
    assert_eq!(on_disk["state"]["is_processing"], false);
    assert_eq!(on_disk["state"]["interrupted"], true);
    assert_turn_persisted(on_disk["state"]["messages"].as_array().unwrap(), true);
    assert_eq!(
        tokio::fs::read_to_string(&marker).await.unwrap(),
        "side-effect-done"
    );
    gateway.shutdown().await;
}
