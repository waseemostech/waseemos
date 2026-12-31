//! Atomic provider/default-model settings shared by terminal and browser controls.
use serde_json::{json, Value};
use std::{collections::BTreeSet, path::PathBuf};
use tokio::sync::Mutex;
use waseemos_config::{schema::ProviderConfig, WaseemosConfig};
use waseemos_providers::{discovery, quota::QuotaRouter};
use waseemos_types::{
    model::{ModelId, ProviderKind},
    WaseemError,
};

pub struct RuntimeSettings {
    config: Mutex<WaseemosConfig>,
    path: Option<PathBuf>,
}
impl RuntimeSettings {
    pub fn new(config: WaseemosConfig, path: Option<PathBuf>) -> Self {
        Self {
            config: Mutex::new(config),
            path,
        }
    }
    pub async fn snapshot(&self) -> WaseemosConfig {
        self.config.lock().await.clone()
    }
    pub async fn configure_agent(&self, params: &Value) -> Result<(), WaseemError> {
        let fields = params["agent"]
            .as_object()
            .ok_or_else(|| WaseemError::Config("agent must be an object".into()))?;
        for field in fields.keys() {
            if !matches!(
                field.as_str(),
                "access"
                    | "coding_mode"
                    | "thinking"
                    | "max_tokens"
                    | "max_rounds"
                    | "context_tokens"
                    | "response_timeout_secs"
                    | "tool_allow"
                    | "tool_deny"
                    | "exec_approval_required"
            ) {
                return Err(WaseemError::Config(format!(
                    "Unknown agent setting: {field}"
                )));
            }
        }
        let browser = params
            .get("browser_enabled")
            .map(|v| {
                v.as_bool()
                    .ok_or_else(|| WaseemError::Config("browser_enabled must be boolean".into()))
            })
            .transpose()?;
        let mut current = self.config.lock().await;
        let mut updated = current.clone();
        let mut agent = serde_json::to_value(&updated.agent)?;
        for (key, value) in fields {
            agent[key] = value.clone();
        }
        updated.agent = serde_json::from_value(agent)?;
        if let Some(enabled) = browser {
            updated.browser.enabled = enabled;
        }
        waseemos_config::validation::validate_config(&updated).map_err(|errors| {
            WaseemError::Config(
                errors
                    .into_iter()
                    .map(|e| e.to_string())
                    .collect::<Vec<_>>()
                    .join("; "),
            )
        })?;
        let path = self.path.clone().ok_or_else(|| {
            WaseemError::Config("Gateway has no writable configuration origin".into())
        })?;
        let fields = fields.clone();
        tokio::task::spawn_blocking(move || {
            let mut disk = waseemos_config::io::load_config(&path)?;
            let mut agent = serde_json::to_value(&disk.agent)?;
            for (key, value) in fields {
                agent[&key] = value;
            }
            disk.agent = serde_json::from_value(agent)?;
            if let Some(enabled) = browser {
                disk.browser.enabled = enabled;
            }
            waseemos_config::io::save_config(&path, &disk)
        })
        .await
        .map_err(|e| WaseemError::Config(e.to_string()))??;
        *current = updated;
        Ok(())
    }
    async fn persist(
        &self,
        config: &WaseemosConfig,
        update_model: bool,
        update_web: bool,
    ) -> Result<(), WaseemError> {
        let path = self.path.clone().ok_or_else(|| WaseemError::Config("This gateway has no writable configuration origin; start it with an explicit config path".into()))?;
        let config = config.clone();
        tokio::task::spawn_blocking(move || {
            let mut disk = waseemos_config::io::load_config(&path)?;
            disk.providers = config.providers;
            if update_model {
                disk.agent.model = config.agent.model;
            }
            if update_web {
                disk.gateway.web_ui = config.gateway.web_ui;
            }
            waseemos_config::io::save_config(&path, &disk)
        })
        .await
        .map_err(|e| WaseemError::Config(e.to_string()))?
    }
    pub async fn set_web_ui(&self, enabled: bool) -> Result<(), WaseemError> {
        let mut current = self.config.lock().await;
        let mut updated = current.clone();
        updated.gateway.web_ui = enabled;
        self.persist(&updated, false, true).await?;
        *current = updated;
        Ok(())
    }
    /// Update `channels.<kind>.enabled` in live settings and, when the gateway
    /// was started with a writable config file, atomically persist it to disk.
    /// Returns `true` if persisted to disk, `false` if updated in memory only.
    pub async fn set_channel_enabled(
        &self,
        kind: waseemos_types::channel::ChannelKind,
        enabled: bool,
    ) -> Result<bool, WaseemError> {
        let mut current = self.config.lock().await;
        let mut updated = current.clone();
        apply_channel_enabled(&mut updated.channels, kind, enabled)?;
        let Some(path) = self.path.clone() else {
            *current = updated;
            return Ok(false);
        };
        tokio::task::spawn_blocking(move || {
            let mut disk = waseemos_config::io::load_config(&path)?;
            apply_channel_enabled(&mut disk.channels, kind, enabled)?;
            waseemos_config::io::save_config(&path, &disk)
        })
        .await
        .map_err(|e| WaseemError::Config(e.to_string()))??;
        *current = updated;
        Ok(true)
    }
    /// Persist a new default model (`agent.model`) after an automatic failover.
    pub async fn set_model(&self, model: &str) -> Result<(), WaseemError> {
        let model = model.trim();
        let Some(parsed) = ModelId::parse(model) else {
            return Err(WaseemError::Config(
                "Use provider/model for the selected model".into(),
            ));
        };
        if waseemos_types::model::looks_like_api_key(&parsed.model) {
            return Err(WaseemError::Config(
                "That value looks like an API key; paste keys into the provider API key field and select a real model".into(),
            ));
        }
        let mut current = self.config.lock().await;
        if current.agent.model == model {
            return Ok(());
        }
        let mut updated = current.clone();
        updated.agent.model = model.to_owned();
        self.persist(&updated, true, false).await?;
        *current = updated;
        Ok(())
    }

    /// Resolve provider details for live model discovery without persisting.
    fn discovery_target(
        config: &WaseemosConfig,
        provider: &str,
        base_url_override: Option<&str>,
    ) -> Result<(String, ProviderKind), WaseemError> {
        let preset = discovery::preset(provider);
        let configured = config.providers.get(provider);
        let base_url = base_url_override
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .or_else(|| configured.and_then(|entry| entry.base_url.clone()))
            .or_else(|| preset.map(|item| item.base_url.to_owned()))
            .ok_or_else(|| {
                WaseemError::Config(format!(
                    "Unknown provider '{provider}': choose a known provider or configure providers.{provider}.base_url first"
                ))
            })?;
        let format = configured
            .and_then(|entry| entry.api_format)
            .unwrap_or_else(|| match provider {
                "anthropic" => ProviderKind::Anthropic,
                "openai" => ProviderKind::OpenAiResponses,
                "google" | "gemini" => ProviderKind::Google,
                "ollama" => ProviderKind::Ollama,
                "bedrock" => ProviderKind::Bedrock,
                "codex" => ProviderKind::Codex,
                _ => preset
                    .map(|item| item.api_format)
                    .unwrap_or(ProviderKind::OpenAiCompatible),
            });
        Ok((base_url, format))
    }

    /// `providers.models`: fetch the live model list for one provider and
    /// remember it for automatic model failover. Never returns the key.
    pub async fn provider_models(
        &self,
        params: &Value,
        quota: &QuotaRouter,
    ) -> Result<Value, WaseemError> {
        let provider = params["provider"]
            .as_str()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .ok_or_else(|| WaseemError::Config("provider is required".into()))?;
        let config = self.snapshot().await;
        let (base_url, format) =
            Self::discovery_target(&config, provider, params["base_url"].as_str())?;
        let api_key = params["api_key"]
            .as_str()
            .map(str::trim)
            .filter(|key| !key.is_empty())
            .map(str::to_owned)
            .or_else(|| quota.resolve_provider_key(&config, provider));
        let models =
            discovery::fetch_models(provider, &base_url, format, api_key.as_deref()).await?;
        quota.cache_models(provider, &models);
        let recommended = discovery::pick_default(&models);
        Ok(json!({
            "provider": provider,
            "base_url": base_url,
            "api_format": format,
            "models": models,
            "recommended": recommended,
            "count": models.len(),
            "source": "live",
        }))
    }

    /// `providers.autoconfigure`: configure a provider from an API key alone.
    ///
    /// Detects the provider from the key shape (or accepts an explicit
    /// `provider`), fills base URL / wire protocol / env var from the preset,
    /// verifies the key against the provider's own model-list endpoint, picks
    /// the best (or requested) live model and persists `agent.model`.
    pub async fn autoconfigure_provider(
        &self,
        params: &Value,
        quota: &QuotaRouter,
    ) -> Result<Value, WaseemError> {
        let api_key = params["api_key"]
            .as_str()
            .map(str::trim)
            .unwrap_or_default()
            .to_owned();
        if api_key.len() > 4096 || api_key.chars().any(char::is_whitespace) {
            return Err(WaseemError::Config(
                "API key must be a single line without spaces".into(),
            ));
        }
        let requested_provider = params["provider"]
            .as_str()
            .map(str::trim)
            .filter(|name| !name.is_empty() && *name != "auto");
        let preset = match requested_provider {
            Some(name) => discovery::preset(name).ok_or_else(|| {
                WaseemError::Config(format!(
                    "Unknown provider '{name}': use a supported provider or the Advanced section for a custom endpoint"
                ))
            })?,
            None => {
                if api_key.is_empty() {
                    return Err(WaseemError::Config(
                        "Paste an API key to connect a provider".into(),
                    ));
                }
                discovery::detect_preset(&api_key).ok_or_else(|| {
                    WaseemError::Config(
                        "Could not detect the provider from this key shape. Pick the provider explicitly or use Advanced settings."
                            .into(),
                    )
                })?
            }
        };
        if preset.auth_required && api_key.is_empty() {
            return Err(WaseemError::Config(format!(
                "Paste your {} API key to connect",
                preset.label
            )));
        }
        let base_url = params["base_url"]
            .as_str()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| preset.base_url.to_owned());
        waseemos_providers::factory::validate_endpoint(
            &base_url,
            !api_key.is_empty() || preset.auth_required,
        )?;
        let key_option = (!api_key.is_empty()).then_some(api_key.as_str());
        let models =
            discovery::fetch_models(preset.name, &base_url, preset.api_format, key_option).await?;
        let explicit_model = params["model"]
            .as_str()
            .map(str::trim)
            .filter(|model| !model.is_empty());
        let chosen = match explicit_model {
            Some(model) => {
                if !models.iter().any(|item| item == model) {
                    return Err(WaseemError::Config(format!(
                        "Model '{model}' is not in the live {} model list ({} models available)",
                        preset.label,
                        models.len()
                    )));
                }
                model.to_owned()
            }
            None => discovery::pick_default(&models).ok_or_else(|| {
                WaseemError::Config(format!("{} returned no usable chat models", preset.label))
            })?,
        };
        let mut current = self.config.lock().await;
        let mut updated = current.clone();
        let mut value = serde_json::to_value(
            updated
                .providers
                .get(preset.name)
                .cloned()
                .unwrap_or_default(),
        )?;
        value["api_key"] = if api_key.is_empty() {
            serde_json::Value::Null
        } else {
            json!(api_key)
        };
        value["base_url"] = json!(base_url);
        value["api_format"] = serde_json::to_value(preset.api_format)?;
        value["api_key_env"] = json!(preset.api_key_env);
        value["auth_required"] = json!(preset.auth_required);
        let provider: ProviderConfig = serde_json::from_value(value)?;
        updated.providers.insert(preset.name.into(), provider);
        let qualified = format!("{}/{}", preset.name, chosen);
        updated.agent.model = qualified.clone();
        waseemos_config::validation::validate_config(&updated).map_err(|errors| {
            WaseemError::Config(
                errors
                    .into_iter()
                    .map(|error| error.to_string())
                    .collect::<Vec<_>>()
                    .join("; "),
            )
        })?;
        self.persist(&updated, true, false).await?;
        *current = updated;
        drop(current);
        quota.cache_models(preset.name, &models);
        Ok(json!({
            "saved": true,
            "provider": preset.name,
            "label": preset.label,
            "base_url": base_url,
            "api_format": preset.api_format,
            "model": qualified,
            "model_source": if explicit_model.is_some() { "requested" } else { "auto" },
            "recommended": discovery::pick_default(&models),
            "models": models,
            "count": models.len(),
            "applies_to": "next agent request",
        }))
    }

    pub async fn configure_provider(&self, params: &Value) -> Result<(), WaseemError> {
        let name = params["name"]
            .as_str()
            .filter(|name| {
                !name.is_empty()
                    && name.len() <= 64
                    && name
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            })
            .ok_or_else(|| {
                WaseemError::Config(
                    "Provider name must contain 1..64 letters, digits, hyphens or underscores"
                        .into(),
                )
            })?;
        let fields = params["provider"]
            .as_object()
            .ok_or_else(|| WaseemError::Config("provider must be an object".into()))?;
        let mut current = self.config.lock().await;
        let mut updated = current.clone();
        let mut value =
            serde_json::to_value(updated.providers.get(name).cloned().unwrap_or_default())?;
        for (field, value_new) in fields {
            if !matches!(
                field.as_str(),
                "base_url"
                    | "api_key"
                    | "api_key_env"
                    | "api_key_header"
                    | "auth_required"
                    | "api_format"
                    | "region"
                    | "request_options"
            ) {
                return Err(WaseemError::Config(format!(
                    "Unknown provider setting: {field}"
                )));
            }
            // Empty masked input means keep the saved key; explicit null removes it.
            if field == "api_key" && value_new.as_str() == Some("") {
                continue;
            }
            value[field] = value_new.clone();
        }
        let provider: ProviderConfig = serde_json::from_value(value)?;
        if let Some(url) = &provider.base_url {
            waseemos_providers::factory::validate_endpoint(
                url,
                provider.api_key.is_some() || provider.auth_required != Some(false),
            )?;
        }
        updated.providers.insert(name.into(), provider);
        if let Some(model) = params["model"].as_str() {
            let parsed = waseemos_types::model::ModelId::parse(model).ok_or_else(|| {
                WaseemError::Config("Use provider/model for the selected model".into())
            })?;
            if parsed.provider != name {
                return Err(WaseemError::Config(
                    "Selected model must belong to the configured provider".into(),
                ));
            }
            updated.agent.model = model.into();
        }
        waseemos_config::validation::validate_config(&updated).map_err(|errors| {
            WaseemError::Config(
                errors
                    .into_iter()
                    .map(|e| e.to_string())
                    .collect::<Vec<_>>()
                    .join("; "),
            )
        })?;
        self.persist(&updated, params["model"].is_string(), false)
            .await?;
        *current = updated;
        Ok(())
    }
    pub async fn provider_catalog(&self, quota: Option<&QuotaRouter>) -> Value {
        let config = self.snapshot().await;
        let mut names: BTreeSet<String> = [
            "anthropic",
            "openai",
            "google",
            "ollama",
            "bedrock",
            "codex",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        names.extend(
            waseemos_providers::COMPATIBLE_PROVIDERS
                .iter()
                .map(|p| p.name.into()),
        );
        names.extend(config.providers.keys().cloned());
        // Truthful account state for the CLI-delegated Codex provider.
        let codex_signed_in = waseemos_providers::login::status().await.is_ok();
        let mut rows = Vec::new();
        for name in names {
            let preset = waseemos_providers::COMPATIBLE_PROVIDERS
                .iter()
                .find(|p| p.name == name);
            let options = config.providers.get(&name).cloned().unwrap_or_default();
            let default_format = match name.as_str() {
                "anthropic" => "anthropic",
                "openai" => "openai-responses",
                "google" | "gemini" => "google",
                "ollama" => "ollama",
                "bedrock" => "bedrock",
                "codex" => "codex",
                _ => "openai-compatible",
            };
            let format = options
                .api_format
                .map(|format| serde_json::to_value(format).unwrap_or(Value::Null))
                .unwrap_or_else(|| json!(default_format));
            let base = options
                .base_url
                .clone()
                .or_else(|| preset.map(|preset| preset.base_url.into()))
                .unwrap_or_else(|| match name.as_str() {
                    "anthropic" => "https://api.anthropic.com".into(),
                    "google" | "gemini" => {
                        "https://generativelanguage.googleapis.com/v1beta".into()
                    }
                    "ollama" => "http://127.0.0.1:11434".into(),
                    _ => String::new(),
                });
            let environment = options
                .api_key_env
                .clone()
                .or_else(|| preset.map(|preset| preset.api_key_env.into()))
                .unwrap_or_else(|| match name.as_str() {
                    "google" | "gemini" => "GEMINI_API_KEY".into(),
                    "bedrock" | "codex" => String::new(), // AWS CLI / official Codex login use their own credential chains.
                    _ => format!("{}_API_KEY", name.to_uppercase().replace('-', "_")),
                });
            let stored_key = options
                .api_key
                .as_ref()
                .is_some_and(|key| !key.trim().is_empty());
            let env_key = !environment.is_empty()
                && std::env::var(&environment).is_ok_and(|key| !key.trim().is_empty());
            let vault_key = quota.is_some_and(|quota| quota.has_vault_key(&name));
            let key_configured = stored_key || env_key || vault_key;
            let key_source = if stored_key {
                "config"
            } else if env_key {
                "environment"
            } else if vault_key {
                "vault"
            } else {
                "none"
            };
            let auth_required = options.auth_required.unwrap_or_else(|| {
                preset.map_or(
                    !matches!(name.as_str(), "ollama" | "bedrock" | "codex"),
                    |p| p.auth_required,
                )
            });
            // Real model options for the UI select: qualified `provider/model`
            // IDs so picking a datalist entry is directly usable. Sources are
            // the active model plus live catalogs where one exists (official
            // Codex account cache, local Ollama /api/tags). Other providers
            // keep free entry; no model names are invented.
            let mut models: Vec<String> = Vec::new();
            let mut add_model = |model: String| {
                if !model.is_empty() && !models.contains(&model) {
                    models.push(model);
                }
            };
            let selected_model_is_valid = config.agent.model.starts_with(&format!("{name}/"))
                && ModelId::parse(&config.agent.model).is_some_and(|parsed| {
                    !waseemos_types::model::looks_like_api_key(&parsed.model)
                });
            if selected_model_is_valid {
                add_model(config.agent.model.clone());
            }
            match name.as_str() {
                "codex" => {
                    for slug in waseemos_providers::codex::account_models() {
                        add_model(format!("codex/{slug}"));
                    }
                }
                "ollama" => {
                    for model in waseemos_providers::ollama::installed_models(&base).await {
                        add_model(format!("ollama/{model}"));
                    }
                }
                _ => {}
            }
            rows.push(json!({
                "name": name, "base_url": base, "api_format": format,
                "auth_required": auth_required, "key_configured": key_configured,
                "key_source": key_source,
                "api_key_env": environment, "selected": config.agent.model.starts_with(&format!("{name}/")),
                "configured": config.providers.contains_key(&name),
                "account_signed_in": name == "codex" && codex_signed_in,
                "models": models
            }));
        }
        json!({"model":config.agent.model,"providers":rows})
    }
}

fn apply_channel_enabled(
    channels: &mut waseemos_config::schema::ChannelsConfig,
    kind: waseemos_types::channel::ChannelKind,
    enabled: bool,
) -> Result<(), WaseemError> {
    if channels.set_enabled(kind, enabled) {
        Ok(())
    } else {
        Err(WaseemError::Config(format!(
            "Channel '{kind}' has no network adapter in this build"
        )))
    }
}
