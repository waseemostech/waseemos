//! Local TCP protocol fixtures exercise parsers and outgoing requests, not live model compatibility.
use axum::{
    body::Body,
    extract::State,
    http::{HeaderMap, Uri},
    response::Response,
    routing::post,
    Json, Router,
};
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::{convert::Infallible, sync::Arc};
use tokio::{net::TcpListener, sync::Mutex};
use waseemos_providers::{
    create_provider, AiProvider, AnthropicProvider, GeminiProvider, OllamaProvider,
};
use waseemos_types::{
    message::ChatMessage,
    model::{ModelId, ProviderKind},
    tool::StreamChunk,
};

struct Fixture {
    wire: String,
    requests: Mutex<Vec<(HeaderMap, String, Value)>>,
}
async fn endpoint(
    State(state): State<Arc<Fixture>>,
    headers: HeaderMap,
    uri: Uri,
    Json(body): Json<Value>,
) -> Response {
    state
        .requests
        .lock()
        .await
        .push((headers, uri.to_string(), body));
    let chunks = state
        .wire
        .as_bytes()
        .to_vec()
        .into_iter()
        .map(|b| Ok::<_, Infallible>(vec![b]));
    Response::builder()
        .header("content-type", "text/event-stream")
        .body(Body::from_stream(futures_util::stream::iter(chunks)))
        .unwrap()
}
async fn serve(wire: &str) -> (String, Arc<Fixture>, tokio::task::JoinHandle<()>) {
    let fixture = Arc::new(Fixture {
        wire: wire.into(),
        requests: Mutex::new(Vec::new()),
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new()
        .fallback(post(endpoint))
        .with_state(fixture.clone());
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (url, fixture, task)
}
async fn collect(provider: &dyn AiProvider) -> Result<(String, bool), waseemos_types::WaseemError> {
    let mut stream = provider
        .chat_stream("system", &[ChatMessage::user("hello")], &[])
        .await?;
    let mut text = String::new();
    let mut done = false;
    while let Some(chunk) = stream.next().await {
        match chunk? {
            StreamChunk::TextDelta(delta) => text.push_str(&delta),
            StreamChunk::Done => done = true,
            _ => {}
        }
    }
    Ok((text, done))
}
#[tokio::test]
async fn native_protocols_handle_fragmented_unicode_and_authentication() {
    let cases=[
        ("anthropic",concat!("event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":2}}}\n\n",
            "event: content_block_delta\ndata: {\"delta\":{\"type\":\"text_delta\",\"text\":\"اردو🙂\"}}\n\n",
            "event: message_stop\ndata: {}\n\n")),
        ("gemini","data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"اردو🙂\"}]},\"finishReason\":\"STOP\"}]}\n\n"),
        ("ollama","{\"message\":{\"content\":\"اردو🙂\"},\"done\":true,\"eval_count\":3}\n"),
    ];
    for (name, wire) in cases {
        let (url, fixture, server) = serve(wire).await;
        let provider: Box<dyn AiProvider> = match name {
            "anthropic" => Box::new(
                AnthropicProvider::new("credential".into(), "model".into()).with_base_url(url),
            ),
            "gemini" => Box::new(
                GeminiProvider::new("credential".into(), "model".into()).with_base_url(url),
            ),
            _ => Box::new(OllamaProvider::new("model".into(), Some(url))),
        };
        assert_eq!(
            collect(provider.as_ref()).await.unwrap(),
            ("اردو🙂".into(), true),
            "{name}"
        );
        let requests = fixture.requests.lock().await;
        let (headers, path, body) = &requests[0];
        match name {
            "anthropic" => assert_eq!(headers["x-api-key"], "credential"),
            "gemini" => {
                assert_eq!(headers["x-goog-api-key"], "credential");
                assert!(path.contains("alt=sse"));
                assert_eq!(body["contents"][0]["role"], "user");
            }
            _ => assert_eq!(path, "/api/chat"),
        }
        server.abort();
    }
}
#[tokio::test]
async fn premature_eof_is_an_error_for_every_native_protocol() {
    for name in ["anthropic", "gemini", "ollama"] {
        let wire = if name == "ollama" {
            "{\"message\":{\"content\":\"unfinished\"},\"done\":false}\n"
        } else {
            "data: {}\n\n"
        };
        let (url, _, server) = serve(wire).await;
        let p: Box<dyn AiProvider> = match name {
            "anthropic" => {
                Box::new(AnthropicProvider::new("k".into(), "m".into()).with_base_url(url))
            }
            "gemini" => Box::new(GeminiProvider::new("k".into(), "m".into()).with_base_url(url)),
            _ => Box::new(OllamaProvider::new("m".into(), Some(url))),
        };
        assert!(collect(p.as_ref()).await.is_err(), "{name}");
        server.abort();
    }
}
#[tokio::test]
async fn custom_api_uses_real_endpoint_header_and_request_options() {
    let (url, fixture, server) =
        serve("data: {\"choices\":[{\"delta\":{\"content\":\"compatible\"}}]}\n\ndata: [DONE]\n\n")
            .await;
    let mut config = waseemos_config::WaseemosConfig::default();
    config.providers.insert(
        "private".into(),
        waseemos_config::schema::ProviderConfig {
            api_key: Some("actual-header-value".into()),
            base_url: Some(format!("{url}/v1")),
            api_format: Some(ProviderKind::OpenAiCompatible),
            api_key_header: Some("api-key".into()),
            request_options: std::collections::BTreeMap::from([("temperature".into(), json!(0.2))]),
            ..Default::default()
        },
    );
    let p = create_provider(&config, &ModelId::new("private", "owner/model"))
        .await
        .unwrap();
    assert_eq!(
        collect(p.as_ref()).await.unwrap(),
        ("compatible".into(), true)
    );
    let requests = fixture.requests.lock().await;
    assert_eq!(requests[0].0["api-key"], "actual-header-value");
    assert!(!requests[0].0.contains_key("authorization"));
    assert_eq!(requests[0].1, "/v1/chat/completions");
    assert_eq!(requests[0].2["temperature"], 0.2);
    assert_eq!(requests[0].2["model"], "owner/model");
    server.abort();
}

#[tokio::test]
async fn openai_refusal_is_returned_as_actual_response_text() {
    let (url, _, server) = serve("data: {\"choices\":[{\"delta\":{\"refusal\":\"Cannot comply with this request.\"}}]}\n\ndata: [DONE]\n\n").await;
    let provider =
        waseemos_providers::OpenAiProvider::new("".into(), "model".into()).with_base_url(url);
    assert_eq!(
        collect(&provider).await.unwrap(),
        ("Cannot comply with this request.".into(), true)
    );
    server.abort();
}

#[tokio::test]
async fn local_native_endpoints_honor_disabled_auth_and_custom_identity() {
    for (name, format, wire, header) in [
        ("localclaude", ProviderKind::Anthropic, "event: content_block_delta\ndata: {\"delta\":{\"type\":\"text_delta\",\"text\":\"local text\"}}\n\nevent: message_stop\ndata: {}\n\n", "x-api-key"),
        ("localgemini", ProviderKind::Google, "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"local text\"}]},\"finishReason\":\"STOP\"}]}\n\n", "x-goog-api-key"),
    ] {
        let (url, fixture, task) = serve(wire).await;
        let mut config = waseemos_config::WaseemosConfig::default();
        config.providers.insert(name.into(), waseemos_config::schema::ProviderConfig { api_format: Some(format), base_url: Some(url), auth_required: Some(false), ..Default::default() });
        let provider = create_provider(&config, &ModelId::new(name,"model")).await.unwrap();
        assert_eq!(provider.provider_name(),name);
        assert_eq!(collect(provider.as_ref()).await.unwrap(), ("local text".into(),true));
        assert!(!fixture.requests.lock().await[0].0.contains_key(header));
        task.abort();
    }
}

#[tokio::test]
async fn ollama_generation_limit_is_an_error_even_when_done_is_true() {
    let (url, _, task) = serve("{\"message\":{\"content\":\"truncated answer\"},\"done\":true,\"done_reason\":\"length\"}\n").await;
    let provider = OllamaProvider::new("model".into(), Some(url));
    assert!(collect(&provider).await.is_err());
    task.abort();
}

#[tokio::test]
async fn usage_preserves_reported_cached_input_and_thinking_tokens() {
    let cases = [
        ("anthropic", "event: message_start\ndata: {\"message\":{\"usage\":{\"input_tokens\":2,\"cache_read_input_tokens\":3,\"cache_creation_input_tokens\":4}}}\n\nevent: message_delta\ndata: {\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":5}}\n\nevent: message_stop\ndata: {}\n\n", (9,5)),
        ("gemini", "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"answer\"}]},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":9,\"candidatesTokenCount\":2,\"thoughtsTokenCount\":3}}\n\n", (9,5)),
    ];
    for (name, wire, expected) in cases {
        let (url, _, task) = serve(wire).await;
        let provider: Box<dyn AiProvider> = if name == "anthropic" {
            Box::new(AnthropicProvider::new("".into(), "model".into()).with_base_url(url))
        } else {
            Box::new(GeminiProvider::new("".into(), "model".into()).with_base_url(url))
        };
        let mut stream = provider
            .chat_stream("", &[ChatMessage::user("test")], &[])
            .await
            .unwrap();
        let mut usage = None;
        while let Some(chunk) = stream.next().await {
            if let StreamChunk::Usage {
                input_tokens,
                output_tokens,
            } = chunk.unwrap()
            {
                usage = Some((input_tokens, output_tokens));
            }
        }
        assert_eq!(usage, Some(expected), "{name}");
        task.abort();
    }
}

#[tokio::test]
async fn openrouter_reasoning_deltas_are_surfaced_as_thinking() {
    // OpenRouter streams reasoning models as `delta.reasoning` (not
    // `reasoning_content`) alongside empty `content` chunks.
    let wire = concat!(
        "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":\"\",\"reasoning\":\"\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"\",\"reasoning\":\"Plan: \"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"\",\"reasoning\":\"answer in one line.\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"Blue sky\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    let (url, fixture, server) = serve(wire).await;
    let provider = waseemos_providers::OpenAiProvider::new(
        "openrouter".into(),
        "nvidia/nemotron-3.5-lightning:free".into(),
    )
    .with_base_url(url);
    let mut stream = provider
        .chat_stream("system", &[ChatMessage::user("why is the sky blue?")], &[])
        .await
        .unwrap();
    let (mut thinking, mut text, mut done) = (String::new(), String::new(), false);
    while let Some(chunk) = stream.next().await {
        match chunk.unwrap() {
            StreamChunk::ThinkingDelta(delta) => thinking.push_str(&delta),
            StreamChunk::TextDelta(delta) => text.push_str(&delta),
            StreamChunk::Done => done = true,
            _ => {}
        }
    }
    assert_eq!(thinking, "Plan: answer in one line.");
    assert_eq!(text, "Blue sky");
    assert!(done);
    assert_eq!(
        fixture.requests.lock().await[0].2["model"],
        "nvidia/nemotron-3.5-lightning:free"
    );
    server.abort();
}
