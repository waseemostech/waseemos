//! Process-level regression for W-P0-03: `--force` never bypasses the data-dir lock.
use std::{
    io::{Read, Write},
    net::TcpListener,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

fn health_ok(port: u16) -> bool {
    let mut stream = match std::net::TcpStream::connect(("127.0.0.1", port)) {
        Ok(s) => s,
        Err(_) => return false,
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    let request =
        format!("GET /api/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    if stream.write_all(request.as_bytes()).is_err() {
        return false;
    }
    let mut buf = [0u8; 512];
    match stream.read(&mut buf) {
        Ok(n) => String::from_utf8_lossy(&buf[..n]).starts_with("HTTP/1.1 200"),
        Err(_) => false,
    }
}

fn config_json(port: u16, workspace: &str) -> String {
    serde_json::json!({
        "gateway": {"bind": "127.0.0.1", "port": port, "web_ui": false,
                    "auth": {"mode": "none"}},
        "agent": {"model": "ollama/lock-test", "max_rounds": 1},
        "agents": {"defaults": {"workspace": workspace}},
        "channels": {},
        "browser": {"enabled": false}
    })
    .to_string()
}

#[test]
fn force_cannot_bypass_data_dir_lock_across_processes() {
    let home = std::env::temp_dir().join(format!("waseemos-lock-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let workspace = home.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let cfg_a = home.join("config-a.json");
    let cfg_b = home.join("config-b.json");
    let port_a = free_port();
    let port_b = free_port();
    std::fs::write(&cfg_a, config_json(port_a, &workspace.to_string_lossy())).unwrap();
    std::fs::write(&cfg_b, config_json(port_b, &workspace.to_string_lossy())).unwrap();

    let env = |log: &std::path::Path| {
        let mut e = std::env::vars().collect::<std::collections::HashMap<_, _>>();
        for key in [
            "WASEEMOS_GATEWAY_URL",
            "WASEEMOS_GATEWAY_TOKEN",
            "WASEEMOS_GATEWAY_TOKEN_FILE",
            "WASEEMOS_GATEWAY_PASSWORD",
            "WASEEMOS_PORT",
            "WASEEMOS_MODEL",
            "WASEEMOS_OLLAMA_URL",
            "WASEEMOS_SKIP_CRON",
            "WASEEMOS_LOG_DIR",
        ] {
            e.remove(key);
        }
        e.insert("WASEEMOS_HOME".into(), home.to_string_lossy().into_owned());
        e.insert("RUST_LOG".into(), "warn".into());
        let _ = log;
        e
    };
    let exe = env!("CARGO_BIN_EXE_waseemos");

    let err_a = home.join("a.stderr.log");
    let err_b = home.join("b.stderr.log");
    let file_a = std::fs::File::create(&err_a).unwrap();
    let file_b = std::fs::File::create(&err_b).unwrap();
    let mut proc_a = Command::new(exe)
        .args(["--config", cfg_a.to_str().unwrap(), "gateway", "--force"])
        .env_clear()
        .envs(env(&err_a))
        .stdout(Stdio::null())
        .stderr(Stdio::from(file_a.try_clone().unwrap()))
        .spawn()
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(30);
    while !health_ok(port_a) && Instant::now() < deadline {
        assert!(
            proc_a.try_wait().unwrap().is_none(),
            "Gateway A exited early: {}",
            std::fs::read_to_string(&err_a).unwrap_or_default()
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(health_ok(port_a), "Gateway A did not become healthy");

    // Gateway B shares WASEEMOS_HOME on a different port/config AND passes --force.
    // It must fail with a lock error, never modify A's state.
    let status_b = Command::new(exe)
        .args(["--config", cfg_b.to_str().unwrap(), "gateway", "--force"])
        .env_clear()
        .envs(env(&err_b))
        .stdout(Stdio::null())
        .stderr(Stdio::from(file_b.try_clone().unwrap()))
        .status()
        .unwrap();
    drop(file_b);
    let stderr_b = std::fs::read_to_string(&err_b).unwrap_or_default();
    assert!(
        !status_b.success(),
        "Second gateway must fail on data-dir lock"
    );
    assert!(
        stderr_b.contains("already running")
            || stderr_b.contains("lock")
            || stderr_b.contains("GatewayLocked"),
        "Expected lock error on stderr, got: {stderr_b}"
    );
    assert!(
        health_ok(port_a),
        "Gateway A must remain healthy after B's lock failure"
    );

    // Graceful shutdown of A via gateway.stop RPC over raw WS is not needed for
    // lock proof; terminating A and confirming cleanup is sufficient.
    let _ = proc_a.kill();
    let _ = proc_a.wait();
    drop(file_a);
    let _ = std::fs::remove_dir_all(&home);
}
