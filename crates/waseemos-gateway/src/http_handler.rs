//! Authenticated HTTP chat using the same agent and durable sessions as WebSocket RPC.
use crate::{
    auth::{authorize_gateway_connect, ConnectAuth, ResolvedGatewayAuthMode},
    runtime::GatewayState,
};
use axum::{
    body::to_bytes,
    extract::{ConnectInfo, FromRequest, FromRequestParts, Request, State},
    http::{HeaderMap, StatusCode},
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Response,
    },
    Json,
};
use serde::Deserialize;
use serde_json::json;
use std::{convert::Infallible, net::SocketAddr, sync::Arc};
use tokio::sync::mpsc;
use waseemos_agent::AgentEvent;
use waseemos_types::session::ThinkingLevel;

pub async fn health_handler() -> impl IntoResponse {
    Json(json!({"status":"ok","version":env!("CARGO_PKG_VERSION")}))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatRequest {
    message: String,
    #[serde(default)]
    images: Vec<crate::image_input::ImageInput>,
    session_id: Option<String>,
    model: Option<String>,
    thinking: Option<ThinkingLevel>,
    #[serde(default)]
    stream: bool,
}
async fn authenticate(state: &GatewayState, headers: &HeaderMap, remote: SocketAddr) -> bool {
    if let Some(origin) = headers.get("origin").and_then(|v| v.to_str().ok()) {
        let authority = origin
            .strip_prefix("http://")
            .or_else(|| origin.strip_prefix("https://"))
            .map(|s| s.trim_end_matches('/'));
        if authority.is_none() || authority != headers.get("host").and_then(|v| v.to_str().ok()) {
            return false;
        }
    }
    if state.auth.mode == ResolvedGatewayAuthMode::None
        && (!remote.ip().is_loopback() || !crate::auth::local_host_header(headers))
    {
        return false;
    }

    let secret = headers
        .get("authorization")
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.strip_prefix("Bearer "));
    let credentials = secret.map(|s| ConnectAuth {
        token: Some(s.into()),
        password: Some(s.into()),
    });
    authorize_gateway_connect(
        &state.auth,
        credentials.as_ref(),
        headers,
        Some(&remote.ip().to_string()),
    )
    .await
    .ok
}
fn event(event: AgentEvent) -> Event {
    let (kind, data) = match event {
        AgentEvent::TextDelta(delta) => ("delta", json!({"delta":delta})),
        AgentEvent::ThinkingDelta(delta) => ("thinking", json!({"delta":delta})),
        AgentEvent::ContextReport(report) => ("context", json!(report)),
        AgentEvent::ToolResult {
            name,
            call_id,
            is_error,
        } => (
            "tool",
            json!({"tool":name,"call_id":call_id,"is_error":is_error}),
        ),
    };
    Event::default().event(kind).data(data.to_string())
}
/// Maximum bytes accepted for `/api/chat` JSON bodies after authentication.
pub const MAX_CHAT_BODY_BYTES: usize = 2 * 1024 * 1024;

fn error_response(status: StatusCode, message: impl Into<String>) -> Response {
    (status, Json(json!({"error": message.into()}))).into_response()
}

/// Authenticate before reading or parsing the request body (`W-P1-18`).
///
/// Axum runs extractors before the handler body. Doing shutdown/auth checks in
/// this extractor guarantees unauthenticated callers get `401 {"error":"Unauthorized"}`
/// even for malformed JSON, unknown fields, or >2 MiB bodies, without spending
/// CPU/IO parsing them. Only after auth succeeds is the body bounded and parsed
/// with uniform JSON error responses (`400` for syntax/schema errors, `413` for
/// oversized bodies).
pub struct AuthedChatRequest(ChatRequest);

impl FromRequest<Arc<GatewayState>> for AuthedChatRequest {
    type Rejection = Response;

    async fn from_request(
        req: Request,
        state: &Arc<GatewayState>,
    ) -> Result<Self, Self::Rejection> {
        let (mut parts, body) = req.into_parts();
        let remote = match ConnectInfo::<SocketAddr>::from_request_parts(&mut parts, state).await {
            Ok(ConnectInfo(addr)) => addr,
            Err(_) => return Err(error_response(StatusCode::UNAUTHORIZED, "Unauthorized")),
        };
        let headers = parts.headers.clone();
        if state.is_shutting_down() {
            return Err(error_response(
                StatusCode::SERVICE_UNAVAILABLE,
                "Gateway is shutting down",
            ));
        }
        if !authenticate(state, &headers, remote).await {
            return Err(error_response(StatusCode::UNAUTHORIZED, "Unauthorized"));
        }
        let bytes = to_bytes(body, MAX_CHAT_BODY_BYTES).await.map_err(|_| {
            error_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Request body exceeds the 2 MiB limit",
            )
        })?;
        let request: ChatRequest = serde_json::from_slice(&bytes).map_err(|error| {
            error_response(
                StatusCode::BAD_REQUEST,
                format!("Invalid JSON body: {error}"),
            )
        })?;
        Ok(Self(request))
    }
}

pub async fn chat_handler(
    State(state): State<Arc<GatewayState>>,
    AuthedChatRequest(request): AuthedChatRequest,
) -> Response {
    let session = request
        .session_id
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    if session.is_empty() || session.len() > 512 || request.message.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error":"Non-empty message and a valid session ID are required"})),
        )
            .into_response();
    }
    if request.stream {
        let stream = async_stream::stream! {
            let (tx,mut rx)=mpsc::channel(64);
            let run=state.run_message_with_images(&session,&request.message,request.model.as_deref(),request.thinking,&request.images,tx);
            tokio::pin!(run);
            let mut open=true;
            loop {
                tokio::select! {
                    result=&mut run=>{
                        while let Ok(delta)=rx.try_recv(){yield Ok::<_,Infallible>(event(delta));}
                        let finish=match result {Ok(())=>Event::default().event("done").data(json!({"session_id":session}).to_string()),Err(error)=>Event::default().event("error").data(json!({"error":error.to_string(),"session_id":session}).to_string())};
                        yield Ok(finish);break;
                    },
                    incoming=rx.recv(),if open=>match incoming {Some(delta)=>yield Ok(event(delta)),None=>open=false},
                }
            }
        };
        return Sse::new(stream)
            .keep_alive(KeepAlive::default())
            .into_response();
    }
    let (tx, mut rx) = mpsc::channel(64);
    let run = state.run_message_with_images(
        &session,
        &request.message,
        request.model.as_deref(),
        request.thinking,
        &request.images,
        tx,
    );
    tokio::pin!(run);
    let mut text = String::new();
    let mut open = true;
    let result = loop {
        tokio::select! {
            result=&mut run=>{while let Ok(event)=rx.try_recv(){if let AgentEvent::TextDelta(delta)=event{text.push_str(&delta);}}break result;},
            incoming=rx.recv(),if open=>match incoming{Some(AgentEvent::TextDelta(delta))=>text.push_str(&delta),None=>open=false,_=>{}},
        }
    };
    match result {
        Ok(()) => Json(json!({"session_id":session,"text":text})).into_response(),
        Err(waseemos_types::WaseemError::Overloaded(message)) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error":message,"session_id":session})),
        )
            .into_response(),
        Err(error) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({"error":error.to_string(),"session_id":session})),
        )
            .into_response(),
    }
}
