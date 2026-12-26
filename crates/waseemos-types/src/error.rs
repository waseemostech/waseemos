//! Unified error types for WaseemOS.

use thiserror::Error;

/// Top-level error type used throughout the WaseemOS system.
#[derive(Error, Debug)]
pub enum WaseemError {
    // ── Config ──────────────────────────────────────────────
    #[error("config error: {0}")]
    Config(String),

    #[error("config validation: {field}: {message}")]
    ConfigValidation { field: String, message: String },

    #[error("config file not found: {0}")]
    ConfigNotFound(String),

    // ── Gateway ─────────────────────────────────────────────
    #[error("gateway error: {0}")]
    Gateway(String),

    #[error("gateway already running (lock held)")]
    GatewayLocked,

    #[error("unauthorized: {0}")]
    Unauthorized(String),

    /// A global capacity limit (for example the concurrent agent-run cap) is saturated.
    #[error("{0}")]
    Overloaded(String),

    // ── Agent ───────────────────────────────────────────────
    #[error("agent error: {0}")]
    Agent(String),

    #[error("agent timeout after {0}s")]
    AgentTimeout(u64),

    #[error("context window exceeded: {used} / {limit} tokens")]
    ContextOverflow { used: u64, limit: u64 },

    #[error("compaction failed: {0}")]
    CompactionFailed(String),

    // ── Provider ────────────────────────────────────────────
    #[error("provider error: {provider}: {message}")]
    Provider { provider: String, message: String },

    #[error("auth error: {provider}: {message}")]
    AuthError { provider: String, message: String },

    #[error("rate limited by {provider}, retry after {retry_after_secs}s")]
    RateLimited {
        provider: String,
        retry_after_secs: u64,
    },

    #[error("model not found: {0}")]
    ModelNotFound(String),

    #[error("all auth profiles exhausted for {0}")]
    AllProfilesExhausted(String),

    // ── Channel ─────────────────────────────────────────────
    #[error("channel error: {channel}: {message}")]
    Channel { channel: String, message: String },

    #[error("channel not connected: {0}")]
    ChannelNotConnected(String),

    #[error("message too long for {channel}: {length} chars (max {max})")]
    MessageTooLong {
        channel: String,
        length: usize,
        max: usize,
    },

    // ── Tool ────────────────────────────────────────────────
    #[error("tool error: {tool}: {message}")]
    Tool { tool: String, message: String },

    #[error("tool not allowed: {0}")]
    ToolNotAllowed(String),

    #[error("tool timeout: {tool} after {timeout_secs}s")]
    ToolTimeout { tool: String, timeout_secs: u64 },

    // ── Session ─────────────────────────────────────────────
    #[error("session not found: {0}")]
    SessionNotFound(String),

    #[error("session write conflict: {0}")]
    SessionWriteConflict(String),

    // ── Infrastructure ──────────────────────────────────────
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("http error: {0}")]
    Http(String),

    #[error("websocket error: {0}")]
    WebSocket(String),

    #[error("database error: {0}")]
    Database(String),

    #[error("not supported on this platform: {0}")]
    PlatformNotSupported(String),

    #[error("{0}")]
    Other(String),
}

/// Convenience type alias for Results throughout WaseemOS.
pub type WaseemResult<T> = Result<T, WaseemError>;

impl WaseemError {
    /// Stable operational category without embedding potentially private details.
    pub fn category(&self) -> &'static str {
        match self {
            Self::Config(_) | Self::ConfigValidation { .. } | Self::ConfigNotFound(_) => "config",
            Self::Gateway(_) | Self::GatewayLocked => "gateway",
            Self::Overloaded(_) => "overload",
            Self::Unauthorized(_) | Self::AuthError { .. } | Self::AllProfilesExhausted(_) => {
                "auth"
            }
            Self::Agent(_) | Self::CompactionFailed(_) => "agent",
            Self::AgentTimeout(_) | Self::ToolTimeout { .. } => "timeout",
            Self::ContextOverflow { .. } => "context",
            Self::Provider { .. } | Self::ModelNotFound(_) => "provider",
            Self::RateLimited { .. } => "rate_limit",
            Self::Channel { .. } | Self::ChannelNotConnected(_) | Self::MessageTooLong { .. } => {
                "channel"
            }
            Self::Tool { .. } | Self::ToolNotAllowed(_) => "tool",
            Self::SessionNotFound(_) | Self::SessionWriteConflict(_) => "session",
            Self::Io(_) => "io",
            Self::Json(_) => "json",
            Self::Http(_) | Self::WebSocket(_) => "network",
            Self::Database(_) => "database",
            Self::PlatformNotSupported(_) => "platform",
            Self::Other(_) => "other",
        }
    }

    /// Construct a channel error with its source adapter.
    pub fn channel(channel: impl Into<String>, message: String) -> Self {
        Self::Channel {
            channel: channel.into(),
            message,
        }
    }
}
