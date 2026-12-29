//! Wire-protocol conformance: the shared `waseemos_gateway::protocol` types must
//! round-trip the frames a real `/ws` socket emits, and the live method set
//! must stay identical to the README table and the set accepted on a socket.
use axum::{
    body::Body, extract::State, http::header, response::Response, routing::post, Json, Router,
};
use futures_util::{SinkExt, StreamExt};
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::Sha256;
use std::{
    convert::Infallible,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{
    net::TcpListener,
    sync::{oneshot, Mutex},
};
use tokio_tungstenite::{connect_async, tungstenite::Message};
use waseemos_config::{schema::ProviderConfig, WaseemosConfig};
use waseemos_gateway::{
    protocol::{
        BroadcastFrame, ErrorCode, Method, NotificationMethod, RpcFailure, RpcNotification,
        RpcSuccess, WsRequest, WsResponse, LIVE_METHODS,
    },
    runtime::GatewayState,
    GatewayServer,
};

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn send_raw(socket: &mut Socket, frame: Value) {
    socket
        .send(Message::Text(frame.to_string().into()))
        .await
        .unwrap();
}

async fn next_frame(socket: &mut Socket) -> Value {
    loop {
        let frame = tokio::time::timeout(Duration::from_secs(10), socket.next())
            .await
            .expect("timed out waiting for websocket frame")
            .expect("websocket closed unexpectedly")
            .expect("websocket frame error");
        if let Message::Text(text) = frame {
            return serde_json::from_str(&text).unwrap();
        }
    }
}

fn round_trip_response(raw: &Value) {
    let response: WsResponse = serde_json::from_value(raw.clone()).unwrap();
    assert_eq!(serde_json::to_value(&response).unwrap(), *raw);
    assert_eq!(response.id(), &raw["id"]);
    match &response {
        WsResponse::Success(success) => {
            assert_eq!(raw["ok"], true);
            let typed: RpcSuccess = serde_json::from_value(raw.clone()).unwrap();
            assert_eq!(typed.id(), success.id());
            assert_eq!(typed.result(), success.result());
        }
        WsResponse::Failure(failure) => {
            assert_eq!(raw["ok"], false);
            let typed: RpcFailure = serde_json::from_value(raw.clone()).unwrap();
            assert_eq!(typed.id(), failure.id());
            assert_eq!(typed.code(), failure.code());
            assert_eq!(typed.message(), failure.message());
            assert!(ErrorCode::ALL.contains(&typed.code()));
        }
    }
}

struct Fixture {
    calls: AtomicUsize,
    path: String,
    requests: Mutex<Vec<Value>>,
}

async fn completion(State(fixture): State<Arc<Fixture>>, Json(request): Json<Value>) -> Response {
    fixture.requests.lock().await.push(request.clone());
    let turn = fixture.calls.fetch_add(1, Ordering::SeqCst);
    let events = if turn == 0 {
        let input = json!({"path": fixture.path}).to_string();
        let split = input
            .char_indices()
            .map(|(index, _)| index)
            .find(|&index| index >= input.len() / 2)
            .unwrap_or(input.len());
        vec![
            json!({"choices":[{"delta":{"reasoning_content":"plan "}}]}),
            json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"read_1","function":{"name":"read","arguments":&input[..split]}}]}}]}),
            json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":&input[split..]}}]},"finish_reason":"tool_calls"}]}),
        ]
    } else {
        // Real window for the test to probe the paused socket while the run is active.
        tokio::time::sleep(Duration::from_millis(250)).await;
        vec![
            json!({"choices":[{"delta":{"content":"read verified"}}]}),
            json!({"choices":[{"delta":{"content":" done"},"finish_reason":"stop"}]}),
        ]
    };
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
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(Body::from_stream(futures_util::stream::iter(chunks)))
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_ws_frames_round_trip_through_protocol_types() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = dir.path().join("workspace");
    tokio::fs::create_dir_all(&workspace).await.unwrap();
    let file = workspace.join("input.txt");
    tokio::fs::write(&file, "protocol-payload").await.unwrap();
    let fixture = Arc::new(Fixture {
        calls: AtomicUsize::new(0),
        path: file.to_string_lossy().into(),
        requests: Mutex::new(Vec::new()),
    });
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_address = upstream.local_addr().unwrap();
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
    config.gateway.auth.token = Some("protocol-sync-secret".into());
    config.agent.model = "openai/protocol-fixture".into();
    config.agents.defaults.workspace = workspace.to_string_lossy().into();
    config.providers.insert(
        "openai".into(),
        ProviderConfig {
            api_format: Some(waseemos_types::model::ProviderKind::OpenAi),
            api_key: Some("fixture-credential".into()),
            base_url: Some(format!("http://{upstream_address}/v1")),
            region: None,
            ..Default::default()
        },
    );
    let state = GatewayState::new(config, dir.path().join("data"))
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
    let (mut socket, _) = connect_async(&url).await.unwrap();

    // Malformed frame -> INVALID_REQUEST with null id.
    socket
        .send(Message::Text("{not-json".to_string().into()))
        .await
        .unwrap();
    let raw = next_frame(&mut socket).await;
    assert_eq!(
        raw,
        json!({"jsonrpc":"2.0","id":null,"ok":false,"error":{"code":"INVALID_REQUEST","message":"Invalid JSON"}})
    );
    round_trip_response(&raw);
    let parsed: WsResponse = serde_json::from_value(raw).unwrap();
    match parsed {
        WsResponse::Failure(failure) => {
            assert_eq!(failure.code(), ErrorCode::InvalidRequest);
            assert_eq!(failure.message(), "Invalid JSON");
            assert_eq!(failure.id(), &Value::Null);
        }
        WsResponse::Success(_) => panic!("invalid JSON must fail"),
    }

    // Method before connect -> UNAUTHORIZED.
    send_raw(
        &mut socket,
        json!({"id":"pre-auth","method":"sessions.list"}),
    )
    .await;
    let raw = next_frame(&mut socket).await;
    assert_eq!(
        raw,
        json!({"jsonrpc":"2.0","id":"pre-auth","ok":false,"error":{"code":"UNAUTHORIZED","message":"Authenticate with connect first"}})
    );
    round_trip_response(&raw);

    // connect with a string id -> success carrying the version.
    send_raw(
        &mut socket,
        json!({"jsonrpc":"2.0","id":"conn-1","method":"connect","params":{"token":"protocol-sync-secret"}}),
    )
    .await;
    let raw = next_frame(&mut socket).await;
    assert_eq!(
        raw,
        json!({"jsonrpc":"2.0","id":"conn-1","ok":true,"result":{"version":env!("CARGO_PKG_VERSION")}})
    );
    round_trip_response(&raw);
    let request = WsRequest::from_text(
        r#"{"jsonrpc":"2.0","id":"conn-1","method":"connect","params":{"token":"protocol-sync-secret"}}"#,
    )
    .unwrap();
    assert_eq!(request.method, "connect");
    assert_eq!(Method::parse(&request.method), Some(Method::Connect));

    // Removed enum-only method -> honest REQUEST_FAILED.
    send_raw(&mut socket, json!({"id":7,"method":"ping"})).await;
    let raw = next_frame(&mut socket).await;
    assert_eq!(
        raw,
        json!({"jsonrpc":"2.0","id":7,"ok":false,"error":{"code":"REQUEST_FAILED","message":"gateway error: Unknown RPC method: ping"}})
    );
    round_trip_response(&raw);

    // Streamed agent run: notifications + paused-socket BUSY/whitelist + final success.
    send_raw(
        &mut socket,
        json!({"jsonrpc":"2.0","id":"stream-1","method":"agent.send","params":{"session_id":"protocol","message":"Read the file"}}),
    )
    .await;
    send_raw(&mut socket, json!({"id":"busy-1","method":"sessions.list"})).await;
    send_raw(&mut socket, json!({"id":"busy-ok","method":"health"})).await;
    let mut notifications = Vec::new();
    let mut saw_busy = false;
    let mut saw_busy_health = false;
    let mut final_frame = None;
    for _ in 0..64 {
        let frame = next_frame(&mut socket).await;
        if frame.get("method").is_some() {
            let notification: RpcNotification = serde_json::from_value(frame.clone()).unwrap();
            assert_eq!(notification.id(), &json!("stream-1"));
            assert_eq!(serde_json::to_value(&notification).unwrap(), frame);
            notifications.push(notification);
            continue;
        }
        if frame["id"] == "busy-1" {
            assert_eq!(
                frame,
                json!({"jsonrpc":"2.0","id":"busy-1","ok":false,"error":{"code":"BUSY","message":"Wait for the current agent response"}})
            );
            round_trip_response(&frame);
            saw_busy = true;
            continue;
        }
        if frame["id"] == "busy-ok" {
            assert_eq!(
                frame,
                json!({"jsonrpc":"2.0","id":"busy-ok","ok":true,"result":{"status":"ok","version":env!("CARGO_PKG_VERSION")}})
            );
            round_trip_response(&frame);
            saw_busy_health = true;
            continue;
        }
        assert_eq!(frame["id"], "stream-1", "unexpected frame: {frame}");
        final_frame = Some(frame);
        break;
    }
    assert!(
        saw_busy,
        "sessions.list must be BUSY while agent.send is active"
    );
    assert!(
        saw_busy_health,
        "health must stay callable while agent.send is active"
    );
    let final_frame = final_frame.expect("agent.send final response");
    assert_eq!(
        final_frame,
        json!({"jsonrpc":"2.0","id":"stream-1","ok":true,"result":{"session_id":"protocol"}})
    );
    round_trip_response(&final_frame);

    let methods = notifications
        .iter()
        .map(|notification| notification.method())
        .collect::<Vec<_>>();
    assert!(methods.contains(&NotificationMethod::AgentThinking));
    assert!(methods.contains(&NotificationMethod::AgentContext));
    assert!(methods.contains(&NotificationMethod::AgentTool));
    assert!(methods.contains(&NotificationMethod::AgentDelta));
    let thinking = notifications
        .iter()
        .find(|notification| notification.method() == NotificationMethod::AgentThinking)
        .unwrap();
    assert_eq!(thinking.params()["delta"], "plan ");
    let tool = notifications
        .iter()
        .find(|notification| notification.method() == NotificationMethod::AgentTool)
        .unwrap();
    assert_eq!(
        tool.params(),
        &json!({"name":"read","call_id":"read_1","is_error":false})
    );
    let text = notifications
        .iter()
        .filter(|notification| notification.method() == NotificationMethod::AgentDelta)
        .map(|notification| notification.params()["delta"].as_str().unwrap())
        .collect::<String>();
    assert_eq!(text, "read verified done");

    // Invalid agent.send params -> INVALID_REQUEST with the request id.
    send_raw(
        &mut socket,
        json!({"id":"params-1","method":"agent.send","params":{"message":42}}),
    )
    .await;
    let raw = next_frame(&mut socket).await;
    assert_eq!(
        raw,
        json!({"jsonrpc":"2.0","id":"params-1","ok":false,"error":{"code":"INVALID_REQUEST","message":"message must be a string"}})
    );
    round_trip_response(&raw);

    // Runtime-rejected blank message -> AGENT_FAILED.
    send_raw(
        &mut socket,
        json!({"id":"fail-1","method":"agent.send","params":{"session_id":"protocol-fail","message":"   "}}),
    )
    .await;
    let raw = next_frame(&mut socket).await;
    assert_eq!(raw["id"], "fail-1");
    assert_eq!(raw["ok"], false);
    assert_eq!(raw["error"]["code"], "AGENT_FAILED");
    assert!(raw["error"]["message"]
        .as_str()
        .unwrap()
        .contains("non-empty message"));
    round_trip_response(&raw);

    // Register a real webhook endpoint and capture the `webhook.received` broadcast.
    send_raw(
        &mut socket,
        json!({
            "id": "wh-1",
            "method": "webhooks.register",
            "params": {
                "id": "proto-hook",
                "secret": "hook-secret",
                "signature_header": "X-Hub-Signature-256",
                "signature_format": "Hex",
                "transform_template": null,
                "target_session": null,
                "broadcast": true
            }
        }),
    )
    .await;
    let raw = next_frame(&mut socket).await;
    assert_eq!(
        raw,
        json!({"jsonrpc":"2.0","id":"wh-1","ok":true,"result":{"registered":"proto-hook"}})
    );
    round_trip_response(&raw);

    let body = r#"{"event":"build","value":7}"#;
    let mut mac = Hmac::<Sha256>::new_from_slice(b"hook-secret").unwrap();
    mac.update(body.as_bytes());
    let signature = format!("sha256={}", hex::encode(mac.finalize().into_bytes()));
    let response = reqwest::Client::new()
        .post(format!("http://{address}/webhook/proto-hook"))
        .header("X-Hub-Signature-256", signature)
        .header("content-type", "application/json")
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let receipt: Value = response.json().await.unwrap();
    assert_eq!(receipt["success"], true);
    assert_eq!(receipt["delivered_to"], json!([]));
    assert_eq!(receipt["broadcast_clients_enqueued"], 1);

    let raw = next_frame(&mut socket).await;
    assert_eq!(
        raw,
        json!({
            "type": "event",
            "event": "webhook.received",
            "payload": {"id": "proto-hook", "payload": {"event": "build", "value": 7}},
            "seq": 1
        })
    );
    let broadcast: BroadcastFrame = serde_json::from_value(raw.clone()).unwrap();
    assert_eq!(broadcast.event_type, "event");
    assert_eq!(broadcast.event, "webhook.received");
    assert_eq!(broadcast.seq, 1);
    assert_eq!(broadcast.state_version, None);
    assert_eq!(serde_json::to_value(&broadcast).unwrap(), raw);

    let _ = stop.send(());
    tokio::time::timeout(Duration::from_secs(10), gateway)
        .await
        .unwrap()
        .unwrap();
    provider.abort();
    let _ = provider.await;
}

fn readme_method_table() -> (usize, Vec<String>) {
    let readme = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../README.md"))
        .expect("README.md");
    let mut lines = readme.lines();
    let declared = loop {
        let line = lines.next().expect("README live WS method heading");
        if line.starts_with("**Exact ") && line.contains("live WS methods") {
            break line
                .trim_start_matches("**Exact ")
                .split_whitespace()
                .next()
                .unwrap()
                .parse::<usize>()
                .unwrap();
        }
    };
    let mut in_table = false;
    let mut methods = Vec::new();
    for line in lines {
        if line == "<!-- live-ws-methods:start -->" {
            continue;
        }
        if line == "<!-- live-ws-methods:end -->" {
            break;
        }
        if line.starts_with("| Group (count)") {
            in_table = true;
            continue;
        }
        if !in_table {
            continue;
        }
        if !line.starts_with('|') {
            break;
        }
        if line.starts_with("| ---") {
            continue;
        }
        let mut cells = line
            .split('|')
            .map(str::trim)
            .filter(|cell| !cell.is_empty());
        let group = cells.next().expect("group cell");
        let list = cells.next().expect("method list cell");
        let listed = list
            .split('`')
            .skip(1)
            .step_by(2)
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let claimed = group
            .rsplit_once('(')
            .and_then(|(_, rest)| rest.trim_end_matches(')').parse::<usize>().ok())
            .unwrap_or_else(|| panic!("group count missing in {group}"));
        assert_eq!(claimed, listed.len(), "group count mismatch in {group}");
        methods.extend(listed);
    }
    (declared, methods)
}

#[test]
fn method_table_matches_protocol_source_of_truth() {
    let enum_names = Method::ALL
        .iter()
        .map(|method| method.as_str())
        .collect::<Vec<_>>();
    assert_eq!(enum_names, LIVE_METHODS);
    assert_eq!(LIVE_METHODS.len(), 49);
    let (declared, readme) = readme_method_table();
    assert_eq!(declared, LIVE_METHODS.len(), "README heading count");
    assert_eq!(readme, LIVE_METHODS);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_live_method_is_accepted_and_removed_names_are_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = dir.path().join("workspace");
    tokio::fs::create_dir_all(&workspace).await.unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let mut config = WaseemosConfig::default();
    config.gateway.port = address.port();
    config.gateway.auth.mode = Some("token".into());
    config.gateway.auth.token = Some("protocol-probe-secret".into());
    config.agents.defaults.workspace = workspace.to_string_lossy().into();
    let state = GatewayState::new(config, dir.path().join("data"))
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
    let (mut socket, _) = connect_async(&url).await.unwrap();
    send_raw(
        &mut socket,
        json!({"id":"connect","method":"connect","params":{"token":"protocol-probe-secret"}}),
    )
    .await;
    let raw = next_frame(&mut socket).await;
    assert_eq!(raw["ok"], true, "connect failed: {raw}");
    round_trip_response(&raw);

    for method in LIVE_METHODS {
        if matches!(*method, "connect" | "gateway.stop") {
            // `connect` was exercised above; `gateway.stop` is probed last because
            // it gracefully stops the server.
            continue;
        }
        send_raw(
            &mut socket,
            json!({"id": format!("probe:{method}"), "method": method, "params": {}}),
        )
        .await;
        let raw = next_frame(&mut socket).await;
        assert_eq!(raw["id"], format!("probe:{method}"));
        if raw["ok"] == false {
            let message = raw["error"]["message"].as_str().unwrap_or_default();
            assert!(
                !message.contains(&format!("Unknown RPC method: {method}")),
                "{method} is listed live but rejected as unknown: {raw}"
            );
            assert!(
                !message.contains("Unknown control method"),
                "{method} is listed live but fell through control dispatch: {raw}"
            );
        }
        round_trip_response(&raw);
    }

    let removed = [
        "ping",
        "models.list",
        "models.catalog",
        "sessions.get",
        "sessions.send",
        "sessions.compact",
        "sessions.spawn",
        "agent.status",
        "config.set",
        "config.patch",
        "config.reload",
        "node.list",
        "node.describe",
        "node.invoke",
        "hooks.list",
        "hooks.trigger",
        "gateway.restart",
        "gateway.shutdown",
    ];
    for method in removed {
        send_raw(
            &mut socket,
            json!({"id": format!("removed:{method}"), "method": method, "params": {}}),
        )
        .await;
        let raw = next_frame(&mut socket).await;
        assert_eq!(
            raw,
            json!({
                "jsonrpc": "2.0",
                "id": format!("removed:{method}"),
                "ok": false,
                "error": {"code": "REQUEST_FAILED", "message": format!("gateway error: Unknown RPC method: {method}")}
            })
        );
        round_trip_response(&raw);
    }

    send_raw(
        &mut socket,
        json!({"id":"probe:gateway.stop","method":"gateway.stop","params":{}}),
    )
    .await;
    let raw = next_frame(&mut socket).await;
    assert_eq!(
        raw,
        json!({"jsonrpc":"2.0","id":"probe:gateway.stop","ok":true,"result":{"shutdown_requested":true}})
    );
    round_trip_response(&raw);

    let _ = stop.send(());
    tokio::time::timeout(Duration::from_secs(10), gateway)
        .await
        .unwrap()
        .unwrap();
}
