//! Authenticated gateway RPC and streaming agent responses.
//!
//! Uses a per-connection split socket (`W-P1-17`):
//! - One dedicated writer task owns the WebSocket sink and drains a bounded queue.
//! - One dedicated broadcast forwarder runs continuously, including while `agent.send` executes.
//! - Active `agent.send` runs in a tracked task so the read loop stays responsive to
//!   `agent.abort`, `exec.approvals.*`, `health`, `gateway.status`, `gateway.stop`, and `webui.set`.
//! - Repeated failed `connect` frames on a socket are throttled and closed after 10 failures.
use crate::{
    auth::{authorize_gateway_connect, ConnectAuth},
    protocol::{ErrorCode, Method, NotificationMethod, RpcNotification, WsRequest, WsResponse},
    runtime::GatewayState,
};
use axum::{
    extract::{
        ws::{close_code, CloseFrame, Message, WebSocket, WebSocketUpgrade},
        ConnectInfo, State,
    },
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::{
    net::SocketAddr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::sync::mpsc;
use waseemos_agent::AgentEvent;
use waseemos_types::{
    channel::{ChannelKind, OutboundMessage},
    WaseemError,
};

const OUTBOUND_QUEUE_CAPACITY: usize = 256;
const FRAME_WRITE_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_CONNECT_FAILURES: u32 = 10;
const CONNECT_THROTTLE_AFTER: u32 = 3;
/// Maximum control RPCs dispatched concurrently on one connection.
const MAX_CONCURRENT_RPC: usize = 16;

enum OutboundFrame {
    Text(String),
    Pong(Vec<u8>),
    Close(Option<CloseFrame>),
}

async fn enqueue_frame(
    outbound_tx: &mpsc::Sender<OutboundFrame>,
    frame: OutboundFrame,
) -> Result<(), WaseemError> {
    tokio::time::timeout(FRAME_WRITE_TIMEOUT, outbound_tx.send(frame))
        .await
        .map_err(|_| WaseemError::Gateway("Outbound WebSocket queue timed out".into()))?
        .map_err(|_| WaseemError::Gateway("Client disconnected".into()))
}

async fn send<T: serde::Serialize>(
    outbound_tx: &mpsc::Sender<OutboundFrame>,
    frame: T,
) -> Result<(), WaseemError> {
    let text = serde_json::to_string(&frame).map_err(|e| WaseemError::Gateway(e.to_string()))?;
    enqueue_frame(outbound_tx, OutboundFrame::Text(text)).await
}

fn success(id: &Value, result: Value) -> WsResponse {
    WsResponse::success(id.clone(), result)
}
fn error(id: &Value, code: ErrorCode, message: &str) -> WsResponse {
    WsResponse::failure(id.clone(), code, message)
}

pub async fn ws_upgrade_handler(
    ws: WebSocketUpgrade,
    State(state): State<Arc<GatewayState>>,
    ConnectInfo(remote): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    if headers.contains_key("origin") && !state.web_ui_enabled() {
        return StatusCode::FORBIDDEN.into_response();
    }
    if state.is_shutting_down() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    if state.auth.mode == crate::auth::ResolvedGatewayAuthMode::None
        && (!remote.ip().is_loopback() || !crate::auth::local_host_header(&headers))
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    if let Some(origin) = headers.get("origin").and_then(|v| v.to_str().ok()) {
        let authority = origin
            .strip_prefix("http://")
            .or_else(|| origin.strip_prefix("https://"))
            .map(|s| s.trim_end_matches('/'));
        if authority.is_none() || authority != headers.get("host").and_then(|h| h.to_str().ok()) {
            return StatusCode::FORBIDDEN.into_response();
        }
    }
    ws.max_message_size(2 * 1024 * 1024)
        .on_upgrade(move |socket| handle_socket(socket, state, headers))
}

async fn handle_socket(socket: WebSocket, state: Arc<GatewayState>, headers: HeaderMap) {
    let browser = headers.contains_key("origin");
    let bearer = headers
        .get("authorization")
        .and_then(|h| h.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .map(str::to_owned);
    let header_auth = bearer.map(|secret| ConnectAuth {
        token: Some(secret.clone()),
        password: Some(secret),
    });
    let mut authorized = authorize_gateway_connect(&state.auth, header_auth.as_ref()).ok;
    let connection_id = uuid::Uuid::new_v4().to_string();
    let (mut sink, mut stream) = socket.split();
    let (outbound_tx, mut outbound_rx) = mpsc::channel::<OutboundFrame>(OUTBOUND_QUEUE_CAPACITY);
    let writer_handle = tokio::spawn(async move {
        while let Some(frame) = outbound_rx.recv().await {
            let msg = match frame {
                OutboundFrame::Text(text) => Message::Text(text.into()),
                OutboundFrame::Pong(data) => Message::Pong(data.into()),
                OutboundFrame::Close(frame) => {
                    let _ = tokio::time::timeout(
                        Duration::from_secs(1),
                        sink.send(Message::Close(frame)),
                    )
                    .await;
                    break;
                }
            };
            let sent = tokio::time::timeout(FRAME_WRITE_TIMEOUT, sink.send(msg)).await;
            if !matches!(sent, Ok(Ok(()))) {
                break;
            }
        }
    });

    let (broadcast_tx, mut broadcast_rx) = mpsc::channel::<String>(64);
    let forwarder_tx = outbound_tx.clone();
    let forwarder_handle = tokio::spawn(async move {
        while let Some(frame) = broadcast_rx.recv().await {
            if forwarder_tx.try_send(OutboundFrame::Text(frame)).is_err() {
                tracing::debug!("Dropped broadcast frame for slow WebSocket client");
            }
        }
    });

    if authorized {
        register_client(&state, &connection_id, &broadcast_tx).await;
    }

    let agent_active = Arc::new(AtomicBool::new(false));
    let rpc_permits = Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_RPC));
    let mut active_task: Option<tokio::task::JoinHandle<()>> = None;
    let mut connect_failures: u32 = 0;

    loop {
        if active_task.as_ref().is_some_and(|h| h.is_finished()) {
            if let Some(handle) = active_task.take() {
                let _ = handle.await;
            }
        }
        let incoming = tokio::select! {
            biased;
            _ = state.cancelled() => break,
            _ = state.web_ui_disabled(), if browser => break,
            incoming = stream.next() => incoming,
        };
        let Some(Ok(message)) = incoming else {
            break;
        };

        let text = match message {
            Message::Text(text) => text,
            Message::Ping(data) => {
                if enqueue_frame(&outbound_tx, OutboundFrame::Pong(data.to_vec()))
                    .await
                    .is_err()
                {
                    break;
                }
                continue;
            }
            Message::Close(_) => break,
            _ => continue,
        };
        let request = match WsRequest::from_text(&text) {
            Ok(request) => request,
            Err(failure) => {
                if send(&outbound_tx, WsResponse::Failure(failure))
                    .await
                    .is_err()
                {
                    break;
                }
                continue;
            }
        };
        let id = request.id.clone();
        let method = Method::parse(&request.method);
        if method == Some(Method::Connect) {
            let auth = serde_json::from_value::<ConnectAuth>(request.params.clone()).ok();
            let result = authorize_gateway_connect(&state.auth, auth.as_ref());
            authorized = result.ok;
            if authorized {
                connect_failures = 0;
                register_client(&state, &connection_id, &broadcast_tx).await;
            } else {
                connect_failures = connect_failures.saturating_add(1);
                state.broadcast.remove_client(&connection_id).await;
                if connect_failures >= MAX_CONNECT_FAILURES {
                    let _ = send(
                        &outbound_tx,
                        error(
                            &id,
                            ErrorCode::Unauthorized,
                            "Too many authentication failures",
                        ),
                    )
                    .await;
                    let _ = outbound_tx
                        .send(OutboundFrame::Close(Some(CloseFrame {
                            code: close_code::POLICY,
                            reason: "Too many authentication failures".into(),
                        })))
                        .await;
                    break;
                }
                if connect_failures > CONNECT_THROTTLE_AFTER {
                    let exp = (connect_failures - CONNECT_THROTTLE_AFTER).min(4);
                    let delay = Duration::from_millis(100u64 << exp);
                    tokio::time::sleep(delay).await;
                }
            }
            let response = if authorized {
                success(&id, json!({"version":env!("CARGO_PKG_VERSION")}))
            } else {
                error(&id, ErrorCode::Unauthorized, "Invalid gateway credentials")
            };
            if send(&outbound_tx, response).await.is_err() {
                break;
            }
            continue;
        }
        if !authorized {
            if send(
                &outbound_tx,
                error(
                    &id,
                    ErrorCode::Unauthorized,
                    "Authenticate with connect first",
                ),
            )
            .await
            .is_err()
            {
                break;
            }
            continue;
        }

        let is_busy = agent_active.load(Ordering::Acquire);
        if is_busy {
            match method {
                Some(kind) if kind.allowed_while_busy() => {
                    let reply = match dispatch(
                        &state,
                        kind.as_str(),
                        &request.params,
                        &connection_id,
                    )
                    .await
                    {
                        Ok(result) => success(&id, result),
                        Err(failure) => {
                            let code = match &failure {
                                WaseemError::Overloaded(_) => ErrorCode::Busy,
                                _ => ErrorCode::RequestFailed,
                            };
                            error(&id, code, &failure.to_string())
                        }
                    };
                    if send(&outbound_tx, reply).await.is_err() {
                        break;
                    }
                }
                _ => {
                    if send(
                        &outbound_tx,
                        error(&id, ErrorCode::Busy, "Wait for the current agent response"),
                    )
                    .await
                    .is_err()
                    {
                        break;
                    }
                }
            }
            continue;
        }

        if method == Some(Method::AgentSend) {
            agent_active.store(true, Ordering::Release);
            let run_tx = outbound_tx.clone();
            let run_state = state.clone();
            let run_id = id.clone();
            let run_params = request.params.clone();
            let run_active = agent_active.clone();
            active_task = Some(tokio::spawn(async move {
                let _ = run_agent_task(&run_tx, &run_state, &run_id, &run_params).await;
                run_active.store(false, Ordering::Release);
            }));
            continue;
        }

        use tracing::Instrument;
        // Slow discovery calls (`providers.models`, `providers.autoconfigure`,
        // `quota.probe`, `plugins.install_git`) must not block later requests
        // on the same socket: every response carries its own `id`, so control
        // RPCs run concurrently under a per-connection permit bound.
        let Ok(permit) = rpc_permits.clone().acquire_owned().await else {
            break;
        };
        let dispatch_state = state.clone();
        let dispatch_tx = outbound_tx.clone();
        let dispatch_id = id.clone();
        let dispatch_actor = connection_id.clone();
        let dispatch_method = request.method.clone();
        let dispatch_params = request.params.clone();
        let rpc_trace_id = uuid::Uuid::new_v4().to_string();
        let span = tracing::info_span!("rpc_request", %rpc_trace_id);
        tokio::spawn(async move {
            let _permit = permit;
            let started = std::time::Instant::now();
            let response = match dispatch(
                &dispatch_state,
                &dispatch_method,
                &dispatch_params,
                &dispatch_actor,
            )
            .instrument(span.clone())
            .await
            {
                Ok(result) => success(&dispatch_id, result),
                Err(e) => {
                    span.in_scope(|| {
                        tracing::warn!(
                            error_category = e.category(),
                            elapsed_ms = started.elapsed().as_millis() as u64,
                            "RPC request failed"
                        )
                    });
                    let code = match &e {
                        WaseemError::Overloaded(_) => ErrorCode::Busy,
                        _ => ErrorCode::RequestFailed,
                    };
                    error(&dispatch_id, code, &e.to_string())
                }
            };
            let _ = send(&dispatch_tx, response).await;
        });
    }

    state.broadcast.remove_client(&connection_id).await;
    if let Some(handle) = active_task.take() {
        handle.abort();
        let _ = handle.await;
    }
    forwarder_handle.abort();
    let _ = forwarder_handle.await;
    let _ = outbound_tx.try_send(OutboundFrame::Close(None));
    drop(outbound_tx);
    let _ = tokio::time::timeout(Duration::from_secs(2), writer_handle).await;
}

async fn run_agent_task(
    outbound_tx: &mpsc::Sender<OutboundFrame>,
    state: &GatewayState,
    id: &Value,
    params: &Value,
) -> Result<(), WaseemError> {
    let Some(message) = params["message"].as_str() else {
        return send(
            outbound_tx,
            error(id, ErrorCode::InvalidRequest, "message must be a string"),
        )
        .await;
    };
    let session = params["session_id"].as_str().unwrap_or("main");
    let thinking = match params.get("thinking") {
        Some(value) => match serde_json::from_value(value.clone()) {
            Ok(level) => Some(level),
            Err(_) => {
                return send(
                    outbound_tx,
                    error(id, ErrorCode::InvalidRequest, "Invalid thinking level"),
                )
                .await
            }
        },
        None => None,
    };
    let images: Vec<crate::image_input::ImageInput> = match params.get("images") {
        Some(value) => match serde_json::from_value(value.clone()) {
            Ok(images) => images,
            Err(failure) => {
                return send(
                    outbound_tx,
                    error(id, ErrorCode::InvalidRequest, &failure.to_string()),
                )
                .await
            }
        },
        None => Vec::new(),
    };
    let (tx, mut rx) = mpsc::channel(64);
    let run = state.run_message_with_images(
        session,
        message,
        params["model"].as_str(),
        thinking,
        &images,
        tx,
    );
    tokio::pin!(run);
    let mut events_open = true;
    loop {
        tokio::select! {
            result = &mut run => {
                while let Ok(event) = rx.try_recv() {
                    send_event(outbound_tx, id, event).await?;
                }
                return match result {
                    Ok(()) => send(outbound_tx, success(id, json!({"session_id":session}))).await,
                    Err(WaseemError::Overloaded(message)) => send(outbound_tx, error(id, ErrorCode::Busy, &message)).await,
                    Err(e) => send(outbound_tx, error(id, ErrorCode::AgentFailed, &e.to_string())).await,
                };
            },
            event = rx.recv(), if events_open => match event {
                Some(event) => send_event(outbound_tx, id, event).await?,
                None => events_open = false,
            },
        }
    }
}

async fn send_event(
    outbound_tx: &mpsc::Sender<OutboundFrame>,
    id: &Value,
    event: AgentEvent,
) -> Result<(), WaseemError> {
    let (method, params) = match event {
        AgentEvent::TextDelta(delta) => (NotificationMethod::AgentDelta, json!({"delta":delta})),
        AgentEvent::ThinkingDelta(delta) => {
            (NotificationMethod::AgentThinking, json!({"delta":delta}))
        }
        AgentEvent::ContextReport(report) => (NotificationMethod::AgentContext, json!(report)),
        AgentEvent::ToolResult {
            name,
            call_id,
            is_error,
        } => (
            NotificationMethod::AgentTool,
            json!({"name":name,"call_id":call_id,"is_error":is_error}),
        ),
    };
    send(
        outbound_tx,
        RpcNotification::new(id.clone(), method, params),
    )
    .await
}
pub async fn dispatch(
    state: &GatewayState,
    method: &str,
    params: &Value,
    actor: &str,
) -> Result<Value, WaseemError> {
    let Some(method_kind) = Method::parse(method) else {
        return Err(WaseemError::Gateway(format!(
            "Unknown RPC method: {method}"
        )));
    };
    let session = params["session_id"].as_str().unwrap_or("main");
    match method_kind {
        Method::Connect | Method::AgentSend => Err(WaseemError::Gateway(format!(
            "{} is handled by the WebSocket connection loop",
            method_kind.as_str()
        ))),
        Method::FilesList | Method::FilesRead => {
            state.files_rpc(method_kind.as_str(), params).await
        }
        Method::AuthStatus
        | Method::AuthLogin
        | Method::GatewayStatus
        | Method::GatewayStop
        | Method::WebUiSet
        | Method::ProvidersList
        | Method::ProvidersConfigure
        | Method::ProvidersModels
        | Method::ProvidersAutoconfigure
        | Method::QuotaList
        | Method::QuotaSet
        | Method::QuotaRemove
        | Method::QuotaProbe
        | Method::PluginsList
        | Method::PluginsCatalog
        | Method::PluginsInstallPack
        | Method::PluginsInstall
        | Method::PluginsInstallGit
        | Method::PluginsUpdateGit
        | Method::PluginsSetEnabled
        | Method::PluginsRemove
        | Method::AgentSettings
        | Method::AgentConfigure => state.control_rpc(method_kind.as_str(), params).await,
        Method::Health => Ok(json!({"status":"ok","version":env!("CARGO_PKG_VERSION")})),
        Method::AgentAbort => {
            let aborted = state.abort_session(session).await;
            Ok(json!({"aborted":aborted,"session_id":session}))
        }
        Method::SessionsList => Ok(json!(state.sessions.list().await)),
        Method::SessionsHistory => {
            let entry = state.sessions.get(session).await;
            let session = entry.lock().await;
            Ok(json!(session.messages))
        }
        Method::SessionsReset => {
            if state.is_running(session).await {
                return Err(WaseemError::SessionWriteConflict(session.into()));
            }
            let entry = state.sessions.get(session).await;
            let owner = {
                let mut data = entry.lock().await;
                let owner = data.key.canonical();
                data.reset();
                state.sessions.save(session, &data).await?;
                owner
            };
            state.tools().close_session_resources(&owner).await;
            Ok(json!({"reset":true}))
        }
        Method::SessionsDelete => {
            if state.is_running(session).await {
                return Err(WaseemError::SessionWriteConflict(session.into()));
            }
            let owner = state.sessions.delete(session).await?;
            if let Some(owner) = owner.as_deref() {
                state.tools().close_session_resources(owner).await;
            }
            Ok(json!({"deleted": owner.is_some()}))
        }
        Method::SessionsPatch => {
            if state.is_running(session).await {
                return Err(WaseemError::SessionWriteConflict(session.into()));
            }
            let entry = state.sessions.get(session).await;
            let mut data = entry.lock().await;
            let mut updated = data.clone();
            if let Some(model) = params.get("model") {
                let model = model
                    .as_str()
                    .filter(|name| {
                        waseemos_types::model::ModelId::parse(
                            state
                                .config
                                .agents
                                .model_aliases
                                .get(*name)
                                .map(String::as_str)
                                .unwrap_or(name),
                        )
                        .is_some()
                    })
                    .ok_or_else(|| {
                        WaseemError::Config(
                            "model must use provider/model syntax or a configured alias".into(),
                        )
                    })?;
                updated.model = Some(model.into());
            }
            if let Some(thinking) = params.get("thinking") {
                updated.thinking_level = serde_json::from_value(thinking.clone())?;
            }
            state.sessions.save(session, &updated).await?;
            *data = updated;
            Ok(json!({"updated":true}))
        }
        Method::PairingList => Ok(json!(state.pairing.list().await)),
        Method::PairingApprove => {
            let channel: ChannelKind = serde_json::from_value(params["channel"].clone())?;
            if !channel.has_network_adapter() {
                return Err(WaseemError::Config(format!(
                    "Channel '{}' has no network adapter in this build",
                    channel
                )));
            }
            let code = params["code"]
                .as_str()
                .ok_or_else(|| WaseemError::Config("code is required".into()))?;
            let peer = state.pairing.approve(channel, code).await?;
            Ok(json!({"approved":true,"channel":channel,"peer":peer}))
        }
        Method::ChannelsLogin => {
            let mut result = Vec::new();
            for channel in state.channels.list_channels().await {
                let connected = state.channels.is_connected(channel).await;
                let qr = state.channel_qr.lock().await.get(&channel).cloned();
                if channel == waseemos_types::channel::ChannelKind::Signal && !connected {
                    let account = state
                        .config
                        .channels
                        .signal
                        .account
                        .as_deref()
                        .filter(|value| !value.trim().is_empty())
                        .unwrap_or("<+E164number>");
                    let guidance = signal_login_guidance(Some(account));
                    result.push(json!({"channel":channel,"connected":connected,"qr":qr,"guidance":guidance}));
                } else {
                    result.push(json!({"channel":channel,"connected":connected,"qr":qr}));
                }
            }
            Ok(json!(result))
        }
        Method::ExecApprovalsList => Ok(json!(state.approvals.list().await)),
        Method::ExecApprovalsRequest => {
            let command = params["command"]
                .as_str()
                .ok_or_else(|| WaseemError::Config("command is required".into()))?;
            let ttl = params["ttl_secs"]
                .as_u64()
                .unwrap_or(waseemos_infra::exec_approvals::DEFAULT_APPROVAL_TTL_SECS as u64);
            Ok(json!(
                state
                    .approvals
                    .request_in_directory_by(
                        command.into(),
                        state
                            .execution_directory(params)
                            .await?
                            .to_string_lossy()
                            .into_owned(),
                        u32::try_from(ttl)
                            .map_err(|_| WaseemError::Config("TTL too large".into()))?,
                        format!("operator:{actor}"),
                    )
                    .await?
            ))
        }
        Method::ExecApprovalsResolve => {
            let id = params["approval_id"]
                .as_str()
                .ok_or_else(|| WaseemError::Config("approval_id is required".into()))?;
            let allow = params["allow"]
                .as_bool()
                .ok_or_else(|| WaseemError::Config("allow must be boolean".into()))?;
            // The resolving identity is derived from the server-side socket
            // context; a `resolved_by` value in client JSON is ignored.
            let resolved_by = format!("operator:{actor}");
            let reason = params["reason"].as_str().map(str::to_owned);
            Ok(json!(
                state
                    .approvals
                    .resolve_with_actor(id, allow, &resolved_by, reason)
                    .await?
            ))
        }
        Method::ChannelsStart => {
            let channel: ChannelKind = serde_json::from_value(params["channel"].clone())?;
            state.start_channel(channel).await
        }
        Method::ChannelsStop => {
            let channel: ChannelKind = serde_json::from_value(params["channel"].clone())?;
            state.stop_channel(channel).await
        }
        Method::ChannelsLogout => {
            let channel: ChannelKind = serde_json::from_value(params["channel"].clone())?;
            state.logout_channel(channel).await
        }
        Method::ChannelsStatus => {
            let mut rows = Vec::new();
            for (kind, connected, diagnostics) in state.channels.status_rows().await {
                let mut row = json!({"channel":kind,"connected":connected});
                if let Some(diagnostics) = diagnostics {
                    row["diagnostics"] = diagnostics;
                }
                rows.push(row);
            }
            Ok(json!(rows))
        }
        Method::AdaptersSlotsList => {
            let config = state.settings.snapshot().await;
            let channel_rows = state.channels.status_rows().await;
            let mut tools = state.tools().clone();
            tools.configure(&config.agent, config.browser.enabled);
            crate::adapter_slots::list(params, &config, &channel_rows, &tools)
        }
        Method::AdaptersPackagesRun => {
            let object = params.as_object().ok_or_else(|| {
                WaseemError::Config("adapter run params must be an object".into())
            })?;
            for field in object.keys() {
                if !matches!(
                    field.as_str(),
                    "adapter_id" | "version" | "permission" | "input"
                ) {
                    return Err(WaseemError::Config(format!(
                        "unknown adapter run parameter: {field}"
                    )));
                }
            }
            let required = |field: &str| {
                params[field]
                    .as_str()
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| {
                        WaseemError::Config(format!("{field} is required and must be a string"))
                    })
            };
            let adapter_id = required("adapter_id")?;
            let version = required("version")?;
            let permission = required("permission")?;
            let input = params
                .get("input")
                .ok_or_else(|| WaseemError::Config("input is required".into()))?;
            state
                .run_wasm_adapter(adapter_id, version, permission, input)
                .await
        }
        Method::GatewaySend => {
            let kind: ChannelKind = serde_json::from_value(params["channel"].clone())?;
            if !kind.has_network_adapter() {
                return Err(WaseemError::Config(format!(
                    "Channel '{}' has no network adapter in this build",
                    kind
                )));
            }
            let to = params["to"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| WaseemError::Gateway("to is required".into()))?;
            let message: OutboundMessage = if let Some(message) = params.get("outbound") {
                serde_json::from_value(message.clone())?
            } else {
                OutboundMessage::text(
                    params["message"]
                        .as_str()
                        .ok_or_else(|| WaseemError::Gateway("message is required".into()))?,
                )
            };
            state.channels.send_message(kind, to, &message).await?;
            Ok(json!({"accepted":true}))
        }
        Method::CronList => Ok(json!(state.cron.list_jobs(true).await)),
        Method::CronCreate => {
            let input: crate::cron_scheduler::CreateJobInput =
                serde_json::from_value(params.clone())?;
            validate_cron_channel(state, input.channel.as_deref()).await?;
            validate_cron_model(state, input.model.as_deref()).await?;
            Ok(json!(state.cron.add_job(input).await?))
        }
        Method::CronUpdate => {
            let id = params["job_id"]
                .as_str()
                .ok_or_else(|| WaseemError::Config("job_id is required".into()))?;
            let input: crate::cron_scheduler::UpdateJobInput =
                serde_json::from_value(params.clone())?;
            if let Some(Some(channel)) = &input.channel {
                validate_cron_channel(state, Some(channel)).await?;
            }
            if let Some(Some(model)) = &input.model {
                validate_cron_model(state, Some(model)).await?;
            }
            Ok(json!(state.cron.update_job(id, input).await?))
        }
        Method::CronDelete => {
            let id = params["job_id"]
                .as_str()
                .ok_or_else(|| WaseemError::Config("job_id is required".into()))?;
            let deleted = state.cron.remove_job(id).await?;
            Ok(json!({"deleted": deleted}))
        }
        Method::CronRun => {
            let id = params["job_id"]
                .as_str()
                .ok_or_else(|| WaseemError::Config("job_id is required".into()))?;
            let run_id = state.cron.run_job_now(id).await?;
            Ok(json!({"queued":true,"job_id":id,"run_id":run_id}))
        }
        Method::CronRuns => {
            let id = params["job_id"]
                .as_str()
                .ok_or_else(|| WaseemError::Config("job_id is required".into()))?;
            let limit = match params.get("limit") {
                None | Some(Value::Null) => None,
                Some(value) => {
                    Some(value.as_u64().filter(|limit| *limit >= 1).ok_or_else(|| {
                        WaseemError::Config("limit must be a positive integer".into())
                    })? as usize)
                }
            };
            let runs = state.cron.runs(id, limit).await?;
            Ok(json!({"job_id": id, "runs": runs}))
        }
        Method::WebhooksRegister => {
            let endpoint: crate::webhook::WebhookEndpoint = serde_json::from_value(params.clone())?;
            if endpoint.id.is_empty()
                || endpoint.id.len() > 128
                || !endpoint
                    .id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                || endpoint.secret.as_deref().is_none_or(str::is_empty)
            {
                return Err(WaseemError::Config(
                    "Webhook requires a safe id (1-128 chars: ASCII letters, digits, '-' or '_') and non-empty signing secret".into(),
                ));
            }
            if endpoint.signature_header.is_empty()
                || axum::http::header::HeaderName::from_bytes(endpoint.signature_header.as_bytes())
                    .is_err()
            {
                return Err(WaseemError::Config(
                    "Webhook signature_header must be a valid HTTP header name".into(),
                ));
            }
            if endpoint
                .target_session
                .as_deref()
                .is_some_and(|s| s.trim().is_empty() || s.len() > 512)
            {
                return Err(WaseemError::Config(
                    "Webhook target_session must be 1-512 non-whitespace characters".into(),
                ));
            }
            if let Some(template) = &endpoint.transform_template {
                if template.len() > 64 * 1024 {
                    return Err(WaseemError::Config(
                        "Webhook transform_template exceeds the 64 KiB limit".into(),
                    ));
                }
                serde_json::from_str::<Value>(template).map_err(|e| {
                    WaseemError::Config(format!(
                        "Webhook transform_template must be valid JSON: {e}"
                    ))
                })?;
            }
            let id = endpoint.id.clone();
            state.webhooks.register_endpoint(endpoint).await?;
            Ok(json!({"registered":id}))
        }
        Method::WebhooksList => {
            let mut value = json!(state.webhooks.list_endpoints().await);
            waseemos_utils::secrets::redact_secret_fields(&mut value);
            Ok(value)
        }
        Method::WebhooksDelete => {
            let id = params["id"]
                .as_str()
                .ok_or_else(|| WaseemError::Config("id is required".into()))?;
            Ok(json!({"deleted":state.webhooks.unregister_endpoint(id).await?}))
        }
        Method::ConfigGet => {
            let mut value = serde_json::to_value(state.settings.snapshot().await)?;
            waseemos_utils::secrets::redact_secret_fields(&mut value);
            Ok(value)
        }
    }
}
/// Cron channel targets must be syntactically valid, backed by a real network
/// adapter and registered in this gateway before the job is persisted.
async fn validate_cron_channel(
    state: &GatewayState,
    channel: Option<&str>,
) -> Result<(), WaseemError> {
    let Some((kind, _target)) = crate::cron_scheduler::validate_channel_syntax(channel)? else {
        return Ok(());
    };
    if !kind.has_network_adapter() {
        return Err(WaseemError::Config(format!(
            "Channel '{kind}' has no network adapter in this build"
        )));
    }
    if !state.channels.list_channels().await.contains(&kind) {
        return Err(WaseemError::Config(format!(
            "Channel '{kind}' is not registered in this gateway; enable and configure it before scheduling deliveries"
        )));
    }
    Ok(())
}

/// Cron model overrides must be `provider/model` or a configured alias.
async fn validate_cron_model(state: &GatewayState, model: Option<&str>) -> Result<(), WaseemError> {
    let Some(model) = model else {
        return Ok(());
    };
    let config = state.settings.snapshot().await;
    if waseemos_types::model::ModelId::parse(model).is_some()
        || config.agents.model_aliases.contains_key(model)
    {
        return Ok(());
    }
    Err(WaseemError::Config(
        "Cron model must be provider/model or a configured model alias".into(),
    ))
}

fn signal_login_guidance(account: Option<&str>) -> String {
    let account = account
        .filter(|value| !value.trim().is_empty())
        .unwrap_or("<+E164number>");
    format!(
        "Signal account/device is not registered in this signal-cli data dir. Link a device first with the official CLI: `signal-cli -a {account} link -n WaseemOS` (interactive device link, confirm on phone) or register/verify with signal-cli, then enable channels.signal and restart the gateway."
    )
}

async fn register_client(state: &GatewayState, id: &str, tx: &mpsc::Sender<String>) {
    state
        .broadcast
        .add_client(crate::broadcast::GatewayWsClient {
            conn_id: id.into(),
            tx: tx.clone(),
            role: "operator".into(),
        })
        .await;
}

#[cfg(test)]
mod signal_login_tests {
    #[test]
    fn signal_login_guidance_includes_configured_account_or_placeholder() {
        let g = super::signal_login_guidance(Some("+15551234567"));
        assert!(
            g.contains("signal-cli -a +15551234567 link -n WaseemOS"),
            "{g}"
        );
        let fallback = super::signal_login_guidance(None);
        assert!(
            fallback.contains("signal-cli -a <+E164number> link -n WaseemOS"),
            "{fallback}"
        );
    }
}
