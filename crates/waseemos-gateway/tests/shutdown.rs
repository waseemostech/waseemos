//! Real TCP lifecycle regression. A deliberately stalled protocol fixture is not a model.
use axum::{extract::State, response::Response, routing::post, Router};
use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use std::{sync::Arc, time::Duration};
use tokio::{
    net::TcpListener,
    sync::{mpsc, oneshot},
};
use tokio_tungstenite::{connect_async, tungstenite::Message};
use waseemos_config::{schema::ProviderConfig, WaseemosConfig};
use waseemos_gateway::{runtime::GatewayState, GatewayServer};

async fn stall(State(started): State<mpsc::Sender<()>>) -> Response {
    started.send(()).await.unwrap();
    std::future::pending().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_cancels_http_inference_and_closes_idle_and_active_websockets() {
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_address = upstream.local_addr().unwrap();
    let (started, mut requests) = mpsc::channel(2);
    let fixture = tokio::spawn(async move {
        axum::serve(
            upstream,
            Router::new()
                .route("/v1/chat/completions", post(stall))
                .with_state(started),
        )
        .await
        .unwrap();
    });
    let directory = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let mut config = WaseemosConfig::default();
    config.gateway.port = address.port();
    config.agent.model = "stall/model".into();
    config.agents.defaults.workspace = directory.path().join("workspace").to_string_lossy().into();
    config.providers.insert(
        "stall".into(),
        ProviderConfig {
            api_format: Some(waseemos_types::model::ProviderKind::OpenAiCompatible),
            base_url: Some(format!("http://{upstream_address}/v1")),
            auth_required: Some(false),
            ..Default::default()
        },
    );
    let state = GatewayState::new(config, directory.path().join("data"))
        .await
        .unwrap();
    let (stop, stopped) = oneshot::channel();
    let server_state = Arc::clone(&state);
    let server = tokio::spawn(GatewayServer::serve(listener, server_state, async {
        let _ = stopped.await;
    }));
    let (mut idle, _) = connect_async(format!("ws://{address}/ws")).await.unwrap();
    idle.send(Message::Text(
        json!({"id":"idle","method":"health"}).to_string().into(),
    ))
    .await
    .unwrap();
    assert!(idle
        .next()
        .await
        .unwrap()
        .unwrap()
        .into_text()
        .unwrap()
        .contains("ok"));
    let (mut active, _) = connect_async(format!("ws://{address}/ws")).await.unwrap();
    active.send(Message::Text(json!({"id":"running","method":"agent.send","params":{"session_id":"active-ws","message":"stall until cancelled"}}).to_string().into())).await.unwrap();
    let http = tokio::spawn(async move {
        reqwest::Client::new()
            .post(format!("http://{address}/api/chat"))
            .json(&json!({"session_id":"active-http","message":"stall until cancelled"}))
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .unwrap()
    });
    for _ in 0..2 {
        tokio::time::timeout(Duration::from_secs(5), requests.recv())
            .await
            .unwrap()
            .unwrap();
    }
    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(3), server)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let response = http.await.unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::BAD_GATEWAY);
    assert!(response.text().await.unwrap().contains("shutting down"));
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(2), idle.next())
            .await
            .unwrap(),
        Some(Ok(Message::Close(_))) | None
    ));
    let non_success_response = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match active.next().await {
                Some(Ok(Message::Text(text))) => {
                    let frame: serde_json::Value = serde_json::from_str(&text).unwrap();
                    // Agent lifecycle/delta events share the socket with RPC
                    // replies and do not carry `id` or `ok`. Only judge the
                    // correlated response for the in-flight request.
                    if frame.get("id") == Some(&json!("running")) && frame.get("method").is_none() {
                        assert_eq!(
                            frame["ok"], false,
                            "cancelled inference must not report success"
                        );
                        return true;
                    }
                }
                Some(Ok(Message::Close(_))) | None => return true,
                Some(Err(error)) => panic!("active WebSocket failed during shutdown: {error}"),
                _ => {}
            }
        }
    })
    .await
    .expect("active WebSocket did not receive a shutdown response or close");
    assert!(non_success_response);
    // W-P0-02 durability contract: cancelling runs on gateway shutdown must
    // persist the user message in a finalized, non-processing interrupted
    // session rather than leaving `is_processing` stuck or losing the turn.
    for session in ["active-ws", "active-http"] {
        let entry = state.sessions.get(session).await;
        let snapshot = entry.lock().await.clone();
        assert!(!snapshot.is_processing, "{session} still marked processing");
        assert!(snapshot.interrupted, "{session} not marked interrupted");
        assert!(
            snapshot.messages.iter().any(|message| {
                serde_json::to_string(&message.content)
                    .unwrap_or_default()
                    .contains("stall until cancelled")
            }),
            "{session} lost its user message on shutdown: {snapshot:?}"
        );
    }
    fixture.abort();
    let _ = fixture.await;
}
