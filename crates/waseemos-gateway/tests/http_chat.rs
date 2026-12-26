//! HTTP API regression against a local provider protocol fixture, not a live AI model.
use axum::{routing::post, Router};
use serde_json::json;
use tokio::{net::TcpListener, sync::oneshot};
use waseemos_config::{schema::ProviderConfig, WaseemosConfig};
use waseemos_gateway::{runtime::GatewayState, GatewayServer};
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn http_chat_authenticates_streams_and_persists() {
    let provider_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let provider_address = provider_listener.local_addr().unwrap();
    let provider = tokio::spawn(async move {
        axum::serve(provider_listener,Router::new().route("/v1/chat/completions",post(||async {
            ([("content-type","text/event-stream")],"data: {\"choices\":[{\"delta\":{\"content\":\"actual wire text اردو🙂\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n")
        } )).route("/v1/empty/chat/completions",post(||async { ([("content-type","text/event-stream")],"data: [DONE]\n\n") }))).await.unwrap();
    });
    let dir = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let mut config = WaseemosConfig::default();
    config.gateway.port = address.port();
    config.gateway.auth.mode = Some("token".into());
    config.gateway.auth.token = Some("http-regression-secret".into());
    config.agents.defaults.workspace = dir.path().join("workspace").to_string_lossy().into();
    config.agent.model = "openai/protocol-fixture".into();
    config.providers.insert(
        "openai".into(),
        ProviderConfig {
            api_format: Some(waseemos_types::model::ProviderKind::OpenAi),
            api_key: Some("fixture-key".into()),
            base_url: Some(format!("http://{provider_address}/v1")),
            ..Default::default()
        },
    );
    config.providers.insert(
        "empty".into(),
        ProviderConfig {
            api_format: Some(waseemos_types::model::ProviderKind::OpenAiCompatible),
            base_url: Some(format!("http://{provider_address}/v1/empty")),
            auth_required: Some(false),
            ..Default::default()
        },
    );
    let state = GatewayState::new(config, dir.path().join("data"))
        .await
        .unwrap();
    let (stop, stopped) = oneshot::channel();
    let server_state = state.clone();
    let server = tokio::spawn(async move {
        GatewayServer::serve(listener, server_state, async {
            let _ = stopped.await;
        })
        .await
        .unwrap();
    });
    let client = reqwest::Client::new();
    let url = format!("http://{address}/api/chat");
    let bad = client
        .post(&url)
        .json(&json!({"message":"hello"}))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), reqwest::StatusCode::UNAUTHORIZED);
    let response = client
        .post(&url)
        .bearer_auth("http-regression-secret")
        .json(&json!({"message":"hello","session_id":"http-json"}))
        .send()
        .await
        .unwrap();
    assert!(response.status().is_success());
    let response: serde_json::Value = response.json().await.unwrap();
    assert_eq!(response["text"], "actual wire text اردو🙂");
    assert_eq!(
        state
            .sessions
            .get("http-json")
            .await
            .lock()
            .await
            .messages
            .len(),
        2
    );
    let response = client
        .post(&url)
        .bearer_auth("http-regression-secret")
        .json(&json!({"message":"hello","session_id":"http-stream","stream":true}))
        .send()
        .await
        .unwrap();
    assert!(response.headers()["content-type"]
        .to_str()
        .unwrap()
        .starts_with("text/event-stream"));
    let text = response.text().await.unwrap();
    assert!(text.contains("event: delta"));
    assert!(text.contains("اردو🙂"));
    assert!(text.contains("event: done"));
    let empty = client.post(&url).bearer_auth("http-regression-secret").json(&json!({"message":"please respond","session_id":"empty-response","model":"empty/model"})).send().await.unwrap();
    assert_eq!(empty.status(), reqwest::StatusCode::BAD_GATEWAY);
    let failure: serde_json::Value = empty.json().await.unwrap();
    assert!(failure["error"]
        .as_str()
        .unwrap()
        .contains("without visible response"));
    stop.send(()).unwrap();
    server.await.unwrap();
    provider.abort();
}
