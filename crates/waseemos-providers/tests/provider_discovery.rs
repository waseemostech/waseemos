//! MOCK local HTTP fixtures for one-key provider discovery and automatic model
//! failover. No live provider is contacted; every response comes from an
//! in-process axum server bound to loopback.
use axum::{
    body::Body,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::convert::Infallible;
use tokio::net::TcpListener;
use waseemos_config::{schema::ProviderConfig, WaseemosConfig};
use waseemos_providers::{
    create_routed_provider,
    discovery::{fetch_models, rank_models},
    quota::{QuotaRouter, Vault},
};
use waseemos_types::{
    message::ChatMessage,
    model::{ModelId, ProviderKind},
    tool::StreamChunk,
};

const GROQ_KEY: &str = "gsk_mock_discovery_key_123456";
const GEMINI_KEY: &str = "AIzaMOCKDISCOVERYKEY123456";

fn unauthorized() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({"error": {"message": "invalid key must-not-leak"}})),
    )
        .into_response()
}

async fn openai_models(headers: HeaderMap) -> Response {
    let auth = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if auth != format!("Bearer {GROQ_KEY}") {
        return unauthorized();
    }
    Json(json!({"object":"list","data":[
        {"id":"whisper-large-v3"},
        {"id":"llama-3.3-70b-versatile"},
        {"id":"text-embedding-3-small"},
        {"id":"qwen/qwen3-32b"},
        {"id":"openai/gpt-oss-120b"}
    ]}))
    .into_response()
}

async fn gemini_models(headers: HeaderMap) -> Response {
    let key = headers
        .get("x-goog-api-key")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if key != GEMINI_KEY {
        return unauthorized();
    }
    Json(json!({"models":[
        {"name":"models/gemini-2.5-flash","supportedGenerationMethods":["generateContent"]},
        {"name":"models/text-embedding-004","supportedGenerationMethods":["embedContent"]},
        {"name":"models/gemini-2.5-pro","supportedGenerationMethods":["generateContent"]}
    ]}))
    .into_response()
}

async fn anthropic_models(headers: HeaderMap) -> Response {
    if headers
        .get("x-api-key")
        .and_then(|value| value.to_str().ok())
        != Some("sk-ant-mock-key-123456")
        || headers
            .get("anthropic-version")
            .and_then(|value| value.to_str().ok())
            != Some("2023-06-01")
    {
        return unauthorized();
    }
    Json(json!({"data":[
        {"id":"claude-3-5-haiku-20241022"},
        {"id":"claude-sonnet-4-5-20250929"}
    ]}))
    .into_response()
}

async fn ollama_tags() -> Response {
    Json(json!({"models":[{"name":"qwen3.5:4b"},{"name":"llama3.2:3b"}]})).into_response()
}

async fn start_model_fixture() -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = Router::new()
        .route("/openai/v1/models", get(openai_models))
        .route("/v1beta/models", get(gemini_models))
        .route("/anthropic/v1/models", get(anthropic_models))
        .route("/ollama/api/tags", get(ollama_tags));
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{address}"), task)
}

#[tokio::test]
async fn mock_model_lists_are_fetched_ranked_and_scrubbed() {
    let (base, server) = start_model_fixture().await;

    let groq = fetch_models(
        "groq",
        &format!("{base}/openai/v1"),
        ProviderKind::OpenAiCompatible,
        Some(GROQ_KEY),
    )
    .await
    .unwrap();
    assert_eq!(groq[0], "llama-3.3-70b-versatile");
    assert!(groq.contains(&"openai/gpt-oss-120b".to_string()));
    assert!(!groq.iter().any(|id| id.contains("whisper")));
    assert!(!groq.iter().any(|id| id.contains("embed")));

    let gemini = fetch_models(
        "google",
        &format!("{base}/v1beta"),
        ProviderKind::Google,
        Some(GEMINI_KEY),
    )
    .await
    .unwrap();
    assert_eq!(gemini, vec!["gemini-2.5-pro", "gemini-2.5-flash"]);

    let anthropic = fetch_models(
        "anthropic",
        &format!("{base}/anthropic"),
        ProviderKind::Anthropic,
        Some("sk-ant-mock-key-123456"),
    )
    .await
    .unwrap();
    assert_eq!(anthropic[0], "claude-sonnet-4-5-20250929");
    assert_eq!(anthropic.len(), 2);

    let ollama = fetch_models(
        "ollama",
        &format!("{base}/ollama"),
        ProviderKind::Ollama,
        None,
    )
    .await
    .unwrap();
    assert_eq!(ollama, vec!["qwen3.5:4b", "llama3.2:3b"]);

    // Wrong key -> clear, secret-free error (neither the key nor provider body).
    let error = fetch_models(
        "groq",
        &format!("{base}/openai/v1"),
        ProviderKind::OpenAiCompatible,
        Some("gsk_wrong_key_999999"),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(error.contains("rejected the API key"), "{error}");
    assert!(!error.contains("gsk_wrong_key_999999"), "{error}");
    assert!(!error.contains("must-not-leak"), "{error}");

    // 401 from Google likewise names the provider, not the credential.
    let error = fetch_models(
        "google",
        &format!("{base}/v1beta"),
        ProviderKind::Google,
        Some("AIzaWRONGKEY000000"),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("Google Gemini rejected the API key"),
        "{error}"
    );
    assert!(!error.contains("AIzaWRONGKEY000000"), "{error}");

    server.abort();
}

#[tokio::test]
async fn routed_provider_fails_over_to_next_model_on_rate_limit() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(|Json(body): Json<Value>| async move {
            let model = body["model"].as_str().unwrap_or_default().to_owned();
            if model == "model-a" {
                return (
                    StatusCode::TOO_MANY_REQUESTS,
                    Json(json!({"error": {"message": "slow down"}})),
                )
                    .into_response();
            }
            if model == "model-payment-a" || model == "model-payment-b" {
                return (
                    StatusCode::PAYMENT_REQUIRED,
                    Json(json!({"error": {"message": "insufficient balance"}})),
                )
                    .into_response();
            }
            if model == "model-unauthorized" {
                return (
                    StatusCode::UNAUTHORIZED,
                    Json(json!({"error": {"message": "bad key"}})),
                )
                    .into_response();
            }
            let events = vec![
                json!({"choices":[{"delta":{"content":"fallback ok"}}]}),
                json!({"choices":[{"delta":{},"finish_reason":"stop"}]}),
            ];
            let mut stream = events
                .into_iter()
                .map(|event| format!("data: {event}\r\n\r\n"))
                .collect::<String>();
            stream.push_str("data: [DONE]\r\n\r\n");
            let chunks = stream
                .into_bytes()
                .into_iter()
                .map(|byte| Ok::<_, Infallible>(vec![byte]));
            Response::builder()
                .header("content-type", "text/event-stream")
                .body(Body::from_stream(futures_util::stream::iter(chunks)))
                .unwrap()
        }),
    );
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let mut config = WaseemosConfig::default();
    config.providers.insert(
        "groq".into(),
        ProviderConfig {
            api_format: Some(ProviderKind::OpenAiCompatible),
            api_key: Some("gsk_mock_failover_key".into()),
            base_url: Some(format!("http://{address}/v1")),
            ..Default::default()
        },
    );
    let primary = ModelId::new("groq", "model-a");
    let fallback = ModelId::new("groq", "model-b");
    let route = create_routed_provider(&config, &primary, std::slice::from_ref(&fallback))
        .await
        .unwrap();
    assert_eq!(route.candidate_count(), 2);
    assert_eq!(route.active_model(), primary);
    let active = route.active_handle();
    let provider = route.into_provider();
    let mut stream = provider
        .chat_stream("system", &[ChatMessage::user("hello")], &[])
        .await
        .unwrap();
    let mut text = String::new();
    let mut done = false;
    while let Some(chunk) = stream.next().await {
        match chunk.unwrap() {
            StreamChunk::TextDelta(delta) => text.push_str(&delta),
            StreamChunk::Done => done = true,
            _ => {}
        }
    }
    assert_eq!(text, "fallback ok");
    assert!(done);
    assert_eq!(active.current(), fallback);

    // Authentication failures must not silently switch models.
    let route = create_routed_provider(
        &config,
        &ModelId::new("groq", "model-unauthorized"),
        std::slice::from_ref(&fallback),
    )
    .await
    .unwrap();
    let active = route.active_handle();
    let provider = route.into_provider();
    let error = provider
        .chat_stream("system", &[ChatMessage::user("hello")], &[])
        .await
        .err()
        .expect("401 must not be retried on another model");
    assert!(error.to_string().contains("401"), "{error}");
    assert_eq!(active.current(), ModelId::new("groq", "model-unauthorized"));

    // Every candidate fails with a payment error: the route reports that no
    // candidate could serve the request instead of the last raw error.
    let route = create_routed_provider(
        &config,
        &ModelId::new("groq", "model-payment-a"),
        std::slice::from_ref(&ModelId::new("groq", "model-payment-b")),
    )
    .await
    .unwrap();
    assert_eq!(route.candidate_count(), 2);
    let provider = route.into_provider();
    let error = provider
        .chat_stream("system", &[ChatMessage::user("hello")], &[])
        .await
        .err()
        .expect("every candidate fails with 402");
    assert!(
        error
            .to_string()
            .contains("no model candidate could serve the request"),
        "{error}"
    );

    server.abort();
}

#[test]
fn router_caches_models_and_persists_the_catalog() {
    let directory = tempfile::tempdir().unwrap();
    let catalog_path = directory.path().join("model-catalog.json");
    let router = QuotaRouter::new(Vault::ephemeral())
        .unwrap()
        .with_catalog(catalog_path.clone());
    router.cache_models(
        "groq",
        &[
            "llama-3.3-70b-versatile".to_string(),
            "openai/gpt-oss-120b".to_string(),
            "qwen/qwen3-32b".to_string(),
        ],
    );
    let fallbacks = router.fallback_models("groq", "llama-3.3-70b-versatile", 3);
    assert_eq!(
        fallbacks
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
        vec!["groq/openai/gpt-oss-120b", "groq/qwen/qwen3-32b"]
    );
    drop(router);
    let reloaded = QuotaRouter::new(Vault::ephemeral())
        .unwrap()
        .with_catalog(catalog_path);
    assert_eq!(reloaded.cached_models("groq").len(), 3);
    assert_eq!(
        rank_models("groq", reloaded.cached_models("groq"))[0],
        "llama-3.3-70b-versatile"
    );
}

#[test]
fn free_tier_models_only_fail_over_to_free_tier_models() {
    let router = QuotaRouter::new(Vault::ephemeral()).unwrap();
    router.cache_models(
        "openrouter",
        &[
            "anthropic/claude-opus-4.1".to_string(),
            "nvidia/nemotron-3.5-lightning:free".to_string(),
            "nvidia/nemotron-3.5-super-vl:free".to_string(),
            "openai/gpt-5-nano".to_string(),
            "openai/gpt-5.4-nano".to_string(),
            "nvidia/nemotron-3-ultra-550b-a55b:free".to_string(),
            "meta-llama/llama-3.3-70b-instruct:free".to_string(),
        ],
    );
    let free = router.fallback_models("openrouter", "nvidia/nemotron-3.5-lightning:free", 3);
    assert_eq!(
        free.iter().map(ToString::to_string).collect::<Vec<_>>(),
        vec![
            "openrouter/nvidia/nemotron-3.5-super-vl:free",
            "openrouter/nvidia/nemotron-3-ultra-550b-a55b:free",
            "openrouter/meta-llama/llama-3.3-70b-instruct:free",
        ]
    );
    // A paid primary falls back to the free-tier models first, then to the
    // remaining ranked models: a paid model that fails with 402 on a key
    // without credits must still reach a model that runs.
    let paid = router.fallback_models("openrouter", "anthropic/claude-opus-4.1", 5);
    assert_eq!(
        paid.iter().map(ToString::to_string).collect::<Vec<_>>(),
        vec![
            "openrouter/nvidia/nemotron-3.5-lightning:free",
            "openrouter/nvidia/nemotron-3.5-super-vl:free",
            "openrouter/nvidia/nemotron-3-ultra-550b-a55b:free",
            "openrouter/meta-llama/llama-3.3-70b-instruct:free",
            "openrouter/openai/gpt-5-nano",
        ]
    );
}
