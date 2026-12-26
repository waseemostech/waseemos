//! Real `/ws` regression for `auth.status` / `auth.login` (W-P0-01).
//!
//! Uses a test-only process-protocol helper executable as `WASEEMOS_CODEX_PATH`
//! so the real `waseemos_providers::login` process path is exercised without any
//! hosted account or simulated RPC result. The helper is an explicit test fixture,
//! not product code; it speaks the real `codex login status` / `codex login` CLI
//! contract (exit codes + stdout/stderr) and records every invocation to disk.
use serde_json::json;
use std::time::Duration;
use waseemos_config::WaseemosConfig;
use waseemos_gateway::{client::GatewayClient, service::GatewayService};

#[cfg(windows)]
fn helper_script(dir: &std::path::Path) -> std::path::PathBuf {
    let path = dir.join("codex-fixture.cmd");
    let body = concat!(
        "@echo off\r\n",
        "setlocal\r\n",
        "set ARGS=%*\r\n",
        "if /i \"%ARGS%\"==\"login status\" goto :status\r\n",
        "if /i \"%ARGS%\"==\"login\" goto :login\r\n",
        "exit /b 2\r\n",
        ":status\r\n",
        "if exist \"%WASEEM_FIXTURE_DIR%\\signed_in\" (\r\n",
        "  echo Signed in as test-user\r\n",
        "  exit /b 0\r\n",
        ")\r\n",
        "echo Codex CLI is installed but is not signed in. >&2\r\n",
        "exit /b 1\r\n",
        ":login\r\n",
        "echo login>> \"%WASEEM_FIXTURE_DIR%\\invocations.log\"\r\n",
        "set /a N=0\r\n",
        "if exist \"%WASEEM_FIXTURE_DIR%\\sleep_secs\" set /p N=<\"%WASEEM_FIXTURE_DIR%\\sleep_secs\"\r\n",
        "if %N% LSS 1 set N=2\r\n",
        "timeout /t %N% /nobreak >nul\r\n",
        "echo done> \"%WASEEM_FIXTURE_DIR%\\signed_in\"\r\n",
        "exit /b 0\r\n",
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
        "DIR=\"$WASEEM_FIXTURE_DIR\"\n",
        "if [ \"$1\" = \"login\" ] && [ \"$2\" = \"status\" ]; then\n",
        "  if [ -f \"$DIR/signed_in\" ]; then echo \"Signed in as test-user\"; exit 0; fi\n",
        "  echo \"Codex CLI is installed but is not signed in.\" >&2\n",
        "  exit 1\n",
        "fi\n",
        "if [ \"$1\" = \"login\" ] && [ -z \"$2\" ]; then\n",
        "  echo login >> \"$DIR/invocations.log\"\n",
        "  N=$(cat \"$DIR/sleep_secs\" 2>/dev/null || echo 2)\n",
        "  sleep \"$N\"\n",
        "  echo done > \"$DIR/signed_in\"\n",
        "  exit 0\n",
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
async fn ws_auth_rpc_routes_to_real_codex_login_controller() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = helper_script(dir.path());
    std::fs::write(dir.path().join("sleep_secs"), "4").unwrap();
    let invocations = dir.path().join("invocations.log");
    let signed_in = dir.path().join("signed_in");

    // This binary is its own test process; setting env here is isolated from all
    // other integration test binaries, so no cross-test env race occurs.
    std::env::set_var("WASEEMOS_CODEX_PATH", &fixture);
    std::env::set_var("WASEEM_FIXTURE_DIR", dir.path());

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
    let url = format!("ws://{}/ws", service.address);
    let client = GatewayClient::new(&url);

    // 1. auth.status for codex hits real `codex login status` (fixture exits 1).
    let status = client
        .request("auth.status", json!({"provider": "codex"}))
        .await
        .unwrap();
    assert_eq!(status["status"], "signed_out");
    assert!(status["message"]
        .as_str()
        .unwrap_or("")
        .contains("not signed in"));

    // 2. Unsupported provider is rejected before spawning any process.
    let bad = client
        .request("auth.status", json!({"provider": "anthropic"}))
        .await
        .unwrap_err();
    assert!(bad
        .to_string()
        .contains("supported provider API credentials"));
    assert!(!invocations.exists());

    // 3. auth.login spawns the real CLI process path; status reports login_running.
    let started = client
        .request("auth.login", json!({"provider": "codex"}))
        .await
        .unwrap();
    assert_eq!(started["running"], true);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !invocations.exists() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        invocations.exists(),
        "Codex helper fixture was never invoked"
    );
    let running_status = client
        .request("auth.status", json!({"provider": "codex"}))
        .await
        .unwrap();
    assert_eq!(running_status["status"], "login_running");

    // 4. Second auth.login while running does not spawn a duplicate process.
    let again = client
        .request("auth.login", json!({"provider": "codex"}))
        .await
        .unwrap();
    assert_eq!(again["running"], true);
    assert!(again["message"]
        .as_str()
        .unwrap_or("")
        .contains("already running"));
    assert_eq!(
        std::fs::read_to_string(&invocations)
            .unwrap()
            .lines()
            .count(),
        1
    );

    // 5. After the real helper process completes, status reports signed_in.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !signed_in.exists() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(signed_in.exists(), "Codex helper fixture did not finish");
    let mut final_status = json!({});
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::time::Instant::now() < deadline {
        final_status = client
            .request("auth.status", json!({"provider": "codex"}))
            .await
            .unwrap();
        if final_status["status"] == "signed_in" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(final_status["status"], "signed_in");
    assert!(final_status["message"]
        .as_str()
        .unwrap_or("")
        .contains("Signed in as test-user"));

    service.stop().await.unwrap();
}
