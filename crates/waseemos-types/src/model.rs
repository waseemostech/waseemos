//! Model identification and provider types.

use serde::{Deserialize, Serialize};
use std::fmt;

/// A model identifier with provider prefix (e.g., "anthropic/claude-opus-4-5").
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ModelId {
    /// Provider name (e.g., "anthropic", "openai", "google", "ollama").
    pub provider: String,
    /// Model name (e.g., "claude-opus-4-5", "gpt-4.1").
    pub model: String,
}

impl ModelId {
    /// Parse a model ID from "provider/model" format.
    pub fn parse(id: &str) -> Option<Self> {
        let (provider, model) = id.split_once('/')?;
        if provider.is_empty()
            || provider.chars().any(char::is_whitespace)
            || model.trim().is_empty()
            || model.trim() != model
            || model.chars().any(char::is_control)
        {
            return None;
        }
        Some(Self {
            provider: provider.to_string(),
            model: model.to_string(),
        })
    }

    /// Create a new model ID.
    pub fn new(provider: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            provider: provider.into(),
            model: model.into(),
        }
    }
}

impl fmt::Display for ModelId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.provider, self.model)
    }
}

impl From<&str> for ModelId {
    fn from(s: &str) -> Self {
        Self::parse(s).unwrap_or_else(|| Self::new("unknown", s))
    }
}

/// API-key prefixes used by the supported providers. A value starting with one
/// of these shapes is a credential, never a model ID or environment variable.
const API_KEY_PREFIXES: &[&str] = &[
    "sk-proj-",
    "sk-svcacct-",
    "sk-admin-",
    "sk-ant-",
    "sk-or-v1-",
    "sk-or-",
    "sk-",
    "gsk_",
    "AIza",
    "csk-",
    "xai-",
    "tgp_v1_",
];

/// True when `value` looks like a pasted provider API key rather than a model
/// ID or environment variable name.
pub fn looks_like_api_key(value: &str) -> bool {
    let value = value.trim();
    value.len() >= 8
        && API_KEY_PREFIXES
            .iter()
            .any(|prefix| value.starts_with(prefix))
}

/// True when `value` is a usable environment variable name such as
/// `OPENAI_API_KEY` (ASCII letters, digits and `_`, not starting with a digit,
/// and never a pasted credential).
pub fn is_env_var_name(value: &str) -> bool {
    let value = value.trim();
    let mut bytes = value.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    value.len() <= 128
        && (first.is_ascii_alphabetic() || first == b'_')
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        && !looks_like_api_key(value)
}

/// AI provider kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderKind {
    Anthropic,
    OpenAi,
    #[serde(rename = "openai-responses")]
    OpenAiResponses,
    Google,
    Ollama,
    Bedrock,
    #[serde(rename = "openai-compatible")]
    OpenAiCompatible,
    /// Official Codex CLI subprocess (`codex exec`), authenticated by the
    /// account owner through `codex login`; no API key or token export.
    Codex,
}

impl fmt::Display for ProviderKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Anthropic => write!(f, "anthropic"),
            Self::OpenAi => write!(f, "openai"),
            Self::OpenAiResponses => write!(f, "openai-responses"),
            Self::Google => write!(f, "google"),
            Self::Ollama => write!(f, "ollama"),
            Self::Bedrock => write!(f, "bedrock"),
            Self::OpenAiCompatible => write!(f, "openai-compatible"),
            Self::Codex => write!(f, "codex"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_model_id() {
        let id = ModelId::parse("anthropic/claude-opus-4-5").unwrap();
        assert_eq!(id.provider, "anthropic");
        assert_eq!(id.model, "claude-opus-4-5");
    }

    #[test]
    fn model_display() {
        let id = ModelId::new("openai", "gpt-4.1");
        assert_eq!(id.to_string(), "openai/gpt-4.1");
    }

    #[test]
    fn invalid_model_id() {
        assert!(ModelId::parse("no-slash").is_none());
        assert!(ModelId::parse("/empty-provider").is_none());
        assert!(ModelId::parse("empty-model/").is_none());
    }

    #[test]
    fn detects_key_shapes_and_env_names() {
        for key in [
            "sk-or-v1-0123456789abcdef",
            "sk-ant-api03-abcdef123456",
            "sk-proj-abcdef123456",
            "sk-abcdef123456",
            "gsk_abcdef123456",
            "AIzaSyABCDEF123456",
            "csk-abcdef123456",
            "xai-abcdef123456",
            "tgp_v1_abcdef123456",
        ] {
            assert!(looks_like_api_key(key), "{key} must be detected as a key");
            assert!(!is_env_var_name(key), "{key} must not be an env var name");
        }
        assert!(!looks_like_api_key("sk-1"));
        assert!(!looks_like_api_key("nvidia/nemotron-3.5-lightning:free"));
        assert!(!looks_like_api_key("qwen3:1.7b"));
        assert!(is_env_var_name("OPENROUTER_API_KEY"));
        assert!(is_env_var_name("_CUSTOM"));
        assert!(!is_env_var_name("1INVALID"));
        assert!(!is_env_var_name("HAS-DASH"));
        assert!(!is_env_var_name(""));
        assert!(!is_env_var_name(&"A".repeat(129)));
    }
}
