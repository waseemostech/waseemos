//! Real HTTP + real `/ws` integration proofs for `W-P1-10` webhooks.
//! Uses real `GatewayService` instances, real SQLite `webhooks.db`, real HMAC
//! signatures and a loopback OpenAI-compatible SSE HTTP provider fixture.
use axum::{
    body::Body, extract::State, http::header, response::Response, routing::post, Json, Router,
};
use futures_util::{SinkExt, StreamExt};
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    net::SocketAddr,
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio_tungstenite::{connect_async, tungstenite::Message};
use waseemos_config::{schema::ProviderConfig, WaseemosConfig};
use waseemos_gateway::{client::GatewayClient, service::GatewayService, webhook::WebhookConfig};

const GW_TOKEN: &str = "webhook-gw-token-123";

struct Fixture {
    calls: AtomicUsize,
    fail: AtomicBool,
    bodies: Mutex<Vec<Value>>,
}

async fn completion(State(fixture): State<Arc<Fixture>>, Json(body): Json<Value>) -> Response {
    fixture.calls.fetch_add(1, Ordering::SeqCst);
    fixture.bodies.lock().unwrap().push(body);
    if fixture.fail.load(Ordering::SeqCst) {
        // Deliberately includes an internal-looking path and canary so tests prove
        // external HTTP 502 responses never leak provider/internal details.
        return Response::builder()
            .status(500)
            .body(Body::from(
                "upstream secret error at /internal/secret/path.rs (canary-internal-detail)",
            ))
            .unwrap();
    }
    let body = "data: {\"choices\":[{\"delta\":{\"content\":\"wh-reply-ok\"},\"finish_reason\":\"stop\"}]}\r\n\r\ndata: [DONE]\r\n\r\n";
    Response::builder()
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(Body::from(body.to_owned()))
        .unwrap()
}

async fn start_provider() -> (SocketAddr, Arc<Fixture>, tokio::task::JoinHandle<()>) {
    let fixture = Arc::new(Fixture {
        calls: AtomicUsize::new(0),
        fail: AtomicBool::new(false),
        bodies: Mutex::new(Vec::new()),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = Router::new()
        .route("/v1/chat/completions", post(completion))
        .with_state(fixture.clone());
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (addr, fixture, task)
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn base_config(provider: SocketAddr, webhooks: WebhookConfig) -> WaseemosConfig {
    let mut config = WaseemosConfig::default();
    config.gateway.port = free_port();
    config.gateway.bind = "loopback".into();
    config.gateway.web_ui = false;
    config.gateway.auth.mode = Some("token".into());
    config.gateway.auth.token = Some(GW_TOKEN.into());
    config.agent.model = "openai/wh-fixture".into();
    config.providers.insert(
        "openai".into(),
        ProviderConfig {
            api_format: Some(waseemos_types::model::ProviderKind::OpenAi),
            api_key: Some("sk-webhook-test-key".into()),
            base_url: Some(format!("http://{provider}/v1")),
            ..Default::default()
        },
    );
    config.webhooks = webhooks;
    config
}

async fn spawn_gateway(
    dir: &Path,
    config: &WaseemosConfig,
) -> (GatewayService, GatewayClient, u16) {
    let config_path = dir.join("waseemos.json");
    waseemos_config::io::save_config(&config_path, config).unwrap();
    let mut config = config.clone();
    config.gateway.port = free_port();
    let service = GatewayService::start(config, config_path, dir.join("data"))
        .await
        .unwrap();
    let port = service.address.port();
    let client = GatewayClient::new(&format!("ws://{}/ws", service.address))
        .with_auth(Some(GW_TOKEN.into()), None);
    (service, client, port)
}

fn hex_hmac(secret: &str, message: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(message);
    hex::encode(mac.finalize().into_bytes())
}

async fn post_hook(
    port: u16,
    base_path: &str,
    id: &str,
    headers: &[(&str, String)],
    body: &[u8],
) -> (reqwest::StatusCode, Value, reqwest::header::HeaderMap) {
    let client = reqwest::Client::new();
    let mut req = client
        .post(format!("http://127.0.0.1:{port}{base_path}/{id}"))
        .body(body.to_vec())
        .timeout(Duration::from_secs(20));
    for (k, v) in headers {
        req = req.header(*k, v.clone());
    }
    let resp = req.send().await.expect("webhook HTTP request failed");
    let status = resp.status();
    let resp_headers = resp.headers().clone();
    let text = resp.text().await.unwrap();
    let value: Value =
        serde_json::from_str(&text).unwrap_or_else(|_| json!({"raw_non_json_body": text}));
    (status, value, resp_headers)
}

fn nonce_rows(db_path: &Path, nonce: &str) -> i64 {
    let conn = rusqlite::Connection::open(db_path).unwrap();
    conn.query_row(
        "SELECT COUNT(*) FROM webhook_nonces WHERE nonce = ?1",
        [nonce],
        |r| r.get(0),
    )
    .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn endpoints_and_nonces_survive_restart_and_nonces_expire() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let db_path = data.join("webhooks.db");
    let wh = WebhookConfig {
        replay_window_secs: 300,
        default_secret: Some("default-secret-canary-123".into()),
        ..Default::default()
    };
    let config = base_config("127.0.0.1:9".parse().unwrap(), wh);

    let (mut service, client, port) = spawn_gateway(dir.path(), &config).await;
    client
        .request(
            "webhooks.register",
            json!({"id":"gh-main","secret":"webhook-canary-secret-XYZ","signature_header":"X-Hub-Signature-256","signature_format":"Hex","broadcast":false}),
        )
        .await
        .unwrap();
    let listed = client.request("webhooks.list", json!({})).await.unwrap();
    let serialized = serde_json::to_string(&listed).unwrap();
    assert!(listed
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p["id"] == "gh-main"));
    assert!(
        !serialized.contains("webhook-canary-secret-XYZ"),
        "{serialized}"
    );
    assert!(serialized.contains("[redacted]"));

    // config.get redacts webhooks.default_secret too.
    let cfg = client.request("config.get", json!({})).await.unwrap();
    let cfg_text = serde_json::to_string(&cfg).unwrap();
    assert!(
        !cfg_text.contains("default-secret-canary-123"),
        "default_secret leaked in config.get"
    );
    assert_eq!(cfg["webhooks"]["default_secret"], "[redacted]");

    // Body without id/nonce headers exercises body-hash nonce durability.
    let body_a = br#"{"data":"alpha-body-hash"}"#;
    let sig_a = format!("sha256={}", hex_hmac("webhook-canary-secret-XYZ", body_a));
    let (st, receipt, headers_a) = post_hook(
        port,
        "/webhook",
        "gh-main",
        &[
            ("X-Hub-Signature-256", sig_a.clone()),
            ("content-type", "application/json".into()),
        ],
        body_a,
    )
    .await;
    assert_eq!(st, reqwest::StatusCode::OK, "{receipt}");
    assert_eq!(receipt["success"], true);
    assert_eq!(receipt["delivered_to"], json!([]));
    assert_eq!(receipt["broadcast_clients_enqueued"], 0);
    assert!(headers_a.get("x-request-id").is_some());

    // Replay before restart -> 409.
    let (st, _, _) = post_hook(
        port,
        "/webhook",
        "gh-main",
        &[("X-Hub-Signature-256", sig_a.clone())],
        body_a,
    )
    .await;
    assert_eq!(st, reqwest::StatusCode::CONFLICT);

    // Ephemeral endpoint registration and custom_headers strict rejection.
    client
        .request(
            "webhooks.register",
            json!({"id":"eph-hook","secret":"eph-secret","signature_header":"X-Sig","signature_format":"Hex","broadcast":false,"ephemeral":true}),
        )
        .await
        .unwrap();
    let err = client
        .request(
            "webhooks.register",
            json!({"id":"strict-hook","secret":"s","signature_header":"X-Sig","signature_format":"Hex","custom_headers":{"Authorization":"secret"}}),
        )
        .await
        .expect_err("custom_headers must be rejected as unknown field");
    assert!(err.to_string().contains("custom_headers"), "{err}");

    service.stop().await.unwrap();

    // Second gateway on same data dir: endpoint + secret persisted; pre-restart nonce blocks replay.
    let (mut service2, client2, port2) = spawn_gateway(dir.path(), &config).await;
    let listed2 = client2.request("webhooks.list", json!({})).await.unwrap();
    let ids2: Vec<&str> = listed2
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v["id"].as_str())
        .collect();
    assert_eq!(
        ids2,
        vec!["gh-main"],
        "ephemeral endpoint must not survive restart: {ids2:?}"
    );

    // A brand-new signed payload still verifies with the persisted secret.
    let body_b = br#"{"data":"beta-after-restart"}"#;
    let sig_b = format!("sha256={}", hex_hmac("webhook-canary-secret-XYZ", body_b));
    let (st, _, _) = post_hook(
        port2,
        "/webhook",
        "gh-main",
        &[("X-Hub-Signature-256", sig_b)],
        body_b,
    )
    .await;
    assert_eq!(st, reqwest::StatusCode::OK);

    // Replay the exact pre-restart signed request -> 409 across restart!
    let (st, replay_body, _) = post_hook(
        port2,
        "/webhook",
        "gh-main",
        &[("X-Hub-Signature-256", sig_a.clone())],
        body_a,
    )
    .await;
    assert_eq!(st, reqwest::StatusCode::CONFLICT, "{replay_body}");
    assert_eq!(replay_body["error_code"], "replay_detected");

    service2.stop().await.unwrap();

    // Third gateway with 1s replay window: expired nonce pruned from SQLite and accepted again.
    let mut config_short = config.clone();
    config_short.webhooks.replay_window_secs = 1;
    let (mut service3, client3, port3) = spawn_gateway(dir.path(), &config_short).await;
    let body_c = br#"{"data":"expiring-nonce-body"}"#;
    let sig_c = format!("sha256={}", hex_hmac("webhook-canary-secret-XYZ", body_c));
    let expected_nonce = format!("gh-main:{:x}", sha2::Sha256::digest(body_c));
    let (st, _, _) = post_hook(
        port3,
        "/webhook",
        "gh-main",
        &[("X-Hub-Signature-256", sig_c.clone())],
        body_c,
    )
    .await;
    assert_eq!(st, reqwest::StatusCode::OK);
    assert_eq!(nonce_rows(&db_path, &expected_nonce), 1);

    tokio::time::sleep(Duration::from_millis(1300)).await;
    // After window passes, identical signed request is accepted again and nonce row refreshed.
    let (st, _, _) = post_hook(
        port3,
        "/webhook",
        "gh-main",
        &[("X-Hub-Signature-256", sig_c.clone())],
        body_c,
    )
    .await;
    assert_eq!(st, reqwest::StatusCode::OK);

    // After another window, prune removes stale nonce rows from DB table.
    tokio::time::sleep(Duration::from_millis(1300)).await;
    let body_d = br#"{"data":"prune-trigger"}"#;
    let sig_d = format!("sha256={}", hex_hmac("webhook-canary-secret-XYZ", body_d));
    let (st, _, _) = post_hook(
        port3,
        "/webhook",
        "gh-main",
        &[("X-Hub-Signature-256", sig_d)],
        body_d,
    )
    .await;
    assert_eq!(st, reqwest::StatusCode::OK);
    assert_eq!(
        nonce_rows(&db_path, &expected_nonce),
        0,
        "expired nonce row must be pruned from webhooks.db"
    );

    // Truthful delete persisted to SQLite.
    let d1 = client3
        .request("webhooks.delete", json!({"id":"gh-main"}))
        .await
        .unwrap();
    assert_eq!(d1["deleted"], true);
    let d2 = client3
        .request("webhooks.delete", json!({"id":"gh-main"}))
        .await
        .unwrap();
    assert_eq!(d2["deleted"], false);
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let rows: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM webhook_endpoints WHERE id='gh-main'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(rows, 0);

    service3.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn signature_formats_matrix_and_error_statuses() {
    let dir = tempfile::tempdir().unwrap();
    let config = base_config("127.0.0.1:9".parse().unwrap(), WebhookConfig::default());
    let (mut service, client, port) = spawn_gateway(dir.path(), &config).await;

    for (id, fmt) in [
        ("fmt-hex", "Hex"),
        ("fmt-b64", "Base64"),
        ("fmt-raw", "Raw"),
        ("fmt-stripe", "Stripe"),
        ("fmt-slack", "Slack"),
    ] {
        client
            .request(
                "webhooks.register",
                json!({"id":id,"secret":"fmt-secret","signature_header":"X-Sig","signature_format":fmt,"broadcast":false}),
            )
            .await
            .unwrap();
    }

    // Stripe and Slack verify against fixed header names when registered via presets values:
    client
        .request(
            "webhooks.register",
            json!({"id":"stripe-p","secret":"stripe-secret","signature_header":"Stripe-Signature","signature_format":"Stripe","broadcast":false}),
        )
        .await
        .unwrap();
    client
        .request(
            "webhooks.register",
            json!({"id":"slack-p","secret":"slack-secret","signature_header":"X-Slack-Signature","signature_format":"Slack","broadcast":false}),
        )
        .await
        .unwrap();

    let body = b"{\"evt\":1}";
    // Hex with sha256= prefix.
    let hex_sig = hex_hmac("fmt-secret", body);
    let (st, _, _) = post_hook(
        port,
        "/webhook",
        "fmt-hex",
        &[
            ("X-Sig", format!("sha256={hex_sig}")),
            ("X-Nonce", "h1".into()),
        ],
        body,
    )
    .await;
    assert_eq!(st, reqwest::StatusCode::OK);
    // Hex raw hex (no prefix).
    let (st, _, _) = post_hook(
        port,
        "/webhook",
        "fmt-hex",
        &[("X-Sig", hex_sig.clone()), ("X-Nonce", "h2".into())],
        body,
    )
    .await;
    assert_eq!(st, reqwest::StatusCode::OK);
    // Hex wrong HMAC -> 401.
    let (st, _, _) = post_hook(
        port,
        "/webhook",
        "fmt-hex",
        &[
            ("X-Sig", format!("sha256={}", "00".repeat(32))),
            ("X-Nonce", "h3".into()),
        ],
        body,
    )
    .await;
    assert_eq!(st, reqwest::StatusCode::UNAUTHORIZED);

    // Base64 valid -> 200; invalid base64 chars -> 401 without panic.
    use base64::Engine;
    let b64 = base64::engine::general_purpose::STANDARD.encode({
        let mut mac = Hmac::<Sha256>::new_from_slice(b"fmt-secret").unwrap();
        mac.update(body);
        mac.finalize().into_bytes()
    });
    let (st, _, _) = post_hook(
        port,
        "/webhook",
        "fmt-b64",
        &[("X-Sig", b64), ("X-Nonce", "b1".into())],
        body,
    )
    .await;
    assert_eq!(st, reqwest::StatusCode::OK);
    let (st, _, _) = post_hook(
        port,
        "/webhook",
        "fmt-b64",
        &[("X-Sig", "!!!!not-base64".into()), ("X-Nonce", "b2".into())],
        body,
    )
    .await;
    assert_eq!(st, reqwest::StatusCode::UNAUTHORIZED);

    // Raw header mismatch -> clean 401 without panic.
    let (st, _, _) = post_hook(
        port,
        "/webhook",
        "fmt-raw",
        &[("X-Sig", "raw-value".into()), ("X-Nonce", "r1".into())],
        body,
    )
    .await;
    assert_eq!(st, reqwest::StatusCode::UNAUTHORIZED);

    // Stripe: valid t/v1, stale t outside window even with valid HMAC, multiple v1 where one valid.
    let now = chrono::Utc::now().timestamp() as u64;
    let mut signed = format!("{now}.").into_bytes();
    signed.extend_from_slice(body);
    let stripe_v1 = hex_hmac("stripe-secret", &signed);
    let (st, _, _) = post_hook(
        port,
        "/webhook",
        "stripe-p",
        &[("Stripe-Signature", format!("t={now},v1={stripe_v1}"))],
        body,
    )
    .await;
    assert_eq!(st, reqwest::StatusCode::OK);

    let stale_t = now - 400;
    let mut stale_signed = format!("{stale_t}.").into_bytes();
    stale_signed.extend_from_slice(body);
    let stale_v1 = hex_hmac("stripe-secret", &stale_signed);
    let (st, _, _) = post_hook(
        port,
        "/webhook",
        "stripe-p",
        &[("Stripe-Signature", format!("t={stale_t},v1={stale_v1}"))],
        body,
    )
    .await;
    assert_eq!(st, reqwest::StatusCode::UNAUTHORIZED);

    let (st, _, _) = post_hook(
        port,
        "/webhook",
        "stripe-p",
        &[
            (
                "Stripe-Signature",
                format!("t={now},v1={},v1={stripe_v1}", "ab".repeat(32)),
            ),
            ("X-Nonce", "stripe-multi".into()),
        ],
        body,
    )
    .await;
    assert_eq!(st, reqwest::StatusCode::OK);

    // Slack: v0= + x-slack-request-timestamp valid, missing timestamp -> 401, stale -> 401, no v0= -> 401.
    let slack_ts = now.to_string();
    let mut slack_signed = format!("v0:{slack_ts}:").into_bytes();
    slack_signed.extend_from_slice(body);
    let slack_sig = format!("v0={}", hex_hmac("slack-secret", &slack_signed));
    let (st, _, _) = post_hook(
        port,
        "/webhook",
        "slack-p",
        &[
            ("X-Slack-Signature", slack_sig.clone()),
            ("x-slack-request-timestamp", slack_ts.clone()),
        ],
        body,
    )
    .await;
    assert_eq!(st, reqwest::StatusCode::OK);

    let (st, _, _) = post_hook(
        port,
        "/webhook",
        "slack-p",
        &[("X-Slack-Signature", slack_sig.clone())],
        body,
    )
    .await;
    assert_eq!(st, reqwest::StatusCode::UNAUTHORIZED);

    let old_ts = (now - 400).to_string();
    let mut old_slack_signed = format!("v0:{old_ts}:").into_bytes();
    old_slack_signed.extend_from_slice(body);
    let old_slack_sig = format!("v0={}", hex_hmac("slack-secret", &old_slack_signed));
    let (st, _, _) = post_hook(
        port,
        "/webhook",
        "slack-p",
        &[
            ("X-Slack-Signature", old_slack_sig),
            ("x-slack-request-timestamp", old_ts),
        ],
        body,
    )
    .await;
    assert_eq!(st, reqwest::StatusCode::UNAUTHORIZED);

    let (st, _, _) = post_hook(
        port,
        "/webhook",
        "slack-p",
        &[
            ("X-Slack-Signature", hex_hmac("slack-secret", &slack_signed)),
            ("x-slack-request-timestamp", slack_ts),
        ],
        body,
    )
    .await;
    assert_eq!(st, reqwest::StatusCode::UNAUTHORIZED);

    service.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rate_limit_and_unknown_ids_over_http() {
    let dir = tempfile::tempdir().unwrap();
    let wh = WebhookConfig {
        rate_limit_per_minute: 3,
        ..Default::default()
    };
    let config = base_config("127.0.0.1:9".parse().unwrap(), wh);
    let (mut service, client, port) = spawn_gateway(dir.path(), &config).await;

    client
        .request(
            "webhooks.register",
            json!({"id":"rl-hook","secret":"rl-secret","signature_header":"X-Sig","signature_format":"Hex","broadcast":false}),
        )
        .await
        .unwrap();

    let body = b"{\"n\":1}";
    for i in 0..3 {
        let sig = hex_hmac("rl-secret", body);
        let (st, _, _) = post_hook(
            port,
            "/webhook",
            "rl-hook",
            &[("X-Sig", sig), ("X-Nonce", format!("nonce-{i}"))],
            body,
        )
        .await;
        assert_eq!(
            st,
            reqwest::StatusCode::OK,
            "request {i} must succeed before limit"
        );
    }
    // 4th request is 429 even before HMAC verification (bad signature still gets 429).
    let (st, body429, _) = post_hook(
        port,
        "/webhook",
        "rl-hook",
        &[("X-Sig", "bad".into()), ("X-Nonce", "n4".into())],
        body,
    )
    .await;
    assert_eq!(st, reqwest::StatusCode::TOO_MANY_REQUESTS, "{body429}");
    assert_eq!(body429["error_code"], "rate_limit_exceeded");

    // Random unknown IDs get 404 and never 429 (no limiter allocation).
    for i in 0..40 {
        let (st, v, _) = post_hook(port, "/webhook", &format!("ghost-{i}"), &[], b"{}").await;
        assert_eq!(st, reqwest::StatusCode::NOT_FOUND);
        assert_eq!(v["error_code"], "unknown_webhook");
    }

    service.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn target_session_errors_framing_bounds_and_transform() {
    let dir = tempfile::tempdir().unwrap();
    let (provider_addr, fixture, provider_task) = start_provider().await;
    let db_path = dir.path().join("data/webhooks.db");
    let config = base_config(provider_addr, WebhookConfig::default());
    let (mut service, client, port) = spawn_gateway(dir.path(), &config).await;

    let secret = "target-session-secret";
    let params = json!({
        "id": "sess-hook",
        "secret": secret,
        "signature_header": "X-Sig",
        "signature_format": "Hex",
        "transform_template": "{\"msg\":\"{{/data/text}}\"}",
        "target_session": "webhook:t1",
        "broadcast": false
    });
    client
        .request("webhooks.register", params.clone())
        .await
        .unwrap();

    // Invalid template registration and hostile header rejected at register.
    let mut bad_t = params.clone();
    bad_t["transform_template"] = json!("{\"msg\":\"{{/unclosed\"");
    assert!(client.request("webhooks.register", bad_t).await.is_err());
    let mut bad_h = params.clone();
    bad_h["signature_header"] = json!("Bad Header Name");
    assert!(client.request("webhooks.register", bad_h).await.is_err());

    let body = br#"{"data":{"text":"ping from hook"}}"#;
    let sig = hex_hmac(secret, body);

    // 1. Failing upstream: 502 sanitized body, no internal path/canary leak, nonce released.
    fixture.fail.store(true, Ordering::SeqCst);
    let (st, err_body, _) = post_hook(
        port,
        "/webhook",
        "sess-hook",
        &[("X-Sig", sig.clone()), ("X-Nonce", "retry-nonce-1".into())],
        body,
    )
    .await;
    assert_eq!(st, reqwest::StatusCode::BAD_GATEWAY, "{err_body}");
    assert_eq!(err_body["error_code"], "agent_run_failed");
    let raw_err = serde_json::to_string(&err_body).unwrap();
    assert!(!raw_err.contains("canary-internal-detail"), "{raw_err}");
    assert!(!raw_err.contains("secret/path.rs"), "{raw_err}");
    assert!(
        !raw_err.contains(&dir.path().to_string_lossy().to_string()),
        "{raw_err}"
    );
    assert_eq!(
        nonce_rows(&db_path, "sess-hook:retry-nonce-1"),
        0,
        "failed delivery must release nonce"
    );

    // 2. Transform pointer missing: 400 and nonce NOT consumed.
    let mut missing_t = params.clone();
    missing_t["transform_template"] = json!("{\"msg\":\"{{/missing/path}}\"}");
    client
        .request("webhooks.register", missing_t)
        .await
        .unwrap();
    let (st, tb, _) = post_hook(
        port,
        "/webhook",
        "sess-hook",
        &[
            ("X-Sig", sig.clone()),
            ("X-Nonce", "transform-nonce".into()),
        ],
        body,
    )
    .await;
    assert_eq!(st, reqwest::StatusCode::BAD_REQUEST, "{tb}");
    assert_eq!(tb["error_code"], "transform_failed");
    assert_eq!(nonce_rows(&db_path, "sess-hook:transform-nonce"), 0);

    // 3. Restore valid template and healthy provider: retry succeeds with 200, output_text,
    //    session target string only, and untrusted framing in model input.
    client.request("webhooks.register", params).await.unwrap();
    fixture.fail.store(false, Ordering::SeqCst);
    let (st, ok_body, _) = post_hook(
        port,
        "/webhook",
        "sess-hook",
        &[("X-Sig", sig.clone()), ("X-Nonce", "retry-nonce-1".into())],
        body,
    )
    .await;
    assert_eq!(st, reqwest::StatusCode::OK, "{ok_body}");
    assert_eq!(ok_body["delivered_to"], json!(["session:webhook:t1"]));
    assert_eq!(ok_body["output_text"], "wh-reply-ok");
    assert_eq!(ok_body["broadcast_clients_enqueued"], 0);

    let history = client
        .request("sessions.history", json!({"session_id":"webhook:t1"}))
        .await
        .unwrap();
    let user_texts: Vec<String> = history
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "user")
        .flat_map(|m| m["content"].as_array().unwrap().clone())
        .filter_map(|c| c["text"].as_str().map(str::to_owned))
        .collect();
    assert!(
        user_texts.iter().any(
            |t| t.contains("<untrusted-webhook-payload source=\"sess-hook\">")
                && t.contains("{\"msg\":\"ping from hook\"}")
                && t.contains("untrusted external webhook data")
        ),
        "expected framed untrusted webhook user message, got {user_texts:?}"
    );

    // 4. Payload > 64 KiB serialized transformed JSON rejected with 413 BEFORE model call and without consuming nonce.
    let calls_before = fixture.calls.load(Ordering::SeqCst);
    let big_body = serde_json::to_vec(&json!({"data":{"text":"A".repeat(70_000)}})).unwrap();
    let big_sig = hex_hmac(secret, &big_body);
    let (st, big_resp, _) = post_hook(
        port,
        "/webhook",
        "sess-hook",
        &[("X-Sig", big_sig), ("X-Nonce", "big-nonce".into())],
        &big_body,
    )
    .await;
    assert_eq!(st, reqwest::StatusCode::PAYLOAD_TOO_LARGE, "{big_resp}");
    assert_eq!(big_resp["error_code"], "prompt_too_large");
    assert_eq!(
        fixture.calls.load(Ordering::SeqCst),
        calls_before,
        "oversized prompt must not spend a model call"
    );
    assert_eq!(nonce_rows(&db_path, "sess-hook:big-nonce"), 0);

    service.stop().await.unwrap();
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn broadcast_counts_custom_base_path_and_ephemeral_config() {
    let dir = tempfile::tempdir().unwrap();
    let wh = WebhookConfig {
        base_path: "/hooks".into(),
        ..Default::default()
    };
    let config = base_config("127.0.0.1:9".parse().unwrap(), wh);
    let (mut service, client, port) = spawn_gateway(dir.path(), &config).await;

    client
        .request(
            "webhooks.register",
            json!({"id":"bc-hook","secret":"bc-secret","signature_header":"X-Sig","signature_format":"Hex","broadcast":true}),
        )
        .await
        .unwrap();

    // Real WS operator client connected and idle (no active agent.send).
    let (mut socket, _) = connect_async(format!("ws://127.0.0.1:{port}/ws"))
        .await
        .unwrap();
    socket
        .send(Message::Text(
            json!({"jsonrpc":"2.0","id":"c1","method":"connect","params":{"token":GW_TOKEN}})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    // Wait for connect reply (and skip any initial broadcast frames if present).
    loop {
        let frame = tokio::time::timeout(Duration::from_secs(5), socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if let Message::Text(text) = frame {
            let v: Value = serde_json::from_str(&text).unwrap();
            if v["id"] == "c1" {
                assert_eq!(v["ok"], true, "{v}");
                break;
            }
        }
    }

    // Old default base path is not mounted -> 404.
    let body = br#"{"event":"deploy-42"}"#;
    let sig = hex_hmac("bc-secret", body);
    let (st_old, _, _) =
        post_hook(port, "/webhook", "bc-hook", &[("X-Sig", sig.clone())], body).await;
    assert_eq!(st_old, reqwest::StatusCode::NOT_FOUND);

    // Custom base path mounts and reports broadcast_clients_enqueued == 1 and no UUID in delivered_to.
    let (st, receipt, _) = post_hook(
        port,
        "/hooks",
        "bc-hook",
        &[("X-Sig", sig.clone()), ("X-Nonce", "bc-1".into())],
        body,
    )
    .await;
    assert_eq!(st, reqwest::StatusCode::OK, "{receipt}");
    assert_eq!(receipt["broadcast_clients_enqueued"], 1);
    assert_eq!(receipt["delivered_to"], json!([]));

    // Client receives real broadcast frame with exact envelope.
    let mut got_broadcast = None;
    for _ in 0..5 {
        let frame = tokio::time::timeout(Duration::from_secs(5), socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if let Message::Text(text) = frame {
            let v: Value = serde_json::from_str(&text).unwrap();
            if v["event"] == "webhook.received" {
                got_broadcast = Some(v);
                break;
            }
        }
    }
    let frame = got_broadcast.expect("client must receive webhook.received broadcast");
    assert_eq!(frame["type"], "event");
    assert_eq!(frame["payload"]["id"], "bc-hook");
    assert_eq!(frame["payload"]["payload"], json!({"event":"deploy-42"}));

    // Close client socket cleanly and poll until server removes it -> count reported as 0.
    let _ = socket.close(None).await;
    let mut zero_reported = false;
    for i in 0..30 {
        let b = format!("{{\"event\":\"drain-{i}\"}}");
        let s = hex_hmac("bc-secret", b.as_bytes());
        let (st, r, _) = post_hook(port, "/hooks", "bc-hook", &[("X-Sig", s)], b.as_bytes()).await;
        assert_eq!(st, reqwest::StatusCode::OK);
        if r["broadcast_clients_enqueued"] == 0 {
            zero_reported = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        zero_reported,
        "broadcast_clients_enqueued must report 0 once client disconnected"
    );

    // Hostile base_path in config fails GatewayState::new (validate_config) without panicking on router build.
    let mut hostile = config.clone();
    hostile.webhooks.base_path = "/ws".into();
    let res =
        waseemos_gateway::runtime::GatewayState::new(hostile, dir.path().join("hostile-data"))
            .await;
    assert!(res.is_err());

    service.stop().await.unwrap();
}
