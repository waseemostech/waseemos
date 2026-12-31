//! Async side effects for explicit terminal actions; render/input code never performs I/O.
use crate::{
    events::{Action, UiEvent},
    files,
};
use serde_json::{json, Value};
use std::{path::PathBuf, sync::Arc, time::Duration};
use tokio::sync::{mpsc, Mutex, RwLock};
use waseemos_config::WaseemosConfig;
use waseemos_gateway::{client::GatewayClient, service::GatewayService};
#[derive(Clone)]
pub struct Context {
    pub config: Arc<RwLock<WaseemosConfig>>,
    pub path: PathBuf,
    pub service: Arc<Mutex<Option<GatewayService>>>,
    pub tx: mpsc::Sender<UiEvent>,
}
impl Context {
    pub async fn client(&self) -> GatewayClient {
        GatewayClient::from_config(&*self.config.read().await)
    }
    pub async fn refresh_config(&self) -> Result<(), String> {
        let mut config = waseemos_config::io::load_config(&self.path).map_err(|e| e.to_string())?;
        waseemos_config::io::apply_env_overrides(&mut config);
        *self.config.write().await = config.clone();
        let _ = self.tx.send(UiEvent::Config(Box::new(config))).await;
        Ok(())
    }
    async fn rpc(&self, method: &str, params: Value) -> Result<Value, String> {
        tokio::time::timeout(
            Duration::from_secs(15),
            self.client().await.request(method, params),
        )
        .await
        .map_err(|_| "Gateway control request timed out")?
        .map_err(|e| e.to_string())
    }
    pub async fn execute(&self, action: Action) -> Result<String, String> {
        match action {
            Action::StartGateway => {
                let mut owned = self.service.lock().await;
                if owned.as_ref().is_some_and(GatewayService::is_running) {
                    return Ok("Owned gateway is already running".into());
                }
                if let Some(mut old) = owned.take() {
                    old.stop().await.map_err(|e| e.to_string())?;
                }
                self.refresh_config().await?;
                let config = self.config.read().await.clone();
                if tokio::time::timeout(
                    Duration::from_secs(2),
                    GatewayClient::from_config(&config).request("health", json!({})),
                )
                .await
                .is_ok_and(|v| v.is_ok())
                {
                    return Ok(
                        "Connected to the existing gateway; this terminal does not own its process"
                            .into(),
                    );
                }
                let service = GatewayService::start(
                    config,
                    self.path.clone(),
                    waseemos_config::paths::waseemos_home(),
                )
                .await
                .map_err(|e| e.to_string())?;
                let address = service.address;
                *owned = Some(service);
                Ok(format!(
                    "Gateway task started at {address}; live health check follows"
                ))
            }
            Action::StopGateway => {
                let mut owned = self.service.lock().await;
                if let Some(mut service) = owned.take() {
                    service.stop().await.map_err(|e| e.to_string())?;
                    return Ok("Owned gateway stopped and its server task exited".into());
                }
                self.rpc("gateway.stop", json!({})).await?;
                for _ in 0..30 {
                    if !tokio::time::timeout(
                        Duration::from_secs(1),
                        self.client().await.request("health", json!({})),
                    )
                    .await
                    .is_ok_and(|r| r.is_ok())
                    {
                        return Ok("Gateway accepted shutdown; endpoint is now offline".into());
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                Err("Gateway accepted shutdown but its endpoint is still reachable".into())
            }
            Action::ToggleWeb => {
                let config = self.config.read().await.clone();
                let status = self.rpc("gateway.status", json!({})).await;
                let enabled = !status
                    .as_ref()
                    .ok()
                    .and_then(|v| v["web_ui"].as_bool())
                    .unwrap_or(config.gateway.web_ui);
                if status.is_ok() {
                    self.rpc("webui.set", json!({"enabled":enabled})).await?;
                } else {
                    let settings = waseemos_gateway::settings::RuntimeSettings::new(
                        config,
                        Some(self.path.clone()),
                    );
                    settings
                        .set_web_ui(enabled)
                        .await
                        .map_err(|e| e.to_string())?;
                }
                self.refresh_config().await?;
                Ok(format!(
                    "Web UI {}",
                    if enabled { "enabled" } else { "disabled" }
                ))
            }
            Action::OpenWeb => {
                let config = self.config.read().await.clone();
                if !config.gateway.web_ui {
                    return Err("Web UI is disabled. F9 enables it.".into());
                }
                self.rpc("health", json!({})).await?;
                let host = match config.gateway.bind.as_str() {
                    "loopback" | "localhost" | "0.0.0.0" => "127.0.0.1",
                    "::" => "[::1]",
                    host => host,
                };
                let host = if host.contains(':') && !host.starts_with('[') {
                    format!("[{host}]")
                } else {
                    host.into()
                };
                let mut url = format!("http://{host}:{}", config.gateway.port);
                if let Some(secret) = config.gateway.auth.token.as_ref().or(config
                    .gateway
                    .auth
                    .password
                    .as_ref())
                {
                    use base64::Engine;
                    url.push_str("/#auth=");
                    url.push_str(&base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(secret));
                }
                waseemos_infra::open_url::open(&url)
                    .await
                    .map_err(|e| e.to_string())?;
                Ok("Opened the actual gateway in your browser".into())
            }
            Action::SaveProvider(form) => {
                let request = form.request();
                if self.rpc("health", json!({})).await.is_ok() {
                    self.rpc("providers.configure", request).await?;
                } else {
                    let settings = waseemos_gateway::settings::RuntimeSettings::new(
                        self.config.read().await.clone(),
                        Some(self.path.clone()),
                    );
                    settings
                        .configure_provider(&request)
                        .await
                        .map_err(|e| e.to_string())?;
                }
                self.refresh_config().await?;
                self.catalog().await;
                Ok(format!(
                    "Saved {} provider configuration; credential contents are hidden",
                    form.name
                ))
            }
            Action::RefreshProviders => {
                self.catalog().await;
                Ok("Provider configuration loaded".into())
            }
            Action::RefreshAdapters => {
                let value = self.rpc("adapters.slots.list", json!({})).await?;
                let _ = self.tx.send(UiEvent::Adapters(value)).await;
                Ok("Adapter status loaded from the gateway".into())
            }
            Action::SaveGateway(form) => {
                let mut owned = self.service.lock().await;
                let running = owned.as_ref().is_some_and(GatewayService::is_running);
                if !running && self.rpc("health", json!({})).await.is_ok() {
                    return Err(
                        "Stop the external gateway before changing its address or authentication"
                            .into(),
                    );
                }
                let disk =
                    waseemos_config::io::load_config(&self.path).map_err(|e| e.to_string())?;
                let config = form.apply(disk)?;
                waseemos_config::io::save_config(&self.path, &config).map_err(|e| e.to_string())?;
                if let Some(mut old) = owned.take() {
                    old.stop().await.map_err(|e| e.to_string())?;
                }
                *self.config.write().await = config.clone();
                let _ = self
                    .tx
                    .send(UiEvent::Config(Box::new(config.clone())))
                    .await;
                if running {
                    *owned = Some(
                        GatewayService::start(
                            config,
                            self.path.clone(),
                            waseemos_config::paths::waseemos_home(),
                        )
                        .await
                        .map_err(|e| e.to_string())?,
                    );
                }
                Ok("Gateway settings validated and saved".into())
            }
            Action::RefreshJobs => {
                self.jobs().await?;
                Ok("Loaded actual persisted scheduler jobs".into())
            }
            Action::RunJob(id) => {
                let queued = self.rpc("cron.run", json!({"job_id":id})).await?;
                self.jobs().await?;
                let run_id = queued["run_id"].as_str().unwrap_or("?");
                Ok(format!("Job queued by the scheduler (run {run_id})"))
            }
            Action::DeleteJob(id) => {
                let deleted = self.rpc("cron.delete", json!({"job_id":id})).await?;
                self.jobs().await?;
                if deleted["deleted"].as_bool() == Some(true) {
                    Ok("Job removed from persistent scheduler storage".into())
                } else {
                    Ok("Job was already deleted; refreshed the job list".into())
                }
            }
            Action::CreateJob {
                name,
                schedule,
                prompt,
            } => {
                // Validate locally with the same rules the scheduler applies.
                waseemos_gateway::cron_scheduler::CronJob::new(
                    name.clone(),
                    schedule.clone(),
                    prompt.clone(),
                )
                .map_err(|e| e.to_string())?;
                self.rpc(
                    "cron.create",
                    json!({"name": name, "schedule": schedule, "prompt": prompt}),
                )
                .await?;
                self.jobs().await?;
                Ok("Scheduled job created".into())
            }
            Action::Browse(path) | Action::OpenFile(path) => {
                let root = PathBuf::from(&self.config.read().await.agents.defaults.workspace);
                let (view, root) = tokio::task::spawn_blocking(move || {
                    let root = root.canonicalize().map_err(|error| error.to_string())?;
                    files::inspect(&root, &path).map(|view| (view, root))
                })
                .await
                .map_err(|e| e.to_string())??;
                let _ = self.tx.send(UiEvent::Files { view, root }).await;
                Ok("Opened actual workspace content".into())
            }
            Action::Attach(path) => {
                let root = PathBuf::from(&self.config.read().await.agents.defaults.workspace);
                let image = tokio::task::spawn_blocking(move || files::attachment(&root, &path))
                    .await
                    .map_err(|e| e.to_string())??;
                let _ = self.tx.send(UiEvent::Attachment(image)).await;
                Ok("Attached image bytes to the next message".into())
            }
            Action::ListSessions => {
                let value = self.rpc("sessions.list", json!({})).await?;
                let sessions: Vec<String> = value
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                let count = sessions.len();
                let _ = self.tx.send(UiEvent::Sessions(sessions)).await;
                Ok(if count == 0 {
                    "No stored sessions found".into()
                } else {
                    format!("Loaded {count} stored session(s); ↑ ↓ then Enter to resume")
                })
            }
            Action::LoadSession(session_id) => {
                let history = self
                    .rpc("sessions.history", json!({"session_id": session_id}))
                    .await?;
                let _ = self
                    .tx
                    .send(UiEvent::SessionLoaded {
                        session_id: session_id.clone(),
                        history,
                    })
                    .await;
                Ok(format!("Resumed session {session_id}"))
            }
            Action::CodexStatus => {
                let status = waseemos_providers::login::status()
                    .await
                    .unwrap_or_else(|e| e);
                let _ = self.tx.send(UiEvent::Codex(status.clone())).await;
                Ok(status)
            }
            Action::CodexLogin => {
                let status = waseemos_providers::login::login().await?;
                let _ = self.tx.send(UiEvent::Codex(status.clone())).await;
                Ok(status)
            }
            Action::Send => Err("Chat action must be handled by its owned streaming task".into()),
        }
    }
    async fn catalog(&self) {
        let value = match self.rpc("providers.list", json!({})).await {
            Ok(value) => value,
            Err(_) => {
                waseemos_gateway::settings::RuntimeSettings::new(
                    self.config.read().await.clone(),
                    None,
                )
                .provider_catalog(None)
                .await
            }
        };
        let _ = self.tx.send(UiEvent::Catalog(value)).await;
    }
    async fn jobs(&self) -> Result<(), String> {
        let value = self.rpc("cron.list", json!({})).await?;
        let _ = self.tx.send(UiEvent::Jobs(value)).await;
        Ok(())
    }
}
