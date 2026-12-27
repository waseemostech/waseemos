//! Local protocol regression tests. The HTTP fixture is not a live AI model.
//! These tests execute the actual gateway, provider parser, agent loop, file tool,
//! SQLite scheduler initialization, authentication, and filesystem session storage.
use axum::{
    body::Body, extract::State, http::header, response::Response, routing::post, Json, Router,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::{
    convert::Infallible,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
};
use tokio::{
    net::TcpListener,
    sync::{oneshot, Mutex},
};
use tokio_tungstenite::{connect_async, tungstenite::Message};
use waseemos_config::{schema::ProviderConfig, WaseemosConfig};
use waseemos_gateway::{client::GatewayClient, runtime::GatewayState, GatewayServer};
struct Fixture {
    calls: AtomicUsize,
    path: String,
    requests: Mutex<Vec<Value>>,
}
async fn completion(State(fixture): State<Arc<Fixture>>, Json(request): Json<Value>) -> Response {
    fixture.requests.lock().await.push(request.clone());
    let turn = fixture.calls.fetch_add(1, Ordering::SeqCst);
    let events = if turn == 0 {
        let input = json!({"path":fixture.path}).to_string();
        let split = input
            .char_indices()
            .map(|(index, _)| index)
            .find(|&index| index >= input.len() / 2)
            .unwrap_or(input.len());
        vec![
            json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"read_1","function":{"name":"read","arguments":&input[..split]}}]}}]}),
            json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":&input[split..]}}]},"finish_reason":"tool_calls"}]}),
        ]
    } else {
        let messages = request["messages"].as_array().unwrap();
        assert!(messages.iter().any(|message| message["role"] == "tool"
            && message["tool_call_id"] == "read_1"
            && message["content"] == "regression-payload"));
        vec![
            json!({"choices":[{"delta":{"content":"read verified "}}]}),
            json!({"choices":[{"delta":{"content":"اردو🙂"},"finish_reason":"stop"}]}),
            json!({"choices":[],"usage":{"prompt_tokens":17,"completion_tokens":5}}),
        ]
    };
    let mut s = events
        .into_iter()
        .map(|event| format!("data: {event}\r\n\r\n"))
        .collect::<String>();
    s.push_str("data: [DONE]\r\n\r\n");
    let chunks = s
        .into_bytes()
        .into_iter()
        .map(|byte| Ok::<_, Infallible>(vec![byte]));
    Response::builder()
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(Body::from_stream(futures_util::stream::iter(chunks)))
        .unwrap()
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn authenticated_gateway_runs_real_read_tool_and_persists_history() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("input.txt");
    tokio::fs::write(&file, "regression-payload").await.unwrap();
    let fixture = Arc::new(Fixture {
        calls: AtomicUsize::new(0),
        path: file.to_string_lossy().into(),
        requests: Mutex::new(Vec::new()),
    });
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = upstream.local_addr().unwrap();
    let app = Router::new()
        .route("/v1/chat/completions", post(completion))
        .with_state(fixture.clone());
    let provider = tokio::spawn(async move {
        axum::serve(upstream, app).await.unwrap();
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let mut config = WaseemosConfig::default();
    config.gateway.port = address.port();
    config.gateway.auth.mode = Some("token".into());
    config.gateway.auth.token = Some("local-regression-secret".into());
    config.agent.model = "openai/protocol-fixture".into();
    config.agents.defaults.workspace = dir.path().join("workspace").to_string_lossy().into();
    config.providers.insert(
        "openai".into(),
        ProviderConfig {
            api_format: Some(waseemos_types::model::ProviderKind::OpenAi),
            api_key: Some("fixture-credential".into()),
            base_url: Some(format!("http://{upstream_addr}/v1")),
            region: None,
            ..Default::default()
        },
    );
    let state = GatewayState::new(config.clone(), dir.path().join("data"))
        .await
        .unwrap();
    let (stop, stopped) = oneshot::channel();
    let server_state = state.clone();
    let gateway = tokio::spawn(async move {
        GatewayServer::serve(listener, server_state, async {
            let _ = stopped.await;
        })
        .await
        .unwrap();
    });
    let url = format!("ws://{address}/ws");
    let (mut anonymous, _) = connect_async(&url).await.unwrap();
    anonymous
        .send(Message::Text(
            json!({"id":"unauthorized","method":"sessions.list"})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    let response = anonymous
        .next()
        .await
        .unwrap()
        .unwrap()
        .into_text()
        .unwrap();
    let response: Value = serde_json::from_str(&response).unwrap();
    assert_eq!(response["error"]["code"], "UNAUTHORIZED");
    anonymous.close(None).await.unwrap();
    let bad = GatewayClient::new(&url).with_auth(Some("incorrect".into()), None);
    assert!(bad.request("health", json!({})).await.is_err());
    let client = GatewayClient::new(&url).with_auth(Some("local-regression-secret".into()), None);
    let mut output = String::new();
    client
        .request_with_events(
            "agent.send",
            json!({"session_id":"verified","message":"Read the file"}),
            |event| {
                if event["method"] == "agent.delta" {
                    output.push_str(event["params"]["delta"].as_str().unwrap());
                }
                Ok(())
            },
        )
        .await
        .unwrap();
    assert_eq!(output, "read verified اردو🙂");
    assert_eq!(fixture.calls.load(Ordering::SeqCst), 2);
    let history = client
        .request("sessions.history", json!({"session_id":"verified"}))
        .await
        .unwrap();
    assert_eq!(history.as_array().unwrap().len(), 4);
    assert_eq!(history[2]["role"], "tool");
    assert_eq!(history[2]["content"][0]["content"], "regression-payload");
    let stale_id = "ui-stale-delete-probe";
    let stale_history = client
        .request("sessions.history", json!({"session_id": stale_id}))
        .await
        .unwrap();
    assert_eq!(stale_history, json!([]));
    let stale_delete = client
        .request("sessions.delete", json!({"session_id": stale_id}))
        .await
        .unwrap();
    assert_eq!(stale_delete["deleted"], false);
    let sessions = client.request("sessions.list", json!({})).await.unwrap();
    assert!(!sessions
        .as_array()
        .unwrap()
        .iter()
        .any(|id| id.as_str() == Some(stale_id)));
    let redacted = client.request("config.get", json!({})).await.unwrap();
    assert_eq!(redacted["gateway"]["auth"]["token"], "[redacted]");
    assert_eq!(redacted["providers"]["openai"]["api_key"], "[redacted]");
    assert!(client
        .request(
            "gateway.send",
            json!({"channel":"telegram","to":"1","message":"not delivered"})
        )
        .await
        .is_err());
    assert!(client
        .request(
            "sessions.patch",
            json!({"session_id":"verified","model":"openai/changed","thinking":"invalid-level"})
        )
        .await
        .is_err());
    assert_eq!(
        state
            .sessions
            .get("verified")
            .await
            .lock()
            .await
            .model
            .as_deref(),
        Some("openai/protocol-fixture")
    );
    let _ = stop.send(());
    tokio::time::timeout(std::time::Duration::from_secs(10), gateway)
        .await
        .unwrap()
        .unwrap();
    drop(state);
    let restored = GatewayState::new(config, dir.path().join("data"))
        .await
        .unwrap();
    let saved = restored.sessions.get("verified").await;
    let saved = saved.lock().await;
    assert_eq!(saved.messages.len(), 4);
    assert_eq!(saved.total_tokens, 22);
    assert_eq!(saved.messages[3].text_content(), "read verified اردو🙂");
    provider.abort();
    let _ = provider.await;
}
