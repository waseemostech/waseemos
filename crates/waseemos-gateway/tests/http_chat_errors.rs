//! HTTP `/api/chat` contract tests (`W-P1-18`): auth runs before body reading,
//! uniform JSON error shapes, core 2 MiB limit vs webhook 10 MiB limit.
//!
//! Uses a real `GatewayServer::serve` (with `ConnectInfo`) on loopback and a
//! deliberately closed provider endpoint (`127.0.0.1:9`) for the 502 path; no
//! live AI model is contacted.

use hmac::{Hmac, Mac};
use serde_json::json;
use sha2::Sha256;
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::oneshot,
};
use waseemos_config::{schema::ProviderConfig, WaseemosConfig};
use waseemos_gateway::{
    runtime::GatewayState,
    webhook::{SignatureFormat, WebhookEndpoint},
    GatewayServer,
};
use waseemos_types::model::ProviderKind;

const TOKEN: &str = "http-err-secret-canary";

struct Fixture {
    url: String,
    state: std::sync::Arc<GatewayState>,
    shutdown: Option<oneshot::Sender<()>>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
    }
}

async fn start_fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let mut config = WaseemosConfig::default();
    config.gateway.port = address.port();
    config.gateway.auth.mode = Some("token".into());
    config.gateway.auth.token = Some(TOKEN.into());
    config.agents.defaults.workspace = dir.path().join("workspace").to_string_lossy().into_owned();
    config.agent.model = "closed/endpoint".into();
    config.providers.insert(
        "closed".into(),
        ProviderConfig {
            api_format: Some(ProviderKind::OpenAiCompatible),
            api_key: Some("fixture-key".into()),
            base_url: Some("http://127.0.0.1:9/v1".into()),
            auth_required: Some(false),
            ..Default::default()
        },
    );
    let state = GatewayState::new(config, dir.path().join("data"))
        .await
        .unwrap();
    let server_state = state.clone();
    let (stop, stopped) = oneshot::channel();
    tokio::spawn(async move {
        let _ = GatewayServer::serve(listener, server_state, async {
            let _ = stopped.await;
        })
        .await;
    });
    Fixture {
        url: format!("http://{address}/api/chat"),
        state,
        shutdown: Some(stop),
    }
}

async fn assert_json_error(response: reqwest::Response, status: reqwest::StatusCode, needle: &str) {
    assert_eq!(response.status(), status);
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    assert!(
        content_type.contains("application/json"),
        "expected JSON error body, got content-type {content_type:?}"
    );
    let body_text = response.text().await.unwrap_or_default();
    let value: serde_json::Value = serde_json::from_str(&body_text)
        .unwrap_or_else(|error| panic!("error body must be JSON ({error}): {body_text}"));
    assert!(
        value.get("error").and_then(|v| v.as_str()).is_some(),
        "{value}"
    );
    assert!(
        value["error"].as_str().unwrap_or("").contains(needle),
        "error should mention {needle:?}: {value}"
    );
}

/// Send only the declared `Content-Length` headers plus incremental body
/// chunks, reading the response as soon as the server short-circuits. This
/// avoids client-side TCP aborts on Windows when the server refuses a large
/// body before consuming it, and proves auth/body-limit short-circuiting.
async fn raw_post_short_circuit(url: &str, token: Option<&str>, total: usize) -> (u16, String) {
    let authority = url
        .strip_prefix("http://")
        .unwrap()
        .trim_end_matches("/api/chat");
    let mut stream = TcpStream::connect(authority).await.unwrap();
    let mut head = format!(
        "POST /api/chat HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {total}\r\n"
    );
    if let Some(token) = token {
        head.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).await.unwrap();

    let mut sent = 0usize;
    let mut response = Vec::new();
    loop {
        let mut buf = [0u8; 8192];
        match tokio::time::timeout(Duration::from_millis(50), stream.read(&mut buf)).await {
            Ok(Ok(0)) | Ok(Err(_)) => break,
            Ok(Ok(n)) => {
                response.extend_from_slice(&buf[..n]);
                if response.windows(4).any(|w| w == b"\r\n\r\n") {
                    // Wait briefly for the JSON error body to arrive.
                    let _ = tokio::time::timeout(Duration::from_millis(50), stream.read(&mut buf))
                        .await;
                    if let Ok(Ok(n)) =
                        tokio::time::timeout(Duration::from_millis(50), stream.read(&mut buf)).await
                    {
                        response.extend_from_slice(&buf[..n]);
                    }
                    break;
                }
            }
            Err(_) => {}
        }
        if sent >= total {
            break;
        }
        let chunk = (total - sent).min(65_536);
        if stream.write_all(&vec![b'x'; chunk]).await.is_err() {
            break;
        }
        sent += chunk;
    }
    let text = String::from_utf8_lossy(&response).to_string();
    let status = text
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or(0);
    (status, text)
}

#[tokio::test]
async fn unauthenticated_requests_get_401_before_body_limit_or_parsing() {
    let fixture = start_fixture().await;
    let client = reqwest::Client::new();

    let malformed = client.post(&fixture.url).body("{").send().await.unwrap();
    assert_json_error(malformed, reqwest::StatusCode::UNAUTHORIZED, "Unauthorized").await;

    let unknown_field = client
        .post(&fixture.url)
        .json(&json!({"message": "hi", "bogus": 1}))
        .send()
        .await
        .unwrap();
    assert_json_error(
        unknown_field,
        reqwest::StatusCode::UNAUTHORIZED,
        "Unauthorized",
    )
    .await;

    let (status, body) = raw_post_short_circuit(&fixture.url, None, 3 * 1024 * 1024).await;
    assert_eq!(status, 401, "{body}");
    assert!(
        body.contains("\"error\":\"Unauthorized\"") || body.contains("\"error\": \"Unauthorized\""),
        "{body}"
    );
}

#[tokio::test]
async fn authenticated_requests_get_uniform_json_errors_and_body_limit() {
    let fixture = start_fixture().await;
    let client = reqwest::Client::new();

    let malformed = client
        .post(&fixture.url)
        .bearer_auth(TOKEN)
        .body("{")
        .send()
        .await
        .unwrap();
    assert_json_error(
        malformed,
        reqwest::StatusCode::BAD_REQUEST,
        "Invalid JSON body",
    )
    .await;

    let unknown_field = client
        .post(&fixture.url)
        .bearer_auth(TOKEN)
        .json(&json!({"message": "hi", "bogus_field": 1}))
        .send()
        .await
        .unwrap();
    assert_json_error(
        unknown_field,
        reqwest::StatusCode::BAD_REQUEST,
        "bogus_field",
    )
    .await;

    let (status, body) = raw_post_short_circuit(&fixture.url, Some(TOKEN), 3 * 1024 * 1024).await;
    assert_eq!(status, 413, "{body}");
    assert!(body.contains("2 MiB"), "{body}");
    assert!(body.contains("\"error\""), "{body}");

    let long_session = "s".repeat(513);
    let bad_session = client
        .post(&fixture.url)
        .bearer_auth(TOKEN)
        .json(&json!({"message": "hi", "session_id": long_session}))
        .send()
        .await
        .unwrap();
    assert_json_error(bad_session, reqwest::StatusCode::BAD_REQUEST, "session ID").await;

    let origin_mismatch = client
        .post(&fixture.url)
        .bearer_auth(TOKEN)
        .header("origin", "http://evil.example")
        .json(&json!({"message": "hi"}))
        .send()
        .await
        .unwrap();
    assert_json_error(
        origin_mismatch,
        reqwest::StatusCode::UNAUTHORIZED,
        "Unauthorized",
    )
    .await;

    let closed_provider = client
        .post(&fixture.url)
        .bearer_auth(TOKEN)
        .json(&json!({"message": "hi", "session_id": "http-err-502"}))
        .send()
        .await
        .unwrap();
    assert_eq!(closed_provider.status(), reqwest::StatusCode::BAD_GATEWAY);
    let value: serde_json::Value = closed_provider.json().await.unwrap();
    assert!(value.get("error").is_some(), "{value}");
    assert_eq!(value["session_id"], "http-err-502");
}

#[tokio::test]
async fn webhook_body_above_core_limit_is_not_rejected_by_core_2mib_layer() {
    let fixture = start_fixture().await;
    fixture
        .state
        .webhooks
        .register_endpoint(WebhookEndpoint {
            id: "big-webhook".into(),
            secret: Some("hook-secret".into()),
            signature_header: "X-Hub-Signature-256".into(),
            signature_format: SignatureFormat::Hex,
            transform_template: None,
            target_session: None,
            broadcast: false,
            ephemeral: false,
        })
        .await
        .unwrap();

    // ~2.5 MiB valid JSON body: above the core /api/chat 2 MiB limit, below
    // the webhook router's own 10 MiB limit.
    let padding = "a".repeat(2_500_000);
    let body = serde_json::to_vec(&json!({"event": "large", "padding": padding})).unwrap();
    let mut mac = Hmac::<Sha256>::new_from_slice(b"hook-secret").unwrap();
    mac.update(&body);
    let signature = hex::encode(mac.finalize().into_bytes());
    let webhook_url = fixture.url.replace("/api/chat", "/webhook/big-webhook");
    let response = reqwest::Client::new()
        .post(&webhook_url)
        .header("content-type", "application/json")
        .header("X-Hub-Signature-256", format!("sha256={signature}"))
        .header("X-Nonce", "big-webhook-nonce-1")
        .body(body)
        .send()
        .await
        .unwrap();
    assert_ne!(
        response.status(),
        reqwest::StatusCode::PAYLOAD_TOO_LARGE,
        "webhook must keep its own 10 MiB limit"
    );
    assert!(
        response.status().is_success(),
        "signed webhook should succeed, got {}: {:?}",
        response.status(),
        response.text().await
    );
}
