//! Real `/ws` regression for `providers.models` and `providers.autoconfigure`
//! against a MOCK loopback provider endpoint (no live provider is contacted).
//!
//! Proves the one-key flow: provider detection from the key shape, base URL /
//! wire protocol / env var auto-fill, live model fetch, automatic default
//! model selection and persistence of both the provider config and
//! `agent.model` without ever returning the key.

use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::net::TcpListener;
use waseemos_config::WaseemosConfig;
use waseemos_gateway::{client::GatewayClient, service::GatewayService};

const KEY: &str = "gsk_auto_mock_key_123456";

async fn models(State(expected): State<Arc<String>>, headers: HeaderMap) -> Response {
    let auth = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if auth != format!("Bearer {}", expected.as_str()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": {"message": "bad key must-not-leak"}})),
        )
            .into_response();
    }
    Json(json!({"object":"list","data":[
        {"id":"whisper-large-v3"},
        {"id":"llama-3.3-70b-versatile"},
        {"id":"openai/gpt-oss-120b"},
        {"id":"qwen/qwen3-32b"}
    ]}))
    .into_response()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_key_autoconfigure_detects_provider_fetches_models_and_persists_model() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = Router::new()
        .route("/v1/models", get(models))
        .with_state(Arc::new(KEY.to_string()));
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let base_url = format!("http://{address}/v1");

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
    let mut service = GatewayService::start(config, config_path.clone(), dir.path().join("data"))
        .await
        .unwrap();
    let client = GatewayClient::new(&format!("ws://{}/ws", service.address));

    // 1. Live model list with a supplied key; secret-free response.
    let listed = client
        .request(
            "providers.models",
            json!({"provider": "groq", "api_key": KEY, "base_url": base_url}),
        )
        .await
        .unwrap();
    assert_eq!(listed["provider"], "groq");
    assert_eq!(listed["source"], "live");
    assert_eq!(listed["models"][0], "llama-3.3-70b-versatile");
    assert_eq!(listed["recommended"], "llama-3.3-70b-versatile");
    assert_eq!(listed["count"], 3);
    assert!(!listed.to_string().contains(KEY));

    // 2. Auto-detect provider from the key shape (no provider hint).
    let connected = client
        .request(
            "providers.autoconfigure",
            json!({"api_key": KEY, "base_url": base_url}),
        )
        .await
        .unwrap();
    assert_eq!(connected["saved"], true);
    assert_eq!(connected["provider"], "groq");
    assert_eq!(connected["api_format"], "openai-compatible");
    assert_eq!(connected["base_url"], base_url);
    assert_eq!(connected["model"], "groq/llama-3.3-70b-versatile");
    assert_eq!(connected["model_source"], "auto");
    assert_eq!(connected["models"][0], "llama-3.3-70b-versatile");
    assert!(
        !connected.to_string().contains(KEY),
        "key must never be echoed"
    );

    // 3. Persisted on disk and live in providers.list.
    let catalog = client.request("providers.list", json!({})).await.unwrap();
    assert_eq!(catalog["model"], "groq/llama-3.3-70b-versatile");
    let groq = catalog["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == "groq")
        .unwrap();
    assert_eq!(groq["key_configured"], true);
    assert_eq!(groq["selected"], true);
    assert_eq!(groq["configured"], true);
    assert_eq!(groq["base_url"], base_url);
    assert_eq!(groq["api_key_env"], "GROQ_API_KEY");
    assert!(
        !catalog.to_string().contains(KEY),
        "catalog must not leak key"
    );
    let on_disk: Value =
        serde_json::from_str(&std::fs::read_to_string(&config_path).unwrap()).unwrap();
    assert_eq!(on_disk["agent"]["model"], "groq/llama-3.3-70b-versatile");
    assert_eq!(on_disk["providers"]["groq"]["base_url"], base_url);

    // 4. Later discovery reuses the stored key (no api_key parameter).
    let listed = client
        .request("providers.models", json!({"provider": "groq"}))
        .await
        .unwrap();
    assert_eq!(listed["count"], 3);
    assert_eq!(listed["models"][0], "llama-3.3-70b-versatile");

    // 5. Explicit model must exist in the live list.
    let explicit = client
        .request(
            "providers.autoconfigure",
            json!({
                "api_key": KEY,
                "provider": "groq",
                "base_url": base_url,
                "model": "qwen/qwen3-32b"
            }),
        )
        .await
        .unwrap();
    assert_eq!(explicit["model"], "groq/qwen/qwen3-32b");
    assert_eq!(explicit["model_source"], "requested");
    let error = client
        .request(
            "providers.autoconfigure",
            json!({
                "api_key": KEY,
                "provider": "groq",
                "base_url": base_url,
                "model": "not-a-real-model"
            }),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("not in the live GroqCloud model list"),
        "{error}"
    );

    // 6. Wrong key fails cleanly and leaves the saved configuration intact.
    let error = client
        .request(
            "providers.autoconfigure",
            json!({
                "api_key": "gsk_wrong_key_000000",
                "provider": "groq",
                "base_url": base_url
            }),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("rejected the API key"), "{error}");
    assert!(!error.contains("must-not-leak"), "{error}");
    let catalog = client.request("providers.list", json!({})).await.unwrap();
    assert_eq!(catalog["model"], "groq/qwen/qwen3-32b");

    // 7. Input validation is explicit.
    let error = client
        .request("providers.autoconfigure", json!({"api_key": ""}))
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("Paste an API key"), "{error}");
    let error = client
        .request(
            "providers.autoconfigure",
            json!({"api_key": KEY, "provider": "not-a-provider"}),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("Unknown provider"), "{error}");
    let error = client
        .request("providers.models", json!({"provider": "not-a-provider"}))
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("Unknown provider"), "{error}");

    service.stop().await.unwrap();
    server.abort();
}
