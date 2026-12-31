//! Gateway application state and durable, serialized session execution.
use crate::auth::{assert_gateway_auth_configured, resolve_gateway_auth, ResolvedGatewayAuth};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, path::PathBuf, sync::Arc};
use tokio::sync::{mpsc, Mutex};
use waseemos_agent::{
    runner::{AgentEvent, AgentRunner},
    tools::ToolRegistry,
};
use waseemos_config::WaseemosConfig;
use waseemos_types::{
    channel::ChannelKind,
    session::{SessionKey, SessionState, ThinkingLevel},
    WaseemError,
};

pub struct GatewayState {
    adapter_data_dir: PathBuf,
    adapter_host: Arc<waseemos_adapters::wasm_host::WasmHost>,
    adapter_call_slots: Arc<tokio::sync::Semaphore>,
    image_slots: Arc<tokio::sync::Semaphore>,
    pub(crate) login: crate::login::LoginController,
    pub(crate) plugins: crate::plugins::PluginManager,
    pub settings: crate::settings::RuntimeSettings,
    pub(crate) web_ui: tokio::sync::watch::Sender<bool>,
    pub(crate) started: std::time::Instant,
    shutdown: tokio::sync::watch::Sender<bool>,
    pub config: WaseemosConfig,
    pub auth: ResolvedGatewayAuth,
    pub sessions: SessionStore,
    pub pairing: crate::pairing::ChannelPairing,
    pub channel_qr: Mutex<HashMap<ChannelKind, String>>,
    pub(crate) channel_event_tx: Mutex<Option<mpsc::Sender<waseemos_types::channel::ChannelEvent>>>,
    pub(crate) canvas_url: Mutex<Option<String>>,
    pub channels: waseemos_channels::ChannelManager,
    pub broadcast: Arc<crate::broadcast::BroadcastManager>,
    pub webhooks: crate::webhook::WebhookReceiver,
    tools: ToolRegistry,
    pub approvals: Arc<waseemos_infra::exec_approvals::ExecApprovals>,
    pub cron: crate::cron_scheduler::CronService,
    /// Per-session cooperative cancellation signals for active `agent.send` runs.
    /// Inserted at run start, removed at run end or when the run future is
    /// dropped (see `RunRegistration`); `agent.abort` sends `true`.
    pub(crate) run_cancel: std::sync::Mutex<HashMap<String, tokio::sync::watch::Sender<bool>>>,
    /// Per-session run serialization gates. Held for the duration of a run so
    /// two runs on the same session never interleave, while reads
    /// (`sessions.history`, `gateway.status`) stay unblocked.
    pub(crate) run_gate: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Global cap on concurrent agent runs across all sessions (`W-P1-02`).
    /// Initialized from `agents.defaults.max_concurrent_runs`; a permit is held
    /// for the lifetime of each run future and released on completion or drop.
    run_slots: Arc<tokio::sync::Semaphore>,
    /// Number of in-flight detached session writers (W-P0-02). Each run spawns
    /// one writer that owns the final durable save of its session (including the
    /// partial turn when the run future is dropped on shutdown/abort). Shutdown
    /// waits on `session_writers_idle` so those saves are not lost when the
    /// runtime exits.
    pub(crate) session_writers: Arc<std::sync::atomic::AtomicUsize>,
    /// Notified whenever a session writer finishes; paired with
    /// `GatewayState::wait_for_session_writers`.
    pub(crate) session_writers_idle: Arc<tokio::sync::Notify>,
    /// Free-tier encrypted key vault and quota-aware route selection (`W-P2-10`).
    pub quota: Arc<waseemos_providers::quota::QuotaRouter>,
}

/// Removes a session's run registration when the run future finishes or is
/// dropped (client disconnect, abort, timeout, shutdown), so `is_running`
/// never stays stuck `true` for an abandoned run.
struct RunRegistration<'a> {
    state: &'a GatewayState,
    id: String,
    sender: tokio::sync::watch::Sender<bool>,
}

impl Drop for RunRegistration<'_> {
    fn drop(&mut self) {
        self.state.end_run(&self.id, &self.sender);
    }
}

/// A run ended because the gateway is stopping; it did not fail on its own.
pub(crate) const SHUTTING_DOWN_ERROR: &str = "Gateway is shutting down";
/// A run ended because it was aborted (`agent.abort` or shutdown abort).
pub(crate) const RUN_ABORTED_ERROR: &str = "Run aborted by operator";

impl GatewayState {
    pub async fn new(config: WaseemosConfig, data_dir: PathBuf) -> Result<Arc<Self>, WaseemError> {
        Self::new_with_config_path(config, data_dir, None).await
    }
    pub async fn new_with_config_path(
        mut config: WaseemosConfig,
        data_dir: PathBuf,
        config_path: Option<PathBuf>,
    ) -> Result<Arc<Self>, WaseemError> {
        tokio::fs::create_dir_all(&data_dir).await?;
        // The vault works out of the box: `WASEEMOS_VAULT_PASSPHRASE` when set,
        // otherwise an owner-only local passphrase file in the data directory.
        let quota = Arc::new(
            waseemos_providers::quota::QuotaRouter::new(
                waseemos_providers::quota::Vault::open_local(&data_dir)
                    .unwrap_or_else(|_| waseemos_providers::quota::Vault::ephemeral()),
            )?
            .with_catalog(data_dir.join("model-catalog.json")),
        );
        // Self-repair values that were pasted into the wrong field (for example
        // an API key in `agent.model` or `api_key_env`) before validating.
        let repairs = crate::repair::repair_config(&mut config, &quota).await;
        if !repairs.is_empty() {
            for change in &repairs {
                tracing::warn!(change = %change, "Repaired invalid configuration value");
            }
            if let Some(path) = &config_path {
                if let Err(error) = crate::repair::persist_repair(path, &config) {
                    tracing::warn!(
                        %error,
                        path = %path.display(),
                        "Could not persist the repaired configuration file"
                    );
                }
            }
        }
        waseemos_config::validation::validate_config(&config).map_err(|errors| {
            WaseemError::Config(
                errors
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("; "),
            )
        })?;
        let auth = resolve_gateway_auth(
            config.gateway.auth.mode.clone(),
            config.gateway.auth.token.clone(),
            config.gateway.auth.password.clone(),
        );
        assert_gateway_auth_configured(&auth).map_err(|e| WaseemError::Config(e.into()))?;
        let mut tools = ToolRegistry::for_workspace(
            std::path::Path::new(&config.agents.defaults.workspace),
            config.browser.enabled,
        )?;
        let broadcast = Arc::new(crate::broadcast::BroadcastManager::new());
        let (approval_events_tx, mut approval_events_rx) =
            mpsc::unbounded_channel::<(String, serde_json::Value)>();
        let approvals = Arc::new(
            waseemos_infra::exec_approvals::ExecApprovals::new()
                .with_audit_log(data_dir.join("approvals-audit.jsonl"))
                .with_events(approval_events_tx),
        );
        {
            let broadcast = broadcast.clone();
            tokio::spawn(async move {
                while let Some((event, payload)) = approval_events_rx.recv().await {
                    // Never block the agent run on a slow client socket; clients
                    // can always call exec.approvals.list to resynchronize.
                    let _ = broadcast.broadcast(&event, payload, true, None).await;
                }
            });
        }
        tools.set_approvals(
            config
                .agent
                .exec_approval_required
                .then(|| approvals.clone()),
        );
        tools.configure(&config.agent, config.browser.enabled);
        tools.configure_media(&config.tools.media);
        let cron_secrets = config_redaction_secrets(&config);
        let cron = crate::cron_scheduler::CronService::with_options(
            data_dir.join("cron.db").to_string_lossy().as_ref(),
            config.agents.defaults.max_concurrent_jobs,
            cron_secrets,
            waseemos_config::env_compat::var(crate::cron_scheduler::SKIP_CRON_ENV)
                .unwrap_or_default()
                != "1",
        )?;
        let sessions = SessionStore::open_with_policy(
            data_dir.join("sessions"),
            config.gateway.session_corruption_policy,
        )
        .await?;
        let pairing = crate::pairing::ChannelPairing::open(data_dir.join("pairing.json")).await?;
        let max_concurrent_runs = config.agents.defaults.max_concurrent_runs;
        let adapter_host = Arc::new(
            waseemos_adapters::wasm_host::WasmHost::new(Default::default())
                .map_err(|error| WaseemError::Gateway(error.to_string()))?,
        );
        let webhook_receiver = crate::webhook::WebhookReceiver::open(
            config.webhooks.clone(),
            broadcast.clone(),
            data_dir.join("webhooks.db"),
        )
        .await?;
        let state = Arc::new_cyclic(move |weak: &std::sync::Weak<Self>| {
            let callback = weak.clone();
            let webhooks = webhook_receiver.with_delivery(Arc::new(move |session, prompt| {
                let callback = callback.clone();
                Box::pin(async move {
                    let state = callback
                        .upgrade()
                        .ok_or_else(|| WaseemError::Gateway("Gateway stopped".into()))?;
                    state.run_text(&session, &prompt, None).await
                })
            }));
            Self {
                adapter_data_dir: data_dir.clone(),
                adapter_host,
                adapter_call_slots: Arc::new(tokio::sync::Semaphore::new(4)),
                image_slots: Arc::new(tokio::sync::Semaphore::new(2)),
                login: Default::default(),
                plugins: crate::plugins::PluginManager::new(data_dir.join("plugins")),
                settings: crate::settings::RuntimeSettings::new(config.clone(), config_path),
                web_ui: tokio::sync::watch::channel(config.gateway.web_ui).0,
                started: std::time::Instant::now(),
                shutdown: tokio::sync::watch::channel(false).0,
                cron,
                tools,
                approvals,
                config,
                auth,
                sessions,
                pairing,
                channel_qr: Mutex::new(HashMap::new()),
                channel_event_tx: Mutex::new(None),
                canvas_url: Mutex::new(None),
                broadcast,
                webhooks,
                channels: waseemos_channels::ChannelManager::new(),
                run_cancel: std::sync::Mutex::new(HashMap::new()),
                run_gate: Mutex::new(HashMap::new()),
                run_slots: Arc::new(tokio::sync::Semaphore::new(max_concurrent_runs)),
                session_writers: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                session_writers_idle: Arc::new(tokio::sync::Notify::new()),
                quota: quota.clone(),
            }
        });
        Ok(state)
    }
    /// Configured global limit on concurrently executing agent runs.
    pub fn max_concurrent_runs(&self) -> usize {
        self.config.agents.defaults.max_concurrent_runs
    }
    /// Global run permits currently free (diagnostics/tests).
    pub fn available_run_slots(&self) -> usize {
        self.run_slots.available_permits()
    }

    /// Execute one approved WASI call without publishing adapter state as an
    /// active connection. The call is bounded, serialized through a four-slot
    /// admission limit, and authorized against the current durable trust DB.
    pub async fn run_wasm_adapter(
        &self,
        adapter_id: &str,
        version: &str,
        permission: &str,
        input: &serde_json::Value,
    ) -> Result<serde_json::Value, WaseemError> {
        if adapter_id.is_empty()
            || adapter_id.len() > 128
            || version.is_empty()
            || version.len() > 128
            || permission.is_empty()
            || permission.len() > 256
        {
            return Err(WaseemError::Config(
                "invalid adapter invocation identity or permission".into(),
            ));
        }
        let input = serde_json::to_vec(input)?;
        if input.len() > waseemos_adapters::wasm_host::MAX_WASM_REQUEST_BYTES {
            return Err(WaseemError::Config("adapter input exceeds 1 MiB".into()));
        }
        let permit = self
            .adapter_call_slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| WaseemError::Gateway("adapter call capacity is busy".into()))?;
        let package_root = self.adapter_data_dir.join("adapters").join("packages");
        let trust_path = self.adapter_data_dir.join("adapters").join("trust.db");
        let adapter_id = adapter_id.to_owned();
        let version = version.to_owned();
        let permission = permission.to_owned();
        let host = self.adapter_host.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let trust = waseemos_adapters::store::TrustStore::open(trust_path)
                .map_err(|error| WaseemError::Gateway(error.to_string()))?;
            let packages = waseemos_adapters::package_store::PackageStore::open(package_root)
                .map_err(|error| WaseemError::Gateway(error.to_string()))?;
            let (_, package) = packages
                .find_exact(&adapter_id, &version)
                .map_err(|error| WaseemError::Gateway(error.to_string()))?;
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(|error| WaseemError::Gateway(error.to_string()))?
                .as_secs();
            let output = host
                .invoke_loaded(&package, &trust, &permission, &input, now)
                .map_err(|error| WaseemError::Gateway(error.to_string()))?;
            serde_json::from_slice(&output).map_err(|error| {
                WaseemError::Gateway(format!("adapter returned invalid JSON: {error}"))
            })
        })
        .await
        .map_err(|error| WaseemError::Gateway(format!("adapter worker failed: {error}")))?
    }
    async fn session_gate(&self, id: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.run_gate
            .lock()
            .await
            .entry(id.to_owned())
            .or_default()
            .clone()
    }
    /// True when an `agent.send` run is currently active for `id`.
    pub async fn is_running(&self, id: &str) -> bool {
        self.run_cancel
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .contains_key(id)
    }
    /// Register a cancellation signal for a session run, returning a receiver
    /// that fires `true` when `agent.abort` is called or the gateway shuts down.
    fn begin_run(
        &self,
        id: &str,
    ) -> (
        tokio::sync::watch::Receiver<bool>,
        tokio::sync::watch::Sender<bool>,
    ) {
        let (tx, rx) = tokio::sync::watch::channel(false);
        self.run_cancel
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(id.to_owned(), tx.clone());
        (rx, tx)
    }
    fn end_run(&self, id: &str, sender: &tokio::sync::watch::Sender<bool>) {
        let mut runs = self
            .run_cancel
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if runs
            .get(id)
            .is_some_and(|current| current.same_channel(sender))
        {
            runs.remove(id);
        }
    }
    /// Signal an active run for `id` to abort cooperatively. Returns true if a
    /// run was active and has been signalled.
    pub async fn abort_session(&self, id: &str) -> bool {
        let guard = self
            .run_cancel
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(tx) = guard.get(id) {
            let _ = tx.send(true);
            true
        } else {
            false
        }
    }
    pub(crate) async fn abort_all_runs(&self) {
        {
            let guard = self
                .run_cancel
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            for tx in guard.values() {
                let _ = tx.send(true);
            }
        }
        // Each cancelled run drops its runner (closing the checkpoint channel)
        // and waits for its detached session writer to persist the finalized
        // partial turn. Waiting here as well guarantees `stop` does not return
        // before every in-flight session write is durable.
        let _ = self
            .wait_for_session_writers(std::time::Duration::from_secs(10))
            .await;
    }
    /// Wait, up to `timeout`, until every detached session writer has finished
    /// its final save. Returns `true` if all writers drained. New writers start
    /// from `run_message_inner`; shutdown calls this only after cancelling and
    /// stopping new runs, so this cannot be starved by fresh work.
    pub(crate) async fn wait_for_session_writers(&self, timeout: std::time::Duration) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            // Register the waiter before reading the counter; otherwise a
            // writer finishing between `load` and the first poll of `notified`
            // would issue `notify_waiters` with no waiter registered and leave
            // this task sleeping until the timeout.
            let mut notified = std::pin::pin!(self.session_writers_idle.notified());
            notified.as_mut().enable();
            let pending = self
                .session_writers
                .load(std::sync::atomic::Ordering::SeqCst);
            if pending == 0 {
                return true;
            }
            if tokio::time::timeout_at(deadline, notified.as_mut())
                .await
                .is_err()
            {
                return self
                    .session_writers
                    .load(std::sync::atomic::Ordering::SeqCst)
                    == 0;
            }
        }
    }
    pub fn web_ui_enabled(&self) -> bool {
        *self.web_ui.borrow()
    }
    pub(crate) async fn web_ui_disabled(&self) {
        let mut receiver = self.web_ui.subscribe();
        let _ = receiver.wait_for(|enabled| !*enabled).await;
    }
    pub(crate) fn begin_shutdown(&self) {
        self.shutdown.send_replace(true);
    }
    pub(crate) fn is_shutting_down(&self) -> bool {
        *self.shutdown.borrow()
    }
    pub(crate) async fn cancelled(&self) {
        let mut receiver = self.shutdown.subscribe();
        let _ = receiver.wait_for(|stopped| *stopped).await;
    }
    /// Access the shared tool registry (for session/shutdown resource cleanup).
    pub fn tools(&self) -> &ToolRegistry {
        &self.tools
    }
    pub async fn execution_directory(
        &self,
        input: &serde_json::Value,
    ) -> Result<PathBuf, WaseemError> {
        let config = self.settings.snapshot().await;
        let mut tools = self.tools.clone();
        tools.configure(&config.agent, config.browser.enabled);
        tools.configure_media(&config.tools.media);
        tools.execution_directory(input)
    }
    /// Construct a real channel adapter from live `ChannelsConfig`.
    /// Shared by startup (`start_channels`) and dynamic `channels.start` (`W-P1-16`).
    pub fn build_channel(
        kind: ChannelKind,
        c: &waseemos_config::schema::ChannelsConfig,
    ) -> Result<Box<dyn waseemos_channels::Channel>, WaseemError> {
        match kind {
            #[cfg(feature = "native-channels")]
            ChannelKind::Telegram => Ok(Box::new(waseemos_channels::TelegramChannel::new(
                c.telegram.clone(),
            ))),
            #[cfg(feature = "native-channels")]
            ChannelKind::Discord => Ok(Box::new(waseemos_channels::DiscordChannel::new(
                c.discord.clone(),
            ))),
            #[cfg(feature = "native-channels")]
            ChannelKind::Whatsapp => Ok(Box::new(
                waseemos_channels::WhatsAppChannel::from_schema_config(&c.whatsapp),
            )),
            ChannelKind::Slack => Ok(Box::new(waseemos_channels::SlackChannel::new(
                c.slack.clone(),
            ))),
            ChannelKind::Signal => Ok(Box::new(
                waseemos_channels::SignalChannel::from_schema_config(&c.signal),
            )),
            ChannelKind::BlueBubbles => Ok(Box::new(
                waseemos_channels::BlueBubblesChannel::from_schema_config(&c.bluebubbles),
            )),
            ChannelKind::Imessage => Ok(Box::new(waseemos_channels::IMessageChannel::new(
                c.imessage.clone(),
            ))),
            _ => Err(WaseemError::Config(format!(
                "Channel '{kind}' has no network adapter in this build"
            ))),
        }
    }

    pub async fn start_channels(
        &self,
        tx: mpsc::Sender<waseemos_types::channel::ChannelEvent>,
    ) -> Result<(), WaseemError> {
        *self.channel_event_tx.lock().await = Some(tx.clone());
        let c = self.settings.snapshot().await.channels;
        for kind in ChannelKind::ADAPTER_CHANNELS {
            if !c.is_enabled(kind) {
                continue;
            }
            if let Ok(adapter) = Self::build_channel(kind, &c) {
                self.channels.register(adapter).await;
            }
        }
        self.channels.start_all(tx).await
    }

    /// Dynamically start a configured channel adapter using the live gateway
    /// event loop sender (`W-P1-16`). Persists `enabled = true` only after `start()` succeeds.
    pub async fn start_channel(&self, kind: ChannelKind) -> Result<serde_json::Value, WaseemError> {
        if !kind.has_network_adapter() {
            return Err(WaseemError::Config(format!(
                "Channel '{kind}' has no network adapter in this build"
            )));
        }
        let tx = self
            .channel_event_tx
            .lock()
            .await
            .clone()
            .ok_or_else(|| WaseemError::Gateway("Gateway event loop not running".into()))?;
        if self.channels.is_connected(kind).await {
            return Ok(serde_json::json!({
                "channel": kind,
                "running": true,
                "already_running": true,
            }));
        }
        let mut channels_cfg = self.settings.snapshot().await.channels;
        if !self.channels.is_registered(kind).await {
            // Enable on the cloned config handed to the adapter constructor so
            // adapters checking `self.config.enabled` (like iMessage) start cleanly
            // without mutating persisted config before `start()` succeeds.
            channels_cfg.set_enabled(kind, true);
            let adapter = Self::build_channel(kind, &channels_cfg)?;
            self.channels.register(adapter).await;
        }
        self.channels.start_channel(kind, tx).await?;
        let persisted = self.settings.set_channel_enabled(kind, true).await?;
        Ok(serde_json::json!({
            "channel": kind,
            "running": true,
            "already_running": false,
            "persisted": persisted,
        }))
    }

    /// Stop a running channel adapter and persist `enabled = false` when backed
    /// by a writable config file (`W-P1-16`).
    pub async fn stop_channel(&self, kind: ChannelKind) -> Result<serde_json::Value, WaseemError> {
        if !kind.has_network_adapter() {
            return Err(WaseemError::Config(format!(
                "Channel '{kind}' has no network adapter in this build"
            )));
        }
        self.channels.stop_channel(kind).await?;
        let persisted = self.settings.set_channel_enabled(kind, false).await?;
        Ok(serde_json::json!({
            "channel": kind,
            "stopped": true,
            "persisted": persisted,
        }))
    }

    /// Log out and unlink a channel adapter (only supported by adapters whose
    /// `supports_logout()` returns `true`, such as WhatsApp).
    pub async fn logout_channel(
        &self,
        kind: ChannelKind,
    ) -> Result<serde_json::Value, WaseemError> {
        if !kind.has_network_adapter() {
            return Err(WaseemError::Config(format!(
                "Channel '{kind}' has no network adapter in this build"
            )));
        }
        self.channels.logout_channel(kind).await?;
        let persisted = self.settings.set_channel_enabled(kind, false).await?;
        Ok(serde_json::json!({
            "channel": kind,
            "logged_out": true,
            "persisted": persisted,
        }))
    }
    pub async fn run_text(
        &self,
        id: &str,
        message: &str,
        model: Option<&str>,
    ) -> Result<String, WaseemError> {
        self.run_text_with_images(id, message, model, None, &[])
            .await
    }

    /// Run one turn and return its streamed assistant text. Used by the HTTP
    /// chat endpoint and channel routing, which need the complete reply rather
    /// than live events.
    pub async fn run_text_with_images(
        &self,
        id: &str,
        message: &str,
        model: Option<&str>,
        thinking: Option<ThinkingLevel>,
        images: &[crate::image_input::ImageInput],
    ) -> Result<String, WaseemError> {
        let (tx, rx) = mpsc::channel(64);
        let run = self.run_message_with_images(id, message, model, thinking, images, tx);
        collect_text(run, rx).await
    }

    pub async fn run_message(
        &self,
        id: &str,
        message: &str,
        model: Option<&str>,
        thinking: Option<ThinkingLevel>,
        tx: mpsc::Sender<AgentEvent>,
    ) -> Result<(), WaseemError> {
        self.run_message_with_images(id, message, model, thinking, &[], tx)
            .await
    }
    pub async fn run_message_with_images(
        &self,
        id: &str,
        message: &str,
        model: Option<&str>,
        thinking: Option<ThinkingLevel>,
        images: &[crate::image_input::ImageInput],
        tx: mpsc::Sender<AgentEvent>,
    ) -> Result<(), WaseemError> {
        let operation = async {
            if !images.is_empty() {
                let permit = self
                    .image_slots
                    .clone()
                    .acquire_owned()
                    .await
                    .map_err(|e| WaseemError::Gateway(e.to_string()))?;
                let images = images.to_vec();
                tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    crate::image_input::validate(&images)
                })
                .await
                .map_err(|e| WaseemError::Agent(e.to_string()))??;
            }
            self.run_message_inner(id, message, model, thinking, images, tx)
                .await
        };
        use tracing::Instrument;
        let run_id = uuid::Uuid::new_v4().to_string();
        // Serialize runs per session without holding the session state lock, so
        // readers (`sessions.history`, status) stay responsive during a run.
        let gate = self.session_gate(id).await;
        let _gate_guard = gate.lock().await;
        // A run queued behind the per-session gate can be woken after the
        // gateway started shutting down. Reject it before it registers or
        // touches the provider so `gateway.stop` never leaves model work
        // starting after the shutdown sequence has passed this session.
        if self.is_shutting_down() {
            return Err(WaseemError::Gateway(SHUTTING_DOWN_ERROR.into()));
        }
        // Global run cap (W-P1-02): acquire immediately or reject fast with an
        // explicit overload error. Acquiring only after the per-session gate
        // means same-session turns queued behind an active run never consume
        // global capacity; dropping this future (disconnect/abort/shutdown)
        // releases the permit with no separate cleanup path.
        let _run_permit =
            self.run_slots.clone().try_acquire_owned().map_err(|_| {
                WaseemError::Overloaded("Maximum concurrent agent runs reached".into())
            })?;
        let (mut cancel_rx, cancel_sender) = self.begin_run(id);
        let _registration = RunRegistration {
            state: self,
            id: id.to_owned(),
            sender: cancel_sender,
        };
        // On cancellation `operation` is dropped, never polled to completion:
        // the runner is only woken by provider frames, consumer disconnect or
        // its response deadline, so keeping it alive would leave a hung
        // provider stream running until its deadline. Dropping `operation`
        // drops the runner and closes `checkpoint_tx`, which tells the detached
        // session writer to run `finalize_interrupted` (closing orphaned tool
        // calls and setting `interrupted = true`), atomically persist the final
        // state and clear `is_processing` in memory. We then wait (bounded) for
        // writers to drain before returning the cancellation error, so an
        // awaited cancel (operator abort, cron stop, gateway stop) never races
        // the durable save or the in-memory `is_processing` flag.
        async {
            enum RunEnd {
                Completed(Result<(), WaseemError>),
                Cancelled(WaseemError),
            }
            let started = std::time::Instant::now();
            let mut operation = Box::pin(operation);
            let mut shutdown = Box::pin(self.cancelled());
            let end = tokio::select! {
                biased;
                result = &mut operation => RunEnd::Completed(result),
                _ = &mut shutdown => {
                    RunEnd::Cancelled(WaseemError::Gateway(SHUTTING_DOWN_ERROR.into()))
                }
                changed = cancel_rx.changed(), if !*cancel_rx.borrow() => {
                    let _ = changed;
                    RunEnd::Cancelled(WaseemError::Agent(RUN_ABORTED_ERROR.into()))
                }
            };
            let result = match end {
                RunEnd::Completed(result) => result,
                RunEnd::Cancelled(reason) => {
                    drop(operation);
                    if !self
                        .wait_for_session_writers(std::time::Duration::from_secs(10))
                        .await
                    {
                        tracing::warn!(
                            "Session writer did not drain within 10s of run cancellation; last checkpoint is already on disk"
                        );
                    }
                    Err(reason)
                }
            };
            let elapsed_ms = started.elapsed().as_millis() as u64;
            match &result {
                Ok(()) => tracing::info!(elapsed_ms, "Agent run completed"),
                Err(error) => tracing::error!(
                    error_category = error.category(),
                    elapsed_ms,
                    "Agent run failed"
                ),
            }
            result
        }
        .instrument(tracing::info_span!("agent_run", %run_id))
        .await
    }
    async fn run_message_inner(
        &self,
        id: &str,
        message: &str,
        model: Option<&str>,
        thinking: Option<ThinkingLevel>,
        images: &[crate::image_input::ImageInput],
        tx: mpsc::Sender<AgentEvent>,
    ) -> Result<(), WaseemError> {
        if id.is_empty() || id.len() > 512 || message.trim().is_empty() {
            return Err(WaseemError::Agent(
                "Session and non-empty message are required".into(),
            ));
        }
        let config = self.settings.snapshot().await;
        let entry = self.sessions.get(id).await;
        let provider_key;
        let explicit_request_model = model.is_some();
        let route_primary;
        let route_active;
        let (mut working, provider, requested, was_interrupted) = {
            let session = entry.lock().await;
            let requested = model
                .or(session.model.as_deref())
                .unwrap_or(&config.agent.model);
            let requested = config
                .agents
                .model_aliases
                .get(requested)
                .map(String::as_str)
                .unwrap_or(requested)
                .to_owned();
            let route = self.quota.select_route(&config, &requested).await?;
            let model = route.model;
            let mut provider_config = config.clone();
            if let Some(key) = route.api_key {
                provider_config
                    .providers
                    .entry(model.provider.clone())
                    .or_default()
                    .api_key = Some(key);
            }
            if let Some(base_url) = route.base_url {
                provider_config
                    .providers
                    .entry(model.provider.clone())
                    .or_default()
                    .base_url = Some(base_url);
            }
            provider_config.agent.thinking = thinking
                .or(session.thinking_level)
                .or(provider_config.agent.thinking);
            // Automatic model switching: when the active model is rate-limited,
            // removed or the provider returns a retryable failure, try the next
            // ranked model of the same provider from the live model catalog.
            let fallbacks = self.quota.fallback_models(&model.provider, &model.model, 3);
            let routed =
                waseemos_providers::create_routed_provider(&provider_config, &model, &fallbacks)
                    .await?;
            provider_key = model.provider.clone();
            route_primary = model.clone();
            route_active = routed.active_handle();
            let provider = routed.into_provider();
            let mut working = session.clone();
            let was_interrupted = working.interrupted;
            working.model = Some(model.to_string());
            working.interrupted = false;
            if let Some(thinking) = thinking {
                working.thinking_level = Some(thinking);
            }
            (working, provider, requested, was_interrupted)
        };
        let mut tools = self.tools.clone();
        tools.configure(&config.agent, config.browser.enabled);
        tools.configure_media(&config.tools.media);
        tools.set_approvals(
            config
                .agent
                .exec_approval_required
                .then(|| self.approvals.clone()),
        );
        let mut skill_manager = waseemos_agent::skills::SkillsManager::new();
        skill_manager
            .load_skills(&config.agents.defaults.workspace)
            .await?;
        skill_manager.merge(self.plugins.enabled_skills().await?)?;
        skill_manager.validate()?;
        let skill_manager = Arc::new(skill_manager);
        // Reserve context for the conversation and tool results. The remaining
        // selection is also hard-capped by the shared 64 KiB skill budget.
        let skill_budget_bytes = (config.agent.context_tokens as usize / 3)
            .saturating_mul(4)
            .min(waseemos_agent::skills::MAX_SKILLS_PROMPT_BYTES);
        let skill_task = if was_interrupted {
            let previous = working
                .messages
                .iter()
                .rev()
                .find(|entry| entry.role == waseemos_types::message::MessageRole::User)
                .map(waseemos_types::message::ChatMessage::text_content)
                .unwrap_or_default();
            format!("Interrupted task context: {previous}\nContinuation request: {message}")
        } else {
            message.to_owned()
        };
        let skill_runtime = skill_manager.select_for_task(&skill_task, skill_budget_bytes)?;
        tools.register(Box::new(waseemos_agent::tools::skills::SkillsTool::new(
            skill_runtime.clone(),
        )));
        let mut params = waseemos_agent::system_prompt::SystemPromptParams {
            workspace_dir: config.agents.defaults.workspace.clone(),
            coding_mode: config.agent.coding_mode,
            access_description: Some(match config.agent.access {
                waseemos_config::schema::AgentAccess::Full => "Full host access under the current OS user. File tools may use absolute paths. Native shell and Windows desktop input are available when listed. No UAC elevation or administrator bypass is provided.",
                waseemos_config::schema::AgentAccess::Workspace => "File tools and command working directories are restricted to the workspace. Native shell commands still run with the current OS user's permissions; this mode is not an OS sandbox. Desktop control is disabled.",
            }.into()),
            tool_names: tools
                .definitions()
                .into_iter()
                .map(|tool| tool.name)
                .collect(),
            tool_summaries: tools
                .definitions()
                .into_iter()
                .map(|tool| (tool.name, tool.description))
                .collect(),
            runtime_info: Some(waseemos_agent::system_prompt::RuntimeInfo {
                model: Some(requested),
                channel: None,
            }),
            ..Default::default()
        };
        params.context_files = waseemos_agent::system_prompt::load_project_instructions(
            std::path::Path::new(&params.workspace_dir),
        )
        .await?;
        let prompt = waseemos_agent::system_prompt::build_agent_system_prompt(&params);
        // Incremental durable turn journaling (W-P0-02): a detached writer task
        // persists each checkpoint via atomic rename so executed tool side effects
        // are recorded even if the outer future is dropped (disconnect/Cancel/timeout).
        // The session state lock is NOT held across the run; the writer owns the
        // final authoritative save and updates the in-memory entry when it ends.
        working.is_processing = true;
        entry.lock().await.is_processing = true;
        let (checkpoint_tx, mut checkpoint_rx) = mpsc::unbounded_channel::<SessionState>();
        let checkpoint_root = self.sessions.root.clone();
        let checkpoint_id = id.to_owned();
        let writer_entry = entry.clone();
        let writer_finished = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let finished_flag = writer_finished.clone();
        let initial_state = working.clone();
        // Register before spawning so shutdown never observes a gap between
        // the run future being dropped and its writer counting as in-flight.
        let writers = self.session_writers.clone();
        let writers_idle = self.session_writers_idle.clone();
        writers.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        struct InFlightWriter(
            Arc<std::sync::atomic::AtomicUsize>,
            Arc<tokio::sync::Notify>,
        );
        impl Drop for InFlightWriter {
            fn drop(&mut self) {
                self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                self.1.notify_waiters();
            }
        }
        let writer = tokio::spawn(async move {
            let _in_flight = InFlightWriter(writers, writers_idle);
            let mut last = initial_state;
            let is_cron_session = checkpoint_id.starts_with("cron:");
            while let Some(mut state) = checkpoint_rx.recv().await {
                // Cron sessions keep a bounded whole-turn window (W-P1-09) on
                // every checkpoint as well as the final save.
                if is_cron_session {
                    crate::cron_scheduler::trim_cron_session_messages(&mut state.messages);
                }
                last = state;
                let root = checkpoint_root.clone();
                let id = checkpoint_id.clone();
                let snapshot = last.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    SessionStore::save_blocking_at(&root, &id, &snapshot)
                })
                .await;
            }
            // The runner (and its checkpoint sender) is gone. If the outer run
            // future was dropped (disconnect / abort / timeout), `finished` is
            // still false: finalize the partial turn so orphaned tool calls are
            // closed with explicit cancellation results and in-memory state
            // converges with disk.
            if !finished_flag.load(std::sync::atomic::Ordering::SeqCst) {
                last.finalize_interrupted(
                    "Run was interrupted before this tool completed; execution may be incomplete. Inspect external state before retrying.",
                );
            } else {
                last.is_processing = false;
                last.last_active = chrono::Utc::now();
            }
            if is_cron_session {
                crate::cron_scheduler::trim_cron_session_messages(&mut last.messages);
            }
            let root = checkpoint_root.clone();
            let id = checkpoint_id.clone();
            let snapshot = last.clone();
            let _ = tokio::task::spawn_blocking(move || {
                SessionStore::save_blocking_at(&root, &id, &snapshot)
            })
            .await;
            *writer_entry.lock().await = last;
        });
        let mut runner = AgentRunner::new(provider, tools, working)
            .with_config(config.agent.clone())
            .with_skills(skill_runtime)
            .with_checkpoint(checkpoint_tx);
        let mut input = waseemos_types::message::ChatMessage::user(message);
        input.content.extend(crate::image_input::blocks(images));
        let result = runner.run_user_message(&prompt, input, tx).await;
        match &result {
            Ok(()) => {
                self.quota
                    .record_outcome(&provider_key, Some(200), None)
                    .await;
                let served = route_active.current();
                if served != route_primary && !explicit_request_model {
                    match self.settings.set_model(&served.to_string()).await {
                        Ok(()) => tracing::info!(
                            from = %route_primary,
                            to = %served,
                            "Automatic model switch persisted"
                        ),
                        Err(error) => tracing::warn!(
                            %error,
                            from = %route_primary,
                            to = %served,
                            "Automatic model switch could not be persisted"
                        ),
                    }
                }
            }
            Err(error) => {
                let text = error.to_string();
                let status =
                    if text.contains("API error (429)") || text.contains("rate_limit_exceeded") {
                        Some(429)
                    } else if text.contains("API error (401)") || text.contains("API error (403)") {
                        Some(401)
                    } else {
                        None
                    };
                if let Some(status) = status {
                    self.quota
                        .record_outcome(&provider_key, Some(status), None)
                        .await;
                }
            }
        }
        writer_finished.store(true, std::sync::atomic::Ordering::SeqCst);
        drop(runner);
        // Drain every checkpoint and the final authoritative save before returning.
        let _ = tokio::time::timeout(std::time::Duration::from_secs(10), writer).await;
        result
    }
}

/// Drive an agent run to completion while collecting its streamed assistant
/// text. `run` is dropped when the consumer future is dropped (client
/// disconnect), which triggers the same interrupted-turn finalization as any
/// other dropped run future.
pub async fn collect_text<F>(
    run: F,
    mut rx: mpsc::Receiver<AgentEvent>,
) -> Result<String, WaseemError>
where
    F: std::future::Future<Output = Result<(), WaseemError>>,
{
    tokio::pin!(run);
    let mut output = String::new();
    let mut open = true;
    loop {
        tokio::select! {
            result = &mut run => {
                result?;
                while let Ok(event) = rx.try_recv() {
                    if let AgentEvent::TextDelta(delta) = event {
                        output.push_str(&delta);
                    }
                }
                return Ok(output);
            }
            event = rx.recv(), if open => match event {
                Some(AgentEvent::TextDelta(delta)) => output.push_str(&delta),
                None => open = false,
                _ => {}
            },
        }
    }
}
#[derive(Serialize, Deserialize)]
struct StoredSession {
    #[serde(default)]
    version: u32,
    id: String,
    state: SessionState,
}
/// Collect configured credential strings (provider keys, channel tokens,
/// gateway password/token) so cron run errors can be scrubbed of them.
fn config_redaction_secrets(config: &WaseemosConfig) -> Vec<String> {
    fn walk(value: &serde_json::Value, out: &mut Vec<String>) {
        match value {
            serde_json::Value::Object(map) => {
                for (key, child) in map {
                    if waseemos_utils::secrets::SECRET_FIELD_NAMES.contains(&key.as_str()) {
                        if let Some(secret) = child.as_str().filter(|s| !s.trim().is_empty()) {
                            out.push(secret.to_string());
                        }
                    }
                    walk(child, out);
                }
            }
            serde_json::Value::Array(items) => {
                for item in items {
                    walk(item, out);
                }
            }
            _ => {}
        }
    }
    let mut secrets = Vec::new();
    if let Ok(value) = serde_json::to_value(config) {
        walk(&value, &mut secrets);
    }
    secrets.sort();
    secrets.dedup();
    secrets
}

/// Derive the persisted `SessionKey` for a gateway session id.
///
/// Channel-routed sessions use ids of the form `"{channel}:{target}"`
/// (`server.rs::route_message`), so their real originating channel and peer are
/// preserved in `SessionState.key`. Opaque gateway ids (webchat/HTTP clients,
/// cron jobs, webhook target sessions) keep the historical
/// `webchat:gateway:<id>` key so existing stored v2 sessions and
/// process/browser/approval owner identifiers stay stable.
fn session_key_for(id: &str) -> SessionKey {
    if let Some((channel, target)) = id.split_once(':') {
        if !target.is_empty() {
            if let Some(kind) = ChannelKind::from_name(channel) {
                return SessionKey::new(kind, target, "main");
            }
        }
    }
    SessionKey::new(ChannelKind::Webchat, "gateway", id)
}
#[derive(Debug)]
pub struct SessionStore {
    root: PathBuf,
    entries: Mutex<HashMap<String, Arc<Mutex<SessionState>>>>,
    quarantined: usize,
}
impl SessionStore {
    /// Number of corrupt/mismatched session files moved to `quarantine/` at open.
    pub fn quarantined_count(&self) -> usize {
        self.quarantined
    }
    pub async fn open(root: PathBuf) -> Result<Self, WaseemError> {
        Self::open_with_policy(
            root,
            waseemos_config::schema::SessionCorruptionPolicy::Quarantine,
        )
        .await
    }
    pub async fn open_with_policy(
        root: PathBuf,
        policy: waseemos_config::schema::SessionCorruptionPolicy,
    ) -> Result<Self, WaseemError> {
        tokio::fs::create_dir_all(&root).await?;
        let quarantine_root = root.join("quarantine");
        let mut entries = HashMap::new();
        let mut quarantined = 0usize;
        let mut files = tokio::fs::read_dir(&root).await?;
        while let Some(file) = files.next_entry().await? {
            let path = file.path();
            if !path.extension().is_some_and(|ext| ext == "json") {
                continue;
            }
            let reason: Option<String> = match tokio::fs::read(&path).await {
                Ok(bytes) => match serde_json::from_slice::<StoredSession>(&bytes) {
                    Ok(stored) if stored.version > 2 => Some(format!(
                        "unsupported session format version {}",
                        stored.version
                    )),
                    Ok(stored) => {
                        let expected_stem = format!("{:x}", Sha256::digest(stored.id.as_bytes()));
                        let actual_stem = path
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or_default();
                        // Only hash-named files (64 lowercase hex chars) are
                        // cross-checked against the embedded id; legacy plain
                        // filenames still load by their embedded id.
                        let is_hash_name = actual_stem.len() == 64
                            && actual_stem.bytes().all(|b| b.is_ascii_hexdigit());
                        if is_hash_name && actual_stem != expected_stem {
                            Some("embedded session id does not match filename hash".into())
                        } else {
                            let mut state = stored.state;
                            if stored.version < 2 && state.total_cost_usd == Some(0.0) {
                                state.total_cost_usd = None;
                            }
                            if state.is_processing {
                                let appended = state.finalize_interrupted(
                                    "Gateway restarted while this run was active; execution may be incomplete. Inspect external state before retrying.",
                                );
                                tracing::warn!(session = %stored.id, appended, "Finalized session interrupted by gateway restart");
                            }
                            entries.insert(stored.id, Arc::new(Mutex::new(state)));
                            None
                        }
                    }
                    Err(error) => Some(format!("invalid session JSON: {error}")),
                },
                Err(error) => Some(format!("unreadable session file: {error}")),
            };
            if let Some(reason) = reason {
                let display_path = path.display().to_string();
                match policy {
                    waseemos_config::schema::SessionCorruptionPolicy::FailClosed => {
                        return Err(WaseemError::Config(format!(
                            "Session file {display_path} rejected: {reason}"
                        )));
                    }
                    waseemos_config::schema::SessionCorruptionPolicy::Quarantine => {
                        tokio::fs::create_dir_all(&quarantine_root).await?;
                        let name = path
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("session.json");
                        let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%S%.3fZ");
                        let dest = quarantine_root.join(format!("{name}.{stamp}.quarantined"));
                        // Byte-identical atomic move; never rewrite or delete the original.
                        tokio::fs::rename(&path, &dest).await.map_err(|e| {
                            WaseemError::Config(format!(
                                "Failed to quarantine {display_path} ({reason}): {e}"
                            ))
                        })?;
                        quarantined += 1;
                        tracing::error!(
                            file = %display_path,
                            quarantined_to = %dest.display(),
                            %reason,
                            "Quarantined corrupt or incompatible session file"
                        );
                    }
                }
            }
        }
        if quarantined > 0 {
            tracing::warn!(quarantined, "Some session files were quarantined; inspect sessions/quarantine/ for manual recovery");
        }
        Ok(Self {
            root,
            entries: Mutex::new(entries),
            quarantined,
        })
    }
    pub async fn get(&self, id: &str) -> Arc<Mutex<SessionState>> {
        self.entries
            .lock()
            .await
            .entry(id.into())
            .or_insert_with(|| Arc::new(Mutex::new(SessionState::new(session_key_for(id)))))
            .clone()
    }
    pub async fn list(&self) -> Vec<String> {
        let mut ids = self
            .entries
            .lock()
            .await
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        ids.sort();
        ids
    }
    fn path(&self, id: &str) -> PathBuf {
        self.root
            .join(format!("{:x}.json", Sha256::digest(id.as_bytes())))
    }
    pub async fn save(&self, id: &str, state: &SessionState) -> Result<(), WaseemError> {
        let root = self.root.clone();
        let id = id.to_owned();
        let state = state.clone();
        tokio::task::spawn_blocking(move || Self::save_blocking_at(&root, &id, &state))
            .await
            .map_err(|e| WaseemError::Agent(e.to_string()))?
    }
    /// Synchronous atomic save used by both `save` and the RAII commit guard.
    pub fn save_blocking_at(
        root: &std::path::Path,
        id: &str,
        state: &SessionState,
    ) -> Result<(), WaseemError> {
        use std::io::Write;
        let data = serde_json::to_vec_pretty(&StoredSession {
            version: 2,
            id: id.into(),
            state: state.clone(),
        })?;
        let path = root.join(format!("{:x}.json", Sha256::digest(id.as_bytes())));
        let parent = path
            .parent()
            .ok_or_else(|| WaseemError::Config("Invalid session path".into()))?;
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        file.write_all(&data)?;
        file.as_file().sync_all()?;
        file.persist(&path).map_err(|e| WaseemError::Io(e.error))?;
        #[cfg(unix)]
        if let Ok(dir) = std::fs::File::open(parent) {
            let _ = dir.sync_all();
        }
        Ok(())
    }
    pub async fn delete(&self, id: &str) -> Result<Option<String>, WaseemError> {
        let mut entries = self.entries.lock().await;
        let Some(entry) = entries.get(id) else {
            return Ok(None);
        };
        let state = entry
            .try_lock()
            .map_err(|_| WaseemError::SessionWriteConflict(id.into()))?;
        let owner = state.key.canonical();
        let persisted = match tokio::fs::remove_file(self.path(id)).await {
            Ok(()) => true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => return Err(e.into()),
        };
        drop(state);
        entries.remove(id);
        Ok(persisted.then_some(owner))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_key_origin_tracks_channel_prefix_and_keeps_gateway_default() {
        assert_eq!(
            session_key_for("telegram:-100123456"),
            SessionKey::new(ChannelKind::Telegram, "-100123456", "main")
        );
        assert_eq!(
            session_key_for("telegram:-100123456").canonical(),
            "telegram:-100123456:main"
        );
        assert_eq!(
            session_key_for("discord:channel-77"),
            SessionKey::new(ChannelKind::Discord, "channel-77", "main")
        );
        assert_eq!(
            session_key_for("nextcloud-talk:room:42"),
            SessionKey::new(ChannelKind::NextcloudTalk, "room:42", "main")
        );
        for opaque in [
            "main",
            "approval-approve",
            "cron:nightly",
            "telegram:",
            "unknown:peer",
        ] {
            let key = session_key_for(opaque);
            assert_eq!(
                key,
                SessionKey::new(ChannelKind::Webchat, "gateway", opaque),
                "opaque id {opaque} must keep the historical gateway key"
            );
        }
    }

    #[tokio::test]
    async fn new_channel_session_gets_real_channel_origin_key() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::open(dir.path().into()).await.unwrap();
        let entry = store.get("whatsapp:+923001234567").await;
        let state = entry.lock().await;
        assert_eq!(state.key.channel, ChannelKind::Whatsapp);
        assert_eq!(state.key.peer_id, "+923001234567");
        assert_eq!(state.key.session_id, "main");
        assert_eq!(state.key.canonical(), "whatsapp:+923001234567:main");
    }

    #[tokio::test]
    async fn loads_pre_change_v2_session_fixture_from_disk_intact() {
        use waseemos_types::message::{ContentBlock, MessageRole};
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/session-v2-legacy.json");
        let bytes = std::fs::read(&fixture).unwrap();
        let parsed: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(parsed["version"], 2);
        let id = parsed["id"].as_str().unwrap();
        assert_eq!(id, "legacy-v2-fixture");
        let dir = tempfile::tempdir().unwrap();
        let name = format!("{:x}.json", Sha256::digest(id.as_bytes()));
        tokio::fs::write(dir.path().join(&name), &bytes)
            .await
            .unwrap();
        let store = SessionStore::open(dir.path().into()).await.unwrap();
        assert_eq!(store.quarantined_count(), 0);
        assert_eq!(store.list().await, vec![id]);
        let entry = store.get(id).await;
        let state = entry.lock().await;
        assert_eq!(
            state.key,
            SessionKey::new(ChannelKind::Webchat, "gateway", id)
        );
        assert_eq!(state.key.canonical(), "webchat:gateway:legacy-v2-fixture");
        assert_eq!(state.model.as_deref(), Some("openai/gpt-5"));
        assert_eq!(
            state.thinking_level,
            Some(waseemos_types::session::ThinkingLevel::Medium)
        );
        assert_eq!(state.total_tokens, 1840);
        assert_eq!(state.total_cost_usd, Some(0.0042));
        assert!(!state.is_processing);
        assert!(!state.interrupted);
        assert_eq!(state.messages.len(), 4);
        assert_eq!(state.messages[0].role, MessageRole::User);
        assert_eq!(state.messages[0].text_content(), "Check the deployment log");
        match &state.messages[1].content[..] {
            [ContentBlock::Thinking { thinking, .. }, ContentBlock::ToolUse {
                id: call_id,
                name,
                input,
                ..
            }, ContentBlock::Text { text }] => {
                assert_eq!(thinking, "Inspect logs first.");
                assert_eq!(call_id, "call_legacy_1");
                assert_eq!(name, "read");
                assert_eq!(input["path"], "deploy.log");
                assert_eq!(text, "Reading the log.");
            }
            other => panic!("unexpected assistant blocks: {other:?}"),
        }
        match &state.messages[2].content[..] {
            [ContentBlock::ToolResult {
                tool_use_id,
                content,
                is_error,
            }] => {
                assert_eq!(tool_use_id, "call_legacy_1");
                assert_eq!(content, "line one\nline two");
                assert!(!is_error);
            }
            other => panic!("unexpected tool blocks: {other:?}"),
        }
        assert_eq!(
            state.messages[3].text_content(),
            "Deployment finished cleanly."
        );
        let plan = state.work_plan.as_ref().expect("work plan preserved");
        assert_eq!(plan.steps.len(), 1);
        assert_eq!(plan.steps[0].description, "Read deploy log");
        assert_eq!(plan.steps[0].evidence, vec!["call_legacy_1"]);
        drop(state);
        drop(store);
        // Reopening must stay lossless and must not rewrite the file on load.
        let store = SessionStore::open(dir.path().into()).await.unwrap();
        assert_eq!(store.quarantined_count(), 0);
        assert_eq!(store.get(id).await.lock().await.messages.len(), 4);
        assert_eq!(
            tokio::fs::read(dir.path().join(&name)).await.unwrap(),
            bytes
        );
    }

    #[tokio::test]
    async fn legacy_zero_cost_is_unknown_and_future_formats_are_preserved() {
        let directory = tempfile::tempdir().unwrap();
        let state = SessionState::new(SessionKey::main(ChannelKind::Webchat, "legacy"));
        let mut legacy = serde_json::to_value(&state).unwrap();
        legacy["total_cost_usd"] = serde_json::json!(0.0);
        let path = directory.path().join("legacy.json");
        tokio::fs::write(
            &path,
            serde_json::to_vec(&serde_json::json!({"id":"legacy","state":legacy})).unwrap(),
        )
        .await
        .unwrap();
        let store = SessionStore::open(directory.path().into()).await.unwrap();
        assert!(store
            .get("legacy")
            .await
            .lock()
            .await
            .total_cost_usd
            .is_none());
        drop(store);
        let future =
            serde_json::to_vec(&serde_json::json!({"version":99,"id":"future","state":state}))
                .unwrap();
        tokio::fs::write(&path, &future).await.unwrap();
        let fail_closed = SessionStore::open_with_policy(
            directory.path().into(),
            waseemos_config::schema::SessionCorruptionPolicy::FailClosed,
        )
        .await
        .unwrap_err();
        assert!(fail_closed
            .to_string()
            .contains("unsupported session format version 99"));
        assert!(fail_closed
            .to_string()
            .contains(&path.display().to_string()));
        assert_eq!(tokio::fs::read(&path).await.unwrap(), future);

        // Default quarantine policy moves the bad file byte-identically and starts Ok.
        let store = SessionStore::open(directory.path().into()).await.unwrap();
        assert_eq!(store.quarantined_count(), 1);
        assert!(
            !path.exists(),
            "Corrupt file should be moved out of active sessions"
        );
        let qdir = directory.path().join("quarantine");
        let mut moved = tokio::fs::read_dir(&qdir).await.unwrap();
        let quarantined_file = moved.next_entry().await.unwrap().unwrap().path();
        assert_eq!(tokio::fs::read(&quarantined_file).await.unwrap(), future);
        assert!(store
            .get("legacy")
            .await
            .lock()
            .await
            .total_cost_usd
            .is_none());
    }

    #[tokio::test]
    async fn quarantine_isolates_corrupt_future_and_mismatched_files_byte_for_byte() {
        use waseemos_config::schema::SessionCorruptionPolicy;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("sessions");
        tokio::fs::create_dir_all(&root).await.unwrap();
        let state = SessionState::new(SessionKey::main(ChannelKind::Webchat, "ok"));
        let valid_id = "ok";
        let valid_name = format!("{:x}.json", Sha256::digest(valid_id.as_bytes()));
        let valid_bytes = serde_json::to_vec(&serde_json::json!({
            "version": 2, "id": valid_id, "state": state
        }))
        .unwrap();

        let corrupt = b"{\"version\":2,\"id\":\"trunc";
        let future_id = "future";
        let future_name = format!("{:x}.json", Sha256::digest(future_id.as_bytes()));
        let future_bytes = serde_json::to_vec(&serde_json::json!({
            "version": 99, "id": future_id, "state": state
        }))
        .unwrap();
        // Valid JSON whose embedded id does not match its filename hash.
        let mismatch_name = format!("{:x}.json", Sha256::digest(b"expected-other-id"));
        let mismatch_bytes = serde_json::to_vec(&serde_json::json!({
            "version": 2, "id": "actual-different-id", "state": state
        }))
        .unwrap();

        tokio::fs::write(root.join(&valid_name), &valid_bytes)
            .await
            .unwrap();
        tokio::fs::write(root.join("corrupt.json"), corrupt)
            .await
            .unwrap();
        tokio::fs::write(root.join(&future_name), &future_bytes)
            .await
            .unwrap();
        tokio::fs::write(root.join(&mismatch_name), &mismatch_bytes)
            .await
            .unwrap();

        let store =
            SessionStore::open_with_policy(root.clone(), SessionCorruptionPolicy::Quarantine)
                .await
                .unwrap();
        assert_eq!(store.quarantined_count(), 3);
        assert_eq!(store.list().await, vec!["ok"]);
        assert_eq!(
            tokio::fs::read(root.join(&valid_name)).await.unwrap(),
            valid_bytes
        );

        let mut qfiles = Vec::new();
        let mut entries = tokio::fs::read_dir(root.join("quarantine")).await.unwrap();
        while let Some(entry) = entries.next_entry().await.unwrap() {
            qfiles.push(tokio::fs::read(entry.path()).await.unwrap());
        }
        assert_eq!(qfiles.len(), 3);
        for bad in [
            corrupt.as_slice(),
            future_bytes.as_slice(),
            mismatch_bytes.as_slice(),
        ] {
            assert!(
                qfiles.iter().any(|bytes| bytes.as_slice() == bad),
                "Bad file not preserved byte-identically"
            );
        }
        assert!(!root.join(&future_name).exists());
        assert!(!root.join(&mismatch_name).exists());
        assert!(!root.join("corrupt.json").exists());

        drop(store);
        // Write a fresh corrupt file into active root to verify fail_closed names it.
        tokio::fs::write(root.join("fail-closed.json"), corrupt)
            .await
            .unwrap();
        let err = SessionStore::open_with_policy(root.clone(), SessionCorruptionPolicy::FailClosed)
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("fail-closed.json"),
            "Unexpected error: {err}"
        );
    }
    #[tokio::test]
    async fn saves_outside_identifiers_as_hashed_paths_and_reopens() {
        let dir = tempfile::tempdir().unwrap();
        let id = "../../outside:session";
        let store = SessionStore::open(dir.path().into()).await.unwrap();
        let entry = store.get(id).await;
        let mut state = entry.lock().await;
        state
            .messages
            .push(waseemos_types::message::ChatMessage::user("persist me"));
        store.save(id, &state).await.unwrap();
        drop(state);
        drop(store);
        let store = SessionStore::open(dir.path().into()).await.unwrap();
        assert_eq!(store.list().await, vec![id]);
        assert_eq!(
            store.get(id).await.lock().await.messages[0].text_content(),
            "persist me"
        );
        assert!(store.delete(id).await.unwrap().is_some());
    }
    #[tokio::test]
    async fn deleting_unknown_session_does_not_insert_a_phantom_entry() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::open(dir.path().into()).await.unwrap();
        let _ = store.get("stale-session").await;
        assert!(store.delete("stale-session").await.unwrap().is_none());
        assert!(store.list().await.is_empty());
    }
    #[tokio::test]
    async fn restart_finalizes_interrupted_session_and_closes_orphaned_tool_calls() {
        use waseemos_types::message::{ChatMessage, ContentBlock, MessageRole};
        let dir = tempfile::tempdir().unwrap();
        let mut state =
            waseemos_types::session::SessionState::new(waseemos_types::session::SessionKey::new(
                waseemos_types::channel::ChannelKind::Webchat,
                "gateway",
                "crashed",
            ));
        state.is_processing = true;
        state.messages.push(ChatMessage::user("do work"));
        state.messages.push(ChatMessage {
            role: MessageRole::Assistant,
            content: vec![
                ContentBlock::Text {
                    text: "partial".into(),
                },
                ContentBlock::ToolUse {
                    id: "call-1".into(),
                    name: "exec".into(),
                    input: serde_json::json!({"command":"echo hi"}),
                    thought_signature: None,
                },
            ],
            name: None,
            tool_call_id: None,
            tool_calls: Vec::new(),
            timestamp: None,
        });
        SessionStore::save_blocking_at(dir.path(), "crashed", &state).unwrap();
        let store = SessionStore::open(dir.path().into()).await.unwrap();
        let loaded = store.get("crashed").await;
        let loaded = loaded.lock().await;
        assert!(!loaded.is_processing);
        assert!(loaded.interrupted);
        assert_eq!(loaded.messages.len(), 3);
        match &loaded.messages[2].content[0] {
            ContentBlock::ToolResult {
                tool_use_id,
                is_error,
                content,
            } => {
                assert_eq!(tool_use_id, "call-1");
                assert!(is_error);
                assert!(content.contains("Gateway restarted"));
            }
            other => panic!("unexpected block: {other:?}"),
        }
    }
}
