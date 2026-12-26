//! Real `/ws` regression: the provider catalog exposes the Codex CLI provider
//! with truthful account sign-in state, and `providers.configure` can select a
//! codex model. Uses a test-only process-protocol helper (explicit fixture).
use serde_json::json;
use waseemos_config::WaseemosConfig;
use waseemos_gateway::{client::GatewayClient, service::GatewayService};

#[cfg(windows)]
fn helper_script(dir: &std::path::Path) -> std::path::PathBuf {
    let path = dir.join("codex-fixture.cmd");
    let body = concat!(
        "@echo off\r\n",
        "if /i \"%~1\"==\"login\" if /i \"%~2\"==\"status\" (\r\n",
        "  if exist \"%WASEEM_FIXTURE_DIR%\\signed_in\" (\r\n",
        "    echo Logged in using ChatGPT\r\n",
        "    exit /b 0\r\n",
        "  )\r\n",
        "  echo not signed in >&2\r\n",
        "  exit /b 1\r\n",
        ")\r\n",
        "exit /b 2\r\n",
    );
    std::fs::write(&path, body).unwrap();
    path
}

#[cfg(not(windows))]
fn helper_script(dir: &std::path::Path) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("codex-fixture");
    let body = concat!(
        "#!/bin/sh\n",
        "if [ \"$1\" = \"login\" ] && [ \"$2\" = \"status\" ]; then\n",
        "  if [ -f \"$WASEEM_FIXTURE_DIR/signed_in\" ]; then echo \"Logged in using ChatGPT\"; exit 0; fi\n",
        "  echo \"not signed in\" >&2\n",
        "  exit 1\n",
        "fi\n",
        "exit 2\n",
    );
    std::fs::write(&path, body).unwrap();
    let mut perms = std::fs::metadata(&path).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&path, perms).unwrap();
    path
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn catalog_exposes_codex_with_truthful_sign_in_state() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = helper_script(dir.path());
    std::env::set_var("WASEEMOS_CODEX_PATH", &fixture);
    std::env::set_var("WASEEM_FIXTURE_DIR", dir.path());
    // Real account catalog fixture: the UI model select must receive fully
    // qualified `codex/<slug>` IDs (raw slugs fail `provider/model` validation).
    let codex_home = dir.path().join("codex-home");
    std::fs::create_dir_all(&codex_home).unwrap();
    std::fs::write(
        codex_home.join("models_cache.json"),
        json!({"models":[{"slug":"fixture-a"},{"slug":"fixture-b"}]}).to_string(),
    )
    .unwrap();
    std::env::set_var("CODEX_HOME", &codex_home);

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
    let client = GatewayClient::new(&format!("ws://{}/ws", service.address));

    let catalog = client.request("providers.list", json!({})).await.unwrap();
    let row = catalog["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == "codex")
        .expect("catalog must include the codex provider");
    assert_eq!(row["api_format"], "codex");
    assert_eq!(row["auth_required"], false);
    assert_eq!(row["account_signed_in"], false);
    let models = row["models"].as_array().unwrap();
    assert!(models.contains(&json!("codex/fixture-a")), "{models:?}");
    assert!(models.contains(&json!("codex/fixture-b")), "{models:?}");
    assert!(
        models
            .iter()
            .all(|m| m.as_str().unwrap().starts_with("codex/")),
        "model options must be qualified: {models:?}"
    );

    std::fs::write(dir.path().join("signed_in"), "1").unwrap();
    let catalog = client.request("providers.list", json!({})).await.unwrap();
    let row = catalog["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == "codex")
        .unwrap();
    assert_eq!(row["account_signed_in"], true);

    let saved = client
        .request(
            "providers.configure",
            json!({"name":"codex","provider":{},"model":"codex/fixture-model"}),
        )
        .await
        .unwrap();
    assert_eq!(saved["saved"], true);
    let catalog = client.request("providers.list", json!({})).await.unwrap();
    assert_eq!(catalog["model"], "codex/fixture-model");

    service.stop().await.unwrap();
}
