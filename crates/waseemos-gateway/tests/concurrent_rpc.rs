//! Regression: a slow control RPC must not block other requests on the same
//! WebSocket. The browser sends `providers.models` silently on page load; when
//! control RPCs were dispatched inline in the read loop, every later call
//! (`gateway.status`, `plugins.list`, `plugins.catalog`) waited for the slow
//! provider round-trip and the UI stayed on "Connecting…" for 10–30 s.

use axum::{routing::get, Json, Router};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
use tokio_tungstenite::{connect_async, tungstenite::Message};
use waseemos_config::WaseemosConfig;
use waseemos_gateway::service::GatewayService;

const KEY: &str = "gsk_concurrency_mock_key_123456";

async fn slow_models() -> Json<Value> {
    tokio::time::sleep(Duration::from_millis(2500)).await;
    Json(json!({"object": "list", "data": [{"id": "llama-3.3-70b-versatile"}]}))
}

async fn read_reply<S>(socket: &mut S, wanted: &str, timeout: Duration) -> Value
where
    S: futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    let deadline = Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let incoming = tokio::time::timeout(remaining, socket.next())
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for reply {wanted}"))
            .expect("socket closed before reply")
            .expect("socket error");
        if let Message::Text(text) = incoming {
            let value: Value = serde_json::from_str(&text).unwrap();
            if value["id"] == wanted {
                return value;
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn slow_discovery_rpc_does_not_block_other_requests_on_the_same_socket() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = Router::new().route("/v1/models", get(slow_models));
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    std::env::set_var("WASEEMOS_HOME", &home);
    let free_port = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = free_port.local_addr().unwrap().port();
    drop(free_port);
    let mut config = WaseemosConfig::default();
    config.gateway.port = port;
    config.gateway.auth.mode = Some("none".into());
    config.agents.defaults.workspace = dir.path().join("workspace").to_string_lossy().into();
    let config_path = dir.path().join("config.json");
    waseemos_config::io::save_config(&config_path, &config).unwrap();
    let mut service = GatewayService::start(config, config_path, dir.path().join("data"))
        .await
        .unwrap();

    let (mut socket, _) = connect_async(format!("ws://{}/ws", service.address))
        .await
        .unwrap();
    socket
        .send(Message::Text(
            json!({"id": "c", "method": "connect", "params": {}})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    let connected = read_reply(&mut socket, "c", Duration::from_secs(5)).await;
    assert_eq!(connected["ok"], true, "{connected}");

    // A discovery call that takes 2.5 s at the mock provider.
    let slow = json!({
        "id": "slow",
        "method": "providers.models",
        "params": {
            "provider": "groq",
            "api_key": KEY,
            "base_url": format!("http://{address}/v1")
        }
    });
    socket
        .send(Message::Text(slow.to_string().into()))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(150)).await;

    // A second request on the same socket must answer immediately.
    let started = Instant::now();
    socket
        .send(Message::Text(
            json!({"id": "fast", "method": "gateway.status", "params": {}})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    let fast = read_reply(&mut socket, "fast", Duration::from_secs(5)).await;
    let fast_elapsed = started.elapsed();
    assert_eq!(fast["ok"], true, "{fast}");
    assert!(
        fast_elapsed < Duration::from_millis(1200),
        "gateway.status waited {fast_elapsed:?} behind providers.models"
    );

    // The slow discovery call still completes with its own reply.
    let slow_reply = read_reply(&mut socket, "slow", Duration::from_secs(10)).await;
    assert_eq!(slow_reply["ok"], true, "{slow_reply}");
    assert_eq!(slow_reply["result"]["source"], "live");
    assert_eq!(slow_reply["result"]["count"], 1);
    assert!(!slow_reply.to_string().contains(KEY));

    service.stop().await.unwrap();
    server.abort();
}
