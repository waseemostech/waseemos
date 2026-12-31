//! Configuration schema — the complete `waseemos.json` structure.

use serde::{Deserialize, Serialize};
use waseemos_types::session::{ActivationMode, DmPolicy, ThinkingLevel};

/// Root configuration for WaseemOS.
///
/// Every configuration struct rejects unknown keys (`deny_unknown_fields`), so
/// a misspelled or removed option fails loudly at load/validation time with
/// the offending field name instead of being silently ignored and erased on
/// the next save.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct WaseemosConfig {
    pub agent: AgentConfig,
    /// Optional endpoints and credentials keyed by provider identifier.
    pub providers: std::collections::HashMap<String, ProviderConfig>,
    pub gateway: GatewayConfig,
    pub channels: ChannelsConfig,
    pub browser: BrowserConfig,
    pub agents: AgentsConfig,
    /// Optional tool backends. Media tools (`audio`, `video`, `transcribe`)
    /// stay disabled until `tools.media.enabled` is explicitly set to `true`.
    pub tools: ToolsConfig,
    /// Webhook HTTP receiver configuration (`webhooks.base_path` applies at router build/restart).
    pub webhooks: WebhookConfig,
    /// Optional loopback-only live HTML preview server (`CanvasHost`, `W-P1-24`).
    pub canvas: CanvasConfig,
    /// Free-tier quota-aware provider routing (`W-P2-10`).
    pub router: RouterConfig,
}

/// Configuration for health- and quota-aware provider selection.
///
/// Credentials are never stored here: keys live in the encrypted vault
/// (`~/.waseemos/free-tier-vault.json`) or in environment variables.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RouterConfig {
    /// Enable automatic route selection when `agent.model` is `auto`.
    pub enabled: bool,
    /// Qualified `provider/model` candidates considered for `auto` routing.
    pub candidates: Vec<String>,
    /// Local fallback model (e.g. `ollama/qwen3.5:4b`) when all remote routes are unavailable.
    pub fallback: Option<String>,
    /// Cache lifetime for quota probes in seconds (1..=3600).
    pub probe_ttl_secs: u64,
}

impl Default for RouterConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            candidates: Vec::new(),
            fallback: None,
            probe_ttl_secs: 60,
        }
    }
}

/// Optional loopback-only Canvas live preview server configuration (`W-P1-24`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CanvasConfig {
    pub enabled: bool,
    pub bind: String,
    pub port: u16,
    pub root: Option<String>,
    pub live_reload: bool,
}

impl Default for CanvasConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            bind: "127.0.0.1".into(),
            port: 0,
            root: None,
            live_reload: true,
        }
    }
}

/// Webhook receiver configuration (`W-P1-10`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WebhookConfig {
    pub base_path: String,
    pub default_secret: Option<String>,
    pub replay_protection: bool,
    pub replay_window_secs: u64,
    pub max_payload_size: usize,
    pub rate_limit_per_minute: u32,
}

impl Default for WebhookConfig {
    fn default() -> Self {
        Self {
            base_path: "/webhook".into(),
            default_secret: None,
            replay_protection: true,
            replay_window_secs: 300,
            max_payload_size: 10 * 1024 * 1024,
            rate_limit_per_minute: 60,
        }
    }
}

/// Agent model configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AgentConfig {
    /// File and working-directory scope. Native shell commands still use OS permissions.
    pub access: AgentAccess,
    pub coding_mode: bool,
    pub max_rounds: u32,
    /// Approximate input budget, including system prompt and tool schemas.
    pub context_tokens: u32,
    /// Deadline for each provider response, including its stream.
    pub response_timeout_secs: u64,
    pub tool_allow: Vec<String>,
    pub tool_deny: Vec<String>,
    pub exec_approval_required: bool,
    /// Default model (e.g., "anthropic/claude-opus-4-5").
    pub model: String,
    /// Thinking level for reasoning.
    pub thinking: Option<ThinkingLevel>,
    /// Maximum tokens per response.
    pub max_tokens: u32,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            access: AgentAccess::Full,
            coding_mode: true,
            max_rounds: 64,
            context_tokens: 32768,
            response_timeout_secs: 300,
            tool_allow: Vec::new(),
            tool_deny: Vec::new(),
            exec_approval_required: false,
            model: "anthropic/claude-sonnet-4-20250514".to_string(),
            thinking: None,
            max_tokens: 8192,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AgentAccess {
    /// Restrict file tools and command working directories, not shell capabilities.
    Workspace,
    /// Current user's host files, shell and native desktop. No elevation is performed.
    #[default]
    Full,
}

/// Gateway server configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GatewayConfig {
    /// Serve the embedded browser control application. RPC/API remain available.
    pub web_ui: bool,
    /// Port to listen on.
    pub port: u16,
    /// Bind address: "loopback" | "0.0.0.0" | specific IP.
    pub bind: String,
    /// Authentication configuration.
    pub auth: GatewayAuthConfig,
    /// What to do with corrupt or future-version session files at startup.
    pub session_corruption_policy: SessionCorruptionPolicy,
}

/// Policy for handling unreadable, future-version or mismatched session files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionCorruptionPolicy {
    /// Move bad files byte-for-byte into `sessions/quarantine/` and continue startup.
    #[default]
    Quarantine,
    /// Abort startup and name the offending file path.
    FailClosed,
}

impl Default for GatewayConfig {
    fn default() -> Self {
        Self {
            web_ui: true,
            port: 18789,
            bind: "loopback".to_string(),
            auth: GatewayAuthConfig::default(),
            session_corruption_policy: SessionCorruptionPolicy::default(),
        }
    }
}

/// Gateway authentication.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct GatewayAuthConfig {
    /// Auth mode: "none", "password", "token".
    pub mode: Option<String>,
    /// Password for password auth.
    pub password: Option<String>,
    /// Token for token auth.
    pub token: Option<String>,
}

/// Channel configuration.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct ChannelsConfig {
    pub whatsapp: WhatsAppConfig,
    pub telegram: TelegramConfig,
    pub discord: DiscordConfig,
    pub slack: SlackConfig,
    pub signal: SignalConfig,
    pub imessage: IMessageConfig,
    pub bluebubbles: BlueBubblesConfig,
}

impl ChannelsConfig {
    /// Whether the network adapter for `kind` is enabled. Returns `false` for
    /// channel kinds that have no network adapter in this build.
    pub fn is_enabled(&self, kind: waseemos_types::channel::ChannelKind) -> bool {
        use waseemos_types::channel::ChannelKind;
        match kind {
            ChannelKind::Whatsapp => self.whatsapp.enabled,
            ChannelKind::Telegram => self.telegram.enabled,
            ChannelKind::Discord => self.discord.enabled,
            ChannelKind::Slack => self.slack.enabled,
            ChannelKind::Signal => self.signal.enabled,
            ChannelKind::Imessage => self.imessage.enabled,
            ChannelKind::BlueBubbles => self.bluebubbles.enabled,
            _ => false,
        }
    }

    /// Set the `enabled` flag for `kind`. Returns `false` without modifying the
    /// configuration when the kind has no network adapter in this build.
    pub fn set_enabled(
        &mut self,
        kind: waseemos_types::channel::ChannelKind,
        enabled: bool,
    ) -> bool {
        use waseemos_types::channel::ChannelKind;
        let slot = match kind {
            ChannelKind::Whatsapp => &mut self.whatsapp.enabled,
            ChannelKind::Telegram => &mut self.telegram.enabled,
            ChannelKind::Discord => &mut self.discord.enabled,
            ChannelKind::Slack => &mut self.slack.enabled,
            ChannelKind::Signal => &mut self.signal.enabled,
            ChannelKind::Imessage => &mut self.imessage.enabled,
            ChannelKind::BlueBubbles => &mut self.bluebubbles.enabled,
            _ => return false,
        };
        *slot = enabled;
        true
    }
}

/// WhatsApp channel configuration.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct WhatsAppConfig {
    /// Directory for the native WhatsApp encrypted-session database.
    pub session_path: Option<String>,
    pub enabled: bool,
    pub allow_from: Vec<String>,
    pub dm_policy: DmPolicy,
}

/// Telegram channel configuration.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct TelegramConfig {
    pub enabled: bool,
    pub bot_token: Option<String>,
    pub allow_from: Vec<String>,
    pub dm_policy: DmPolicy,
}

/// Discord channel configuration.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct DiscordConfig {
    pub enabled: bool,
    pub token: Option<String>,
    pub dm: DiscordDmConfig,
    pub media_max_mb: Option<u32>,
}

/// Discord DM sub-configuration.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct DiscordDmConfig {
    pub policy: DmPolicy,
    pub allow_from: Vec<String>,
}

/// Slack channel configuration.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct SlackConfig {
    pub enabled: bool,
    pub bot_token: Option<String>,
    pub app_token: Option<String>,
    pub dm: SlackDmConfig,
}

/// Slack DM sub-configuration.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct SlackDmConfig {
    pub policy: DmPolicy,
    pub allow_from: Vec<String>,
}

/// Signal channel configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SignalConfig {
    pub enabled: bool,
    pub dm_policy: DmPolicy,
    /// signal-cli executable path (defaults to "signal-cli" in PATH).
    pub cli_path: Option<String>,
    /// Account phone number (if already registered).
    pub account: Option<String>,
    /// Data directory for signal-cli.
    pub data_dir: Option<String>,
    /// Enable verbose logging from signal-cli.
    pub verbose: Option<bool>,
    /// Supervise the `signal-cli` child and respawn it after unexpected exit (default `false`).
    pub auto_reconnect: bool,
    /// Initial backoff delay in seconds between reconnect attempts (`1..=300`, default `5`).
    pub reconnect_delay_secs: u64,
    /// Maximum respawn attempts per disconnect incident (`0` = unlimited retries with backoff; `1..=1000` caps attempts per incident, counter resets on a successful reconnect).
    pub max_reconnect_attempts: u32,
}

impl Default for SignalConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            dm_policy: DmPolicy::default(),
            cli_path: None,
            account: None,
            data_dir: None,
            verbose: None,
            auto_reconnect: false,
            reconnect_delay_secs: 5,
            max_reconnect_attempts: 0,
        }
    }
}

/// iMessage channel configuration.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct IMessageConfig {
    pub enabled: bool,
    pub dm_policy: DmPolicy,
}

/// BlueBubbles channel configuration.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct BlueBubblesConfig {
    pub enabled: bool,
    /// BlueBubbles server URL (e.g., http://192.168.1.100:1234).
    pub server_url: String,
    /// API password for BlueBubbles server.
    pub api_password: String,
    /// Device ID for this client.
    pub device_id: Option<String>,
    /// Request timeout in seconds.
    pub timeout_secs: Option<u64>,
    /// Auto-reconnect on disconnect.
    pub auto_reconnect: Option<bool>,
    /// Reconnect delay in seconds.
    pub reconnect_delay_secs: Option<u64>,
    /// Maximum reconnect attempts (0 = unlimited).
    pub max_reconnect_attempts: Option<u32>,
    pub dm_policy: DmPolicy,
}

/// Browser tool configuration.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct BrowserConfig {
    pub enabled: bool,
}

/// Multi-agent routing configuration.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct AgentsConfig {
    pub model_aliases: std::collections::HashMap<String, String>,
    pub defaults: AgentDefaults,
}

/// Default agent settings.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AgentDefaults {
    /// Workspace root path.
    pub workspace: String,
    /// Default activation mode for groups (`mention` or `always`).
    pub activation: ActivationMode,
    /// Maximum agent runs executing concurrently across all sessions (`1..=64`).
    /// Runs beyond the limit fail immediately with `Maximum concurrent agent runs reached`
    /// (WS `agent.send` answers with error code `BUSY`, HTTP `/api/chat` with `503`).
    /// Applies to `agent.send`, cron, webhook and channel-triggered runs alike; changing it
    /// requires a gateway restart.
    pub max_concurrent_runs: usize,
    /// Maximum cron jobs executing concurrently (`1..=32`, default 4). Scheduled and manual
    /// `cron.run` executions share this limit; jobs beyond it wait for a slot. Changing it
    /// requires a gateway restart.
    pub max_concurrent_jobs: usize,
}

impl Default for AgentDefaults {
    fn default() -> Self {
        Self {
            workspace: dirs_home().unwrap_or_else(|| "~/waseem".to_string()),
            activation: ActivationMode::default(),
            max_concurrent_runs: 4,
            max_concurrent_jobs: 4,
        }
    }
}

fn dirs_home() -> Option<String> {
    crate::paths::dirs::home_dir().map(|p| p.join("waseem").to_string_lossy().to_string())
}

/// Optional tool backends configuration (`tools.*`).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct ToolsConfig {
    /// Media tools (`audio`, `video`, `transcribe`).
    pub media: MediaToolsConfig,
}

/// Media tools configuration (`tools.media`).
///
/// Disabled by default. When enabled, the agent registers `audio`, `video` and
/// `transcribe` tools. `audio`/`video` require real `ffmpeg` and `ffprobe`
/// executables (`ffmpeg -version` / `ffprobe -version` are probed on every
/// call); `transcribe` uses either a hosted OpenAI-compatible API (API key read
/// from the environment variable named by `transcription.api_key_env`) or a
/// local `whisper.cpp` executable plus an existing model file.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MediaToolsConfig {
    /// Explicit opt-in for the media tools.
    pub enabled: bool,
    /// FFmpeg executable name or path.
    pub ffmpeg_path: String,
    /// ffprobe executable name or path.
    pub ffprobe_path: String,
    /// Wall-clock timeout for each FFmpeg/ffprobe/whisper invocation (`1..=3600`).
    pub timeout_secs: u64,
    /// Maximum input file size accepted by media tools in MiB (`1..=2048`).
    pub max_input_mb: u64,
    /// Maximum input audio/video duration accepted by media tools in seconds
    /// (`1..=86400`), enforced when ffprobe can determine it.
    pub max_duration_secs: u64,
    /// Speech-to-text backend settings.
    pub transcription: TranscriptionToolsConfig,
}

impl Default for MediaToolsConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            ffmpeg_path: "ffmpeg".to_string(),
            ffprobe_path: "ffprobe".to_string(),
            timeout_secs: 300,
            max_input_mb: 100,
            max_duration_secs: 3600,
            transcription: TranscriptionToolsConfig::default(),
        }
    }
}

/// Hosted transcription model strings accepted verbatim by
/// `tools.media.transcription.model`.
pub const OPENAI_TRANSCRIPTION_MODELS: [&str; 3] =
    ["whisper-1", "gpt-4o-transcribe", "gpt-4o-mini-transcribe"];

/// Speech-to-text backend for the `transcribe` tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MediaTranscriptionBackend {
    /// Hosted OpenAI-compatible `/audio/transcriptions` API.
    #[default]
    Hosted,
    /// Local `whisper.cpp` executable with an explicit model file.
    Local,
}

/// `tools.media.transcription` settings.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TranscriptionToolsConfig {
    /// Hosted API or local whisper.cpp executable.
    pub backend: MediaTranscriptionBackend,
    /// Environment variable that holds the hosted API key (the key itself is
    /// never stored in config).
    pub api_key_env: String,
    /// Hosted API base URL (must start with `http://` or `https://`).
    pub base_url: String,
    /// Hosted model string sent verbatim: `whisper-1`, `gpt-4o-transcribe` or
    /// `gpt-4o-mini-transcribe`.
    pub model: String,
    /// Local whisper.cpp executable path (used when `backend = "local"`).
    pub local_executable: String,
    /// Local whisper.cpp model file path (`.bin` or `.gguf`, validated on disk).
    pub local_model_path: String,
}

impl Default for TranscriptionToolsConfig {
    fn default() -> Self {
        Self {
            backend: MediaTranscriptionBackend::Hosted,
            api_key_env: "OPENAI_API_KEY".to_string(),
            base_url: "https://api.openai.com/v1".to_string(),
            model: "whisper-1".to_string(),
            local_executable: "whisper-cli".to_string(),
            local_model_path: String::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_serializes() {
        let config = WaseemosConfig::default();
        let json = serde_json::to_string_pretty(&config).unwrap();
        assert!(json.contains("18789"));
        assert!(json.contains("anthropic"));
    }

    #[test]
    fn config_deserializes_minimal() {
        let json = r#"{"agent": {"model": "openai/gpt-4.1"}}"#;
        let config: WaseemosConfig = serde_json::from_str(json).unwrap();
        assert_eq!(config.agent.model, "openai/gpt-4.1");
        assert_eq!(config.gateway.port, 18789); // default
    }

    #[test]
    fn config_deserializes_empty() {
        let config: WaseemosConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(config.gateway.port, 18789);
    }
}

/// Provider connection overrides. Secrets should normally come from environment variables.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct ProviderConfig {
    pub api_key: Option<String>,
    pub base_url: Option<String>,
    /// AWS region; used **only** by the Bedrock adapter. Setting `region` on a
    /// non-Bedrock provider is rejected by `create_provider`.
    pub region: Option<String>,
    /// Wire protocol for an explicitly configured custom provider.
    pub api_format: Option<waseemos_types::model::ProviderKind>,
    pub api_key_env: Option<String>,
    /// Defaults to true for hosted APIs; local servers may explicitly disable it.
    pub auth_required: Option<bool>,
    /// Defaults to Authorization: Bearer; e.g. api-key for Azure v1 endpoints.
    pub api_key_header: Option<String>,
    /// Additional request-body options merged into native payloads (unsupported for Bedrock).
    /// Protected protocol/conversation fields (model, input/messages, instructions/system, tools, stream, etc.) cannot be replaced.
    pub request_options: std::collections::BTreeMap<String, serde_json::Value>,
}
