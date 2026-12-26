//! Atomic provider/default-model settings shared by terminal and browser controls.
use serde_json::{json, Value};
use std::{collections::BTreeSet, path::PathBuf};
use tokio::sync::Mutex;
use waseemos_config::{schema::ProviderConfig, WaseemosConfig};
use waseemos_types::WaseemError;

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
    pub async fn provider_catalog(&self) -> Value {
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
            let key_configured = options
                .api_key
                .as_ref()
                .is_some_and(|key| !key.trim().is_empty())
                || (!environment.is_empty()
                    && std::env::var(&environment).is_ok_and(|key| !key.trim().is_empty()));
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
            if config.agent.model.starts_with(&format!("{name}/")) {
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
    use waseemos_types::channel::ChannelKind;
    match kind {
        ChannelKind::Whatsapp => channels.whatsapp.enabled = enabled,
        ChannelKind::Telegram => channels.telegram.enabled = enabled,
        ChannelKind::Discord => channels.discord.enabled = enabled,
        ChannelKind::Slack => channels.slack.enabled = enabled,
        ChannelKind::Signal => channels.signal.enabled = enabled,
        ChannelKind::Imessage => channels.imessage.enabled = enabled,
        ChannelKind::BlueBubbles => channels.bluebubbles.enabled = enabled,
        _ => {
            return Err(WaseemError::Config(format!(
                "Channel '{kind}' has no network adapter in this build"
            )))
        }
    }
    Ok(())
}
