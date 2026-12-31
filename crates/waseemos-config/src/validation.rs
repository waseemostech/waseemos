//! Configuration validation.

use crate::schema::WaseemosConfig;
use waseemos_types::WaseemError;

/// Validate a configuration, returning all errors found.
/// Returns true when a webhook `base_path` is safe to mount as `{base_path}/{id}`
/// without colliding with core API/WS or Web UI asset routes and without axum
/// route-pattern syntax characters (`W-P1-10`).
pub fn is_safe_webhook_base_path(base_path: &str) -> bool {
    let bytes = base_path.as_bytes();
    if !(2..=64).contains(&bytes.len()) || !base_path.starts_with('/') || base_path.ends_with('/') {
        return false;
    }
    if base_path.contains("//") {
        return false;
    }
    if !base_path
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_'))
    {
        return false;
    }
    !["/api", "/ws", "/assets"]
        .iter()
        .any(|reserved| base_path == *reserved || base_path.starts_with(&format!("{reserved}/")))
}

pub fn validate_config(config: &WaseemosConfig) -> Result<(), Vec<WaseemError>> {
    let mut errors = Vec::new();

    if !is_safe_webhook_base_path(&config.webhooks.base_path) {
        errors.push(WaseemError::ConfigValidation {
            field: "webhooks.base_path".into(),
            message: format!(
                "Webhook base_path must be 2-64 safe URL characters starting with '/', not ending in '/', and must not overlap /api, /ws or /assets (got {:?})",
                config.webhooks.base_path
            ),
        });
    }
    if !(1..=100_000).contains(&config.webhooks.rate_limit_per_minute) {
        errors.push(WaseemError::ConfigValidation {
            field: "webhooks.rate_limit_per_minute".into(),
            message: "Use 1..=100000 requests per minute per webhook ID".into(),
        });
    }
    if !(1..=86_400).contains(&config.webhooks.replay_window_secs) {
        errors.push(WaseemError::ConfigValidation {
            field: "webhooks.replay_window_secs".into(),
            message: "Use 1..=86400 seconds replay window".into(),
        });
    }
    if !(1_024..=50 * 1024 * 1024).contains(&config.webhooks.max_payload_size) {
        errors.push(WaseemError::ConfigValidation {
            field: "webhooks.max_payload_size".into(),
            message: "Use 1024..=52428800 bytes max webhook payload size".into(),
        });
    }
    if !(1..=300).contains(&config.channels.signal.reconnect_delay_secs) {
        errors.push(WaseemError::ConfigValidation {
            field: "channels.signal.reconnect_delay_secs".into(),
            message: "Use 1..=300 seconds for Signal reconnect backoff delay".into(),
        });
    }
    if config.channels.signal.max_reconnect_attempts > 1000 {
        errors.push(WaseemError::ConfigValidation {
            field: "channels.signal.max_reconnect_attempts".into(),
            message: "Use 0 (unlimited) or 1..=1000 max reconnect attempts".into(),
        });
    }
    if !(1..=3600).contains(&config.router.probe_ttl_secs) {
        errors.push(WaseemError::ConfigValidation {
            field: "router.probe_ttl_secs".into(),
            message: "Use 1..=3600 seconds for router.probe_ttl_secs".into(),
        });
    }
    for (index, candidate) in config.router.candidates.iter().enumerate() {
        if let Some(parsed) = waseemos_types::model::ModelId::parse(candidate) {
            if waseemos_types::model::looks_like_api_key(&parsed.model) {
                errors.push(WaseemError::ConfigValidation {
                    field: format!("router.candidates[{index}]"),
                    message: format!(
                        "Model {candidate:?} looks like an API key; paste keys into providers.<name>.api_key"
                    ),
                });
            }
        } else {
            errors.push(WaseemError::ConfigValidation {
                field: format!("router.candidates[{index}]"),
                message: format!("Expected a qualified 'provider/model' ID, got {candidate:?}"),
            });
        }
    }
    if let Some(fallback) = &config.router.fallback {
        if let Some(parsed) = waseemos_types::model::ModelId::parse(fallback) {
            if waseemos_types::model::looks_like_api_key(&parsed.model) {
                errors.push(WaseemError::ConfigValidation {
                    field: "router.fallback".into(),
                    message: format!(
                        "Model {fallback:?} looks like an API key; paste keys into providers.<name>.api_key"
                    ),
                });
            }
        } else {
            errors.push(WaseemError::ConfigValidation {
                field: "router.fallback".into(),
                message: format!("Expected a qualified 'provider/model' ID, got {fallback:?}"),
            });
        }
    }
    for (name, provider) in &config.providers {
        if let Some(env) = provider.api_key_env.as_deref() {
            let env = env.trim();
            if !env.is_empty() && !waseemos_types::model::is_env_var_name(env) {
                errors.push(WaseemError::ConfigValidation {
                    field: format!("providers.{name}.api_key_env"),
                    message: if waseemos_types::model::looks_like_api_key(env) {
                        "api_key_env contains an API key; paste the key into api_key and keep an environment variable name here".into()
                    } else {
                        "api_key_env must be an environment variable name such as OPENAI_API_KEY (letters, digits and '_', not starting with a digit)".into()
                    },
                });
            }
        }
        if let Some(key) = provider.api_key.as_deref() {
            let trimmed = key.trim();
            if trimmed.len() > 4096 || trimmed.chars().any(char::is_whitespace) {
                errors.push(WaseemError::ConfigValidation {
                    field: format!("providers.{name}.api_key"),
                    message:
                        "api_key must be a single line of at most 4096 characters without spaces"
                            .into(),
                });
            }
        }
    }

    if config.canvas.enabled {
        let bind = config.canvas.bind.as_str();
        let loopback = matches!(bind, "loopback" | "localhost")
            || bind
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback());
        if !loopback {
            errors.push(WaseemError::ConfigValidation {
                field: "canvas.bind".into(),
                message: format!(
                    "Canvas preview server has no authentication and must bind to a loopback address (got {bind:?})"
                ),
            });
        }
    }

    // Port must be valid
    if config.gateway.port == 0 {
        errors.push(WaseemError::ConfigValidation {
            field: "gateway.port".into(),
            message: "Port must be > 0".into(),
        });
    }

    let selected = config
        .agents
        .model_aliases
        .get(&config.agent.model)
        .unwrap_or(&config.agent.model);
    if let Some(parsed) = waseemos_types::model::ModelId::parse(selected) {
        if waseemos_types::model::looks_like_api_key(&parsed.model) {
            errors.push(WaseemError::ConfigValidation {
                field: "agent.model".into(),
                message: "agent.model looks like an API key; paste keys into providers.<name>.api_key and select a real model".into(),
            });
        }
    } else {
        errors.push(WaseemError::ConfigValidation {
            field: "agent.model".into(),
            message: "Model must use provider/model syntax or a configured alias".into(),
        });
    }
    for (alias, target) in &config.agents.model_aliases {
        let key_shaped = waseemos_types::model::ModelId::parse(target)
            .is_some_and(|parsed| waseemos_types::model::looks_like_api_key(&parsed.model));
        if alias.trim().is_empty()
            || waseemos_types::model::ModelId::parse(target).is_none()
            || key_shaped
        {
            errors.push(WaseemError::ConfigValidation {
                field: "agents.model_aliases".into(),
                message: format!("Alias {alias:?} must select a valid provider/model"),
            });
        }
    }
    if config.agent.max_tokens == 0 {
        errors.push(WaseemError::ConfigValidation {
            field: "agent.max_tokens".into(),
            message: "Output-token limit must be greater than zero".into(),
        });
    }
    if !(1..=64).contains(&config.agents.defaults.max_concurrent_runs) {
        errors.push(WaseemError::ConfigValidation {
            field: "agents.defaults.max_concurrent_runs".into(),
            message: "Use 1..64 concurrent agent runs".into(),
        });
    }
    if !(1..=32).contains(&config.agents.defaults.max_concurrent_jobs) {
        errors.push(WaseemError::ConfigValidation {
            field: "agents.defaults.max_concurrent_jobs".into(),
            message: "Use 1..32 concurrent cron jobs".into(),
        });
    }
    for (field, valid, message) in [
        (
            "agent.max_rounds",
            (1..=256).contains(&config.agent.max_rounds),
            "Use 1..256 rounds",
        ),
        (
            "agent.context_tokens",
            (4096..=2_000_000).contains(&config.agent.context_tokens),
            "Use 4096..2000000 approximate input tokens",
        ),
        (
            "agent.response_timeout_secs",
            (10..=3600).contains(&config.agent.response_timeout_secs),
            "Use 10..3600 seconds per provider response",
        ),
    ] {
        if !valid {
            errors.push(WaseemError::ConfigValidation {
                field: field.into(),
                message: message.into(),
            });
        }
    }
    if let Some(mode) = config.gateway.auth.mode.as_deref() {
        if !matches!(mode, "none" | "token" | "password") {
            errors.push(WaseemError::ConfigValidation {
                field: "gateway.auth.mode".into(),
                message: "Use none, token or password".into(),
            });
        }
    }

    // Gateway bind must be valid
    let valid_binds = ["loopback", "0.0.0.0", "127.0.0.1", "localhost", "::1"];
    if !valid_binds.contains(&config.gateway.bind.as_str())
        && !config.gateway.bind.parse::<std::net::IpAddr>().is_ok()
    {
        errors.push(WaseemError::ConfigValidation {
            field: "gateway.bind".into(),
            message: format!(
                "Invalid bind address '{}'. Use 'loopback', '0.0.0.0', or a valid IP",
                config.gateway.bind
            ),
        });
    }

    // Media tools (`tools.media`) — validated even while disabled so a broken
    // config fails loudly before the operator flips `enabled` to true.
    let media = &config.tools.media;
    for (field, valid, message) in [
        (
            "tools.media.timeout_secs",
            (1..=3600).contains(&media.timeout_secs),
            "Use 1..3600 seconds per media command",
        ),
        (
            "tools.media.max_input_mb",
            (1..=2048).contains(&media.max_input_mb),
            "Use 1..2048 MiB maximum input size",
        ),
        (
            "tools.media.max_duration_secs",
            (1..=86_400).contains(&media.max_duration_secs),
            "Use 1..86400 seconds maximum input duration",
        ),
    ] {
        if !valid {
            errors.push(WaseemError::ConfigValidation {
                field: field.into(),
                message: message.into(),
            });
        }
    }
    for (field, value) in [
        ("tools.media.ffmpeg_path", media.ffmpeg_path.as_str()),
        ("tools.media.ffprobe_path", media.ffprobe_path.as_str()),
    ] {
        if value.trim().is_empty() {
            errors.push(WaseemError::ConfigValidation {
                field: field.into(),
                message: "Executable name or path must not be empty".into(),
            });
        }
    }
    let transcription = &media.transcription;
    match transcription.backend {
        crate::schema::MediaTranscriptionBackend::Hosted => {
            if transcription.api_key_env.trim().is_empty() {
                errors.push(WaseemError::ConfigValidation {
                    field: "tools.media.transcription.api_key_env".into(),
                    message: "Environment variable name for the API key must not be empty".into(),
                });
            }
            if !crate::schema::OPENAI_TRANSCRIPTION_MODELS.contains(&transcription.model.as_str()) {
                errors.push(WaseemError::ConfigValidation {
                    field: "tools.media.transcription.model".into(),
                    message: format!(
                        "Use one of: {}",
                        crate::schema::OPENAI_TRANSCRIPTION_MODELS.join(", ")
                    ),
                });
            }
            let base = transcription.base_url.trim();
            if !(base.starts_with("http://") || base.starts_with("https://")) {
                errors.push(WaseemError::ConfigValidation {
                    field: "tools.media.transcription.base_url".into(),
                    message: "Base URL must start with http:// or https://".into(),
                });
            }
        }
        crate::schema::MediaTranscriptionBackend::Local => {
            if transcription.local_executable.trim().is_empty() {
                errors.push(WaseemError::ConfigValidation {
                    field: "tools.media.transcription.local_executable".into(),
                    message: "Local whisper executable path must not be empty".into(),
                });
            }
            if transcription.local_model_path.trim().is_empty() {
                errors.push(WaseemError::ConfigValidation {
                    field: "tools.media.transcription.local_model_path".into(),
                    message: "Local whisper model file path must not be empty".into(),
                });
            }
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_is_valid() {
        let config = WaseemosConfig::default();
        assert!(validate_config(&config).is_ok());
    }

    #[test]
    fn invalid_port_zero() {
        let mut config = WaseemosConfig::default();
        config.gateway.port = 0;
        let errors = validate_config(&config).unwrap_err();
        assert!(!errors.is_empty());
    }

    #[test]
    fn invalid_model_format() {
        let mut config = WaseemosConfig::default();
        config.agent.model = "no-slash-here".into();
        let errors = validate_config(&config).unwrap_err();
        assert!(errors
            .iter()
            .any(|e| e.to_string().contains("provider/model")));
    }

    #[test]
    fn rejects_api_keys_pasted_into_model_or_env_fields() {
        let mut config = WaseemosConfig::default();
        config.agent.model = "openrouter/sk-or-v1-0123456789abcdef".into();
        let errors = validate_config(&config).unwrap_err();
        assert!(errors.iter().any(|error| error
            .to_string()
            .contains("agent.model looks like an API key")));

        let mut config = WaseemosConfig::default();
        config.providers.insert(
            "openai".into(),
            crate::schema::ProviderConfig {
                api_key_env: Some("gsk_abcdef123456".into()),
                ..Default::default()
            },
        );
        let errors = validate_config(&config).unwrap_err();
        assert!(errors
            .iter()
            .any(|error| error.to_string().contains("providers.openai.api_key_env")));

        let mut config = WaseemosConfig::default();
        config.providers.insert(
            "openai".into(),
            crate::schema::ProviderConfig {
                api_key_env: Some("not an env name".into()),
                ..Default::default()
            },
        );
        assert!(validate_config(&config).is_err());

        let mut config = WaseemosConfig::default();
        config.providers.insert(
            "groq".into(),
            crate::schema::ProviderConfig {
                api_key: Some("gsk_abcdef123456".into()),
                api_key_env: Some("GROQ_API_KEY".into()),
                ..Default::default()
            },
        );
        assert!(validate_config(&config).is_ok());

        let mut config = WaseemosConfig::default();
        config.router.candidates = vec!["openrouter/sk-or-v1-0123456789abcdef".into()];
        assert!(validate_config(&config).is_err());
    }

    #[test]
    fn validates_max_concurrent_runs_range() {
        for valid in [1usize, 2, 4, 64] {
            let mut config = WaseemosConfig::default();
            config.agents.defaults.max_concurrent_runs = valid;
            assert!(validate_config(&config).is_ok(), "{valid} should be valid");
        }
        for invalid in [0usize, 65, usize::MAX] {
            let mut config = WaseemosConfig::default();
            config.agents.defaults.max_concurrent_runs = invalid;
            let errors = validate_config(&config).unwrap_err();
            assert!(
                errors
                    .iter()
                    .any(|error| error.to_string().contains("max_concurrent_runs")),
                "{invalid} must be rejected"
            );
        }
    }

    #[test]
    fn validates_max_concurrent_jobs_range() {
        for valid in [1usize, 4, 32] {
            let mut config = WaseemosConfig::default();
            config.agents.defaults.max_concurrent_jobs = valid;
            assert!(validate_config(&config).is_ok(), "{valid} should be valid");
        }
        for invalid in [0usize, 33, usize::MAX] {
            let mut config = WaseemosConfig::default();
            config.agents.defaults.max_concurrent_jobs = invalid;
            let errors = validate_config(&config).unwrap_err();
            assert!(
                errors
                    .iter()
                    .any(|error| error.to_string().contains("max_concurrent_jobs")),
                "{invalid} must be rejected"
            );
        }
    }

    #[test]
    fn media_tools_default_disabled_and_config_validates() {
        let config = WaseemosConfig::default();
        assert!(!config.tools.media.enabled);
        assert!(validate_config(&config).is_ok());
    }

    #[test]
    fn media_tools_ranges_and_backends_are_validated() {
        let mut config = WaseemosConfig::default();
        config.tools.media.timeout_secs = 0;
        let errors = validate_config(&config).unwrap_err();
        assert!(errors
            .iter()
            .any(|error| error.to_string().contains("tools.media.timeout_secs")));

        let mut config = WaseemosConfig::default();
        config.tools.media.max_input_mb = 4096;
        assert!(validate_config(&config).is_err());

        let mut config = WaseemosConfig::default();
        config.tools.media.max_duration_secs = 0;
        assert!(validate_config(&config).is_err());

        let mut config = WaseemosConfig::default();
        config.tools.media.ffmpeg_path = "  ".into();
        assert!(validate_config(&config).is_err());

        let mut config = WaseemosConfig::default();
        config.tools.media.transcription.model = "whisper-large-v3".into();
        let errors = validate_config(&config).unwrap_err();
        assert!(errors
            .iter()
            .any(|error| error.to_string().contains("gpt-4o-transcribe")));

        let mut config = WaseemosConfig::default();
        config.tools.media.transcription.base_url = "ftp://example.test/v1".into();
        assert!(validate_config(&config).is_err());

        let mut config = WaseemosConfig::default();
        config.tools.media.transcription.api_key_env = "".into();
        assert!(validate_config(&config).is_err());

        let mut config = WaseemosConfig::default();
        config.tools.media.transcription.backend = crate::schema::MediaTranscriptionBackend::Local;
        config.tools.media.transcription.local_model_path = String::new();
        let errors = validate_config(&config).unwrap_err();
        assert!(errors
            .iter()
            .any(|error| error.to_string().contains("local_model_path")));

        config.tools.media.transcription.local_model_path = "models/ggml-tiny.bin".into();
        assert!(validate_config(&config).is_ok());

        let mut config = WaseemosConfig::default();
        config.tools.media.transcription.model = "gpt-4o-transcribe".into();
        assert!(validate_config(&config).is_ok());
    }
}

#[cfg(test)]
mod selector_tests {
    use super::*;
    #[test]
    fn validates_actual_model_ids_aliases_and_modes() {
        for invalid in ["", "openai/", "/model", " openai/model", "openai/ "] {
            let mut config = WaseemosConfig::default();
            config.agent.model = invalid.into();
            assert!(validate_config(&config).is_err(), "{invalid:?}");
        }
        let mut config = WaseemosConfig::default();
        config.agent.model = "quick".into();
        config
            .agents
            .model_aliases
            .insert("quick".into(), "ollama/qwen3:1.7b".into());
        assert!(validate_config(&config).is_ok());
        config.gateway.auth.mode = Some("tokne".into());
        assert!(validate_config(&config).is_err());
        config.gateway.auth.mode = None;
        config.agent.max_tokens = 0;
        assert!(validate_config(&config).is_err());
    }
}

#[cfg(test)]
mod webhook_config_tests {
    use super::*;

    #[test]
    fn webhook_base_path_rejects_route_collisions_and_pattern_syntax() {
        for invalid in [
            "/api",
            "/api/chat",
            "/api/health",
            "/ws",
            "/ws/sub",
            "/assets",
            "/assets/app.js",
            "/",
            "",
            "no-slash",
            "/trailing/",
            "/double//slash",
            "/webhook/{id}",
            "/webhook/*",
            "/web hook",
            "/hook?x=1",
        ] {
            let mut config = WaseemosConfig::default();
            config.webhooks.base_path = invalid.into();
            assert!(
                validate_config(&config).is_err(),
                "hostile base_path {invalid:?} must fail validate_config"
            );
        }
        for valid in ["/webhook", "/hooks", "/hooks/v1_webhook-2"] {
            let mut config = WaseemosConfig::default();
            config.webhooks.base_path = valid.into();
            assert!(
                validate_config(&config).is_ok(),
                "valid base_path {valid:?}"
            );
        }
    }

    #[test]
    fn webhook_numeric_bounds_enforced() {
        let mut c = WaseemosConfig::default();
        c.webhooks.rate_limit_per_minute = 0;
        assert!(validate_config(&c).is_err());
        c.webhooks.rate_limit_per_minute = 100_001;
        assert!(validate_config(&c).is_err());
        c.webhooks.rate_limit_per_minute = 60;

        c.webhooks.replay_window_secs = 0;
        assert!(validate_config(&c).is_err());
        c.webhooks.replay_window_secs = 86_401;
        assert!(validate_config(&c).is_err());
        c.webhooks.replay_window_secs = 300;

        c.webhooks.max_payload_size = 512;
        assert!(validate_config(&c).is_err());
        c.webhooks.max_payload_size = 51 * 1024 * 1024;
        assert!(validate_config(&c).is_err());
        c.webhooks.max_payload_size = 10 * 1024 * 1024;
        assert!(validate_config(&c).is_ok());
    }

    #[test]
    fn signal_reconnect_bounds_enforced() {
        let mut c = WaseemosConfig::default();
        assert!(validate_config(&c).is_ok());
        c.channels.signal.reconnect_delay_secs = 0;
        assert!(validate_config(&c).is_err());
        c.channels.signal.reconnect_delay_secs = 301;
        assert!(validate_config(&c).is_err());
        c.channels.signal.reconnect_delay_secs = 2;
        assert!(validate_config(&c).is_ok());
        c.channels.signal.max_reconnect_attempts = 1001;
        assert!(validate_config(&c).is_err());
        c.channels.signal.max_reconnect_attempts = 0; // unlimited is valid
        assert!(validate_config(&c).is_ok());
    }

    #[test]
    fn webhooks_config_is_optional_in_json_and_defaults_applied() {
        let config: WaseemosConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(config.webhooks.base_path, "/webhook");
        assert!(validate_config(&config).is_ok());
    }
}
