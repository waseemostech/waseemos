//! Subprocess JSON-RPC integration tests for `SignalChannel` (`W-P1-11`).
//! Uses a real Python helper process (`tests/signal_cli_fixture.py`) speaking
//! newline-delimited JSON-RPC over real stdin/stdout pipes to verify group vs DM
//! wire params, attachment temp file lifetime, crash detection, supervisor
//! reconnect with backoff/cap, pending RPC failure on exit, and stop semantics.

use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};
use tokio::process::Command;
use waseemos_channels::{
    manager::ChannelManager,
    signal::{SignalChannel, SignalChannelConfig},
    Channel,
};
use waseemos_types::channel::{
    ChannelEventKind, ChannelKind, MediaType, OutboundMedia, OutboundMessage,
};

async fn python_executable() -> String {
    for candidate in ["python", "python3"] {
        let ok = Command::new(candidate)
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await
            .is_ok_and(|s| s.success());
        if ok {
            return candidate.to_string();
        }
    }
    panic!("Python interpreter required for signal-cli process-protocol fixture test");
}

fn script_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("signal_cli_fixture.py")
}

async fn fixture_config(
    dir: &Path,
    auto_reconnect: bool,
    delay_secs: u64,
    max_attempts: u32,
) -> SignalChannelConfig {
    let py = python_executable().await;
    SignalChannelConfig {
        cli_path: py,
        args_prefix: vec![script_path().to_string_lossy().into_owned()],
        extra_env: vec![(
            "WASEEMOS_TEST_SIGNAL_FIXTURE_DIR".to_string(),
            dir.to_string_lossy().into_owned(),
        )],
        auto_reconnect,
        reconnect_delay_secs: delay_secs,
        max_reconnect_attempts: max_attempts,
        ..Default::default()
    }
}

fn spawn_count(dir: &Path) -> usize {
    std::fs::read_to_string(dir.join("spawns.log"))
        .map(|s| s.lines().count())
        .unwrap_or(0)
}

fn send_params_log(dir: &Path) -> Vec<Value> {
    std::fs::read_to_string(dir.join("send_requests.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .collect()
}

async fn wait_until<F>(timeout: Duration, label: &str, check: F)
where
    F: Fn() -> bool,
{
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if check() {
            return;
        }
        if tokio::time::Instant::now() >= deadline {
            panic!("timed out waiting for {label}");
        }
        tokio::time::sleep(Duration::from_millis(60)).await;
    }
}

fn group_envelope(group_b64: &str, sender_uuid: &str, text: &str) -> Value {
    json!({
        "sourceNumber": "+49301234567",
        "sourceUuid": sender_uuid,
        "timestamp": 1700000000999_u64,
        "dataMessage": {
            "message": text,
            "groupInfo": { "groupId": group_b64 }
        }
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn group_uuid_phone_routing_and_attachment_lifetime_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let group_b64 = "aB9+/cdEF12+xyz/GroupBase64==";
    let sender_uuid = "550e8400-e29b-41d4-a716-446655440000";

    // ChannelManager end-to-end path: fixture auto-emits a group receive
    // notification right after listAccounts handshake -> reader emits real
    // ChannelEvent -> manager.send_message routes group_id like route_message.
    std::fs::write(
        dir.path().join("control.json"),
        serde_json::to_vec_pretty(&json!({
            "auto_emit_envelope": group_envelope(group_b64, sender_uuid, "group question")
        }))
        .unwrap(),
    )
    .unwrap();

    let cfg = fixture_config(dir.path(), false, 1, 3).await;
    let manager = ChannelManager::new();
    manager.register(Box::new(SignalChannel::new(cfg))).await;
    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    manager.start_all(tx).await.unwrap();
    assert!(manager.is_connected(ChannelKind::Signal).await);

    let event = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
        .expect("channel emitted group ChannelEvent from real child stdout");
    assert_eq!(event.channel, ChannelKind::Signal);
    assert_eq!(event.peer_id, "+49301234567");
    let event_group_id = match &event.kind {
        ChannelEventKind::Message { group_id, .. } => group_id.clone(),
        _ => None,
    };
    assert_eq!(event_group_id.as_deref(), Some(group_b64));
    match &event.kind {
        ChannelEventKind::Message {
            group_id,
            sender_id,
            text,
            ..
        } => {
            assert_eq!(group_id.as_deref(), Some(group_b64));
            assert_eq!(sender_id.as_deref(), Some(sender_uuid));
            assert_eq!(text, "group question");
        }
        _ => panic!("expected Message event"),
    }

    // route_message picks group_id for reply target when Some:
    let target = event_group_id.as_deref().unwrap_or(&event.peer_id);
    manager
        .send_message(
            ChannelKind::Signal,
            target,
            &OutboundMessage::text("group reply"),
        )
        .await
        .unwrap();
    let reqs = send_params_log(dir.path());
    assert_eq!(reqs.len(), 1);
    assert_eq!(
        reqs[0]["groupId"], group_b64,
        "full base64 group ID with + / = preserved"
    );
    assert!(reqs[0].get("recipient").is_none());

    // Explicit group: target also works even without prior ingress knowledge.
    manager
        .send_message(
            ChannelKind::Signal,
            &format!("group:{group_b64}"),
            &OutboundMessage::text("explicit"),
        )
        .await
        .unwrap();
    // UUID recipient preserves hyphens; phone formats to +digits.
    manager
        .send_message(
            ChannelKind::Signal,
            sender_uuid,
            &OutboundMessage::text("uuid dm"),
        )
        .await
        .unwrap();
    manager
        .send_message(
            ChannelKind::Signal,
            "+49 30-12345",
            &OutboundMessage::text("phone dm"),
        )
        .await
        .unwrap();
    // Non-phone garbage fails and never reaches signal-cli send RPC.
    assert!(manager
        .send_message(
            ChannelKind::Signal,
            "abcd-not-a-number",
            &OutboundMessage::text("bad")
        )
        .await
        .is_err());

    // Attachment temp file exists during RPC and is removed after send_message returns.
    let media_msg = OutboundMessage {
        text: Some("with attachment".into()),
        media: Some(OutboundMedia {
            media_type: MediaType::Image,
            data: b"fake-png-bytes-content".to_vec(),
            filename: Some("test.png".into()),
            mime_type: Some("image/png".into()),
            caption: None,
        }),
        reply_to: None,
    };
    manager
        .send_message(ChannelKind::Signal, sender_uuid, &media_msg)
        .await
        .unwrap();
    let checks: Vec<Value> = std::fs::read_to_string(dir.path().join("attachment_checks.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(checks.len(), 1);
    assert_eq!(
        checks[0]["existed_during_rpc"], true,
        "fixture must see attachment file on disk during RPC"
    );
    let att_path = checks[0]["path"].as_str().unwrap();
    assert!(
        !std::path::Path::new(att_path).exists(),
        "temp attachment must be deleted after send_message returns"
    );

    manager.stop_all().await.unwrap();
    assert!(!manager.is_connected(ChannelKind::Signal).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn crash_fails_pending_rpcs_and_supervisor_reconnects_then_stop_blocks_respawns() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = fixture_config(dir.path(), true, 1, 3).await;
    let mut channel = SignalChannel::new(cfg);
    let (tx, _rx) = tokio::sync::mpsc::channel(16);
    channel.start(tx).await.unwrap();
    let mut arc = Arc::new(channel);
    assert!(arc.is_connected());
    assert_eq!(spawn_count(dir.path()), 1);

    // Hang one RPC (no fixture reply), then hard-crash the child process.
    let c1 = arc.clone();
    let hang_task = tokio::spawn(async move { c1.rpc("testHang", json!({})).await });
    tokio::time::sleep(Duration::from_millis(150)).await;
    let c2 = arc.clone();
    let crash_task = tokio::spawn(async move {
        let _ = c2.rpc("testCrash", json!({})).await;
    });

    // Pending RPC must fail promptly from process exit (well under 60s timeout).
    let hang_result = tokio::time::timeout(Duration::from_secs(3), hang_task)
        .await
        .expect("pending RPC must not hang after child exit")
        .unwrap();
    assert!(
        hang_result.is_err(),
        "pending RPC must return Err after child exit"
    );
    let _ = tokio::time::timeout(Duration::from_secs(3), crash_task).await;

    // Supervisor reconnects after 1s backoff, respawns child and re-runs listAccounts.
    wait_until(Duration::from_secs(12), "supervisor reconnect", || {
        arc.is_connected() && spawn_count(dir.path()) >= 2
    })
    .await;
    assert!(spawn_count(dir.path()) >= 2);

    // Stop must prevent further respawns (sleep beyond backoff window).
    Arc::get_mut(&mut arc).unwrap().stop().await.unwrap();
    assert!(!arc.is_connected());
    let after_stop = spawn_count(dir.path());
    tokio::time::sleep(Duration::from_millis(2300)).await;
    assert_eq!(
        spawn_count(dir.path()),
        after_stop,
        "no signal-cli respawn may occur after stop()"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_reconnect_false_stays_disconnected_on_child_exit() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = fixture_config(dir.path(), false, 1, 3).await;
    let mut channel = SignalChannel::new(cfg);
    let (tx, _rx) = tokio::sync::mpsc::channel(16);
    channel.start(tx).await.unwrap();
    assert_eq!(spawn_count(dir.path()), 1);

    let _ = channel.rpc("testCrash", json!({})).await;
    wait_until(Duration::from_secs(3), "disconnected flag on exit", || {
        !channel.is_connected()
    })
    .await;
    tokio::time::sleep(Duration::from_millis(2200)).await;
    assert!(!channel.is_connected());
    assert_eq!(
        spawn_count(dir.path()),
        1,
        "auto_reconnect=false must never respawn"
    );
    channel.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn max_reconnect_attempts_cap_stops_retrying_without_infinite_loop() {
    let dir = tempfile::tempdir().unwrap();
    // Spawns >= 2 exit immediately at startup before answering listAccounts.
    std::fs::write(
        dir.path().join("control.json"),
        serde_json::to_vec(&json!({"exit_immediately_from_spawn": 2})).unwrap(),
    )
    .unwrap();

    let cfg = fixture_config(dir.path(), true, 1, 3).await;
    let mut channel = SignalChannel::new(cfg);
    let (tx, _rx) = tokio::sync::mpsc::channel(16);
    channel.start(tx).await.unwrap();
    assert_eq!(spawn_count(dir.path()), 1);
    assert!(channel.is_connected());

    // Crash spawn #1 -> supervisor makes at most 3 reconnect respawn attempts
    // (spawns #2, #3, #4 all fail immediately) then stays disconnected.
    let _ = channel.rpc("testCrash", json!({})).await;
    wait_until(Duration::from_secs(12), "3 capped respawn attempts", || {
        spawn_count(dir.path()) >= 4
    })
    .await;
    tokio::time::sleep(Duration::from_millis(2400)).await;
    assert!(
        !channel.is_connected(),
        "must remain disconnected after attempts exhausted"
    );
    assert_eq!(
        spawn_count(dir.path()),
        4,
        "1 initial spawn + exactly 3 capped reconnect attempts (no infinite respawn loop)"
    );
    channel.stop().await.unwrap();
}
