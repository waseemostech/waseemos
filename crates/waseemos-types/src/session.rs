//! Session types and session key definitions.

use crate::channel::ChannelKind;
use serde::{Deserialize, Serialize};

/// Uniquely identifies a chat session (channel + peer + optional group).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SessionKey {
    /// The channel this session belongs to.
    pub channel: ChannelKind,
    /// Peer identifier (phone number, user ID, etc.).
    pub peer_id: String,
    /// Session identifier (usually "main" for DMs, group ID for groups).
    pub session_id: String,
    /// Optional agent ID for multi-agent routing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
}

impl SessionKey {
    /// Create a new session key.
    pub fn new(
        channel: ChannelKind,
        peer_id: impl Into<String>,
        session_id: impl Into<String>,
    ) -> Self {
        Self {
            channel,
            peer_id: peer_id.into(),
            session_id: session_id.into(),
            agent_id: None,
        }
    }

    /// Create a "main" session key for a DM.
    pub fn main(channel: ChannelKind, peer_id: impl Into<String>) -> Self {
        Self::new(channel, peer_id, "main")
    }

    /// Create a session key with a specific agent.
    pub fn with_agent(mut self, agent_id: impl Into<String>) -> Self {
        self.agent_id = Some(agent_id.into());
        self
    }

    /// Whether this is the main (DM) session.
    pub fn is_main(&self) -> bool {
        self.session_id == "main"
    }

    /// Canonical string representation for storage keys.
    pub fn canonical(&self) -> String {
        match &self.agent_id {
            Some(agent) => format!(
                "{}:{}:{}:{}",
                self.channel, self.peer_id, self.session_id, agent
            ),
            None => format!("{}:{}:{}", self.channel, self.peer_id, self.session_id),
        }
    }
}

impl std::fmt::Display for SessionKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.canonical())
    }
}

/// Session activation mode (how the bot responds in groups).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ActivationMode {
    /// osresponds to @mentions only (default for groups).
    #[default]
    Mention,
    /// osresponds to every message.
    Always,
}

/// DM pairing policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum DmPolicy {
    /// Require pairing code for unknown senders.
    #[default]
    Pairing,
    /// Allow all DMs (open access).
    Open,
    /// Block all DMs from unknown senders.
    Closed,
}

/// Thinking level for reasoning models.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ThinkingLevel {
    Off,
    Minimal,
    Low,
    #[default]
    Medium,
    High,
    #[serde(rename = "xhigh")]
    ExtraHigh,
}

impl ThinkingLevel {
    /// Budget tokens for thinking at this level.
    pub fn budget_tokens(&self) -> Option<u32> {
        match self {
            Self::Off => None,
            Self::Minimal => Some(1_024),
            Self::Low => Some(4_096),
            Self::Medium => Some(10_000),
            Self::High => Some(25_000),
            Self::ExtraHigh => Some(50_000),
        }
    }
}

/// Runtime session state (mutable, per-session).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_plan: Option<WorkPlan>,
    pub key: SessionKey,
    pub messages: Vec<crate::message::ChatMessage>,
    pub model: Option<String>,
    #[serde(default)]
    pub thinking_level: Option<ThinkingLevel>,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub last_active: chrono::DateTime<chrono::Utc>,
    pub total_tokens: u64,
    /// Unknown unless actual billing information is available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_cost_usd: Option<f64>,
    pub is_processing: bool,
    /// True when the last run was interrupted (aborted, client disconnected, or
    /// the process restarted mid-run) and partial history was finalized with
    /// explicit cancellation tool results.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub interrupted: bool,
}

impl SessionState {
    /// Create a new empty session state.
    pub fn new(key: SessionKey) -> Self {
        let now = chrono::Utc::now();
        Self {
            work_plan: None,
            key,
            messages: Vec::new(),
            model: None,
            thinking_level: None,
            created_at: now,
            last_active: now,
            total_tokens: 0,
            total_cost_usd: None,
            is_processing: false,
            interrupted: false,
        }
    }

    /// Finalize an interrupted run: close orphaned `tool_use` blocks with
    /// explicit cancellation `tool_result`s, clear `is_processing`, and mark the
    /// session as interrupted. Returns the number of synthetic results appended.
    pub fn finalize_interrupted(&mut self, reason: &str) -> usize {
        let appended = crate::message::close_orphaned_tool_calls(&mut self.messages, reason);
        self.is_processing = false;
        self.interrupted = true;
        self.last_active = chrono::Utc::now();
        appended
    }

    /// Reset the session (clear messages, keep settings).
    pub fn reset(&mut self) {
        self.work_plan = None;
        self.messages.clear();
        self.total_tokens = 0;
        self.total_cost_usd = None;
        self.is_processing = false;
        self.interrupted = false;
        self.last_active = chrono::Utc::now();
    }
}

/// Agent-reported progress with references to actual successful tool results.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkPlan {
    pub steps: Vec<PlanStep>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanStep {
    pub description: String,
    pub status: PlanStatus,
    #[serde(default)]
    pub evidence: Vec<String>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanStatus {
    Pending,
    InProgress,
    Complete,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_key_canonical() {
        let key = SessionKey::main(ChannelKind::Whatsapp, "+1234567890");
        assert_eq!(key.canonical(), "whatsapp:+1234567890:main");
        assert!(key.is_main());
    }

    #[test]
    fn session_key_with_agent() {
        let key =
            SessionKey::new(ChannelKind::Telegram, "user123", "group456").with_agent("research");
        assert_eq!(key.canonical(), "telegram:user123:group456:research");
        assert!(!key.is_main());
    }

    #[test]
    fn thinking_level_budget() {
        assert_eq!(ThinkingLevel::Off.budget_tokens(), None);
        assert_eq!(ThinkingLevel::High.budget_tokens(), Some(25_000));
    }

    #[test]
    fn session_state_reset() {
        let key = SessionKey::main(ChannelKind::Cli, "local");
        let mut state = SessionState::new(key);
        state
            .messages
            .push(crate::message::ChatMessage::user("test"));
        state.total_tokens = 500;
        state.reset();
        assert!(state.messages.is_empty());
        assert_eq!(state.total_tokens, 0);
    }

    #[test]
    fn legacy_session_json_with_removed_queue_and_activation_keys_still_loads() {
        // Sessions persisted before W-P1-08 carry `activation` and `queue_mode`
        // keys that no longer exist on SessionState. Persisted session JSON is
        // intentionally tolerant of unknown keys so existing history loads.
        let key = SessionKey::main(ChannelKind::Cli, "legacy");
        let mut value = serde_json::to_value(SessionState::new(key.clone())).unwrap();
        value["activation"] = serde_json::json!("mention");
        value["queue_mode"] = serde_json::json!("queue");
        let restored: SessionState = serde_json::from_value(value).unwrap();
        assert_eq!(restored.key, key);
        assert!(!restored.is_processing);
        let reserialized = serde_json::to_value(&restored).unwrap();
        assert!(reserialized.get("queue_mode").is_none());
        assert!(reserialized.get("activation").is_none());
    }
}
