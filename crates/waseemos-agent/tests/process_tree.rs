//! Real OS process-tree termination tests for `W-P1-22`.
//!
//! Spawns real nested shells and real grandchildren (a sleeping process and a
//! TCP-listening server), verifies child PIDs are gone after `exec` timeout,
//! `process stop`, and RAII `Drop`, and verifies the orphaned listener's port
//! is actually released.

use serde_json::json;
use std::{
    net::TcpListener,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};
use waseemos_agent::tools::{bash::BashTool, process::ProcessTool, AgentTool};
use waseemos_types::{
    channel::ChannelKind,
    session::{SessionKey, SessionState},
    tool::ToolCall,
};

fn session() -> SessionState {
    SessionState::new(SessionKey::main(ChannelKind::Cli, "process-tree"))
}

fn call(id: &str, name: &str, input: serde_json::Value) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: name.into(),
        input,
        thought_signature: None,
    }
}

fn alive(pid: u32) -> bool {
    #[cfg(windows)]
    {
        let script = format!(
            "$p = Get-Process -Id {pid} -ErrorAction SilentlyContinue; if ($null -eq $p) {{ exit 1 }} else {{ exit 0 }}"
        );
        Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }
    #[cfg(unix)]
    {
        let status = Command::new("kill").args(["-0", &pid.to_string()]).status();
        match status {
            Ok(status) if status.success() => {
                // On Linux a zombie still answers kill -0 until reaped; check state.
                #[cfg(target_os = "linux")]
                {
                    if let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) {
                        if let Some(after_comm) = stat.rfind(") ") {
                            if stat[after_comm + 2..].starts_with('Z') {
                                return false;
                            }
                        }
                    }
                }
                true
            }
            _ => false,
        }
    }
}

fn wait_for_pid_file(path: &Path, timeout: Duration) -> u32 {
    let started = Instant::now();
    while started.elapsed() < timeout {
        if let Ok(text) = std::fs::read_to_string(path) {
            if let Ok(pid) = text.trim().parse::<u32>() {
                return pid;
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("grandchild PID file {} never appeared", path.display());
}

fn wait_for_pid_gone(pid: u32, timeout: Duration) -> bool {
    let started = Instant::now();
    while started.elapsed() < timeout {
        if !alive(pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn sleep_grandchild_script(pid_file: &Path) -> String {
    #[cfg(windows)]
    {
        let parent = pid_file.parent().unwrap().join("sleep-child.ps1");
        std::fs::write(&parent, "Start-Sleep -Seconds 60\n").unwrap();
        format!(
            "$child = Start-Process -FilePath 'powershell.exe' -ArgumentList '-NoProfile','-NonInteractive','-File','{}' -PassThru; Set-Content -LiteralPath '{}' -Value $child.Id; $child.WaitForExit()",
            parent.display(),
            pid_file.display()
        )
    }
    #[cfg(unix)]
    {
        format!("(sleep 60 & echo $! > '{}'; wait)", pid_file.display())
    }
}

fn listener_grandchild_script(pid_file: &Path, port: u16) -> String {
    #[cfg(windows)]
    {
        let child_script = pid_file.parent().unwrap().join("listener-child.ps1");
        std::fs::write(
            &child_script,
            format!(
                "$l = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, {port}); $l.Start(); Start-Sleep -Seconds 60"
            ),
        )
        .unwrap();
        format!(
            "$child = Start-Process -FilePath 'powershell.exe' -ArgumentList '-NoProfile','-NonInteractive','-File','{}' -PassThru; Set-Content -LiteralPath '{}' -Value $child.Id; $child.WaitForExit()",
            child_script.display(),
            pid_file.display()
        )
    }
    #[cfg(unix)]
    {
        let child_script = pid_file.parent().unwrap().join("listener-child.sh");
        std::fs::write(
            &child_script,
            format!(
                "#!/bin/sh\npython3 -c \"import socket,time; s=socket.socket(); s.setsockopt(socket.SOL_SOCKET,socket.SO_REUSEADDR,1); s.bind(('127.0.0.1',{port})); s.listen(1); time.sleep(60)\"\n"
            ),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&child_script).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&child_script, perms).unwrap();
        }
        format!(
            "('{}' & echo $! > '{}'; wait)",
            child_script.display(),
            pid_file.display()
        )
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exec_timeout_kills_descendant_process() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("grandchild.pid");
    let script = sleep_grandchild_script(&pid_file);
    let result = BashTool
        .execute(
            &call(
                "tree-1",
                "exec",
                json!({"command": script, "timeout_ms": 3000}),
            ),
            &mut session(),
        )
        .await
        .unwrap();
    assert!(result.is_error, "{}", result.content);
    assert!(result.content.contains("timed out"), "{}", result.content);

    let pid = wait_for_pid_file(&pid_file, Duration::from_secs(5));
    assert!(
        wait_for_pid_gone(pid, Duration::from_secs(5)),
        "descendant PID {pid} survived exec timeout"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn process_stop_kills_descendant_and_releases_port() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("listener.pid");
    let port = free_port();
    let script = listener_grandchild_script(&pid_file, port);
    let tool = ProcessTool::new();
    let started = tool
        .execute(
            &call(
                "tree-2",
                "process",
                json!({"action": "start", "command": script}),
            ),
            &mut session(),
        )
        .await
        .unwrap();
    assert!(!started.is_error, "{}", started.content);
    let value: serde_json::Value = serde_json::from_str(&started.content).unwrap();
    let id = value["id"].as_str().unwrap().to_string();

    let pid = wait_for_pid_file(&pid_file, Duration::from_secs(8));
    assert!(alive(pid), "grandchild {pid} should be running before stop");

    let stopped = tool
        .execute(
            &call("tree-3", "process", json!({"action": "stop", "id": id})),
            &mut session(),
        )
        .await
        .unwrap();
    assert!(!stopped.is_error, "{}", stopped.content);

    assert!(
        wait_for_pid_gone(pid, Duration::from_secs(5)),
        "grandchild PID {pid} survived process stop"
    );
    let started_at = Instant::now();
    let mut rebound = false;
    while started_at.elapsed() < Duration::from_secs(5) {
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            rebound = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(
        rebound,
        "port {port} remained held by orphaned grandchild after stop"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dropping_process_tool_kills_running_tree() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("drop-child.pid");
    let script = sleep_grandchild_script(&pid_file);
    let pid = {
        let tool = ProcessTool::new();
        let started = tool
            .execute(
                &call(
                    "tree-4",
                    "process",
                    json!({"action": "start", "command": script}),
                ),
                &mut session(),
            )
            .await
            .unwrap();
        assert!(!started.is_error, "{}", started.content);
        wait_for_pid_file(&pid_file, Duration::from_secs(8))
    };
    assert!(
        wait_for_pid_gone(pid, Duration::from_secs(5)),
        "grandchild PID {pid} survived ProcessTool drop"
    );
}
