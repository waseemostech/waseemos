//! Real `/ws` tests for `W-P1-17` (live broadcast fan-out during `agent.send`,
//! `connect` brute-force throttling + close, clean broadcast client cleanup)
//! and `W-P1-24` (CanvasHost loopback integration and CSRF Host/Origin guards).

use axum::{
    body::Body, extract::State, http::header, response::Response, routing::post, Json, Router,
};
use futures_util::{SinkExt, StreamExt};
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::Sha256;
use std::{convert::Infallible, sync::Arc, time::Duration};
use tokio::{
    net::TcpListener,
    sync::{oneshot, Notify},
};
use tokio_tungstenite::{connect_async, tungstenite::Message};
use waseemos_config::{schema::ProviderConfig, WaseemosConfig};
use waseemos_gateway::{runtime::GatewayState, GatewayServer};

async fn slow_completion(
    State((entered, release)): State<(Arc<Notify>, Arc<Notify>)>,
    Json(_request): Json<Value>,
) -> Response {
    entered.notify_one();
    release.notified().await;
    let events = [
        json!({"choices":[{"delta":{"content":"done"}}]}),
        json!({"choices":[{"delta":{},"finish_reason":"stop"}]}),
    ];
    let mut body = events
        .into_iter()
        .map(|event| format!("data: {event}\r\n\r\n"))
        .collect::<String>();
    body.push_str("data: [DONE]\r\n\r\n");
    Response::builder()
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(Body::from_stream(futures_util::stream::once(async move {
            Ok::<_, Infallible>(body.into_bytes())
        })))
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn broadcasts_arrive_during_agent_send_and_connect_failures_throttle() {
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = upstream.local_addr().unwrap();
    let provider_app = Router::new()
        .route("/v1/chat/completions", post(slow_completion))
        .with_state((entered.clone(), release.clone()));
    let provider_task = tokio::spawn(async move {
        axum::serve(upstream, provider_app).await.unwrap();
    });

    let dir = tempfile::tempdir().unwrap();
    let workspace = dir.path().join("workspace");
    let canvas_dir = workspace.join("canvas");
    tokio::fs::create_dir_all(&canvas_dir).await.unwrap();
    tokio::fs::write(canvas_dir.join("index.html"), "<body>hi canvas</body>")
        .await
        .unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let mut config = WaseemosConfig::default();
    config.gateway.port = address.port();
    config.gateway.auth.mode = Some("token".into());
    config.gateway.auth.token = Some("ws-arch-secret".into());
    config.agent.model = "openai/ws-fixture".into();
    config.agents.defaults.workspace = workspace.to_string_lossy().into_owned();
    config.canvas.enabled = true;
    config.canvas.bind = "127.0.0.1".into();
    config.canvas.port = 0;
    config.providers.insert(
        "openai".into(),
        ProviderConfig {
            api_format: Some(waseemos_types::model::ProviderKind::OpenAi),
            api_key: Some("fixture-key".into()),
            base_url: Some(format!("http://{upstream_addr}/v1")),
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

    let (mut socket, _) = connect_async(format!("ws://{address}/ws")).await.unwrap();
    socket
        .send(Message::Text(
            json!({"id":"c1","method":"connect","params":{"token":"ws-arch-secret"}})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    let connected: Value =
        serde_json::from_str(&socket.next().await.unwrap().unwrap().into_text().unwrap()).unwrap();
    assert_eq!(connected["ok"], true);
    assert_eq!(state.broadcast.client_count().await, 1);

    // CanvasHost URL is advertised in gateway.status and serves HTML with loopback guard.
    socket
        .send(Message::Text(
            json!({"id":"st1","method":"gateway.status","params":{}})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    let status: Value =
        serde_json::from_str(&socket.next().await.unwrap().unwrap().into_text().unwrap()).unwrap();
    let canvas_url = status["result"]["canvas_url"]
        .as_str()
        .expect("canvas_url should be advertised when enabled")
        .to_owned();
    let canvas_html = reqwest::get(&canvas_url)
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(canvas_html.contains("hi canvas"));
    assert!(canvas_html.contains("/_canvas_ws"));
    // Non-loopback Host header must be rejected (DNS rebinding guard).
    let bad_host = reqwest::Client::new()
        .get(&canvas_url)
        .header("Host", "evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(bad_host.status(), reqwest::StatusCode::FORBIDDEN);

    // Register a webhook endpoint for live broadcast verification.
    socket
        .send(Message::Text(
            json!({
                "id":"wh1",
                "method":"webhooks.register",
                "params":{
                    "id":"live-bcast",
                    "secret":"bcast-secret",
                    "signature_header":"X-Hub-Signature-256",
                    "signature_format":"Hex",
                    "broadcast":true
                }
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    let wh: Value =
        serde_json::from_str(&socket.next().await.unwrap().unwrap().into_text().unwrap()).unwrap();
    assert_eq!(wh["ok"], true, "{wh}");

    // Start agent.send and wait until upstream provider holds the request open.
    socket
        .send(Message::Text(
            json!({"id":"run1","method":"agent.send","params":{"session_id":"live-bcast-sess","message":"hold"}})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .expect("provider never received request");

    // Fire webhook WHILE agent.send is still blocked on the provider.
    let body = r#"{"ping":1}"#;
    let mut mac = Hmac::<Sha256>::new_from_slice(b"bcast-secret").unwrap();
    mac.update(body.as_bytes());
    let sig = format!("sha256={}", hex::encode(mac.finalize().into_bytes()));
    let resp = reqwest::Client::new()
        .post(format!("http://{address}/webhook/live-bcast"))
        .header("X-Hub-Signature-256", sig)
        .header("content-type", "application/json")
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), reqwest::StatusCode::OK);

    // The broadcast MUST arrive on this exact socket BEFORE agent.send completes.
    let live_event: Value = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let msg = socket.next().await.unwrap().unwrap().into_text().unwrap();
            let v: Value = serde_json::from_str(&msg).unwrap();
            if v["type"] == "event" && v["event"] == "webhook.received" {
                return v;
            }
        }
    })
    .await
    .expect("webhook broadcast did not arrive during active agent.send");
    assert_eq!(live_event["payload"]["id"], "live-bcast");

    release.notify_one();
    let final_reply: Value = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let msg = socket.next().await.unwrap().unwrap().into_text().unwrap();
            let v: Value = serde_json::from_str(&msg).unwrap();
            if v["id"] == "run1" && v.get("ok").is_some() {
                return v;
            }
        }
    })
    .await
    .expect("agent.send did not finish");
    assert_eq!(final_reply["ok"], true);

    // Closing the socket unregisters it from BroadcastManager.
    let _ = socket.close(None).await;
    drop(socket);
    tokio::time::timeout(Duration::from_secs(3), async {
        while state.broadcast.client_count().await != 0 {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("closed client leaked in BroadcastManager");

    // Repeated wrong-token connect attempts close the socket after 10 failures.
    let (mut brute, _) = connect_async(format!("ws://{address}/ws")).await.unwrap();
    let mut got_policy_close = false;
    for i in 0..12 {
        if brute
            .send(Message::Text(
                json!({"id":format!("b{i}"),"method":"connect","params":{"token":"wrong"}})
                    .to_string()
                    .into(),
            ))
            .await
            .is_err()
        {
            got_policy_close = true;
            break;
        }
        match tokio::time::timeout(Duration::from_secs(10), brute.next()).await {
            Ok(Some(Ok(Message::Text(text)))) => {
                let v: Value = serde_json::from_str(&text).unwrap();
                assert_eq!(v["ok"], false);
                if v["error"]["message"]
                    .as_str()
                    .unwrap_or("")
                    .contains("Too many authentication failures")
                {
                    got_policy_close = true;
                    break;
                }
            }
            Ok(Some(Ok(Message::Close(_)))) | Ok(None) => {
                got_policy_close = true;
                break;
            }
            _ => break,
        }
    }
    assert!(
        got_policy_close,
        "repeated wrong-token connect attempts must be closed"
    );

    let _ = stop.send(());
    tokio::time::timeout(Duration::from_secs(10), gateway)
        .await
        .unwrap()
        .unwrap();
    // CanvasHost stopped cleanly on gateway shutdown.
    assert!(reqwest::get(&canvas_url).await.is_err());
    provider_task.abort();
}
