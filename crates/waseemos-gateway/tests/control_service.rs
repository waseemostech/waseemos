//! Real HTTP/WebSocket/filesystem control regression; no hosted account access is claimed.
use futures_util::StreamExt;
use serde_json::json;
use std::time::Duration;
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, Message},
};
use waseemos_config::WaseemosConfig;
use waseemos_gateway::{client::GatewayClient, service::GatewayService};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn owned_service_persists_settings_gates_browser_and_stops_actual_listener() {
    let directory = tempfile::tempdir().unwrap();
    let free_port = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = free_port.local_addr().unwrap().port();
    drop(free_port);
    let mut config = WaseemosConfig::default();
    config.gateway.port = port;
    config.gateway.auth.mode = Some("token".into());
    config.gateway.auth.token = Some("control-test-gateway-token".into());
    config.agents.defaults.workspace = directory.path().join("workspace").to_string_lossy().into();
    let path = directory.path().join("configuration.json");
    waseemos_config::io::save_config(&path, &config).unwrap();
    let mut service = GatewayService::start(config, path.clone(), directory.path().join("data"))
        .await
        .unwrap();
    let address = service.address;
    let url = format!("ws://{address}/ws");
    let client =
        GatewayClient::new(&url).with_auth(Some("control-test-gateway-token".into()), None);
    let status = client.request("gateway.status", json!({})).await.unwrap();
    assert_eq!(status["web_ui"], true);
    assert_eq!(status["reported_tokens"], 0);
    assert!(GatewayClient::new(&url)
        .request("gateway.stop", json!({}))
        .await
        .is_err());
    let http = reqwest::Client::new();
    let page = http
        .get(format!("http://{address}"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(page.contains("WASEEMOS"));
    assert!(!page.contains("control-test-gateway-token"));
    for asset in [
        "app.js",
        "styles/chat.css",
        "core/rpc.js",
        "core/theme.js",
        "core/shell.js",
        "features/files.js",
        "brand.svg",
        "logo.svg",
        "favicon.ico",
    ] {
        let response = http
            .get(format!("http://{address}/assets/{asset}"))
            .send()
            .await
            .unwrap();
        assert!(response.status().is_success(), "{asset}");
        assert!(!response.bytes().await.unwrap().is_empty());
    }
    let mut browser_request = url.clone().into_client_request().unwrap();
    browser_request
        .headers_mut()
        .insert("origin", format!("http://{address}").parse().unwrap());
    browser_request.headers_mut().insert(
        "authorization",
        "Bearer control-test-gateway-token".parse().unwrap(),
    );
    let (mut browser, _) = connect_async(browser_request).await.unwrap();
    client
        .request(
            "providers.configure",
            json!({
                "name":"regression-provider",
                "model":"regression-provider/not-a-live-model",
                "provider":{
                    "api_format":"openai-compatible",
                    "base_url":"http://127.0.0.1:9/v1",
                    "api_key":"protocol-regression-key-only"
                }
            }),
        )
        .await
        .unwrap();
    let saved = waseemos_config::io::load_config(&path).unwrap();
    assert_eq!(saved.agent.model, "regression-provider/not-a-live-model");
    assert_eq!(
        saved.providers["regression-provider"].api_key.as_deref(),
        Some("protocol-regression-key-only")
    );
    let catalog = client.request("providers.list", json!({})).await.unwrap();
    assert!(!catalog.to_string().contains("protocol-regression-key-only"));
    let redacted = client.request("config.get", json!({})).await.unwrap();
    assert_eq!(
        redacted["providers"]["regression-provider"]["api_key"],
        "[redacted]"
    );
    let before = std::fs::read(&path).unwrap();
    assert!(client
        .request(
            "providers.configure",
            json!({
                "name":"regression-provider",
                "provider":{"base_url":"http://example.org/v1"}
            })
        )
        .await
        .is_err());
    assert_eq!(std::fs::read(&path).unwrap(), before);
    client
        .request("webui.set", json!({"enabled":false}))
        .await
        .unwrap();
    assert_eq!(
        http.get(format!("http://{address}"))
            .send()
            .await
            .unwrap()
            .status(),
        reqwest::StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        http.get(format!("http://{address}/assets/app.js"))
            .send()
            .await
            .unwrap()
            .status(),
        reqwest::StatusCode::SERVICE_UNAVAILABLE
    );
    assert!(client.request("health", json!({})).await.is_ok());
    let closed = tokio::time::timeout(Duration::from_secs(2), browser.next())
        .await
        .unwrap();
    assert!(matches!(closed, Some(Ok(Message::Close(_))) | None));
    assert!(
        !waseemos_config::io::load_config(&path)
            .unwrap()
            .gateway
            .web_ui
    );
    client
        .request("webui.set", json!({"enabled":true}))
        .await
        .unwrap();
    assert!(http
        .get(format!("http://{address}"))
        .send()
        .await
        .unwrap()
        .status()
        .is_success());
    let stop = client.request("gateway.stop", json!({})).await.unwrap();
    assert_eq!(stop["shutdown_requested"], true);
    service.stop().await.unwrap();
    assert!(!service.is_running());
    assert!(tokio::net::TcpStream::connect(address).await.is_err());
}

#[tokio::test]
async fn provider_save_does_not_copy_runtime_only_channel_secrets_to_disk() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("config.json");
    let disk = WaseemosConfig::default();
    waseemos_config::io::save_config(&path, &disk).unwrap();
    let mut runtime = disk;
    runtime.channels.telegram.bot_token = Some("runtime-only-regression-marker".into());
    let settings = waseemos_gateway::settings::RuntimeSettings::new(runtime, Some(path.clone()));
    settings
        .configure_provider(&json!({
            "name":"ollama",
            "model":"ollama/qwen3:1.7b",
            "provider":{"base_url":"http://127.0.0.1:11434","auth_required":false}
        }))
        .await
        .unwrap();
    assert!(!std::fs::read_to_string(path)
        .unwrap()
        .contains("runtime-only-regression-marker"));
    assert_eq!(
        settings
            .snapshot()
            .await
            .channels
            .telegram
            .bot_token
            .as_deref(),
        Some("runtime-only-regression-marker")
    );
}
