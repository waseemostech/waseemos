//! Authenticated control operations; all values come from live runtime state.
use crate::runtime::GatewayState;
use serde_json::{json, Value};
use waseemos_types::WaseemError;
impl GatewayState {
    pub async fn status_snapshot(&self) -> Value {
        let ids = self.sessions.list().await;
        let mut tokens = 0u64;
        let mut messages = 0usize;
        let mut accounting_busy = false;
        for id in &ids {
            let entry = self.sessions.get(id).await;
            if let Ok(session) = entry.try_lock() {
                tokens = tokens.saturating_add(session.total_tokens);
                messages = messages.saturating_add(session.messages.len());
            } else {
                accounting_busy = true;
            };
        }
        let mut channels = Vec::new();
        for kind in self.channels.list_channels().await {
            channels
                .push(json!({"channel":kind,"connected":self.channels.is_connected(kind).await}));
        }
        let canvas_url = self.canvas_url.lock().await.clone();
        json!({"version":env!("CARGO_PKG_VERSION"),"uptime_secs":self.started.elapsed().as_secs(),"shutting_down":self.is_shutting_down(),"web_ui":self.web_ui_enabled(),"canvas_url":canvas_url,"sessions":ids.len(),"quarantined_sessions":self.sessions.quarantined_count(),"messages":if accounting_busy{None}else{Some(messages)},"reported_tokens":if accounting_busy{None}else{Some(tokens)},"accounting_busy":accounting_busy,"model":self.settings.snapshot().await.agent.model,"channels":channels})
    }
    pub async fn control_rpc(&self, method: &str, params: &Value) -> Result<Value, WaseemError> {
        match method {
            "agent.settings" => {
                let config = self.settings.snapshot().await;
                Ok(
                    json!({"agent":config.agent,"browser_enabled":config.browser.enabled,"applies_to":"next agent request"}),
                )
            }
            "agent.configure" => {
                self.settings.configure_agent(params).await?;
                Ok(json!({"saved":true,"applies_to":"next agent request"}))
            }
            "auth.status" | "auth.login" => {
                if params["provider"].as_str() != Some("codex") {
                    return Err(WaseemError::Config(
                        "Use supported provider API credentials or the official Codex login flow"
                            .into(),
                    ));
                }
                if method == "auth.status" {
                    Ok(self.login.status().await)
                } else {
                    self.login.start().await
                }
            }
            "gateway.status" => Ok(self.status_snapshot().await),
            "gateway.stop" => {
                self.abort_all_runs().await;
                self.begin_shutdown();
                Ok(json!({"shutdown_requested":true}))
            }
            "webui.set" => {
                let enabled = params["enabled"]
                    .as_bool()
                    .ok_or_else(|| WaseemError::Config("enabled must be boolean".into()))?;
                self.settings.set_web_ui(enabled).await?;
                self.web_ui.send_replace(enabled);
                Ok(json!({"enabled":enabled}))
            }
            "quota.list" => Ok(self.quota.overview(&self.settings.snapshot().await).await),
            "quota.set" => {
                let provider = params["provider"]
                    .as_str()
                    .ok_or_else(|| WaseemError::Config("provider is required".into()))?;
                let api_key = params["api_key"]
                    .as_str()
                    .ok_or_else(|| WaseemError::Config("api_key is required".into()))?;
                let entry = self.quota.set_key(provider, api_key)?;
                Ok(json!({"saved":true,"provider":entry.provider,"key_id":entry.key_id}))
            }
            "quota.remove" => {
                let provider = params["provider"]
                    .as_str()
                    .ok_or_else(|| WaseemError::Config("provider is required".into()))?;
                Ok(json!({"removed":self.quota.remove_key(provider)?}))
            }
            "quota.probe" => {
                let config = self.settings.snapshot().await;
                let snapshots = self.quota.probe_all(&config).await?;
                Ok(json!({"snapshots":snapshots}))
            }
            "providers.list" => Ok(self.settings.provider_catalog(Some(&self.quota)).await),
            "providers.configure" => {
                self.settings.configure_provider(params).await?;
                Ok(json!({"saved":true,"applies_to":"next agent request"}))
            }
            "providers.models" => self.settings.provider_models(params, &self.quota).await,
            "providers.autoconfigure" => {
                self.settings
                    .autoconfigure_provider(params, &self.quota)
                    .await
            }
            "plugins.list" => self.plugins.list().await,
            "plugins.catalog" => Ok(self.plugins.catalog().await),
            "plugins.install_pack" => {
                let name = params["name"]
                    .as_str()
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .ok_or_else(|| {
                        WaseemError::Config("name must be a bundled pack name".into())
                    })?;
                self.plugins.install_bundled(name).await
            }
            "plugins.install" => {
                let path = params["path"]
                    .as_str()
                    .filter(|path| !path.trim().is_empty())
                    .ok_or_else(|| {
                        WaseemError::Config("path must be a non-empty directory string".into())
                    })?;
                self.plugins.install(path).await
            }
            "plugins.install_git" => {
                let url = params["url"]
                    .as_str()
                    .filter(|url| !url.trim().is_empty())
                    .ok_or_else(|| {
                        WaseemError::Config("url must be a non-empty HTTPS Git URL".into())
                    })?;
                let reference = params["ref"].as_str();
                self.plugins.install_git(url, reference).await
            }
            "plugins.update_git" => {
                let name = params["name"]
                    .as_str()
                    .filter(|name| !name.trim().is_empty())
                    .ok_or_else(|| WaseemError::Config("name must be a non-empty string".into()))?;
                self.plugins.update_git(name).await
            }
            "plugins.set_enabled" => {
                let name = params["name"]
                    .as_str()
                    .ok_or_else(|| WaseemError::Config("name must be a string".into()))?;
                let enabled = params["enabled"]
                    .as_bool()
                    .ok_or_else(|| WaseemError::Config("enabled must be boolean".into()))?;
                self.plugins.set_enabled(name, enabled).await
            }
            "plugins.remove" => {
                let name = params["name"]
                    .as_str()
                    .ok_or_else(|| WaseemError::Config("name must be a string".into()))?;
                self.plugins.remove(name).await
            }
            _ => Err(WaseemError::Gateway(format!(
                "Unknown control method: {method}"
            ))),
        }
    }
}
