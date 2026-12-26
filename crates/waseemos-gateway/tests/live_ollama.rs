//! Explicitly opt-in test against the actual local Ollama process and model.
use serde_json::json;
use tokio::{net::TcpListener, sync::oneshot};
use waseemos_config::{schema::ProviderConfig, WaseemosConfig};
use waseemos_gateway::{runtime::GatewayState, GatewayServer};
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "Requires actual Ollama and a downloaded model; WASEEMOS_LIVE_MODEL selects it"]
async fn live_model_reads_real_file_through_gateway_and_persists_tool_result() {
    let dir = tempfile::tempdir().unwrap();
    let token = format!("verified-{}", uuid::Uuid::new_v4());
    let workspace = dir.path().join("workspace");
    tokio::fs::create_dir_all(&workspace).await.unwrap();
    let file = workspace.join("token.txt");
    tokio::fs::write(&file, &token).await.unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let mut config = WaseemosConfig::default();
    config.gateway.port = address.port();
    config.gateway.auth.mode = Some("token".into());
    config.gateway.auth.token = Some("local-live-test-secret".into());
    config.agent.model =
        std::env::var("WASEEMOS_LIVE_MODEL").unwrap_or_else(|_| "ollama/qwen3:0.6b".into());
    config.agent.tool_allow = vec!["read".into()];
    config.agents.defaults.workspace = dir.path().join("workspace").to_string_lossy().into();
    config.providers.insert(
        "ollama".into(),
        ProviderConfig {
            base_url: Some("http://127.0.0.1:11434".into()),
            request_options: std::collections::BTreeMap::from([
                ("think".into(), json!(false)),
                (
                    "options".into(),
                    json!({"num_ctx":4096,"num_predict":512,"temperature":0}),
                ),
            ]),
            ..Default::default()
        },
    );
    let data_dir = dir.path().join("data");
    let state = GatewayState::new(config.clone(), data_dir.clone())
        .await
        .unwrap();
    let (stop, stopped) = oneshot::channel();
    let worker_state = state.clone();
    let server = tokio::spawn(async move {
        GatewayServer::serve(listener, worker_state, async {
            let _ = stopped.await;
        })
        .await
        .unwrap();
    });
    let response=reqwest::Client::new().post(format!("http://{address}/api/chat")).bearer_auth("local-live-test-secret").timeout(std::time::Duration::from_secs(180)).json(&json!({"session_id":"live-file","message":"Call the read tool with exactly {\"path\":\"token.txt\"}. Keep the path unchanged. Reply with the complete file contents returned by the tool."})).send().await.unwrap();
    let status = response.status();
    let result: serde_json::Value = response.json().await.unwrap();
    assert!(status.is_success(), "{result}");
    let trace = state.sessions.get("live-file").await;
    println!(
        "Actual gateway trace: {}",
        serde_json::to_string(&trace.lock().await.messages).unwrap()
    );
    assert!(
        result["text"].as_str().is_some_and(|s| s.contains(&token)),
        "Model did not return the file token: {result}"
    );
    let session = state.sessions.get("live-file").await;
    let history = serde_json::to_value(&session.lock().await.messages).unwrap();
    assert!(history
        .as_array()
        .unwrap()
        .iter()
        .any(|message| message["role"] == "tool" && message["content"][0]["content"] == token));
    stop.send(()).unwrap();
    server.await.unwrap();
    drop(session);
    drop(state);
    let reopened = GatewayState::new(config, data_dir).await.unwrap();
    assert!(reopened
        .sessions
        .get("live-file")
        .await
        .lock()
        .await
        .messages
        .iter()
        .any(|m| m.role == waseemos_types::message::MessageRole::Tool));
    println!(
        "Verified actual Ollama -> gateway -> read tool -> model response -> persisted history"
    );
}
