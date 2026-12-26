//! W-P0-10 integration proofs over the real `/ws` gateway: pending approvals
//! are broadcast, resolvable on the same paused socket, single-use, bound to
//! the exact command + working directory, cancelled when the run is
//! interrupted, and expired without executing. The provider is a local SSE
//! fixture; the gateway, agent loop, real `exec` tool, approval store,
//! broadcast manager and JSONL audit log are all real implementations.
use axum::{
    body::Body, extract::State, http::header, response::Response, routing::post, Json, Router,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    convert::Infallible,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::{oneshot, Mutex},
};
use tokio_tungstenite::{connect_async, tungstenite::Message, MaybeTlsStream, WebSocketStream};
use waseemos_config::{schema::ProviderConfig, WaseemosConfig};
use waseemos_gateway::{runtime::GatewayState, GatewayServer};

const TOKEN: &str = "approval-regression-secret";

#[derive(Clone)]
enum Step {
    Tool {
        id: String,
        name: String,
        args: Value,
    },
    Text {
        text: String,
    },
}

impl Step {
    fn tool(id: &str, name: &str, args: Value) -> Self {
        Self::Tool {
            id: id.into(),
            name: name.into(),
            args,
        }
    }
    fn text(text: &str) -> Self {
        Self::Text { text: text.into() }
    }
}

struct Fixture {
    steps: Mutex<VecDeque<Step>>,
    requests: Mutex<Vec<Value>>,
}

async fn completion(State(fixture): State<Arc<Fixture>>, Json(request): Json<Value>) -> Response {
    fixture.requests.lock().await.push(request);
    let step = fixture.steps.lock().await.pop_front();
    let chunks: Vec<String> = match step {
        Some(Step::Tool { id, name, args }) => vec![
            format!(
                "data: {}\r\n\r\n",
                json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":id,"function":{"name":name,"arguments":args.to_string()}}]},"finish_reason":"tool_calls"}]})
            ),
            "data: [DONE]\r\n\r\n".into(),
        ],
        Some(Step::Text { text }) => vec![
            format!(
                "data: {}\r\n\r\n",
                json!({"choices":[{"delta":{"content": text}}]})
            ),
            format!(
                "data: {}\r\n\r\n",
                json!({"choices":[{"delta":{},"finish_reason":"stop"}]})
            ),
            "data: [DONE]\r\n\r\n".into(),
        ],
        None => vec![
            "data: {\"choices\":[{\"delta\":{\"content\":\"done\"}}]}\r\n\r\n".into(),
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\r\n\r\n".into(),
            "data: [DONE]\r\n\r\n".into(),
        ],
    };
    let stream = futures_util::stream::unfold(chunks.into_iter(), |mut chunks| async move {
        let item = chunks.next()?;
        Some((Ok::<_, Infallible>(item.into_bytes()), chunks))
    });
    Response::builder()
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(Body::from_stream(stream))
        .unwrap()
}

struct Gateway {
    url: String,
    state: Arc<GatewayState>,
    data_dir: PathBuf,
    workspace: PathBuf,
    fixture: Arc<Fixture>,
    stop: Option<oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<()>,
    provider: tokio::task::JoinHandle<()>,
}

async fn start_gateway(dir: &Path, steps: Vec<Step>) -> Gateway {
    let fixture = Arc::new(Fixture {
        steps: Mutex::new(steps.into()),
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
    config.gateway.auth.token = Some(TOKEN.into());
    config.agent.model = "openai/approval-fixture".into();
    config.agent.exec_approval_required = true;
    config.agents.defaults.workspace = dir.join("workspace").to_string_lossy().into();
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
    let data_dir = dir.join("data");
    let state = GatewayState::new(config, data_dir.clone()).await.unwrap();
    let workspace = dir.join("workspace").canonicalize().unwrap();
    let (stop, stopped) = oneshot::channel();
    let server_state = state.clone();
    let task = tokio::spawn(async move {
        GatewayServer::serve(listener, server_state, async {
            let _ = stopped.await;
        })
        .await
        .unwrap();
    });
    Gateway {
        url: format!("ws://{address}/ws"),
        state,
        data_dir,
        workspace,
        fixture,
        stop: Some(stop),
        task,
        provider,
    }
}

impl Gateway {
    async fn push_step(&self, step: Step) {
        self.fixture.steps.lock().await.push_back(step);
    }
    async fn shutdown(mut self) {
        let _ = self.stop.take().unwrap().send(());
        tokio::time::timeout(Duration::from_secs(10), self.task)
            .await
            .unwrap()
            .unwrap();
        self.provider.abort();
        let _ = self.provider.await;
    }
}

struct Client {
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    events: Vec<Value>,
}

type Socket = Client;

async fn connect(url: &str) -> Socket {
    let (ws, _) = connect_async(url).await.unwrap();
    let mut socket = Client {
        ws,
        events: Vec::new(),
    };
    send_raw(
        &mut socket,
        json!({"id":"connect-1","method":"connect","params":{"token":TOKEN}}),
    )
    .await;
    let reply = wait_reply(&mut socket, "connect-1").await;
    assert_eq!(reply["ok"], true, "connect failed: {reply}");
    socket
}

async fn send_raw(socket: &mut Socket, value: Value) {
    socket
        .ws
        .send(Message::Text(value.to_string().into()))
        .await
        .unwrap();
}

async fn next_json(socket: &mut Socket) -> Value {
    loop {
        let frame = tokio::time::timeout(Duration::from_secs(20), socket.ws.next())
            .await
            .expect("timed out waiting for gateway frame")
            .expect("socket closed")
            .expect("socket error");
        if let Message::Text(text) = frame {
            return serde_json::from_str(&text).unwrap();
        }
    }
}

async fn wait_reply(socket: &mut Socket, id: &str) -> Value {
    loop {
        let frame = next_json(socket).await;
        if frame.get("id").and_then(Value::as_str) == Some(id) && frame.get("ok").is_some() {
            return frame;
        }
        // Buffer broadcast frames that arrive concurrently with RPC responses
        // now that the server runs a live broadcast forwarder (`W-P1-17`).
        if frame["type"] == "event" {
            socket.events.push(frame);
        }
    }
}

async fn rpc(socket: &mut Socket, id: &str, method: &str, params: Value) -> Value {
    send_raw(
        socket,
        json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}),
    )
    .await;
    wait_reply(socket, id).await
}

async fn wait_event(socket: &mut Socket, event: &str, predicate: impl Fn(&Value) -> bool) -> Value {
    if let Some(pos) = socket
        .events
        .iter()
        .position(|frame| frame["event"] == event && predicate(&frame["payload"]))
    {
        return socket.events.remove(pos)["payload"].clone();
    }
    loop {
        let frame = next_json(socket).await;
        if frame["type"] == "event" && frame["event"] == event && predicate(&frame["payload"]) {
            return frame["payload"].clone();
        }
        if frame["type"] == "event" {
            socket.events.push(frame);
        }
    }
}

fn hash_command(command: &str) -> String {
    format!("{:x}", Sha256::digest(command.as_bytes()))
}

fn marker_command(path: &Path, content: &str) -> String {
    let path = path.to_string_lossy();
    #[cfg(windows)]
    {
        format!("Set-Content -NoNewline -Path '{path}' -Value '{content}'")
    }
    #[cfg(not(windows))]
    {
        format!("printf '%s' '{content}' > '{path}'")
    }
}

fn audit_lines(data_dir: &Path) -> Vec<Value> {
    let path = data_dir.join("approvals-audit.jsonl");
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    text.lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn find_tool_result<'a>(messages: &'a [Value], id: &str) -> Option<&'a Value> {
    messages.iter().find_map(|message| {
        message["content"].as_array().and_then(|blocks| {
            blocks
                .iter()
                .find(|block| block["type"] == "tool_result" && block["tool_use_id"] == id)
        })
    })
}

async fn send_agent(socket: &mut Socket, id: &str, session: &str, message: &str) {
    send_raw(
        socket,
        json!({"jsonrpc":"2.0","id":id,"method":"agent.send","params":{"session_id":session,"message":message}}),
    )
    .await;
}

async fn wait_finalized(
    state: &GatewayState,
    session: &str,
) -> waseemos_types::session::SessionState {
    for _ in 0..200 {
        let entry = state.sessions.get(session).await;
        let current = entry.lock().await.clone();
        if !current.is_processing && current.interrupted {
            return current;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("session {session} was not finalized after interruption");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn approval_is_broadcast_resolvable_on_paused_socket_and_audited() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("approved.txt");
    let command = marker_command(&marker, "approved-side-effect");
    let expected_hash = hash_command(&command);
    let gateway = start_gateway(
        dir.path(),
        vec![
            Step::tool("exec_1", "exec", json!({"command": command})),
            Step::text("finished"),
        ],
    )
    .await;
    let mut a = connect(&gateway.url).await;
    let mut b = connect(&gateway.url).await;
    send_agent(
        &mut a,
        "send-1",
        "approval-approve",
        "Run the command that needs approval",
    )
    .await;

    // A second authenticated operator socket receives the live broadcast.
    let requested = wait_event(&mut b, "exec.approval.requested", |payload| {
        payload["session_id"] == "webchat:gateway:approval-approve"
    })
    .await;
    let approval_id = requested["approval_id"].as_str().unwrap().to_owned();
    assert_eq!(requested["command"].as_str(), Some(command.as_str()));
    assert_eq!(
        requested["command_hash"].as_str(),
        Some(expected_hash.as_str())
    );
    assert_eq!(
        requested["cwd"].as_str(),
        Some(gateway.workspace.to_string_lossy().as_ref())
    );
    assert_eq!(
        requested["requested_by"],
        "agent:webchat:gateway:approval-approve"
    );

    let list = rpc(&mut b, "list-1", "exec.approvals.list", json!({})).await;
    assert_eq!(list["ok"], true, "list failed: {list}");
    let pending = list["result"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == approval_id.as_str())
        .expect("pending approval listed")
        .clone();
    assert_eq!(pending["status"], "pending");
    assert_eq!(pending["session_id"], "webchat:gateway:approval-approve");
    assert_eq!(
        pending["requested_by"],
        "agent:webchat:gateway:approval-approve"
    );

    // The socket paused on `agent.send` still answers the approval whitelist
    // and rejects unrelated mutations while the run is active.
    let busy = rpc(
        &mut a,
        "busy-1",
        "sessions.delete",
        json!({"session_id":"approval-approve"}),
    )
    .await;
    assert_eq!(busy["ok"], false);
    assert_eq!(busy["error"]["code"], "BUSY");

    let resolve = rpc(
        &mut a,
        "resolve-1",
        "exec.approvals.resolve",
        json!({
            "approval_id": approval_id,
            "allow": true,
            "reason": "operator approved",
            "resolved_by": "spoofed-client-identity"
        }),
    )
    .await;
    assert_eq!(resolve["ok"], true, "resolve failed: {resolve}");
    assert_eq!(resolve["result"]["status"], "approved");
    let resolved_by = resolve["result"]["resolved_by"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        resolved_by.starts_with("operator:"),
        "resolved_by must be server-derived: {resolved_by}"
    );
    assert!(!resolved_by.contains("spoofed"));
    assert_eq!(resolve["result"]["reason"], "operator approved");

    let resolved = wait_event(&mut b, "exec.approval.resolved", |payload| {
        payload["approval_id"] == approval_id.as_str()
    })
    .await;
    assert_eq!(resolved["status"], "approved");
    assert_eq!(resolved["resolved_by"].as_str(), Some(resolved_by.as_str()));
    assert_eq!(resolved["allow"], true);

    let send = wait_reply(&mut a, "send-1").await;
    assert_eq!(send["ok"], true, "agent.send failed: {send}");
    assert_eq!(
        tokio::fs::read_to_string(&marker).await.unwrap(),
        "approved-side-effect"
    );

    let history = rpc(
        &mut a,
        "history-1",
        "sessions.history",
        json!({"session_id":"approval-approve"}),
    )
    .await;
    let messages = history["result"].as_array().unwrap();
    let result = find_tool_result(messages, "exec_1").expect("exec tool result missing");
    assert_eq!(result["is_error"], false, "tool result: {result}");
    assert!(result["content"].as_str().unwrap().contains("exit_code: 0"));
    {
        let requests = gateway.fixture.requests.lock().await;
        let last = requests.last().expect("provider request missing");
        assert!(
            last["messages"].as_array().unwrap().iter().any(|message| {
                message["role"] == "tool"
                    && message["tool_call_id"] == "exec_1"
                    && message["content"]
                        .as_str()
                        .is_some_and(|content| content.contains("exit_code: 0"))
            }),
            "second provider turn must carry the real tool result"
        );
    }

    let list = rpc(&mut a, "list-2", "exec.approvals.list", json!({})).await;
    let consumed = list["result"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == approval_id.as_str())
        .expect("consumed approval listed")
        .clone();
    assert_eq!(consumed["status"], "consumed");
    assert_eq!(consumed["resolved_by"].as_str(), Some(resolved_by.as_str()));

    let audit = audit_lines(&gateway.data_dir);
    let lifecycle: Vec<&str> = audit
        .iter()
        .filter(|line| line["approval_id"] == approval_id.as_str())
        .map(|line| line["event"].as_str().unwrap())
        .collect();
    assert_eq!(lifecycle, vec!["requested", "resolved", "consumed"]);
    for line in &audit {
        assert_eq!(line["command_hash"].as_str(), Some(expected_hash.as_str()));
    }
    assert_eq!(
        audit[0]["requested_by"],
        "agent:webchat:gateway:approval-approve"
    );
    assert_eq!(audit[1]["resolved_by"].as_str(), Some(resolved_by.as_str()));
    assert_eq!(audit[1]["allow"], true);
    assert_eq!(audit[2]["status"], "consumed");
    gateway.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn denied_approval_returns_error_result_without_executing() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("denied.txt");
    let command = marker_command(&marker, "must-not-run");
    let expected_hash = hash_command(&command);
    let gateway = start_gateway(
        dir.path(),
        vec![
            Step::tool("exec_1", "exec", json!({"command": command})),
            Step::text("denied handled"),
        ],
    )
    .await;
    let mut a = connect(&gateway.url).await;
    let mut b = connect(&gateway.url).await;
    send_agent(
        &mut a,
        "send-1",
        "approval-deny",
        "Run the command that will be denied",
    )
    .await;

    let requested = wait_event(&mut b, "exec.approval.requested", |payload| {
        payload["session_id"] == "webchat:gateway:approval-deny"
    })
    .await;
    let approval_id = requested["approval_id"].as_str().unwrap().to_owned();

    let resolve = rpc(
        &mut b,
        "resolve-1",
        "exec.approvals.resolve",
        json!({
            "approval_id": approval_id,
            "allow": false,
            "reason": "blocked by policy test",
            "resolved_by": "spoofed-client-identity"
        }),
    )
    .await;
    assert_eq!(resolve["ok"], true, "resolve failed: {resolve}");
    assert_eq!(resolve["result"]["status"], "denied");
    let resolved_by = resolve["result"]["resolved_by"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        resolved_by.starts_with("operator:"),
        "resolved_by must be server-derived: {resolved_by}"
    );
    assert!(!resolved_by.contains("spoofed"));

    let resolved = wait_event(&mut b, "exec.approval.resolved", |payload| {
        payload["approval_id"] == approval_id.as_str()
    })
    .await;
    assert_eq!(resolved["status"], "denied");
    assert_eq!(resolved["allow"], false);
    assert_eq!(resolved["resolved_by"].as_str(), Some(resolved_by.as_str()));

    let send = wait_reply(&mut a, "send-1").await;
    assert_eq!(send["ok"], true, "agent.send failed: {send}");
    assert!(
        !marker.exists(),
        "denied command must never execute: {}",
        marker.display()
    );
    let history = rpc(
        &mut a,
        "history-1",
        "sessions.history",
        json!({"session_id":"approval-deny"}),
    )
    .await;
    let messages = history["result"].as_array().unwrap();
    let result = find_tool_result(messages, "exec_1").expect("exec tool result missing");
    assert_eq!(result["is_error"], true);
    assert!(result["content"]
        .as_str()
        .unwrap()
        .contains("Execution denied by operator: blocked by policy test"));

    let list = rpc(&mut a, "list-1", "exec.approvals.list", json!({})).await;
    let entry = list["result"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == approval_id.as_str())
        .expect("denied approval listed")
        .clone();
    assert_eq!(entry["status"], "denied");
    assert_eq!(entry["reason"], "blocked by policy test");

    let audit = audit_lines(&gateway.data_dir);
    let lifecycle: Vec<&str> = audit
        .iter()
        .filter(|line| line["approval_id"] == approval_id.as_str())
        .map(|line| line["event"].as_str().unwrap())
        .collect();
    assert_eq!(lifecycle, vec!["requested", "resolved"]);
    for line in &audit {
        assert_eq!(line["command_hash"].as_str(), Some(expected_hash.as_str()));
    }
    assert_eq!(audit[1]["allow"], false);
    assert_eq!(audit[1]["reason"], "blocked by policy test");
    gateway.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn preapproved_rpc_approval_is_single_use_and_bound_to_command_and_directory() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("preapproved.txt");
    let command = marker_command(&marker, "approved-once");
    let gateway = start_gateway(dir.path(), vec![]).await;
    let mut a = connect(&gateway.url).await;

    let request = rpc(
        &mut a,
        "req-1",
        "exec.approvals.request",
        json!({"command": command, "ttl_secs": 60}),
    )
    .await;
    assert_eq!(request["ok"], true, "request failed: {request}");
    let id = request["result"]["id"].as_str().unwrap().to_owned();
    assert_eq!(request["result"]["status"], "pending");
    assert!(request["result"]["requested_by"]
        .as_str()
        .unwrap()
        .starts_with("operator:"));
    let resolve = rpc(
        &mut a,
        "resolve-1",
        "exec.approvals.resolve",
        json!({"approval_id": id, "allow": true}),
    )
    .await;
    assert_eq!(resolve["ok"], true, "resolve failed: {resolve}");
    assert_eq!(resolve["result"]["status"], "approved");

    gateway
        .push_step(Step::tool(
            "exec_1",
            "exec",
            json!({"command": command, "approval_id": id}),
        ))
        .await;
    gateway.push_step(Step::text("ran")).await;
    send_agent(
        &mut a,
        "send-1",
        "preapproved",
        "Use the pre-approved command",
    )
    .await;
    let send = wait_reply(&mut a, "send-1").await;
    assert_eq!(send["ok"], true, "agent.send failed: {send}");
    assert_eq!(
        tokio::fs::read_to_string(&marker).await.unwrap(),
        "approved-once"
    );
    let history = rpc(
        &mut a,
        "history-1",
        "sessions.history",
        json!({"session_id":"preapproved"}),
    )
    .await;
    let result = find_tool_result(history["result"].as_array().unwrap(), "exec_1")
        .expect("exec tool result missing");
    assert_eq!(result["is_error"], false, "tool result: {result}");

    // Replay of the consumed approval must not execute again.
    gateway
        .push_step(Step::tool(
            "exec_2",
            "exec",
            json!({"command": marker_command(&marker, "replayed"), "approval_id": id}),
        ))
        .await;
    gateway.push_step(Step::text("replay rejected")).await;
    send_agent(&mut a, "send-2", "replay", "Replay the consumed approval").await;
    let send = wait_reply(&mut a, "send-2").await;
    assert_eq!(send["ok"], true, "replay run failed: {send}");
    assert_eq!(
        tokio::fs::read_to_string(&marker).await.unwrap(),
        "approved-once"
    );
    let history = rpc(
        &mut a,
        "history-2",
        "sessions.history",
        json!({"session_id":"replay"}),
    )
    .await;
    let result = find_tool_result(history["result"].as_array().unwrap(), "exec_2")
        .expect("replay tool result missing");
    assert_eq!(result["is_error"], true);
    assert!(result["content"]
        .as_str()
        .unwrap()
        .contains("valid execution approval"));

    // An approval for one command cannot authorize a different command.
    let other = rpc(
        &mut a,
        "req-2",
        "exec.approvals.request",
        json!({"command": "echo unrelated-command", "ttl_secs": 60}),
    )
    .await;
    let other_id = other["result"]["id"].as_str().unwrap().to_owned();
    let resolved = rpc(
        &mut a,
        "resolve-2",
        "exec.approvals.resolve",
        json!({"approval_id": other_id, "allow": true}),
    )
    .await;
    assert_eq!(resolved["result"]["status"], "approved");
    let tampered = dir.path().join("tampered.txt");
    gateway
        .push_step(Step::tool(
            "exec_3",
            "exec",
            json!({"command": marker_command(&tampered, "tampered"), "approval_id": other_id}),
        ))
        .await;
    gateway.push_step(Step::text("tamper rejected")).await;
    send_agent(
        &mut a,
        "send-3",
        "tamper",
        "Try a different command with that approval",
    )
    .await;
    let send = wait_reply(&mut a, "send-3").await;
    assert_eq!(send["ok"], true, "tamper run failed: {send}");
    assert!(!tampered.exists(), "tampered command must never execute");
    let history = rpc(
        &mut a,
        "history-3",
        "sessions.history",
        json!({"session_id":"tamper"}),
    )
    .await;
    let result = find_tool_result(history["result"].as_array().unwrap(), "exec_3")
        .expect("tamper tool result missing");
    assert_eq!(result["is_error"], true);
    assert!(result["content"]
        .as_str()
        .unwrap()
        .contains("valid execution approval"));
    let list = rpc(&mut a, "list-1", "exec.approvals.list", json!({})).await;
    let entry = list["result"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == other_id.as_str())
        .expect("tamper approval listed")
        .clone();
    assert_eq!(entry["status"], "approved");

    let audit = audit_lines(&gateway.data_dir);
    let first: Vec<&str> = audit
        .iter()
        .filter(|line| line["approval_id"] == id.as_str())
        .map(|line| line["event"].as_str().unwrap())
        .collect();
    assert_eq!(first, vec!["requested", "resolved", "consumed"]);
    let second: Vec<&str> = audit
        .iter()
        .filter(|line| line["approval_id"] == other_id.as_str())
        .map(|line| line["event"].as_str().unwrap())
        .collect();
    assert_eq!(second, vec!["requested", "resolved"]);
    gateway.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn abort_while_waiting_cancels_approval_and_rejects_late_resolution() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("cancelled.txt");
    let command = marker_command(&marker, "must-not-run");
    let gateway = start_gateway(
        dir.path(),
        vec![Step::tool("exec_1", "exec", json!({"command": command}))],
    )
    .await;
    let mut a = connect(&gateway.url).await;
    let mut b = connect(&gateway.url).await;
    send_agent(
        &mut a,
        "send-1",
        "approval-abort",
        "Run a command that waits for approval",
    )
    .await;

    let requested = wait_event(&mut b, "exec.approval.requested", |payload| {
        payload["session_id"] == "webchat:gateway:approval-abort"
    })
    .await;
    let approval_id = requested["approval_id"].as_str().unwrap().to_owned();

    let abort = rpc(
        &mut a,
        "abort-1",
        "agent.abort",
        json!({"session_id":"approval-abort"}),
    )
    .await;
    assert_eq!(abort["ok"], true, "abort failed: {abort}");
    assert_eq!(abort["result"]["aborted"], true);
    let send = wait_reply(&mut a, "send-1").await;
    assert_eq!(send["ok"], false);
    assert_eq!(send["error"]["code"], "AGENT_FAILED");
    assert!(send["error"]["message"]
        .as_str()
        .unwrap()
        .contains("Run aborted by operator"));

    let cancelled = wait_event(&mut b, "exec.approval.resolved", |payload| {
        payload["approval_id"] == approval_id.as_str()
    })
    .await;
    assert_eq!(cancelled["status"], "cancelled");
    assert_eq!(cancelled["resolved_by"], "system");
    assert!(cancelled["reason"]
        .as_str()
        .unwrap()
        .contains("interrupted"));

    let late = rpc(
        &mut b,
        "late-1",
        "exec.approvals.resolve",
        json!({"approval_id": approval_id, "allow": true}),
    )
    .await;
    assert_eq!(late["ok"], false);
    assert!(late["error"]["message"]
        .as_str()
        .unwrap()
        .contains("no longer pending"));
    assert!(
        !marker.exists(),
        "cancelled command must never execute: {}",
        marker.display()
    );

    // The detached writer finalizes the dropped turn asynchronously.
    let finalized = wait_finalized(&gateway.state, "approval-abort").await;
    assert!(finalized.interrupted);
    assert!(!finalized.is_processing);

    let history = rpc(
        &mut a,
        "history-1",
        "sessions.history",
        json!({"session_id":"approval-abort"}),
    )
    .await;
    let result = find_tool_result(history["result"].as_array().unwrap(), "exec_1")
        .expect("orphaned tool call must be closed with an explicit result");
    assert_eq!(result["is_error"], true);
    assert!(result["content"].as_str().unwrap().contains("interrupted"));

    let audit = audit_lines(&gateway.data_dir);
    let lifecycle: Vec<&str> = audit
        .iter()
        .filter(|line| line["approval_id"] == approval_id.as_str())
        .map(|line| line["event"].as_str().unwrap())
        .collect();
    assert_eq!(lifecycle, vec!["requested", "cancelled"]);
    gateway.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn expired_approval_never_executes_and_reports_clear_error() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("expired.txt");
    let command = marker_command(&marker, "must-not-run");
    let gateway = start_gateway(
        dir.path(),
        vec![
            Step::tool("exec_1", "exec", json!({"command": command})),
            Step::text("expiry handled"),
        ],
    )
    .await;
    let mut a = connect(&gateway.url).await;
    let mut b = connect(&gateway.url).await;
    send_agent(
        &mut a,
        "send-1",
        "approval-expire",
        "Run a command whose approval will expire",
    )
    .await;

    let requested = wait_event(&mut b, "exec.approval.requested", |payload| {
        payload["session_id"] == "webchat:gateway:approval-expire"
    })
    .await;
    let approval_id = requested["approval_id"].as_str().unwrap().to_owned();

    // Drive the exact method the tool's own TTL deadline invokes; the real
    // one-second TTL wait path is covered by exec_approvals unit tests.
    gateway.state.approvals.expire_pending(&approval_id);

    let send = wait_reply(&mut a, "send-1").await;
    assert_eq!(send["ok"], true, "agent.send failed: {send}");
    assert!(
        !marker.exists(),
        "expired command must never execute: {}",
        marker.display()
    );
    let history = rpc(
        &mut a,
        "history-1",
        "sessions.history",
        json!({"session_id":"approval-expire"}),
    )
    .await;
    let result = find_tool_result(history["result"].as_array().unwrap(), "exec_1")
        .expect("exec tool result missing");
    assert_eq!(result["is_error"], true);
    assert!(result["content"]
        .as_str()
        .unwrap()
        .contains("expired before the operator responded"));

    let expired_event = wait_event(&mut b, "exec.approval.resolved", |payload| {
        payload["approval_id"] == approval_id.as_str()
    })
    .await;
    assert_eq!(expired_event["status"], "expired");
    let late = rpc(
        &mut b,
        "late-1",
        "exec.approvals.resolve",
        json!({"approval_id": approval_id, "allow": true}),
    )
    .await;
    assert_eq!(late["ok"], false);

    let audit = audit_lines(&gateway.data_dir);
    let lifecycle: Vec<&str> = audit
        .iter()
        .filter(|line| line["approval_id"] == approval_id.as_str())
        .map(|line| line["event"].as_str().unwrap())
        .collect();
    assert_eq!(lifecycle, vec!["requested", "expired"]);
    gateway.shutdown().await;
}
