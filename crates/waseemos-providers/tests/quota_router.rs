//! Integration tests for the free-tier quota probe and auto-failover router.
//!
//! HTTP fixtures below are labelled MOCK: they are local axum servers that
//! emulate documented official provider responses, never live credentials.

use axum::{
    http::{header, StatusCode},
    response::IntoResponse,
    routing::get,
    Json, Router,
};
use serde_json::json;
use std::sync::{
    atomic::{AtomicU16, Ordering},
    Arc,
};
use tokio::net::TcpListener;
use waseemos_config::{schema::RouterConfig, WaseemosConfig};
use waseemos_providers::quota::{probe, AuthStyle, QuotaRouter, QuotaStatus, Vault};

fn vault_in(dir: &std::path::Path) -> Vault {
    Vault::open(dir.join("free-tier-vault.json"), "test-passphrase").unwrap()
}

#[tokio::test]
async fn mock_openrouter_and_groq_probes_read_real_quota_fields_and_scrub_keys() {
    let openrouter_key = "sk-or-v1-CANARY-SECRET-998877";
    let groq_key = "gsk_CANARY_SECRET_112233";
    let openrouter = Router::new().route(
        "/api/v1/key",
        get({
            let key = openrouter_key.to_owned();
            move |headers: header::HeaderMap| {
                let expected = format!("Bearer {key}");
                let authorized = headers
                    .get(header::AUTHORIZATION)
                    .and_then(|value| value.to_str().ok())
                    == Some(expected.as_str());
                async move {
                    if !authorized {
                        return (StatusCode::UNAUTHORIZED, Json(json!({"error":"bad key"})));
                    }
                    (
                        StatusCode::OK,
                        Json(json!({"data":{"limit":50,"usage":17,"is_free_tier":true}})),
                    )
                }
            }
        }),
    );
    let groq = Router::new().route(
        "/openai/v1/models",
        get(|| async {
            (
                StatusCode::OK,
                [(
                    header::HeaderName::from_static("x-ratelimit-remaining-requests"),
                    "14400",
                )],
                Json(json!({"object":"list","data":[]})),
            )
        }),
    );
    let or_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let groq_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let or_addr = or_listener.local_addr().unwrap();
    let groq_addr = groq_listener.local_addr().unwrap();
    let or_server =
        tokio::spawn(async move { axum::serve(or_listener, openrouter).await.unwrap() });
    let groq_server = tokio::spawn(async move { axum::serve(groq_listener, groq).await.unwrap() });

    let mut config = WaseemosConfig::default();
    config.providers.insert(
        "openrouter".into(),
        waseemos_config::schema::ProviderConfig {
            api_key: Some(openrouter_key.into()),
            base_url: Some(format!("http://{or_addr}/api/v1")),
            ..Default::default()
        },
    );
    config.providers.insert(
        "groq".into(),
        waseemos_config::schema::ProviderConfig {
            api_key: Some(groq_key.into()),
            base_url: Some(format!("http://{groq_addr}/openai/v1")),
            ..Default::default()
        },
    );

    let dir = tempfile::tempdir().unwrap();
    let router = QuotaRouter::new(vault_in(dir.path())).unwrap();
    let snapshots = router.probe_all(&config).await.unwrap();

    let or = snapshots
        .iter()
        .find(|s| s.provider == "openrouter")
        .unwrap();
    assert_eq!(or.status, QuotaStatus::Healthy);
    assert_eq!(or.limit_requests, Some(50));
    assert_eq!(or.remaining_requests, Some(33));
    let groq = snapshots.iter().find(|s| s.provider == "groq").unwrap();
    assert_eq!(groq.status, QuotaStatus::Healthy);
    assert_eq!(groq.remaining_requests, Some(14400));

    let bad = probe::probe(
        &reqwest::Client::new(),
        "openrouter",
        &format!("http://{or_addr}/api/v1/key?key={groq_key}"),
        AuthStyle::Bearer,
        Some("wrong-key-that-must-not-leak"),
    )
    .await;
    assert_eq!(bad.status, QuotaStatus::InvalidCredentials);
    assert!(!bad.detail.unwrap_or_default().contains("must-not-leak"));

    or_server.abort();
    groq_server.abort();
}

#[tokio::test]
async fn mock_rate_limit_sets_cooldown_and_auto_route_falls_back() {
    let status = Arc::new(AtomicU16::new(200));
    let fixture = Router::new().route(
        "/v1/models",
        get({
            let status = status.clone();
            move || {
                let code = status.load(Ordering::SeqCst);
                async move {
                    if code == 429 {
                        (
                            StatusCode::TOO_MANY_REQUESTS,
                            [(header::HeaderName::from_static("retry-after"), "120")],
                            Json(json!({"error":"rate_limit_exceeded"})),
                        )
                            .into_response()
                    } else if code == 401 {
                        (StatusCode::UNAUTHORIZED, Json(json!({"error":"bad key"}))).into_response()
                    } else {
                        (StatusCode::OK, Json(json!({"data":[]}))).into_response()
                    }
                }
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, fixture).await.unwrap() });

    let mut config = WaseemosConfig::default();
    config.agent.model = "auto".into();
    config.router = RouterConfig {
        enabled: true,
        candidates: vec!["groq/openai/gpt-oss-120b".into()],
        fallback: Some("ollama/qwen3.5:4b".into()),
        probe_ttl_secs: 60,
    };
    config.providers.insert(
        "groq".into(),
        waseemos_config::schema::ProviderConfig {
            api_key: Some("gsk_fixture".into()),
            base_url: Some(format!("http://{addr}/v1")),
            ..Default::default()
        },
    );

    let dir = tempfile::tempdir().unwrap();
    let router = QuotaRouter::new(vault_in(dir.path())).unwrap();
    let healthy = router.probe_all(&config).await.unwrap();
    let groq_healthy = healthy.iter().find(|s| s.provider == "groq").unwrap();
    assert_eq!(groq_healthy.status, QuotaStatus::Healthy);
    assert_eq!(
        router
            .select_route(&config, "auto")
            .await
            .unwrap()
            .model
            .to_string(),
        "groq/openai/gpt-oss-120b"
    );

    status.store(429, Ordering::SeqCst);
    let limited = router.probe_all(&config).await.unwrap();
    let groq_limited = limited.iter().find(|s| s.provider == "groq").unwrap();
    assert_eq!(groq_limited.status, QuotaStatus::RateLimited);
    assert_eq!(groq_limited.reset_secs, Some(120));
    assert_eq!(
        router
            .select_route(&config, "auto")
            .await
            .unwrap()
            .model
            .to_string(),
        "ollama/qwen3.5:4b"
    );

    status.store(200, Ordering::SeqCst);
    router.record_outcome("groq", Some(200), None).await;
    assert_eq!(
        router
            .select_route(&config, "auto")
            .await
            .unwrap()
            .model
            .to_string(),
        "groq/openai/gpt-oss-120b"
    );
    server.abort();
}

#[tokio::test]
async fn vault_keys_are_encrypted_and_never_exposed_in_overview() {
    let dir = tempfile::tempdir().unwrap();
    let router = QuotaRouter::new(vault_in(dir.path())).unwrap();
    let entry = router
        .set_key("openrouter", "sk-or-v1-CANARY-KEY-556677")
        .unwrap();
    assert_eq!(entry.provider, "openrouter");
    assert!(!entry.key_id.contains("CANARY"));
    let raw = std::fs::read_to_string(dir.path().join("free-tier-vault.json")).unwrap();
    assert!(!raw.contains("CANARY-KEY"));

    let config = WaseemosConfig::default();
    let overview = router.overview(&config).await.to_string();
    assert!(!overview.contains("CANARY-KEY"));
    assert!(overview.contains("openrouter"));
    assert!(router.remove_key("openrouter").unwrap());
    assert!(router.key_from_vault("openrouter").is_none());
}
