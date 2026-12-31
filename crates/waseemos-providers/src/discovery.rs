//! One-key provider discovery: API-key prefix detection, live model listing
//! from the provider's own endpoint, chat-model filtering and deterministic
//! ranking.
//!
//! Nothing here invents model names. Every model returned by [`fetch_models`]
//! was listed by the provider itself; ranking only reorders fetched IDs.

use crate::factory::validate_endpoint;
use serde_json::Value;
use std::time::Duration;
use waseemos_types::{model::ProviderKind, WaseemError};
use waseemos_utils::secrets::{bound_body, scrub_secrets};

/// Live model lists can be large (OpenRouter's `/models` is several hundred
/// kilobytes and streams slowly on some links), so discovery gets a wider
/// budget than the 8 s quota probes.
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_DETAIL_BYTES: usize = 200;

/// A known hosted or local provider that can be configured from an API key
/// alone (base URL, wire protocol, env var and key prefix are built in).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderPreset {
    pub name: &'static str,
    pub label: &'static str,
    pub base_url: &'static str,
    pub api_format: ProviderKind,
    pub api_key_env: &'static str,
    pub auth_required: bool,
    /// Official console where the user creates their own API key.
    pub console_url: &'static str,
    /// Longest matching prefix wins; empty means the key cannot be detected
    /// from its shape and the user selects the provider explicitly.
    pub key_prefixes: &'static [&'static str],
}

/// Ordered presets shown in the Web UI quick-connect selector.
pub const PROVIDER_PRESETS: &[ProviderPreset] = &[
    ProviderPreset {
        name: "openai",
        label: "OpenAI",
        base_url: "https://api.openai.com/v1",
        api_format: ProviderKind::OpenAiResponses,
        api_key_env: "OPENAI_API_KEY",
        auth_required: true,
        console_url: "https://platform.openai.com/api-keys",
        key_prefixes: &["sk-proj-", "sk-svcacct-", "sk-admin-", "sk-"],
    },
    ProviderPreset {
        name: "anthropic",
        label: "Anthropic Claude",
        base_url: "https://api.anthropic.com",
        api_format: ProviderKind::Anthropic,
        api_key_env: "ANTHROPIC_API_KEY",
        auth_required: true,
        console_url: "https://console.anthropic.com/settings/keys",
        key_prefixes: &["sk-ant-"],
    },
    ProviderPreset {
        name: "google",
        label: "Google Gemini",
        base_url: "https://generativelanguage.googleapis.com/v1beta",
        api_format: ProviderKind::Google,
        api_key_env: "GEMINI_API_KEY",
        auth_required: true,
        console_url: "https://aistudio.google.com/apikey",
        key_prefixes: &["AIza"],
    },
    ProviderPreset {
        name: "groq",
        label: "GroqCloud",
        base_url: "https://api.groq.com/openai/v1",
        api_format: ProviderKind::OpenAiCompatible,
        api_key_env: "GROQ_API_KEY",
        auth_required: true,
        console_url: "https://console.groq.com/keys",
        key_prefixes: &["gsk_"],
    },
    ProviderPreset {
        name: "openrouter",
        label: "OpenRouter",
        base_url: "https://openrouter.ai/api/v1",
        api_format: ProviderKind::OpenAiCompatible,
        api_key_env: "OPENROUTER_API_KEY",
        auth_required: true,
        console_url: "https://openrouter.ai/keys",
        key_prefixes: &["sk-or-v1-", "sk-or-"],
    },
    ProviderPreset {
        name: "cerebras",
        label: "Cerebras",
        base_url: "https://api.cerebras.ai/v1",
        api_format: ProviderKind::OpenAiCompatible,
        api_key_env: "CEREBRAS_API_KEY",
        auth_required: true,
        console_url: "https://cloud.cerebras.ai/",
        key_prefixes: &["csk-"],
    },
    ProviderPreset {
        name: "deepseek",
        label: "DeepSeek",
        base_url: "https://api.deepseek.com",
        api_format: ProviderKind::OpenAiCompatible,
        api_key_env: "DEEPSEEK_API_KEY",
        auth_required: true,
        console_url: "https://platform.deepseek.com/api_keys",
        key_prefixes: &[],
    },
    ProviderPreset {
        name: "mistral",
        label: "Mistral AI",
        base_url: "https://api.mistral.ai/v1",
        api_format: ProviderKind::OpenAiCompatible,
        api_key_env: "MISTRAL_API_KEY",
        auth_required: true,
        console_url: "https://console.mistral.ai/api-keys/",
        key_prefixes: &[],
    },
    ProviderPreset {
        name: "together",
        label: "Together AI",
        base_url: "https://api.together.xyz/v1",
        api_format: ProviderKind::OpenAiCompatible,
        api_key_env: "TOGETHER_API_KEY",
        auth_required: true,
        console_url: "https://api.together.ai/settings/api-keys",
        key_prefixes: &["tgp_v1_"],
    },
    ProviderPreset {
        name: "xai",
        label: "xAI Grok",
        base_url: "https://api.x.ai/v1",
        api_format: ProviderKind::OpenAiCompatible,
        api_key_env: "XAI_API_KEY",
        auth_required: true,
        console_url: "https://console.x.ai/",
        key_prefixes: &["xai-"],
    },
    ProviderPreset {
        name: "lmstudio",
        label: "LM Studio (local)",
        base_url: "http://127.0.0.1:1234/v1",
        api_format: ProviderKind::OpenAiCompatible,
        api_key_env: "LMSTUDIO_API_KEY",
        auth_required: false,
        console_url: "https://lmstudio.ai/",
        key_prefixes: &[],
    },
    ProviderPreset {
        name: "ollama",
        label: "Ollama (local)",
        base_url: "http://127.0.0.1:11434",
        api_format: ProviderKind::Ollama,
        api_key_env: "OLLAMA_API_KEY",
        auth_required: false,
        console_url: "https://ollama.com/download",
        key_prefixes: &[],
    },
];

/// Look up a preset by provider identifier.
pub fn preset(name: &str) -> Option<&'static ProviderPreset> {
    PROVIDER_PRESETS.iter().find(|item| item.name == name)
}

/// Detect the provider from the shape of an API key. Longest prefix wins so
/// `sk-or-v1-…` is OpenRouter, `sk-ant-…` is Anthropic and plain `sk-…` is
/// treated as an OpenAI key guess that the provider's own API still verifies.
pub fn detect_preset(api_key: &str) -> Option<&'static ProviderPreset> {
    let key = api_key.trim();
    if key.len() < 8 {
        return None;
    }
    let mut best: Option<(&'static ProviderPreset, usize)> = None;
    for item in PROVIDER_PRESETS {
        for prefix in item.key_prefixes {
            if key.starts_with(prefix) && best.is_none_or(|(_, length)| prefix.len() > length) {
                best = Some((item, prefix.len()));
            }
        }
    }
    best.map(|(item, _)| item)
}

fn http_client() -> Result<reqwest::Client, WaseemError> {
    reqwest::Client::builder()
        .timeout(DISCOVERY_TIMEOUT)
        .user_agent("waseemos-provider-discovery/0.1")
        .build()
        .map_err(|error| WaseemError::Config(format!("HTTP client unavailable: {error}")))
}

fn sanitize(text: &str, key: Option<&str>) -> String {
    let cleaned = scrub_secrets(text, key);
    bound_body(cleaned.trim(), MAX_DETAIL_BYTES).to_owned()
}

/// Build the model-list URL and auth style for a provider.
fn models_endpoint(provider: &str, base: &str, format: ProviderKind) -> (String, AuthHeader) {
    let base = base.trim_end_matches('/');
    match format {
        ProviderKind::Anthropic => {
            let prefix = if base.ends_with("/v1") {
                base.to_owned()
            } else {
                format!("{base}/v1")
            };
            (format!("{prefix}/models?limit=1000"), AuthHeader::Anthropic)
        }
        ProviderKind::Google => (format!("{base}/models?pageSize=1000"), AuthHeader::Google),
        ProviderKind::Ollama => (
            format!("{base}/api/tags"),
            if provider == "ollama" {
                AuthHeader::None
            } else {
                AuthHeader::Bearer
            },
        ),
        _ => (format!("{base}/models"), AuthHeader::Bearer),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AuthHeader {
    Bearer,
    Anthropic,
    Google,
    None,
}

/// Fetch the live model list from the provider's official endpoint. Returns
/// chat-capable models ranked best-first (see [`rank_models`]).
pub async fn fetch_models(
    provider: &str,
    base_url: &str,
    format: ProviderKind,
    api_key: Option<&str>,
) -> Result<Vec<String>, WaseemError> {
    let label = preset(provider).map_or(provider, |item| item.label);
    let base = base_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err(WaseemError::Config(format!(
            "Provider '{provider}' has no base URL to query for models"
        )));
    }
    validate_endpoint(base, api_key.is_some())?;
    let (url, auth) = models_endpoint(provider, base, format);
    let client = http_client()?;
    let mut request = client.get(&url).header("accept", "application/json");
    match auth {
        AuthHeader::Bearer => {
            if let Some(key) = api_key {
                request = request.bearer_auth(key);
            }
        }
        AuthHeader::Anthropic => {
            if let Some(key) = api_key {
                request = request.header("x-api-key", key);
            }
            request = request.header("anthropic-version", "2023-06-01");
        }
        AuthHeader::Google => {
            if let Some(key) = api_key {
                request = request.header("x-goog-api-key", key);
            }
        }
        AuthHeader::None => {}
    }
    let response = request.send().await.map_err(|error| {
        WaseemError::Config(format!(
            "Could not reach {label} to list models: {}",
            sanitize(&error.without_url().to_string(), api_key)
        ))
    })?;
    let status = response.status();
    let body_bytes = response.bytes().await.map_err(|error| {
        WaseemError::Config(format!(
            "Could not read the {label} model list: {}",
            sanitize(&error.without_url().to_string(), api_key)
        ))
    })?;
    if !status.is_success() {
        let body_text = String::from_utf8_lossy(&body_bytes);
        let detail = sanitize(bound_body(body_text.trim(), MAX_DETAIL_BYTES), api_key);
        return Err(match status.as_u16() {
            401 | 403 => WaseemError::Config(format!(
                "{label} rejected the API key (HTTP {}). Check that the key is active and belongs to {label}.",
                status.as_u16()
            )),
            429 => WaseemError::Config(format!(
                "{label} rate-limited the model list request (HTTP 429). Wait a moment and try again."
            )),
            code => WaseemError::Config(format!(
                "{label} model list request failed (HTTP {code}){}{}",
                if detail.is_empty() { "" } else { ": " },
                detail
            )),
        });
    }
    let value: Value = serde_json::from_slice(&body_bytes).map_err(|_| {
        WaseemError::Config(format!("{label} returned a model list that is not JSON"))
    })?;
    let parsed = parse_models(format, &value);
    let ranked = rank_models(provider, parsed);
    if ranked.is_empty() {
        return Err(WaseemError::Config(format!(
            "{label} returned no usable chat models for this key"
        )));
    }
    Ok(ranked)
}

/// Parse a provider model-list payload into raw model IDs.
pub fn parse_models(format: ProviderKind, value: &Value) -> Vec<String> {
    match format {
        ProviderKind::Google => value["models"]
            .as_array()
            .map(|rows| {
                rows.iter()
                    .filter(|row| {
                        row["supportedGenerationMethods"]
                            .as_array()
                            .is_none_or(|methods| {
                                methods
                                    .iter()
                                    .any(|method| method.as_str() == Some("generateContent"))
                            })
                    })
                    .filter_map(|row| {
                        row["name"]
                            .as_str()
                            .map(|name| name.trim_start_matches("models/").to_owned())
                    })
                    .collect()
            })
            .unwrap_or_default(),
        ProviderKind::Ollama => value["models"]
            .as_array()
            .map(|rows| {
                rows.iter()
                    .filter_map(|row| {
                        row["name"]
                            .as_str()
                            .or_else(|| row["model"].as_str())
                            .map(str::to_owned)
                    })
                    .collect()
            })
            .unwrap_or_default(),
        _ => {
            if let Some(rows) = value["data"].as_array() {
                return rows
                    .iter()
                    .filter_map(|row| {
                        row["id"]
                            .as_str()
                            .or_else(|| row["name"].as_str())
                            .map(str::to_owned)
                    })
                    .collect();
            }
            // Some OpenAI-compatible servers return a bare array or `models`.
            let rows = value
                .as_array()
                .or_else(|| value["models"].as_array())
                .cloned()
                .unwrap_or_default();
            rows.iter()
                .filter_map(|row| match row {
                    Value::String(id) => Some(id.clone()),
                    other => other["id"]
                        .as_str()
                        .or_else(|| other["name"].as_str())
                        .map(str::to_owned),
                })
                .collect()
        }
    }
}

/// True when the model ID looks like a text chat model rather than an
/// embedding, speech, image or moderation model that cannot serve chat.
pub fn is_chat_model(id: &str) -> bool {
    let lower = id.to_ascii_lowercase();
    const EXCLUDED: &[&str] = &[
        "embed",
        "whisper",
        "tts",
        "dall-e",
        "moderation",
        "rerank",
        "transcribe",
        "speech",
        "sora",
        "veo",
        "lyria",
        "imagen",
        "aqa",
        "guard",
        "audio",
        "realtime",
        "image",
        "video",
        "babbage",
        "davinci",
    ];
    !EXCLUDED.iter().any(|marker| lower.contains(marker))
}

fn version_of(id: &str) -> f64 {
    let mut numbers = Vec::new();
    for token in id.split(|c: char| !c.is_ascii_alphanumeric()) {
        if token.is_empty() || token.len() > 2 || !token.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        if let Ok(value) = token.parse::<u32>() {
            if (1..=20).contains(&value) {
                numbers.push(value);
                if numbers.len() == 2 {
                    break;
                }
            }
        }
    }
    match numbers.as_slice() {
        [major, minor, ..] => f64::from(*major) + f64::from(*minor) / 10.0,
        [major] => f64::from(*major),
        [] => 0.0,
    }
}

fn family_score(provider: &str, lower: &str) -> i64 {
    let rules: &[(&str, i64)] = match provider {
        "openai" => &[
            ("gpt-5", 0),
            ("gpt-4.1", 8),
            ("gpt-4o", 12),
            ("o4", 16),
            ("o3", 18),
            ("o1", 26),
            ("codex", 55),
            ("gpt-4", 45),
            ("gpt-3.5", 75),
        ],
        "anthropic" => &[("claude", 20)],
        "google" => &[
            ("gemini-3", 0),
            ("gemini-2.5", 10),
            ("gemini-2.0", 25),
            ("gemini-1.5", 50),
            ("gemma", 70),
        ],
        "groq" => &[
            ("llama-3.3-70b-versatile", 0),
            ("gpt-oss-120b", 4),
            ("kimi", 10),
            ("qwen", 12),
            ("deepseek", 14),
            ("llama-3.1-8b-instant", 15),
            ("llama-4", 8),
            ("llama3-70b", 25),
            ("mixtral", 35),
        ],
        "cerebras" => &[
            ("llama-3.3-70b", 0),
            ("qwen-3", 5),
            ("qwen3", 5),
            ("gpt-oss-120b", 6),
            ("llama-4", 8),
            ("zai-glm", 10),
            ("llama3.1-8b", 20),
            ("llama-3.1-8b", 20),
        ],
        "openrouter" => &[
            ("gpt-5", 0),
            ("gpt-4.1", 6),
            ("claude", 8),
            ("gemini-2.5-pro", 6),
            ("gemini-2.5-flash", 12),
            ("gpt-4o", 10),
            ("grok", 18),
            ("llama-3.3-70b", 15),
            ("deepseek", 20),
            ("qwen", 22),
            ("mistral-large", 25),
        ],
        "deepseek" => &[
            ("deepseek-chat", 0),
            ("deepseek-v3", 2),
            ("deepseek-reasoner", 5),
            ("deepseek-r1", 6),
            ("coder", 20),
        ],
        "mistral" => &[
            ("mistral-large", 0),
            ("mistral-medium", 5),
            ("magistral", 8),
            ("mistral-small", 15),
            ("ministral", 18),
            ("pixtral", 20),
            ("devstral", 22),
            ("codestral", 25),
            ("open-mistral", 30),
        ],
        "together" => &[
            ("llama-3.3-70b", 0),
            ("llama-3.1-405b", 3),
            ("deepseek", 8),
            ("qwen", 10),
            ("gpt-oss", 11),
            ("llama-4", 12),
            ("mixtral", 30),
        ],
        "xai" => &[
            ("grok-4", 0),
            ("grok-3", 8),
            ("grok-code", 12),
            ("grok-2", 30),
            ("grok-beta", 60),
        ],
        _ => &[],
    };
    rules
        .iter()
        .find(|(pattern, _)| lower.contains(pattern))
        .map_or(90, |(_, score)| *score)
}

/// Deterministic model quality score; lower is better. Only reorders IDs the
/// provider returned — never invents or renames a model.
pub fn model_score(provider: &str, id: &str) -> i64 {
    let lower = id.to_ascii_lowercase();
    let mut score = family_score(provider, &lower);
    for marker in [
        "preview",
        "experimental",
        "exp-",
        "-exp",
        "alpha",
        "beta",
        "deprecated",
        "legacy",
    ] {
        if lower.contains(marker) {
            score += 80;
        }
    }
    if lower.contains("nano") {
        score += 30;
    }
    if lower.contains("mini") || lower.contains("lite") || lower.contains("tiny") {
        score += 18;
    }
    if lower.contains("haiku") {
        score += 20;
    }
    if lower.contains("flash-lite") {
        score += 25;
    } else if lower.contains("flash") {
        score += 5;
    }
    if lower.contains("opus") {
        score -= 15;
    } else if lower.contains("sonnet") {
        score -= 4;
    }
    if lower.contains("pro") && !lower.contains("prompt") {
        score -= 5;
    }
    if lower.contains("thinking") || lower.contains("reasoner") {
        score += 8;
    }
    if lower.contains("coder") || lower.contains("codestral") {
        score += 15;
    }
    match provider {
        "anthropic" => score -= (version_of(&lower) * 6.0).round() as i64,
        "openrouter" => {
            // Free-tier models must outrank every paid model, including
            // families this table does not know (family_score defaults to 90):
            // an auto-picked paid model fails with 402 on a key without
            // credits, while a provider-listed `:free` model always runs.
            if lower.ends_with(":free") {
                score -= 200;
            }
            if lower.contains("llama-3.3-70b") || lower.contains("gpt-oss-120b") {
                score -= 6;
            }
        }
        "together" if lower.ends_with(":free") || lower.contains("-free") => score -= 200,
        _ => {}
    }
    score
}

/// Remove non-chat models, deduplicate, and rank the provider's models
/// best-first. Local servers keep the order they returned.
pub fn rank_models(provider: &str, models: Vec<String>) -> Vec<String> {
    let mut unique: Vec<String> = Vec::new();
    for model in models {
        let trimmed = model.trim();
        if trimmed.is_empty()
            || !is_chat_model(trimmed)
            || unique.iter().any(|existing| existing == trimmed)
        {
            continue;
        }
        unique.push(trimmed.to_owned());
    }
    let known = preset(provider).is_some();
    if matches!(provider, "ollama" | "lmstudio") || !known {
        return unique;
    }
    unique.sort_by(|left, right| {
        model_score(provider, left)
            .cmp(&model_score(provider, right))
            .then_with(|| left.cmp(right))
    });
    unique
}

/// Best default model from an already ranked list.
pub fn pick_default(models: &[String]) -> Option<String> {
    models.first().cloned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn detects_providers_by_longest_key_prefix() {
        assert_eq!(
            detect_preset("sk-or-v1-abc123456789").map(|p| p.name),
            Some("openrouter")
        );
        assert_eq!(
            detect_preset("sk-ant-api03-abcdef123456").map(|p| p.name),
            Some("anthropic")
        );
        assert_eq!(
            detect_preset("sk-proj-abcdef123456").map(|p| p.name),
            Some("openai")
        );
        assert_eq!(
            detect_preset("sk-abcdef123456").map(|p| p.name),
            Some("openai")
        );
        assert_eq!(
            detect_preset("gsk_abcdef123456").map(|p| p.name),
            Some("groq")
        );
        assert_eq!(
            detect_preset("AIzaSyABCDEF123456").map(|p| p.name),
            Some("google")
        );
        assert_eq!(
            detect_preset("csk-abcdef123456").map(|p| p.name),
            Some("cerebras")
        );
        assert_eq!(
            detect_preset("xai-abcdef123456").map(|p| p.name),
            Some("xai")
        );
        assert_eq!(detect_preset("short"), None);
        assert_eq!(detect_preset("plain-random-token-1234"), None);
    }

    #[test]
    fn preset_defaults_cover_required_fields() {
        for name in [
            "openai",
            "anthropic",
            "google",
            "groq",
            "openrouter",
            "cerebras",
            "deepseek",
            "mistral",
            "together",
            "xai",
            "lmstudio",
            "ollama",
        ] {
            let item = preset(name).unwrap_or_else(|| panic!("missing preset {name}"));
            assert!(!item.base_url.is_empty());
            assert!(item.base_url.starts_with("http"));
            assert!(!item.label.is_empty());
            assert!(!item.console_url.is_empty());
        }
    }

    #[test]
    fn parses_each_provider_payload_shape() {
        let openai =
            json!({"object":"list","data":[{"id":"gpt-4o"},{"id":"text-embedding-3-small"}]});
        assert_eq!(
            parse_models(ProviderKind::OpenAiResponses, &openai),
            vec!["gpt-4o", "text-embedding-3-small"]
        );
        let anthropic = json!({"data":[{"id":"claude-sonnet-4-5"},{"id":"claude-3-5-haiku"}]});
        assert_eq!(
            parse_models(ProviderKind::Anthropic, &anthropic),
            vec!["claude-sonnet-4-5", "claude-3-5-haiku"]
        );
        let gemini = json!({"models":[
            {"name":"models/gemini-2.5-pro","supportedGenerationMethods":["generateContent","countTokens"]},
            {"name":"models/text-embedding-004","supportedGenerationMethods":["embedContent"]}
        ]});
        assert_eq!(
            parse_models(ProviderKind::Google, &gemini),
            vec!["gemini-2.5-pro"]
        );
        let ollama = json!({"models":[{"name":"qwen3.5:4b"},{"name":"llama3.2:3b"}]});
        assert_eq!(
            parse_models(ProviderKind::Ollama, &ollama),
            vec!["qwen3.5:4b", "llama3.2:3b"]
        );
        let bare = json!(["model-a", "model-b"]);
        assert_eq!(
            parse_models(ProviderKind::OpenAiCompatible, &bare),
            vec!["model-a", "model-b"]
        );
    }

    #[test]
    fn ranking_prefers_strong_stable_chat_models_and_filters_non_chat() {
        let openai = rank_models(
            "openai",
            vec![
                "gpt-3.5-turbo".into(),
                "text-embedding-3-large".into(),
                "gpt-4o-mini".into(),
                "gpt-4.1".into(),
                "whisper-1".into(),
                "gpt-4o".into(),
            ],
        );
        assert_eq!(openai[0], "gpt-4.1");
        assert!(openai.contains(&"gpt-4o".to_string()));
        assert!(!openai.iter().any(|id| id.contains("embed")));
        assert!(!openai.iter().any(|id| id.contains("whisper")));

        let gemini = rank_models(
            "google",
            vec![
                "gemini-2.0-flash-lite".into(),
                "gemini-2.5-flash".into(),
                "gemini-2.5-pro-preview-06-05".into(),
                "gemini-2.5-pro".into(),
                "text-embedding-004".into(),
            ],
        );
        assert_eq!(gemini[0], "gemini-2.5-pro");
        assert!(
            gemini
                .iter()
                .position(|id| id == "gemini-2.5-flash")
                .unwrap()
                < gemini
                    .iter()
                    .position(|id| id == "gemini-2.0-flash-lite")
                    .unwrap()
        );

        let openrouter = rank_models(
            "openrouter",
            vec![
                "openai/gpt-4o".into(),
                "meta-llama/llama-3.3-70b-instruct:free".into(),
                "google/gemini-2.5-pro".into(),
                "deepseek/deepseek-r1:free".into(),
            ],
        );
        assert!(openrouter[0].ends_with(":free"));
        assert_eq!(openrouter.len(), 4);

        let local = rank_models("ollama", vec!["z-model".into(), "a-model".into()]);
        assert_eq!(local, vec!["z-model", "a-model"]);
    }

    #[test]
    fn free_tier_models_outrank_paid_models_of_unknown_families() {
        // Live OpenRouter lists put paid Claude/GPT first and free NVIDIA,
        // Gemma and GLM models (families absent from the score table) far
        // below. The auto-pick must still choose a free model: a paid pick
        // fails with 402 on a key without credits.
        let ranked = rank_models(
            "openrouter",
            vec![
                "anthropic/claude-opus-4.1".into(),
                "openai/gpt-5".into(),
                "google/gemma-4-26b-a4b-it:free".into(),
                "nvidia/nemotron-3.5-lightning:free".into(),
                "z-ai/glm-5.3:free".into(),
                "deepseek/deepseek-r1:free".into(),
            ],
        );
        assert_eq!(ranked.len(), 6);
        assert!(
            ranked[..4].iter().all(|id| id.ends_with(":free")),
            "{ranked:?}"
        );
        assert_eq!(ranked[4], "anthropic/claude-opus-4.1");
        assert_eq!(ranked[5], "openai/gpt-5");
        assert_eq!(pick_default(&ranked).as_deref(), Some(ranked[0].as_str()));
    }

    #[test]
    fn models_endpoint_uses_official_paths() {
        let (url, auth) = models_endpoint(
            "anthropic",
            "https://api.anthropic.com",
            ProviderKind::Anthropic,
        );
        assert_eq!(url, "https://api.anthropic.com/v1/models?limit=1000");
        assert_eq!(auth, AuthHeader::Anthropic);
        let (url, auth) = models_endpoint(
            "google",
            "https://generativelanguage.googleapis.com/v1beta",
            ProviderKind::Google,
        );
        assert_eq!(
            url,
            "https://generativelanguage.googleapis.com/v1beta/models?pageSize=1000"
        );
        assert_eq!(auth, AuthHeader::Google);
        let (url, auth) = models_endpoint("ollama", "http://127.0.0.1:11434", ProviderKind::Ollama);
        assert_eq!(url, "http://127.0.0.1:11434/api/tags");
        assert_eq!(auth, AuthHeader::None);
        let (url, auth) = models_endpoint(
            "groq",
            "https://api.groq.com/openai/v1",
            ProviderKind::OpenAiCompatible,
        );
        assert_eq!(url, "https://api.groq.com/openai/v1/models");
        assert_eq!(auth, AuthHeader::Bearer);
    }
}
