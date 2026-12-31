//! Quota-aware provider selection and runtime outcome tracking.
//!
//! Selection is conservative: unknown quota is usable, explicit rate-limit or
//! invalid-credential snapshots and active cooldowns are not. The configured
//! local fallback is used only when every remote candidate is unusable.

use super::{
    probe::{self, AuthStyle, ProbeSpec, QuotaSnapshot, QuotaStatus, PROBE_CATALOG},
    vault::{Vault, VaultEntry},
};
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};
use waseemos_config::WaseemosConfig;
use waseemos_types::{model::ModelId, WaseemError};

pub struct RouteDecision {
    pub model: ModelId,
    pub api_key: Option<String>,
    pub base_url: Option<String>,
}

pub struct QuotaRouter {
    vault: Mutex<Vault>,
    client: reqwest::Client,
    snapshots: tokio::sync::RwLock<BTreeMap<String, QuotaSnapshot>>,
    cooldowns: tokio::sync::RwLock<BTreeMap<String, u64>>,
    /// Live model lists fetched from provider APIs (best-first), persisted to
    /// `model-catalog.json` so automatic model failover survives a restart.
    models: Mutex<BTreeMap<String, Vec<String>>>,
    catalog_path: Option<std::path::PathBuf>,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Provider-listed free-tier model IDs: OpenRouter `:free`, Together `-free`.
fn is_free_tier_model(id: &str) -> bool {
    let lower = id.to_ascii_lowercase();
    lower.ends_with(":free") || lower.ends_with("-free")
}

impl QuotaRouter {
    pub fn new(vault: Vault) -> Result<Self, WaseemError> {
        Ok(Self {
            vault: Mutex::new(vault),
            client: probe::http_client()?,
            snapshots: tokio::sync::RwLock::new(BTreeMap::new()),
            cooldowns: tokio::sync::RwLock::new(BTreeMap::new()),
            models: Mutex::new(BTreeMap::new()),
            catalog_path: None,
        })
    }

    /// Load a persisted model catalog from `path` and persist future updates there.
    pub fn with_catalog(mut self, path: std::path::PathBuf) -> Self {
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Ok(loaded) = serde_json::from_str::<BTreeMap<String, Vec<String>>>(&text) {
                *self
                    .models
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = loaded;
            }
        }
        self.catalog_path = Some(path);
        self
    }

    fn persist_catalog(&self, catalog: &BTreeMap<String, Vec<String>>) {
        let Some(path) = &self.catalog_path else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let Ok(text) = serde_json::to_string_pretty(catalog) else {
            return;
        };
        let temporary = path.with_extension("json.tmp");
        if std::fs::write(&temporary, text).is_ok() {
            let _ = std::fs::rename(&temporary, path);
        }
    }

    /// Resolve an API key for `provider` from config, environment or vault.
    pub fn resolve_provider_key(&self, config: &WaseemosConfig, provider: &str) -> Option<String> {
        self.resolve_key(config, provider)
    }

    /// Remember the live model list fetched for a provider (best-first order).
    pub fn cache_models(&self, provider: &str, models: &[String]) {
        let mut catalog = self
            .models
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        catalog.insert(provider.to_owned(), models.to_vec());
        self.persist_catalog(&catalog);
    }

    /// Models last fetched for `provider` (best-first); empty when unknown.
    pub fn cached_models(&self, provider: &str) -> Vec<String> {
        self.models
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(provider)
            .cloned()
            .unwrap_or_default()
    }

    /// Up to `limit` fallback models for `provider`, excluding `exclude`.
    /// When `exclude` is a free-tier model (`:free` / `-free`), only other
    /// free-tier models are returned: failing over a free model to a paid one
    /// on a free-tier key only produces a misleading 402 "requires credits".
    /// When `exclude` is a paid model, free-tier models are tried first and
    /// the remaining ranked models after them, so a paid model that fails with
    /// 402 on a low-balance key still falls back to a model that runs.
    pub fn fallback_models(&self, provider: &str, exclude: &str, limit: usize) -> Vec<ModelId> {
        let free_only = is_free_tier_model(exclude);
        let catalog = self
            .models
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        catalog
            .get(provider)
            .map(|models| {
                let others = models.iter().filter(|model| model.as_str() != exclude);
                let (free, paid): (Vec<&String>, Vec<&String>) =
                    others.partition(|model| is_free_tier_model(model));
                let ordered = if free_only {
                    free
                } else {
                    free.into_iter().chain(paid).collect()
                };
                ordered
                    .into_iter()
                    .take(limit)
                    .map(|model| ModelId::new(provider, model.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn vault_entries(&self) -> Vec<VaultEntry> {
        self.vault
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entries()
    }

    pub fn set_key(&self, provider: &str, api_key: &str) -> Result<VaultEntry, WaseemError> {
        let mut vault = self
            .vault
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !vault.is_writable() {
            return Err(WaseemError::Config(format!(
                "Set {} before storing free-tier API keys",
                super::vault::VAULT_PASSPHRASE_ENV
            )));
        }
        vault.set(provider, api_key)?;
        vault.save()?;
        vault
            .entries()
            .into_iter()
            .find(|entry| entry.provider == provider)
            .ok_or_else(|| WaseemError::Config("Key was not stored".into()))
    }

    pub fn remove_key(&self, provider: &str) -> Result<bool, WaseemError> {
        let mut vault = self
            .vault
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let removed = vault.remove(provider);
        if removed {
            vault.save()?;
        }
        Ok(removed)
    }

    pub fn key_from_vault(&self, provider: &str) -> Option<String> {
        self.vault
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(provider)
            .map(str::to_owned)
    }

    /// Provider names that refer to the same credential (the quota catalog
    /// calls Google "gemini" while the provider preset is "google").
    fn key_aliases(provider: &str) -> Vec<&str> {
        match provider {
            "gemini" | "google" => vec!["google", "gemini"],
            other => vec![other],
        }
    }

    /// True when an encrypted vault key exists for `provider` (or its alias).
    pub fn has_vault_key(&self, provider: &str) -> bool {
        let vault = self
            .vault
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Self::key_aliases(provider)
            .into_iter()
            .any(|name| vault.get(name).is_some())
    }

    fn resolve_key(&self, config: &WaseemosConfig, provider: &str) -> Option<String> {
        let aliases = Self::key_aliases(provider);
        for name in &aliases {
            if let Some(key) = config
                .providers
                .get(*name)
                .and_then(|entry| entry.api_key.as_deref())
                .filter(|key| !key.trim().is_empty())
            {
                return Some(key.to_owned());
            }
        }
        // Prefer an explicit, valid `api_key_env` from the provider config;
        // fall back to the conventional `<PROVIDER>_API_KEY` name.
        let env_names: Vec<String> = aliases
            .iter()
            .map(|name| {
                config
                    .providers
                    .get(*name)
                    .and_then(|entry| entry.api_key_env.clone())
                    .filter(|env| waseemos_types::model::is_env_var_name(env))
                    .unwrap_or_else(|| {
                        let provider = if *name == "gemini" { "google" } else { name };
                        format!(
                            "{}_API_KEY",
                            provider.replace('-', "_").to_ascii_uppercase()
                        )
                    })
            })
            .collect();
        for env_name in env_names {
            if let Some(key) = std::env::var(&env_name)
                .ok()
                .filter(|key| !key.trim().is_empty())
            {
                return Some(key);
            }
        }
        self.key_from_vault(provider)
            .or_else(|| aliases.iter().find_map(|name| self.key_from_vault(name)))
    }

    fn probe_targets(
        &self,
        config: &WaseemosConfig,
    ) -> Vec<(String, String, AuthStyle, Option<String>)> {
        let mut targets = Vec::new();
        for spec in PROBE_CATALOG {
            let endpoint = match (
                spec.provider,
                config
                    .providers
                    .get(spec.provider)
                    .and_then(|p| p.base_url.as_deref()),
            ) {
                ("openrouter", Some(base)) => format!("{}/key", base.trim_end_matches('/')),
                ("openrouter", None) => spec.url.to_owned(),
                ("ollama", Some(base)) => format!("{}/api/tags", base.trim_end_matches('/')),
                ("ollama", None) => std::env::var("OLLAMA_HOST")
                    .ok()
                    .filter(|value| !value.trim().is_empty())
                    .map(|value| format!("{}/api/tags", value.trim_end_matches('/')))
                    .unwrap_or_else(|| spec.url.to_owned()),
                (_, Some(base)) => format!("{}/models", base.trim_end_matches('/')),
                (_, None) => spec.url.to_owned(),
            };
            let key = if spec.auth == AuthStyle::None {
                None
            } else {
                self.resolve_key(config, spec.provider)
            };
            targets.push((spec.provider.to_owned(), endpoint, spec.auth, key));
        }
        for candidate in &config.router.candidates {
            let Some(model) = ModelId::parse(candidate) else {
                continue;
            };
            if PROBE_CATALOG
                .iter()
                .any(|spec| spec.provider == model.provider)
            {
                continue;
            }
            if let Some(base) = config
                .providers
                .get(&model.provider)
                .and_then(|entry| entry.base_url.as_deref())
            {
                let endpoint = format!("{}/models", base.trim_end_matches('/'));
                let key = self.resolve_key(config, &model.provider);
                targets.push((model.provider, endpoint, AuthStyle::Bearer, key));
            }
        }
        targets
    }

    /// Probe all catalog and configured candidate endpoints concurrently (bounded to 4).
    pub async fn probe_all(
        &self,
        config: &WaseemosConfig,
    ) -> Result<Vec<QuotaSnapshot>, WaseemError> {
        let targets = self.probe_targets(config);
        let client = &self.client;
        let results: Vec<QuotaSnapshot> = futures_util::stream::iter(targets)
            .map(|(provider, endpoint, auth, key)| async move {
                probe::probe(client, &provider, &endpoint, auth, key.as_deref()).await
            })
            .buffer_unordered(4)
            .collect()
            .await;
        {
            let mut snapshots = self.snapshots.write().await;
            for snapshot in &results {
                snapshots.insert(snapshot.provider.clone(), snapshot.clone());
            }
        }
        Ok(results)
    }

    pub async fn snapshots(&self) -> Vec<QuotaSnapshot> {
        self.snapshots
            .read()
            .await
            .values()
            .cloned()
            .collect::<Vec<_>>()
    }

    /// Update health/cooldown from an actual provider HTTP response outcome.
    pub async fn record_outcome(
        &self,
        provider: &str,
        status: Option<u16>,
        retry_after_secs: Option<u64>,
    ) {
        let mut snapshots = self.snapshots.write().await;
        let mut cooldowns = self.cooldowns.write().await;
        match status {
            Some(429) => {
                let secs = retry_after_secs.unwrap_or(60).clamp(1, 900);
                cooldowns.insert(provider.to_owned(), now_secs().saturating_add(secs));
                if let Some(snapshot) = snapshots.get_mut(provider) {
                    snapshot.status = QuotaStatus::RateLimited;
                    snapshot.reset_secs = Some(secs);
                    snapshot.checked_at = now_secs();
                }
            }
            Some(401 | 403) => {
                cooldowns.remove(provider);
                if let Some(snapshot) = snapshots.get_mut(provider) {
                    snapshot.status = QuotaStatus::InvalidCredentials;
                    snapshot.checked_at = now_secs();
                }
            }
            Some(200..=299) => {
                cooldowns.remove(provider);
                if let Some(snapshot) = snapshots.get_mut(provider) {
                    snapshot.status = QuotaStatus::Healthy;
                    snapshot.checked_at = now_secs();
                }
            }
            _ => {}
        }
    }

    /// Resolve a model request into a concrete provider route, injecting a vault
    /// key only into the in-memory config copy when no config/env key exists.
    pub async fn select_route(
        &self,
        config: &WaseemosConfig,
        requested: &str,
    ) -> Result<RouteDecision, WaseemError> {
        let usable = |provider: &str| -> bool {
            let cooldown_expiry = self
                .cooldowns
                .try_read()
                .ok()
                .and_then(|map| map.get(provider).copied())
                .unwrap_or(0);
            if cooldown_expiry > now_secs() {
                return false;
            }
            self.snapshots
                .try_read()
                .ok()
                .and_then(|map| {
                    map.get(provider)
                        .map(|snapshot| snapshot.status.is_usable())
                })
                .unwrap_or(true)
        };
        let decision_for = |model: ModelId| -> RouteDecision {
            let key = self.resolve_key(config, &model.provider);
            let base_url = config
                .providers
                .get(&model.provider)
                .and_then(|entry| entry.base_url.clone());
            RouteDecision {
                model,
                api_key: key,
                base_url,
            }
        };
        if requested != "auto" {
            let model = ModelId::parse(requested)
                .ok_or_else(|| WaseemError::ModelNotFound(requested.to_owned()))?;
            return Ok(decision_for(model));
        }
        if !config.router.enabled {
            return Err(WaseemError::Config(
                "agent.model is 'auto' but router.enabled is false".into(),
            ));
        }
        if config.router.candidates.is_empty() {
            return Err(WaseemError::Config(
                "router.candidates must list at least one 'provider/model' for auto routing".into(),
            ));
        }
        let snapshots = self.snapshots.read().await;
        let mut ranked: Vec<(u8, i64, u64, String)> = Vec::new();
        for candidate in &config.router.candidates {
            let Some(model) = ModelId::parse(candidate) else {
                continue;
            };
            if !usable(&model.provider) {
                continue;
            }
            let snapshot = snapshots.get(&model.provider);
            let remaining_ratio = match snapshot {
                Some(snap) => match (snap.remaining_requests, snap.limit_requests) {
                    (Some(remaining), Some(limit)) if limit > 0 => {
                        ((remaining as f64 / limit as f64) * 1_000_000.0) as i64
                    }
                    _ => 1_000_000,
                },
                None => 1_000_000,
            };
            let latency = snapshot.map(|snap| snap.latency_ms).unwrap_or(u64::MAX / 2);
            // Lower score is better; prefer higher remaining quota then lower latency.
            ranked.push((0, -remaining_ratio, latency, candidate.clone()));
        }
        drop(snapshots);
        ranked.sort();
        if let Some((_, _, _, chosen)) = ranked.first() {
            let model = ModelId::parse(chosen)
                .ok_or_else(|| WaseemError::Config("Invalid router candidate".into()))?;
            return Ok(decision_for(model));
        }
        if let Some(fallback) = &config.router.fallback {
            let model = ModelId::parse(fallback)
                .ok_or_else(|| WaseemError::Config("Invalid router.fallback model".into()))?;
            let is_ollama = model.provider == "ollama";
            let mut decision = decision_for(model);
            if decision.base_url.is_none() && is_ollama {
                decision.base_url = std::env::var("OLLAMA_HOST")
                    .ok()
                    .filter(|v| !v.trim().is_empty());
            }
            return Ok(decision);
        }
        Err(WaseemError::Config(
            "All auto-routing candidates are unavailable and no router.fallback is configured"
                .into(),
        ))
    }

    /// Secret-free overview for `quota.list`.
    pub async fn overview(&self, config: &WaseemosConfig) -> Value {
        let catalog: Vec<Value> = PROBE_CATALOG
            .iter()
            .map(|spec: &ProbeSpec| {
                json!({
                    "provider": spec.provider,
                    "label": spec.label,
                    "console_url": spec.console_url,
                    "free_tier_available": spec.free_tier_available,
                    "endpoint": spec.url,
                })
            })
            .collect();
        let snapshots = self.snapshots().await;
        let route = if config.router.enabled {
            match self.select_route(config, "auto").await {
                Ok(decision) => {
                    json!({"model": decision.model.to_string(), "provider": decision.model.provider})
                }
                Err(error) => json!({"error": error.to_string()}),
            }
        } else {
            json!({"enabled": false})
        };
        json!({
            "router_enabled": config.router.enabled,
            "agent_model": config.agent.model,
            "catalog": catalog,
            "keys": self.vault_entries(),
            "snapshots": snapshots,
            "auto_route": route,
            "vault_env": super::vault::VAULT_PASSPHRASE_ENV,
            "vault_mode": if std::env::var(super::vault::VAULT_PASSPHRASE_ENV)
                .is_ok_and(|value| !value.trim().is_empty())
            {
                "env_passphrase"
            } else {
                "local_passphrase_file"
            },
        })
    }
}
