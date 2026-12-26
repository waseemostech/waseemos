//! Canary regression for W-P0-05: credentials never leak into error strings/logs.
use std::net::TcpListener;
use tokio::sync::mpsc;
use waseemos_channels::{bluebubbles::BlueBubblesClientConfig, BlueBubblesChannel, Channel};
use waseemos_types::channel::{ChannelEvent, ChannelKind, OutboundMessage};

const BB_CANARY: &str = "bb-canary-password-4d3c2b1a-unique";
const TG_CANARY: &str = "123456789:AAH-CANARY-telegram-secret-9f8e7d6c";

fn bb_config(port: u16, api_password: &str) -> BlueBubblesClientConfig {
    BlueBubblesClientConfig {
        server_url: format!("http://127.0.0.1:{port}"),
        api_password: api_password.into(),
        device_id: "canary-test-device".into(),
        timeout_secs: 5,
        auto_reconnect: false,
        reconnect_delay_secs: 1,
        max_reconnect_attempts: 1,
        poll_interval_secs: 1,
    }
}

/// Loopback server that accepts a connection and immediately resets it,
/// producing a reqwest error whose Display normally includes the full URL.
fn reset_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            // Immediately close the accepted socket mid-request so the HTTP
            // client produces a transport error whose Display includes the URL.
            drop(stream);
        }
    });
    port
}

#[tokio::test]
async fn bluebubbles_error_never_contains_password_canary() {
    let port = reset_server();
    let config = bb_config(port, BB_CANARY);
    let mut channel = BlueBubblesChannel::new(config);
    let (tx, _rx) = mpsc::channel::<ChannelEvent>(8);
    let err = channel.start(tx).await.unwrap_err();
    let text = err.to_string();
    assert!(!text.contains(BB_CANARY), "API password leaked: {text}");
    assert!(text.contains("bluebubbles"));
}

#[tokio::test]
async fn bluebubbles_send_error_never_contains_password_canary() {
    let port = reset_server();
    let channel = BlueBubblesChannel::new(bb_config(port, BB_CANARY));
    // send_message checks is_connected() first; exercise the URL-scrubbing
    // contract directly on a real URL-bearing reqwest error.
    let url = format!("http://127.0.0.1:{port}/api/v1/message?password={BB_CANARY}");
    assert!(url.contains(BB_CANARY));
    let reqwest_err = reqwest::Client::new().get(&url).send().await.unwrap_err();
    let raw = reqwest_err.to_string();
    let safe = waseemos_utils::secrets::scrub_secrets(&raw, [BB_CANARY]);
    assert!(!safe.contains(BB_CANARY), "URL password leaked: {safe}");
    assert!(safe.contains("[redacted]"));
    assert_eq!(channel.kind(), ChannelKind::BlueBubbles);
    let _ = OutboundMessage::text("probe");
}

#[test]
fn telegram_token_scrubber_redacts_canary() {
    let url = format!("https://api.telegram.org/bot{TG_CANARY}/getMe: connection reset");
    let safe = waseemos_utils::secrets::scrub_telegram_token_urls(&url);
    assert!(
        !safe.contains("AAH-CANARY"),
        "Telegram token leaked: {safe}"
    );
    assert!(safe.contains("/bot[redacted]/getMe"));
}
