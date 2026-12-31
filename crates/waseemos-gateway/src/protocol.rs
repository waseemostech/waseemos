//! Canonical wire protocol for the gateway `/ws` endpoint.
//!
//! This module is the single source of truth for every frame the gateway
//! accepts or emits: requests ([`WsRequest`]), RPC responses ([`RpcSuccess`],
//! [`RpcFailure`]), streamed notifications ([`RpcNotification`]) and broadcast
//! events ([`BroadcastFrame`]). `ws_handler` builds every outbound frame
//! through these types and `broadcast` serializes [`BroadcastFrame`] directly,
//! so the serialized shape cannot drift from what clients and tests observe.
//!
//! The live method set lives in [`Method`] and [`LIVE_METHODS`]. `ws_handler`
//! matches exhaustively on [`Method`], so adding a variant forces a handler
//! decision, and `tests/protocol_sync.rs` keeps the README table in sync.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// JSON-RPC envelope version string used on every response and notification.
pub const JSONRPC_VERSION: &str = "2.0";

fn null_id() -> Value {
    Value::Null
}

fn empty_params() -> Value {
    serde_json::json!({})
}

// ---------------------------------------------------------------------------
// Methods
// ---------------------------------------------------------------------------

/// Every method accepted on `/ws`, exactly once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Method {
    // Connection, health, status, web UI
    #[serde(rename = "connect")]
    Connect,
    #[serde(rename = "health")]
    Health,
    #[serde(rename = "gateway.status")]
    GatewayStatus,
    #[serde(rename = "gateway.stop")]
    GatewayStop,
    #[serde(rename = "webui.set")]
    WebUiSet,
    // Agent and workspace files
    #[serde(rename = "agent.send")]
    AgentSend,
    #[serde(rename = "agent.abort")]
    AgentAbort,
    #[serde(rename = "agent.settings")]
    AgentSettings,
    #[serde(rename = "agent.configure")]
    AgentConfigure,
    #[serde(rename = "files.list")]
    FilesList,
    #[serde(rename = "files.read")]
    FilesRead,
    // Sessions
    #[serde(rename = "sessions.list")]
    SessionsList,
    #[serde(rename = "sessions.history")]
    SessionsHistory,
    #[serde(rename = "sessions.reset")]
    SessionsReset,
    #[serde(rename = "sessions.delete")]
    SessionsDelete,
    #[serde(rename = "sessions.patch")]
    SessionsPatch,
    // Config, providers, auth
    #[serde(rename = "config.get")]
    ConfigGet,
    #[serde(rename = "providers.list")]
    ProvidersList,
    #[serde(rename = "providers.configure")]
    ProvidersConfigure,
    #[serde(rename = "providers.models")]
    ProvidersModels,
    #[serde(rename = "providers.autoconfigure")]
    ProvidersAutoconfigure,
    #[serde(rename = "auth.status")]
    AuthStatus,
    #[serde(rename = "auth.login")]
    AuthLogin,
    #[serde(rename = "quota.list")]
    QuotaList,
    #[serde(rename = "quota.set")]
    QuotaSet,
    #[serde(rename = "quota.remove")]
    QuotaRemove,
    #[serde(rename = "quota.probe")]
    QuotaProbe,
    // Plugin packs (WorkBuddy-style skill bundles)
    #[serde(rename = "plugins.list")]
    PluginsList,
    #[serde(rename = "plugins.catalog")]
    PluginsCatalog,
    #[serde(rename = "plugins.install_pack")]
    PluginsInstallPack,
    #[serde(rename = "plugins.install")]
    PluginsInstall,
    #[serde(rename = "plugins.install_git")]
    PluginsInstallGit,
    #[serde(rename = "plugins.update_git")]
    PluginsUpdateGit,
    #[serde(rename = "plugins.set_enabled")]
    PluginsSetEnabled,
    #[serde(rename = "plugins.remove")]
    PluginsRemove,
    // Channels, pairing, send
    #[serde(rename = "channels.status")]
    ChannelsStatus,
    #[serde(rename = "channels.login")]
    ChannelsLogin,
    #[serde(rename = "channels.start")]
    ChannelsStart,
    #[serde(rename = "channels.stop")]
    ChannelsStop,
    #[serde(rename = "channels.logout")]
    ChannelsLogout,
    #[serde(rename = "adapters.slots.list")]
    AdaptersSlotsList,
    #[serde(rename = "adapters.packages.run")]
    AdaptersPackagesRun,
    #[serde(rename = "pairing.list")]
    PairingList,
    #[serde(rename = "pairing.approve")]
    PairingApprove,
    #[serde(rename = "gateway.send")]
    GatewaySend,
    // Execution approvals
    #[serde(rename = "exec.approvals.list")]
    ExecApprovalsList,
    #[serde(rename = "exec.approvals.request")]
    ExecApprovalsRequest,
    #[serde(rename = "exec.approvals.resolve")]
    ExecApprovalsResolve,
    // Scheduled jobs
    #[serde(rename = "cron.list")]
    CronList,
    #[serde(rename = "cron.create")]
    CronCreate,
    #[serde(rename = "cron.update")]
    CronUpdate,
    #[serde(rename = "cron.delete")]
    CronDelete,
    #[serde(rename = "cron.run")]
    CronRun,
    #[serde(rename = "cron.runs")]
    CronRuns,
    // Webhooks
    #[serde(rename = "webhooks.register")]
    WebhooksRegister,
    #[serde(rename = "webhooks.list")]
    WebhooksList,
    #[serde(rename = "webhooks.delete")]
    WebhooksDelete,
}

impl Method {
    /// All live methods in documentation order (matches the README table).
    pub const ALL: &'static [Method] = &[
        Method::Connect,
        Method::Health,
        Method::GatewayStatus,
        Method::GatewayStop,
        Method::WebUiSet,
        Method::AgentSend,
        Method::AgentAbort,
        Method::AgentSettings,
        Method::AgentConfigure,
        Method::FilesList,
        Method::FilesRead,
        Method::SessionsList,
        Method::SessionsHistory,
        Method::SessionsReset,
        Method::SessionsDelete,
        Method::SessionsPatch,
        Method::ConfigGet,
        Method::ProvidersList,
        Method::ProvidersConfigure,
        Method::ProvidersModels,
        Method::ProvidersAutoconfigure,
        Method::AuthStatus,
        Method::AuthLogin,
        Method::QuotaList,
        Method::QuotaSet,
        Method::QuotaRemove,
        Method::QuotaProbe,
        Method::PluginsList,
        Method::PluginsCatalog,
        Method::PluginsInstallPack,
        Method::PluginsInstall,
        Method::PluginsInstallGit,
        Method::PluginsUpdateGit,
        Method::PluginsSetEnabled,
        Method::PluginsRemove,
        Method::ChannelsStatus,
        Method::ChannelsLogin,
        Method::ChannelsStart,
        Method::ChannelsStop,
        Method::ChannelsLogout,
        Method::AdaptersSlotsList,
        Method::AdaptersPackagesRun,
        Method::PairingList,
        Method::PairingApprove,
        Method::GatewaySend,
        Method::ExecApprovalsList,
        Method::ExecApprovalsRequest,
        Method::ExecApprovalsResolve,
        Method::CronList,
        Method::CronCreate,
        Method::CronUpdate,
        Method::CronDelete,
        Method::CronRun,
        Method::CronRuns,
        Method::WebhooksRegister,
        Method::WebhooksList,
        Method::WebhooksDelete,
    ];

    /// Methods that stay callable on a socket paused inside `agent.send`.
    pub const BUSY_ALLOWED: &'static [Method] = &[
        Method::Health,
        Method::GatewayStatus,
        Method::GatewayStop,
        Method::WebUiSet,
        Method::AgentAbort,
        Method::AdaptersSlotsList,
        Method::ExecApprovalsList,
        Method::ExecApprovalsResolve,
    ];

    /// Exact wire name of the method.
    pub const fn as_str(self) -> &'static str {
        match self {
            Method::Connect => "connect",
            Method::Health => "health",
            Method::GatewayStatus => "gateway.status",
            Method::GatewayStop => "gateway.stop",
            Method::WebUiSet => "webui.set",
            Method::AgentSend => "agent.send",
            Method::AgentAbort => "agent.abort",
            Method::AgentSettings => "agent.settings",
            Method::AgentConfigure => "agent.configure",
            Method::FilesList => "files.list",
            Method::FilesRead => "files.read",
            Method::SessionsList => "sessions.list",
            Method::SessionsHistory => "sessions.history",
            Method::SessionsReset => "sessions.reset",
            Method::SessionsDelete => "sessions.delete",
            Method::SessionsPatch => "sessions.patch",
            Method::ConfigGet => "config.get",
            Method::ProvidersList => "providers.list",
            Method::ProvidersConfigure => "providers.configure",
            Method::ProvidersModels => "providers.models",
            Method::ProvidersAutoconfigure => "providers.autoconfigure",
            Method::AuthStatus => "auth.status",
            Method::AuthLogin => "auth.login",
            Method::QuotaList => "quota.list",
            Method::QuotaSet => "quota.set",
            Method::QuotaRemove => "quota.remove",
            Method::QuotaProbe => "quota.probe",
            Method::PluginsList => "plugins.list",
            Method::PluginsCatalog => "plugins.catalog",
            Method::PluginsInstallPack => "plugins.install_pack",
            Method::PluginsInstall => "plugins.install",
            Method::PluginsInstallGit => "plugins.install_git",
            Method::PluginsUpdateGit => "plugins.update_git",
            Method::PluginsSetEnabled => "plugins.set_enabled",
            Method::PluginsRemove => "plugins.remove",
            Method::ChannelsStatus => "channels.status",
            Method::ChannelsLogin => "channels.login",
            Method::ChannelsStart => "channels.start",
            Method::ChannelsStop => "channels.stop",
            Method::ChannelsLogout => "channels.logout",
            Method::AdaptersSlotsList => "adapters.slots.list",
            Method::AdaptersPackagesRun => "adapters.packages.run",
            Method::PairingList => "pairing.list",
            Method::PairingApprove => "pairing.approve",
            Method::GatewaySend => "gateway.send",
            Method::ExecApprovalsList => "exec.approvals.list",
            Method::ExecApprovalsRequest => "exec.approvals.request",
            Method::ExecApprovalsResolve => "exec.approvals.resolve",
            Method::CronList => "cron.list",
            Method::CronCreate => "cron.create",
            Method::CronUpdate => "cron.update",
            Method::CronDelete => "cron.delete",
            Method::CronRun => "cron.run",
            Method::CronRuns => "cron.runs",
            Method::WebhooksRegister => "webhooks.register",
            Method::WebhooksList => "webhooks.list",
            Method::WebhooksDelete => "webhooks.delete",
        }
    }

    /// Parse a wire method name; `None` means the gateway does not implement it.
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "connect" => Some(Method::Connect),
            "health" => Some(Method::Health),
            "gateway.status" => Some(Method::GatewayStatus),
            "gateway.stop" => Some(Method::GatewayStop),
            "webui.set" => Some(Method::WebUiSet),
            "agent.send" => Some(Method::AgentSend),
            "agent.abort" => Some(Method::AgentAbort),
            "agent.settings" => Some(Method::AgentSettings),
            "agent.configure" => Some(Method::AgentConfigure),
            "files.list" => Some(Method::FilesList),
            "files.read" => Some(Method::FilesRead),
            "sessions.list" => Some(Method::SessionsList),
            "sessions.history" => Some(Method::SessionsHistory),
            "sessions.reset" => Some(Method::SessionsReset),
            "sessions.delete" => Some(Method::SessionsDelete),
            "sessions.patch" => Some(Method::SessionsPatch),
            "config.get" => Some(Method::ConfigGet),
            "providers.list" => Some(Method::ProvidersList),
            "providers.configure" => Some(Method::ProvidersConfigure),
            "providers.models" => Some(Method::ProvidersModels),
            "providers.autoconfigure" => Some(Method::ProvidersAutoconfigure),
            "auth.status" => Some(Method::AuthStatus),
            "auth.login" => Some(Method::AuthLogin),
            "quota.list" => Some(Method::QuotaList),
            "quota.set" => Some(Method::QuotaSet),
            "quota.remove" => Some(Method::QuotaRemove),
            "quota.probe" => Some(Method::QuotaProbe),
            "plugins.list" => Some(Method::PluginsList),
            "plugins.catalog" => Some(Method::PluginsCatalog),
            "plugins.install_pack" => Some(Method::PluginsInstallPack),
            "plugins.install" => Some(Method::PluginsInstall),
            "plugins.install_git" => Some(Method::PluginsInstallGit),
            "plugins.update_git" => Some(Method::PluginsUpdateGit),
            "plugins.set_enabled" => Some(Method::PluginsSetEnabled),
            "plugins.remove" => Some(Method::PluginsRemove),
            "channels.status" => Some(Method::ChannelsStatus),
            "channels.login" => Some(Method::ChannelsLogin),
            "channels.start" => Some(Method::ChannelsStart),
            "channels.stop" => Some(Method::ChannelsStop),
            "channels.logout" => Some(Method::ChannelsLogout),
            "adapters.slots.list" => Some(Method::AdaptersSlotsList),
            "adapters.packages.run" => Some(Method::AdaptersPackagesRun),
            "pairing.list" => Some(Method::PairingList),
            "pairing.approve" => Some(Method::PairingApprove),
            "gateway.send" => Some(Method::GatewaySend),
            "exec.approvals.list" => Some(Method::ExecApprovalsList),
            "exec.approvals.request" => Some(Method::ExecApprovalsRequest),
            "exec.approvals.resolve" => Some(Method::ExecApprovalsResolve),
            "cron.list" => Some(Method::CronList),
            "cron.create" => Some(Method::CronCreate),
            "cron.update" => Some(Method::CronUpdate),
            "cron.delete" => Some(Method::CronDelete),
            "cron.run" => Some(Method::CronRun),
            "cron.runs" => Some(Method::CronRuns),
            "webhooks.register" => Some(Method::WebhooksRegister),
            "webhooks.list" => Some(Method::WebhooksList),
            "webhooks.delete" => Some(Method::WebhooksDelete),
            _ => None,
        }
    }

    /// Whether the method may run while the same socket is inside `agent.send`.
    pub fn allowed_while_busy(self) -> bool {
        Self::BUSY_ALLOWED.contains(&self)
    }
}

impl std::fmt::Display for Method {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl std::str::FromStr for Method {
    type Err = String;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        Self::parse(name).ok_or_else(|| format!("Unknown RPC method: {name}"))
    }
}

/// Exact live method set as strings, in the same order as [`Method::ALL`].
pub const LIVE_METHODS: &[&str] = &[
    "connect",
    "health",
    "gateway.status",
    "gateway.stop",
    "webui.set",
    "agent.send",
    "agent.abort",
    "agent.settings",
    "agent.configure",
    "files.list",
    "files.read",
    "sessions.list",
    "sessions.history",
    "sessions.reset",
    "sessions.delete",
    "sessions.patch",
    "config.get",
    "providers.list",
    "providers.configure",
    "providers.models",
    "providers.autoconfigure",
    "auth.status",
    "auth.login",
    "quota.list",
    "quota.set",
    "quota.remove",
    "quota.probe",
    "plugins.list",
    "plugins.catalog",
    "plugins.install_pack",
    "plugins.install",
    "plugins.install_git",
    "plugins.update_git",
    "plugins.set_enabled",
    "plugins.remove",
    "channels.status",
    "channels.login",
    "channels.start",
    "channels.stop",
    "channels.logout",
    "adapters.slots.list",
    "adapters.packages.run",
    "pairing.list",
    "pairing.approve",
    "gateway.send",
    "exec.approvals.list",
    "exec.approvals.request",
    "exec.approvals.resolve",
    "cron.list",
    "cron.create",
    "cron.update",
    "cron.delete",
    "cron.run",
    "cron.runs",
    "webhooks.register",
    "webhooks.list",
    "webhooks.delete",
];

// ---------------------------------------------------------------------------
// Request / response envelopes
// ---------------------------------------------------------------------------

/// Client request frame accepted on `/ws`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "WsRequestWire")]
pub struct WsRequest {
    /// Correlation ID: JSON string, number or `null` (the default when omitted).
    #[serde(default = "null_id")]
    pub id: Value,
    /// Optional JSON-RPC marker; the server does not require it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jsonrpc: Option<String>,
    /// Method name (see [`Method`]).
    pub method: String,
    /// Method parameters; omitted params default to `{}`.
    #[serde(default = "empty_params")]
    pub params: Value,
}

#[derive(Deserialize)]
struct WsRequestWire {
    #[serde(default = "null_id")]
    id: Value,
    #[serde(default)]
    jsonrpc: Option<String>,
    method: String,
    #[serde(default = "empty_params")]
    params: Value,
}

impl TryFrom<WsRequestWire> for WsRequest {
    type Error = String;

    fn try_from(wire: WsRequestWire) -> Result<Self, Self::Error> {
        if !matches!(wire.id, Value::Null | Value::String(_) | Value::Number(_)) {
            return Err("Invalid request id".into());
        }
        Ok(Self {
            id: wire.id,
            jsonrpc: wire.jsonrpc,
            method: wire.method,
            params: wire.params,
        })
    }
}

impl WsRequest {
    /// Build a well-formed request frame.
    pub fn new(id: impl Into<Value>, method: Method, params: Value) -> Self {
        Self {
            id: id.into(),
            jsonrpc: Some(JSONRPC_VERSION.to_string()),
            method: method.as_str().to_string(),
            params,
        }
    }

    /// Parse a text frame, producing the exact error envelope the socket sends
    /// for malformed JSON, invalid `id` types and missing `method` fields.
    pub fn from_text(text: &str) -> Result<Self, RpcFailure> {
        let value: Value = serde_json::from_str(text)
            .map_err(|_| RpcFailure::invalid_request(Value::Null, "Invalid JSON"))?;
        Self::from_value(value)
    }

    /// Validate an already parsed JSON value with the same rules as [`from_text`](Self::from_text).
    pub fn from_value(value: Value) -> Result<Self, RpcFailure> {
        let Some(object) = value.as_object() else {
            return Err(RpcFailure::invalid_request(
                Value::Null,
                "A method is required",
            ));
        };
        let id = object.get("id").cloned().unwrap_or(Value::Null);
        if !matches!(id, Value::Null | Value::String(_) | Value::Number(_)) {
            return Err(RpcFailure::invalid_request(
                Value::Null,
                "Invalid request id",
            ));
        }
        let Some(method) = object.get("method").and_then(Value::as_str) else {
            return Err(RpcFailure::invalid_request(id, "A method is required"));
        };
        let params = object.get("params").cloned().unwrap_or_else(empty_params);
        let jsonrpc = object
            .get("jsonrpc")
            .and_then(Value::as_str)
            .map(str::to_owned);
        Ok(Self {
            id,
            jsonrpc,
            method: method.to_owned(),
            params,
        })
    }
}

/// String error codes emitted in `error.code`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ErrorCode {
    #[serde(rename = "INVALID_REQUEST")]
    InvalidRequest,
    #[serde(rename = "UNAUTHORIZED")]
    Unauthorized,
    #[serde(rename = "BUSY")]
    Busy,
    #[serde(rename = "REQUEST_FAILED")]
    RequestFailed,
    #[serde(rename = "AGENT_FAILED")]
    AgentFailed,
}

impl ErrorCode {
    /// Every error code the gateway can emit.
    pub const ALL: &'static [ErrorCode] = &[
        ErrorCode::InvalidRequest,
        ErrorCode::Unauthorized,
        ErrorCode::Busy,
        ErrorCode::RequestFailed,
        ErrorCode::AgentFailed,
    ];

    /// Exact wire string of the code.
    pub const fn as_str(self) -> &'static str {
        match self {
            ErrorCode::InvalidRequest => "INVALID_REQUEST",
            ErrorCode::Unauthorized => "UNAUTHORIZED",
            ErrorCode::Busy => "BUSY",
            ErrorCode::RequestFailed => "REQUEST_FAILED",
            ErrorCode::AgentFailed => "AGENT_FAILED",
        }
    }
}

impl std::fmt::Display for ErrorCode {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Error object carried by a failed RPC response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RpcError {
    pub code: ErrorCode,
    pub message: String,
}

/// Successful RPC response: `{"jsonrpc":"2.0","id":...,"ok":true,"result":...}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "RpcSuccessWire")]
pub struct RpcSuccess {
    jsonrpc: String,
    id: Value,
    ok: bool,
    result: Value,
}

#[derive(Deserialize)]
struct RpcSuccessWire {
    jsonrpc: String,
    id: Value,
    ok: bool,
    result: Value,
}

impl TryFrom<RpcSuccessWire> for RpcSuccess {
    type Error = String;

    fn try_from(wire: RpcSuccessWire) -> Result<Self, Self::Error> {
        if wire.jsonrpc != JSONRPC_VERSION {
            return Err(format!("unsupported jsonrpc version: {}", wire.jsonrpc));
        }
        if !wire.ok {
            return Err("RpcSuccess requires ok=true".into());
        }
        Ok(Self {
            jsonrpc: wire.jsonrpc,
            id: wire.id,
            ok: true,
            result: wire.result,
        })
    }
}

impl RpcSuccess {
    pub fn new(id: Value, result: Value) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.to_string(),
            id,
            ok: true,
            result,
        }
    }

    pub fn id(&self) -> &Value {
        &self.id
    }

    pub fn result(&self) -> &Value {
        &self.result
    }
}

/// Failed RPC response: `{"jsonrpc":"2.0","id":...,"ok":false,"error":{"code","message"}}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "RpcFailureWire")]
pub struct RpcFailure {
    jsonrpc: String,
    id: Value,
    ok: bool,
    error: RpcError,
}

#[derive(Deserialize)]
struct RpcFailureWire {
    jsonrpc: String,
    id: Value,
    ok: bool,
    error: RpcError,
}

impl TryFrom<RpcFailureWire> for RpcFailure {
    type Error = String;

    fn try_from(wire: RpcFailureWire) -> Result<Self, Self::Error> {
        if wire.jsonrpc != JSONRPC_VERSION {
            return Err(format!("unsupported jsonrpc version: {}", wire.jsonrpc));
        }
        if wire.ok {
            return Err("RpcFailure requires ok=false".into());
        }
        Ok(Self {
            jsonrpc: wire.jsonrpc,
            id: wire.id,
            ok: false,
            error: wire.error,
        })
    }
}

impl RpcFailure {
    pub fn new(id: Value, code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.to_string(),
            id,
            ok: false,
            error: RpcError {
                code,
                message: message.into(),
            },
        }
    }

    pub fn invalid_request(id: Value, message: impl Into<String>) -> Self {
        Self::new(id, ErrorCode::InvalidRequest, message)
    }

    pub fn unauthorized(id: Value, message: impl Into<String>) -> Self {
        Self::new(id, ErrorCode::Unauthorized, message)
    }

    pub fn busy(id: Value, message: impl Into<String>) -> Self {
        Self::new(id, ErrorCode::Busy, message)
    }

    pub fn id(&self) -> &Value {
        &self.id
    }

    pub fn error(&self) -> &RpcError {
        &self.error
    }

    pub fn code(&self) -> ErrorCode {
        self.error.code
    }

    pub fn message(&self) -> &str {
        &self.error.message
    }
}

/// Any RPC reply frame: exactly one of success or failure.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WsResponse {
    Success(RpcSuccess),
    Failure(RpcFailure),
}

impl WsResponse {
    pub fn success(id: Value, result: Value) -> Self {
        Self::Success(RpcSuccess::new(id, result))
    }

    pub fn failure(id: Value, code: ErrorCode, message: impl Into<String>) -> Self {
        Self::Failure(RpcFailure::new(id, code, message))
    }

    pub fn id(&self) -> &Value {
        match self {
            Self::Success(response) => response.id(),
            Self::Failure(response) => response.id(),
        }
    }

    pub fn is_success(&self) -> bool {
        matches!(self, Self::Success(_))
    }
}

// ---------------------------------------------------------------------------
// Streamed notifications and broadcasts
// ---------------------------------------------------------------------------

/// Server-to-client streaming notification methods emitted during `agent.send`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NotificationMethod {
    #[serde(rename = "agent.delta")]
    AgentDelta,
    #[serde(rename = "agent.thinking")]
    AgentThinking,
    #[serde(rename = "agent.context")]
    AgentContext,
    #[serde(rename = "agent.tool")]
    AgentTool,
}

impl NotificationMethod {
    /// Exact wire string of the notification method.
    pub const fn as_str(self) -> &'static str {
        match self {
            NotificationMethod::AgentDelta => "agent.delta",
            NotificationMethod::AgentThinking => "agent.thinking",
            NotificationMethod::AgentContext => "agent.context",
            NotificationMethod::AgentTool => "agent.tool",
        }
    }
}

/// Notification frame carrying the original request `id`:
/// `{"jsonrpc":"2.0","method":"agent.delta|agent.thinking|agent.tool","params":...,"id":<request id>}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "RpcNotificationWire")]
pub struct RpcNotification {
    jsonrpc: String,
    method: NotificationMethod,
    params: Value,
    id: Value,
}

#[derive(Deserialize)]
struct RpcNotificationWire {
    jsonrpc: String,
    method: NotificationMethod,
    params: Value,
    id: Value,
}

impl TryFrom<RpcNotificationWire> for RpcNotification {
    type Error = String;

    fn try_from(wire: RpcNotificationWire) -> Result<Self, Self::Error> {
        if wire.jsonrpc != JSONRPC_VERSION {
            return Err(format!("unsupported jsonrpc version: {}", wire.jsonrpc));
        }
        Ok(Self {
            jsonrpc: wire.jsonrpc,
            method: wire.method,
            params: wire.params,
            id: wire.id,
        })
    }
}

impl RpcNotification {
    pub fn new(id: Value, method: NotificationMethod, params: Value) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.to_string(),
            method,
            params,
            id,
        }
    }

    pub fn id(&self) -> &Value {
        &self.id
    }

    pub fn method(&self) -> NotificationMethod {
        self.method
    }

    pub fn params(&self) -> &Value {
        &self.params
    }
}

/// Monotonic state counters attached to some broadcast frames.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StateVersion {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub presence: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub health: Option<u64>,
}

/// Broadcast event frame: `{"type":"event","event":...,"payload":...,"seq":N,"stateVersion"?}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BroadcastFrame {
    #[serde(rename = "type")]
    pub event_type: String,
    pub event: String,
    pub payload: Value,
    pub seq: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state_version: Option<StateVersion>,
}

impl BroadcastFrame {
    /// Build an event broadcast frame with the canonical `"type":"event"` marker.
    pub fn event(
        event: impl Into<String>,
        payload: Value,
        seq: u64,
        state_version: Option<StateVersion>,
    ) -> Self {
        Self {
            event_type: "event".to_string(),
            event: event.into(),
            payload,
            seq,
            state_version,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn method_enum_matches_live_methods_constant_and_serde() {
        let names = Method::ALL
            .iter()
            .map(|method| method.as_str())
            .collect::<Vec<_>>();
        assert_eq!(names, LIVE_METHODS);
        let mut unique = names.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), names.len(), "duplicate method names");
        for method in Method::ALL {
            assert_eq!(Method::parse(method.as_str()), Some(*method));
            let encoded = serde_json::to_string(method).unwrap();
            assert_eq!(encoded, format!("\"{}\"", method.as_str()));
            let decoded: Method = serde_json::from_str(&encoded).unwrap();
            assert_eq!(decoded, *method);
            assert_eq!(method.to_string(), method.as_str());
            assert_eq!(method.as_str().parse::<Method>().unwrap(), *method);
        }
        assert_eq!(Method::parse("ping"), None);
        assert_eq!(
            "ping".parse::<Method>().unwrap_err(),
            "Unknown RPC method: ping"
        );
    }

    #[test]
    fn busy_allowed_methods_are_live_and_exact() {
        let allowed = Method::ALL
            .iter()
            .filter(|method| method.allowed_while_busy())
            .map(|method| method.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            allowed,
            vec![
                "health",
                "gateway.status",
                "gateway.stop",
                "webui.set",
                "agent.abort",
                "adapters.slots.list",
                "exec.approvals.list",
                "exec.approvals.resolve",
            ]
        );
    }

    #[test]
    fn request_validation_matches_wire_errors() {
        let failure = WsRequest::from_text("{not-json").unwrap_err();
        assert_eq!(failure.code(), ErrorCode::InvalidRequest);
        assert_eq!(failure.message(), "Invalid JSON");
        assert_eq!(failure.id(), &Value::Null);

        let failure = WsRequest::from_text("[1,2]").unwrap_err();
        assert_eq!(failure.message(), "A method is required");

        let failure = WsRequest::from_text(r#"{"id":[1],"method":"health"}"#).unwrap_err();
        assert_eq!(failure.message(), "Invalid request id");
        assert_eq!(failure.id(), &Value::Null);
        for id in [json!(true), json!({"nested": 1})] {
            let failure = WsRequest::from_value(json!({"id": id, "method": "health"})).unwrap_err();
            assert_eq!(failure.message(), "Invalid request id");
        }

        let failure = WsRequest::from_text(r#"{"id":"m-1"}"#).unwrap_err();
        assert_eq!(failure.message(), "A method is required");
        assert_eq!(failure.id(), &json!("m-1"));

        let request = WsRequest::from_text(r#"{"id":7,"method":"health"}"#).unwrap();
        assert_eq!(request.id, json!(7));
        assert_eq!(request.method, "health");
        assert_eq!(request.params, json!({}));
        assert_eq!(request.jsonrpc, None);

        let request =
            WsRequest::from_text(r#"{"id":"a","jsonrpc":"2.0","method":"health","params":null}"#)
                .unwrap();
        assert_eq!(request.id, json!("a"));
        assert_eq!(request.jsonrpc.as_deref(), Some("2.0"));
        assert_eq!(request.params, Value::Null);

        let request = WsRequest::new("x", Method::SessionsList, json!({}));
        let value = serde_json::to_value(&request).unwrap();
        assert_eq!(
            value,
            json!({"id":"x","jsonrpc":"2.0","method":"sessions.list","params":{}})
        );
        let round_trip: WsRequest = serde_json::from_value(value).unwrap();
        assert_eq!(round_trip, request);
    }

    #[test]
    fn response_and_notification_round_trip() {
        let success = WsResponse::success(json!("id-1"), json!({"ok": true}));
        assert_eq!(
            serde_json::to_value(&success).unwrap(),
            json!({"jsonrpc":"2.0","id":"id-1","ok":true,"result":{"ok":true}})
        );
        let failure = WsResponse::failure(Value::Null, ErrorCode::Busy, "wait");
        assert_eq!(
            serde_json::to_value(&failure).unwrap(),
            json!({"jsonrpc":"2.0","id":null,"ok":false,"error":{"code":"BUSY","message":"wait"}})
        );
        let parsed: WsResponse =
            serde_json::from_value(serde_json::to_value(&failure).unwrap()).unwrap();
        assert_eq!(parsed, failure);

        for code in ErrorCode::ALL {
            let encoded = serde_json::to_value(code).unwrap();
            assert_eq!(encoded, json!(code.as_str()));
            let decoded: ErrorCode = serde_json::from_value(encoded).unwrap();
            assert_eq!(decoded, *code);
        }

        let notification = RpcNotification::new(
            json!("req-9"),
            NotificationMethod::AgentTool,
            json!({"name":"read","call_id":"call_1","is_error":false}),
        );
        assert_eq!(
            serde_json::to_value(&notification).unwrap(),
            json!({"jsonrpc":"2.0","method":"agent.tool","params":{"name":"read","call_id":"call_1","is_error":false},"id":"req-9"})
        );
        let parsed: RpcNotification =
            serde_json::from_value(serde_json::to_value(&notification).unwrap()).unwrap();
        assert_eq!(parsed, notification);

        assert!(serde_json::from_value::<RpcSuccess>(
            json!({"jsonrpc":"2.0","id":1,"ok":false,"result":{}})
        )
        .is_err());
        assert!(serde_json::from_value::<RpcFailure>(
            json!({"jsonrpc":"2.0","id":1,"ok":true,"error":{"code":"BUSY","message":"x"}})
        )
        .is_err());
        assert!(serde_json::from_value::<RpcFailure>(
            json!({"jsonrpc":"2.0","id":1,"ok":false,"error":{"code":"NOT_A_CODE","message":"x"}})
        )
        .is_err());
    }

    #[test]
    fn broadcast_frame_shape() {
        let frame = BroadcastFrame::event("webhook.received", json!({"id":"hook"}), 3, None);
        assert_eq!(
            serde_json::to_value(&frame).unwrap(),
            json!({"type":"event","event":"webhook.received","payload":{"id":"hook"},"seq":3})
        );
        let frame = BroadcastFrame::event(
            "health.changed",
            json!({}),
            4,
            Some(StateVersion {
                presence: Some(2),
                health: Some(9),
            }),
        );
        assert_eq!(
            serde_json::to_value(&frame).unwrap(),
            json!({"type":"event","event":"health.changed","payload":{},"seq":4,"stateVersion":{"presence":2,"health":9}})
        );
    }
}
