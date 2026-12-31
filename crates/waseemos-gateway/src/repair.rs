//! Startup self-repair for configuration values pasted into the wrong field.
//!
//! A pasted API key in `agent.model` or `providers.<name>.api_key_env` makes
//! every agent run fail with provider errors that look unrelated to the key.
//! Instead of refusing to start, the gateway moves such values into the right
//! provider `api_key`, restores a valid environment variable name, picks a real
//! model (cached, live-discovered, local Ollama, or OpenRouter's `auto` router)
//! and persists the repaired file with a `.pre-repair.bak` copy next to it.
//! Secret values are never written to logs or repair messages.

use std::path::Path;
use waseemos_config::{schema::ProviderConfig, WaseemosConfig};
use waseemos_providers::{discovery, quota::QuotaRouter};
use waseemos_types::{
    model::{is_env_var_name, looks_like_api_key, ModelId},
    WaseemError,
};

fn default_env(provider: &str) -> String {
    if let Some(preset) = discovery::preset(provider) {
        return preset.api_key_env.to_owned();
    }
    match provider {
        "anthropic" => "ANTHROPIC_API_KEY".into(),
        "google" | "gemini" => "GEMINI_API_KEY".into(),
        "ollama" => "OLLAMA_API_KEY".into(),
        "bedrock" => String::new(),
        other => format!("{}_API_KEY", other.replace('-', "_").to_ascii_uppercase()),
    }
}

fn apply_preset_defaults(provider: &mut ProviderConfig, preset: &discovery::ProviderPreset) {
    if provider
        .base_url
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .is_empty()
    {
        provider.base_url = Some(preset.base_url.to_owned());
    }
    if provider.api_format.is_none() {
        provider.api_format = Some(preset.api_format);
    }
    if provider.auth_required.is_none() {
        provider.auth_required = Some(preset.auth_required);
    }
    let env_valid = provider.api_key_env.as_deref().is_some_and(is_env_var_name);
    if !env_valid {
        provider.api_key_env = Some(preset.api_key_env.to_owned());
    }
}

/// Move a key-shaped value into `providers.<target>.api_key` unless that
/// provider already has a saved key. Returns true when the key was stored.
fn store_key(config: &mut WaseemosConfig, target: &str, key: &str) -> bool {
    let has_existing = config
        .providers
        .get(target)
        .and_then(|provider| provider.api_key.as_deref())
        .is_some_and(|value| !value.trim().is_empty());
    if has_existing {
        return false;
    }
    let preset = discovery::preset(target);
    let entry = config.providers.entry(target.to_owned()).or_default();
    entry.api_key = Some(key.to_owned());
    if let Some(preset) = preset {
        apply_preset_defaults(entry, preset);
    }
    true
}

/// Pick a real replacement model for a repaired provider. Order: persisted
/// catalog, live provider model list, local Ollama models, OpenRouter's
/// published `auto` router model. Returns a fully qualified `provider/model`.
async fn replacement_model(
    config: &WaseemosConfig,
    quota: &QuotaRouter,
    provider: &str,
) -> Option<String> {
    if let Some(first) = quota.cached_models(provider).into_iter().next() {
        return Some(format!("{provider}/{first}"));
    }
    let preset = discovery::preset(provider);
    let entry = config.providers.get(provider);
    let base_url = entry
        .and_then(|value| value.base_url.clone())
        .or_else(|| preset.map(|item| item.base_url.to_owned()));
    let format = entry
        .and_then(|value| value.api_format)
        .or_else(|| preset.map(|item| item.api_format));
    if let (Some(base_url), Some(format)) = (base_url, format) {
        let key = quota.resolve_provider_key(config, provider);
        if let Ok(models) =
            discovery::fetch_models(provider, &base_url, format, key.as_deref()).await
        {
            if let Some(first) = models.first().cloned() {
                quota.cache_models(provider, &models);
                return Some(format!("{provider}/{first}"));
            }
        }
    }
    if let Some(ollama) = config.providers.get("ollama") {
        let base = ollama
            .base_url
            .clone()
            .unwrap_or_else(|| "http://127.0.0.1:11434".into());
        if let Some(first) = waseemos_providers::ollama::installed_models(&base)
            .await
            .into_iter()
            .next()
        {
            return Some(format!("ollama/{first}"));
        }
    }
    // OpenRouter publishes a real router model named `auto`; it is listed by
    // the provider's own `/models` endpoint.
    (provider == "openrouter").then(|| "openrouter/auto".to_owned())
}

/// Repair key-shaped values in `config` in place. Returns human-readable
/// change descriptions (never key material); empty means nothing was wrong.
pub async fn repair_config(config: &mut WaseemosConfig, quota: &QuotaRouter) -> Vec<String> {
    let mut changes = Vec::new();

    // 1. `api_key_env` fields that hold a pasted key or a non-env value.
    let names: Vec<String> = config.providers.keys().cloned().collect();
    for name in names {
        let Some(raw) = config
            .providers
            .get(&name)
            .and_then(|provider| provider.api_key_env.clone())
        else {
            continue;
        };
        let value = raw.trim().to_owned();
        if value.is_empty() || is_env_var_name(&value) {
            continue;
        }
        let fallback_env = default_env(&name);
        if looks_like_api_key(&value) {
            let target = discovery::detect_preset(&value)
                .map(|preset| preset.name.to_owned())
                .unwrap_or_else(|| name.clone());
            let stored = store_key(config, &target, &value);
            if let Some(entry) = config.providers.get_mut(&name) {
                entry.api_key_env = (!fallback_env.is_empty()).then_some(fallback_env.clone());
            }
            if stored && target != name {
                changes.push(format!(
                    "moved a key pasted into providers.{name}.api_key_env to providers.{target}.api_key"
                ));
            } else if stored {
                changes.push(format!(
                    "moved a key pasted into providers.{name}.api_key_env to providers.{name}.api_key"
                ));
            } else {
                changes.push(format!(
                    "dropped a duplicate key pasted into providers.{name}.api_key_env; providers.{target} already has a saved key"
                ));
            }
        } else {
            if let Some(entry) = config.providers.get_mut(&name) {
                entry.api_key_env = (!fallback_env.is_empty()).then_some(fallback_env.clone());
            }
            changes.push(format!(
                "reset providers.{name}.api_key_env to a valid environment variable name"
            ));
        }
    }

    // 2. `agent.model` whose model part is an API key.
    if let Some(parsed) = ModelId::parse(&config.agent.model) {
        if looks_like_api_key(&parsed.model) {
            let key = parsed.model.clone();
            let target = discovery::detect_preset(&key)
                .map(|preset| preset.name.to_owned())
                .unwrap_or_else(|| parsed.provider.clone());
            let stored = store_key(config, &target, &key);
            match replacement_model(config, quota, &target).await {
                Some(replacement) => {
                    config.agent.model = replacement.clone();
                    changes.push(format!(
                        "moved the API key out of agent.model into providers.{target}.api_key{} and selected {replacement}",
                        if stored { "" } else { " (kept the existing saved key)" }
                    ));
                }
                None => {
                    changes.push(format!(
                        "moved the API key out of agent.model into providers.{target}.api_key; no replacement model could be discovered yet, select one in the Web UI"
                    ));
                    config.agent.model = format!("{target}/auto");
                }
            }
        }
    }

    // 3. Router candidates / fallback and aliases that are key-shaped.
    let before = config.router.candidates.len();
    config.router.candidates.retain(|candidate| {
        !ModelId::parse(candidate).is_some_and(|parsed| looks_like_api_key(&parsed.model))
    });
    if config.router.candidates.len() != before {
        changes.push("removed key-shaped router.candidates entries".into());
    }
    if config
        .router
        .fallback
        .as_deref()
        .and_then(ModelId::parse)
        .is_some_and(|parsed| looks_like_api_key(&parsed.model))
    {
        config.router.fallback = None;
        changes.push("removed a key-shaped router.fallback entry".into());
    }
    let alias_before = config.agents.model_aliases.len();
    config.agents.model_aliases.retain(|_, target| {
        !ModelId::parse(target).is_some_and(|parsed| looks_like_api_key(&parsed.model))
    });
    if config.agents.model_aliases.len() != alias_before {
        changes.push("removed key-shaped agents.model_aliases entries".into());
    }

    changes
}

/// Persist a repaired configuration next to a `.pre-repair.bak` copy of the
/// previous file. Only repaired fields are written onto the on-disk config so
/// unrelated environment overrides are never baked into the file.
pub fn persist_repair(path: &Path, repaired: &WaseemosConfig) -> Result<(), WaseemError> {
    let mut disk = waseemos_config::io::load_config(path)?;
    if let Ok(bytes) = std::fs::read(path) {
        let mut backup = path.as_os_str().to_os_string();
        backup.push(".pre-repair.bak");
        std::fs::write(std::path::PathBuf::from(backup), bytes)?;
    }
    disk.agent.model = repaired.agent.model.clone();
    disk.providers = repaired.providers.clone();
    disk.router.candidates = repaired.router.candidates.clone();
    disk.router.fallback = repaired.router.fallback.clone();
    disk.agents.model_aliases = repaired.agents.model_aliases.clone();
    waseemos_config::io::save_config(path, &disk)
}

#[cfg(test)]
mod tests {
    use super::*;
    use waseemos_config::validation::validate_config;
    use waseemos_providers::quota::{QuotaRouter, Vault};

    fn quota_with_catalog(dir: &Path, provider: &str, models: &[&str]) -> QuotaRouter {
        let quota = QuotaRouter::new(Vault::ephemeral())
            .unwrap()
            .with_catalog(dir.join("model-catalog.json"));
        quota.cache_models(
            provider,
            &models
                .iter()
                .map(|model| (*model).to_owned())
                .collect::<Vec<_>>(),
        );
        quota
    }

    #[tokio::test]
    async fn repairs_key_pasted_into_model_and_env_fields() {
        let dir = tempfile::tempdir().unwrap();
        let quota = quota_with_catalog(
            dir.path(),
            "openrouter",
            &["nvidia/nemotron-3.5-lightning:free"],
        );
        let mut config = WaseemosConfig::default();
        config.agent.model = "openrouter/sk-or-v1-0123456789abcdef".into();
        config.providers.insert(
            "openrouter".into(),
            ProviderConfig {
                base_url: Some("https://openrouter.ai/api/v1".into()),
                api_format: Some(waseemos_types::model::ProviderKind::OpenAiCompatible),
                api_key_env: Some("OPENROUTER_API_KEY".into()),
                auth_required: Some(true),
                ..Default::default()
            },
        );
        config.providers.insert(
            "openai".into(),
            ProviderConfig {
                base_url: Some("https://api.openai.com/v1".into()),
                api_format: Some(waseemos_types::model::ProviderKind::OpenAiCompatible),
                api_key_env: Some("gsk_abcdef123456".into()),
                auth_required: Some(true),
                ..Default::default()
            },
        );
        assert!(validate_config(&config).is_err());

        let changes = repair_config(&mut config, &quota).await;
        assert_eq!(changes.len(), 2, "{changes:?}");
        assert_eq!(
            config.agent.model,
            "openrouter/nvidia/nemotron-3.5-lightning:free"
        );
        assert_eq!(
            config.providers["openrouter"].api_key.as_deref(),
            Some("sk-or-v1-0123456789abcdef")
        );
        assert_eq!(
            config.providers["openrouter"].api_key_env.as_deref(),
            Some("OPENROUTER_API_KEY")
        );
        assert_eq!(
            config.providers["groq"].api_key.as_deref(),
            Some("gsk_abcdef123456")
        );
        assert_eq!(
            config.providers["groq"].base_url.as_deref(),
            Some("https://api.groq.com/openai/v1")
        );
        assert_eq!(
            config.providers["openai"].api_key_env.as_deref(),
            Some("OPENAI_API_KEY")
        );
        assert!(
            validate_config(&config).is_ok(),
            "{:?}",
            validate_config(&config)
        );
        // No change message may contain key material.
        for change in &changes {
            assert!(!change.contains("sk-or-v1-0123456789abcdef"), "{change}");
            assert!(!change.contains("gsk_abcdef123456"), "{change}");
        }
        // A second pass is a no-op.
        assert!(repair_config(&mut config, &quota).await.is_empty());
    }

    #[tokio::test]
    async fn valid_configuration_is_left_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let quota = quota_with_catalog(dir.path(), "openrouter", &[]);
        let mut config = WaseemosConfig::default();
        config.agent.model = "ollama/qwen3:1.7b".into();
        let before = serde_json::to_value(&config).unwrap();
        assert!(repair_config(&mut config, &quota).await.is_empty());
        assert_eq!(serde_json::to_value(&config).unwrap(), before);
    }

    #[tokio::test]
    async fn persist_repair_writes_backup_and_repaired_values() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("waseemos.json");
        let mut config = WaseemosConfig::default();
        config.agent.model = "openrouter/sk-or-v1-0123456789abcdef".into();
        waseemos_config::io::save_config(&path, &config).unwrap();
        let quota = quota_with_catalog(
            dir.path(),
            "openrouter",
            &["nvidia/nemotron-3.5-lightning:free"],
        );
        assert!(!repair_config(&mut config, &quota).await.is_empty());
        persist_repair(&path, &config).unwrap();
        let reloaded = waseemos_config::io::load_config(&path).unwrap();
        assert_eq!(
            reloaded.agent.model,
            "openrouter/nvidia/nemotron-3.5-lightning:free"
        );
        assert_eq!(
            reloaded.providers["openrouter"].api_key.as_deref(),
            Some("sk-or-v1-0123456789abcdef")
        );
        let backup = dir.path().join("waseemos.json.pre-repair.bak");
        assert!(backup.exists());
        let original = waseemos_config::io::load_config(&backup).unwrap();
        assert_eq!(original.agent.model, "openrouter/sk-or-v1-0123456789abcdef");
    }
}
