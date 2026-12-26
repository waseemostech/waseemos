//! Local TCP Responses protocol fixtures; these do not claim live hosted-model access.
use axum::{
    body::Body, extract::State, http::HeaderMap, response::Response, routing::post, Json, Router,
};
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::{convert::Infallible, sync::Arc};
use tokio::{net::TcpListener, sync::Mutex};
use waseemos_providers::{AiProvider, ResponsesProvider};
use waseemos_types::{
    message::ChatMessage,
    tool::{StreamChunk, ToolDefinition},
};
struct Fixture {
    wire: String,
    requests: Mutex<Vec<(HeaderMap, Value)>>,
}
async fn endpoint(
    State(state): State<Arc<Fixture>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    state.requests.lock().await.push((headers, body));
    let bytes = state
        .wire
        .clone()
        .into_bytes()
        .into_iter()
        .map(|byte| Ok::<_, Infallible>(vec![byte]));
    Response::builder()
        .header("content-type", "text/event-stream")
        .body(Body::from_stream(futures_util::stream::iter(bytes)))
        .unwrap()
}
async fn serve(
    events: Vec<Value>,
) -> (ResponsesProvider, Arc<Fixture>, tokio::task::JoinHandle<()>) {
    let state = Arc::new(Fixture {
        wire: events
            .into_iter()
            .map(|event| format!("data: {event}\n\n"))
            .collect(),
        requests: Mutex::new(Vec::new()),
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = Router::new()
        .route("/v1/responses", post(endpoint))
        .with_state(state.clone());
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (
        ResponsesProvider::new("actual-fixture-credential".into(), "model".into())
            .with_base_url(format!("http://{address}/v1")),
        state,
        task,
    )
}
#[tokio::test]
async fn fragmented_events_preserve_reasoning_tools_usage_and_auth() {
    let reasoning = json!({"id":"rs_1","type":"reasoning","summary":[{"type":"summary_text","text":"summary"}],"encrypted_content":"complete-ciphertext"});
    let call = json!({"id":"fc_1","type":"function_call","call_id":"call_1","name":"read","arguments":"{\"path\":\"اردو.txt\"}"});
    let (provider,state,task)=serve(vec![
        json!({"type":"response.output_text.delta","item_id":"msg_1","delta":"اردو🦀"}),
        json!({"type":"response.output_item.added","item":{"id":"rs_1","type":"reasoning","encrypted_content":"incomplete-ciphertext"}}),
        json!({"type":"response.output_item.done","item":reasoning}),
        json!({"type":"response.function_call_arguments.delta","item_id":"fc_1","delta":"{\"path\":"}),
        json!({"type":"response.output_item.done","item":call}),
        json!({"type":"response.completed","response":{"status":"completed","output":[reasoning,call],"usage":{"input_tokens":12,"output_tokens":7}}}),
    ]).await;
    let tools = [ToolDefinition {
        name: "read".into(),
        description: "Read a file".into(),
        input_schema: json!({"type":"object","properties":{"path":{"type":"string"}},"required":["path"]}),
    }];
    let chunks = provider
        .chat_stream("system", &[ChatMessage::user("hello")], &tools)
        .await
        .unwrap()
        .collect::<Vec<_>>()
        .await;
    let mut text = String::new();
    let mut calls = 0;
    let mut reasoning_items = 0;
    let mut completed = 0;
    let mut usage = None;
    for chunk in chunks {
        match chunk.unwrap() {
            StreamChunk::TextDelta(delta) => text.push_str(&delta),
            StreamChunk::ToolCall(call) => {
                calls += 1;
                assert_eq!(call.id, "call_1");
                assert_eq!(call.input["path"], "اردو.txt");
            }
            StreamChunk::ReasoningItem(item) => {
                reasoning_items += 1;
                assert_eq!(
                    item.encrypted_content.as_deref(),
                    Some("complete-ciphertext")
                );
            }
            StreamChunk::Usage {
                input_tokens,
                output_tokens,
            } => usage = Some((input_tokens, output_tokens)),
            StreamChunk::Done => completed += 1,
            _ => {}
        }
    }
    assert_eq!(text, "اردو🦀");
    assert_eq!(calls, 1);
    assert_eq!(reasoning_items, 1);
    assert_eq!(completed, 1);
    assert_eq!(usage, Some((12, 7)));
    let requests = state.requests.lock().await;
    let (headers, body) = &requests[0];
    assert_eq!(headers["authorization"], "Bearer actual-fixture-credential");
    assert_eq!(body["store"], false);
    assert_eq!(body["instructions"], "system");
    assert_eq!(body["tools"][0]["type"], "function");
    assert_eq!(body["tools"][0]["strict"], false);
    assert_eq!(body["include"][0], "reasoning.encrypted_content");
    task.abort();
}
#[tokio::test]
async fn incomplete_failed_and_unterminated_streams_are_errors() {
    for events in [
        vec![
            json!({"type":"response.incomplete","response":{"status":"incomplete","incomplete_details":{"reason":"max_output_tokens"}}}),
        ],
        vec![json!({"type":"response.failed","response":{"error":{"message":"denied"}}})],
        vec![json!({"type":"response.created"})],
    ] {
        let (provider, _, task) = serve(events).await;
        let chunks = provider
            .chat_stream("", &[ChatMessage::user("test")], &[])
            .await
            .unwrap()
            .collect::<Vec<_>>()
            .await;
        assert!(chunks.iter().any(Result::is_err));
        assert!(!chunks
            .iter()
            .any(|chunk| matches!(chunk, Ok(StreamChunk::Done))));
        task.abort();
    }
}
#[tokio::test]
async fn final_output_fallback_returns_text_without_fabricating_deltas() {
    let (provider,_,task)=serve(vec![json!({"type":"response.completed","response":{"status":"completed","output":[{"id":"msg_1","type":"message","content":[{"type":"refusal","refusal":"actual refusal"}]}]}})]).await;
    let chunks = provider
        .chat_stream("", &[ChatMessage::user("test")], &[])
        .await
        .unwrap()
        .collect::<Vec<_>>()
        .await;
    assert!(matches!(&chunks[0],Ok(StreamChunk::TextDelta(text)) if text == "actual refusal"));
    assert!(matches!(&chunks[1], Ok(StreamChunk::Done)));
    task.abort();
}
