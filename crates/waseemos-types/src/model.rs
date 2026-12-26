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

    /// Whether this is an Anthropic model.
    pub fn is_anthropic(&self) -> bool {
        self.provider == "anthropic"
    }

    /// Whether this is an OpenAI model.
    pub fn is_openai(&self) -> bool {
        self.provider == "openai"
    }

    /// Whether this is a Google model.
    pub fn is_google(&self) -> bool {
        self.provider == "google"
    }

    /// Whether this is a local Ollama model.
    pub fn is_ollama(&self) -> bool {
        self.provider == "ollama"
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
        assert!(id.is_anthropic());
        assert!(!id.is_openai());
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
}
