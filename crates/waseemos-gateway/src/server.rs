//! Gateway HTTP/WebSocket server and channel routing lifecycle.
use crate::{auth::ResolvedGatewayAuthMode, runtime::GatewayState};
use axum::{
    routing::{get, post},
    Router,
};
use std::{future::Future, net::IpAddr, sync::Arc};
use tokio::{net::TcpListener, sync::mpsc};
use waseemos_types::{
    channel::{ChannelEvent, ChannelEventKind, ChannelKind, OutboundMessage},
    session::DmPolicy,
    WaseemError,
};
pub struct GatewayServer;
impl GatewayServer {
    /// Canonical start path. Always acquires the exclusive data-dir lock before
    /// opening shared state (`W-P0-03`) and requires auth for non-loopback binds.
    pub async fn start_with_config_path(
        config: waseemos_config::WaseemosConfig,
        config_path: Option<std::path::PathBuf>,
    ) -> Result<(), WaseemError> {
        let host = match config.gateway.bind.as_str() {
            "loopback" | "localhost" => "127.0.0.1",
            host => host,
        }
        .to_owned();
        let port = config.gateway.port;
        let data_dir = waseemos_config::paths::waseemos_home();
        // Acquire the exclusive data-dir lock before any shared state is opened
        // (CronService::new creates cron.db immediately inside GatewayState).
        // This guard is held for the entire server lifetime so no second gateway
        // instance can overwrite session files or fire duplicate cron schedules.
        let _lock = waseemos_infra::gateway_lock::acquire_lock(&data_dir.join("gateway.lock"))?;
        let state = GatewayState::new_with_config_path(config, data_dir, config_path).await?;
        if !host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
            && state.auth.mode == ResolvedGatewayAuthMode::None
        {
            return Err(WaseemError::Config(
                "Network binding requires a gateway token or password".into(),
            ));
        }
        let listener = TcpListener::bind((host.as_str(), port)).await?;
        tracing::info!(address=%listener.local_addr()?,"Gateway listening");
        Self::serve(listener, state, async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
    }
    pub fn router(state: Arc<GatewayState>) -> Router {
        // Core HTTP/WS routes get an explicit 2 MiB body limit. Webhooks carry
        // their own default 10 MiB limit and are merged *after* this layer so a
        // future refactor cannot accidentally apply the core limit to webhooks.
        let core = Router::new()
            .route("/api/health", get(crate::http_handler::health_handler))
            .route("/ws", get(crate::ws_handler::ws_upgrade_handler))
            .route("/api/chat", post(crate::http_handler::chat_handler))
            .layer(axum::extract::DefaultBodyLimit::max(2 * 1024 * 1024));
        core.with_state(state.clone())
            .merge(state.webhooks.routes())
            .merge(waseemos_web::web_routes_with_gate(state.web_ui.subscribe()))
            .layer(axum::middleware::from_fn(
                crate::observability::trace_request,
            ))
    }
    pub async fn serve(
        listener: TcpListener,
        state: Arc<GatewayState>,
        shutdown: impl Future<Output = ()> + Send + 'static,
    ) -> Result<(), WaseemError> {
        if !listener.local_addr()?.ip().is_loopback()
            && state.auth.mode == ResolvedGatewayAuthMode::None
        {
            return Err(WaseemError::Config(
                "Network binding requires a gateway token or password".into(),
            ));
        }
        if state.is_shutting_down() {
            return Err(WaseemError::Gateway(
                "Cannot reuse a stopped gateway state".into(),
            ));
        }
        let (tx, mut rx) = mpsc::channel::<ChannelEvent>(128);
        let worker_state = state.clone();
        let mut workers = tokio::task::JoinSet::new();
        let mut canvas_host = if state.config.canvas.enabled {
            let bind_str = match state.config.canvas.bind.as_str() {
                "loopback" | "localhost" => "127.0.0.1",
                other => other,
            };
            let ip: IpAddr = bind_str.parse().map_err(|_| {
                WaseemError::Config(format!(
                    "Invalid canvas.bind address: {}",
                    state.config.canvas.bind
                ))
            })?;
            if !ip.is_loopback() {
                return Err(WaseemError::Config(
                    "Canvas preview server has no authentication and must bind to loopback".into(),
                ));
            }
            let root_dir = state
                .config
                .canvas
                .root
                .as_deref()
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| {
                    std::path::PathBuf::from(&state.config.agents.defaults.workspace).join("canvas")
                });
            let mut host = waseemos_web::CanvasHost::new(waseemos_web::CanvasHostConfig {
                root_dir,
                bind_addr: (ip, state.config.canvas.port).into(),
                live_reload: state.config.canvas.live_reload,
                base_path: "/canvas".into(),
            })
            .await
            .map_err(|e| WaseemError::Config(e.to_string()))?;
            let port = host
                .start()
                .await
                .map_err(|e| WaseemError::Gateway(e.to_string()))?;
            let url = host.url();
            tracing::info!(port, url = ?url, "Canvas live preview listening");
            *state.canvas_url.lock().await = url;
            Some(host)
        } else {
            None
        };
        workers.spawn(async move {
            while let Some(event) = rx.recv().await {
                match &event.kind {
                    ChannelEventKind::QrCode { data } => {
                        worker_state
                            .channel_qr
                            .lock()
                            .await
                            .insert(event.channel, data.clone());
                        tracing::info!(channel=%event.channel,"Channel pairing QR is available through channels.login");
                    }
                    ChannelEventKind::Connected => {
                        worker_state.channel_qr.lock().await.remove(&event.channel);
                    }
                    ChannelEventKind::Message { .. } => {
                        if let Err(error) = route_message(&worker_state, event).await {
                            tracing::error!(%error,"Channel message failed");
                        }
                    }
                    _ => {}
                }
            }
        });
        let result = async {
            state.start_channels(tx).await?;
            let weak = Arc::downgrade(&state);
            state
                .cron
                .start(Arc::new(move |job, _context| {
                    let weak = weak.clone();
                    Box::pin(async move {
                        let state = weak
                            .upgrade()
                            .ok_or_else(|| WaseemError::Gateway("Gateway stopped".into()))?;
                        // Validate the delivery target BEFORE spending model
                        // tokens: a job whose channel is not connected fails
                        // immediately with an explicit reason.
                        let destination = match job
                            .channel
                            .as_deref()
                            .map(str::trim)
                            .filter(|value| !value.is_empty())
                        {
                            Some(destination) => {
                                let (kind, target) =
                                    crate::cron_scheduler::validate_channel_syntax(Some(
                                        destination,
                                    ))?
                                    .ok_or_else(|| {
                                        WaseemError::Config(
                                            "Cron channel must use channel:target syntax".into(),
                                        )
                                    })?;
                                if !state.channels.is_connected(kind).await {
                                    return Err(WaseemError::Config(format!(
                                        "delivery_target_unavailable: channel '{kind}' is not connected"
                                    )));
                                }
                                Some((kind, target))
                            }
                            None => None,
                        };
                        let output = state
                            .run_text(
                                &format!("cron:{}", job.id),
                                &job.prompt,
                                job.model.as_deref(),
                            )
                            .await?;
                        let mut outcome = crate::cron_scheduler::JobOutcome {
                            output: output.clone(),
                            delivery_status: None,
                            delivery_error: None,
                        };
                        if let Some((kind, target)) = destination {
                            match state
                                .channels
                                .send_message(kind, &target, &OutboundMessage::text(output))
                                .await
                            {
                                Ok(()) => outcome.delivery_status = Some("delivered".into()),
                                Err(error) => {
                                    let message = error.to_string();
                                    outcome.delivery_status = Some(format!("failed: {message}"));
                                    outcome.delivery_error = Some(message);
                                }
                            }
                        }
                        Ok(outcome)
                    })
                }))
                .await?;
            let shutdown_state = state.clone();
            axum::serve(
                listener,
                Self::router(state.clone())
                    .into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .with_graceful_shutdown(async move {
                tokio::select! { _=shutdown=>{}, _=shutdown_state.cancelled()=>{} }
                shutdown_state.begin_shutdown();
            })
            .await?;
            Ok::<(), WaseemError>(())
        }
        .await;
        state.begin_shutdown();
        // Cancel any remaining runs and wait (bounded) for their detached
        // session writers to persist finalized interrupted turns before this
        // server future reports shutdown complete (`W-P0-02`).
        state.abort_all_runs().await;
        *state.channel_event_tx.lock().await = None;
        *state.canvas_url.lock().await = None;
        if let Some(mut host) = canvas_host.take() {
            host.stop().await;
        }
        state.tools().close_all_resources().await;
        workers.shutdown().await;
        state.login.cancel().await;
        state.cron.stop().await;
        let channels = state.channels.shutdown_all().await;
        result?;
        channels
    }
}
async fn route_message(state: &GatewayState, event: ChannelEvent) -> Result<(), WaseemError> {
    let ChannelEventKind::Message {
        text,
        message_id,
        group_id,
        sender_id,
        reply_to,
        mentioned_bot,
        ..
    } = event.kind
    else {
        return Ok(());
    };
    let is_group = group_id
        .as_ref()
        .is_some_and(|id| event.channel != ChannelKind::Slack || !id.starts_with('D'));
    // Fail closed on group messages without a real originating user ID: never
    // authorize a group by checking its chat ID against the per-user allowlist.
    if is_group && sender_id.is_none() {
        tracing::warn!(channel=%event.channel,"Rejecting group message without sender identity");
        return Ok(());
    }
    let sender = sender_id.as_deref().unwrap_or(&event.peer_id);
    let (policy, allow) = match event.channel {
        ChannelKind::Whatsapp => (
            state.config.channels.whatsapp.dm_policy,
            state.config.channels.whatsapp.allow_from.as_slice(),
        ),
        ChannelKind::Telegram => (
            state.config.channels.telegram.dm_policy,
            state.config.channels.telegram.allow_from.as_slice(),
        ),
        ChannelKind::Discord => (
            state.config.channels.discord.dm.policy,
            state.config.channels.discord.dm.allow_from.as_slice(),
        ),
        ChannelKind::Slack => (
            state.config.channels.slack.dm.policy,
            state.config.channels.slack.dm.allow_from.as_slice(),
        ),
        ChannelKind::Signal => (state.config.channels.signal.dm_policy, &[][..]),
        ChannelKind::Imessage => (state.config.channels.imessage.dm_policy, &[][..]),
        ChannelKind::BlueBubbles => (state.config.channels.bluebubbles.dm_policy, &[][..]),
        _ => (DmPolicy::Closed, &[][..]),
    };
    let allow_match = if event.channel == ChannelKind::Whatsapp {
        let sender_norm = waseemos_types::channel::normalize_whatsapp_address(sender);
        allow.iter().any(|peer| {
            if peer == "*" {
                return true;
            }
            match (
                waseemos_types::channel::normalize_whatsapp_address(peer),
                sender_norm.as_deref(),
            ) {
                (Some(expected), Some(actual)) => expected == actual,
                _ => false,
            }
        })
    } else {
        allow.iter().any(|peer| peer == "*" || peer == sender)
    };
    if policy != DmPolicy::Open
        && !allow_match
        && !state.pairing.is_allowed(event.channel, sender).await
    {
        let direct = !is_group;
        if policy == DmPolicy::Pairing && direct {
            if let Some(code) = state.pairing.request(event.channel, sender).await {
                let target = group_id.as_deref().unwrap_or(&event.peer_id);
                state.channels.send_message(event.channel,target,&OutboundMessage::text(format!("Access requires approval. Pairing code: {code}. Ask the operator to approve this code for {}.",event.channel))).await?;
            }
        }
        tracing::warn!(channel=%event.channel,"Sender rejected by channel access policy");
        return Ok(());
    }
    if is_group
        && state.config.agents.defaults.activation
            == waseemos_types::session::ActivationMode::Mention
    {
        // Trusted structured platform metadata wins over literal text; adapters
        // that do not compute mentions (None) fall back to the documented literal
        // "@waseemos" pattern.
        let mentioned = match mentioned_bot {
            Some(value) => value,
            None => text.to_lowercase().contains("@waseemos"),
        };
        if !mentioned {
            return Ok(());
        }
    }
    let target = group_id.as_deref().unwrap_or(&event.peer_id);
    // Slack non-DM channels isolate sessions per thread root and always reply
    // inside the thread (`W-P1-13`). Slack DMs stay single-session and reply in
    // thread only when the user wrote inside a thread.
    let (session, outbound_reply_to) = if event.channel == ChannelKind::Slack {
        if is_group {
            let root_ts = reply_to
                .as_deref()
                .filter(|value| !value.is_empty())
                .unwrap_or(message_id.as_str());
            (
                format!("{}:{target}:{root_ts}", event.channel),
                Some(root_ts.to_owned()),
            )
        } else {
            (format!("{}:{target}", event.channel), reply_to)
        }
    } else {
        (format!("{}:{target}", event.channel), None)
    };
    let (tx, mut rx) = mpsc::channel(64);
    let run = state.run_message(&session, &text, None, None, tx);
    tokio::pin!(run);
    let mut output = String::new();
    let mut open = true;
    loop {
        tokio::select! {
            result=&mut run=>{result?;while let Ok(event)=rx.try_recv(){if let waseemos_agent::AgentEvent::TextDelta(delta)=event{output.push_str(&delta);}}break;},
            event=rx.recv(),if open=>match event{Some(waseemos_agent::AgentEvent::TextDelta(delta))=>output.push_str(&delta),None=>open=false,_=>{}}
        }
    }
    let max = event.channel.max_message_length();
    let mut chunk = String::new();
    let mut length = 0;
    for ch in output.chars() {
        chunk.push(ch);
        length += 1;
        if length == max {
            let outbound = OutboundMessage {
                text: Some(std::mem::take(&mut chunk)),
                media: None,
                reply_to: outbound_reply_to.clone(),
            };
            state
                .channels
                .send_message(event.channel, target, &outbound)
                .await?;
            length = 0;
        }
    }
    if !chunk.is_empty() {
        let outbound = OutboundMessage {
            text: Some(chunk),
            media: None,
            reply_to: outbound_reply_to,
        };
        state
            .channels
            .send_message(event.channel, target, &outbound)
            .await?;
    }
    Ok(())
}

#[cfg(test)]
mod sender_policy_tests {
    use super::*;
    fn direct_message(sender: &str) -> ChannelEvent {
        ChannelEvent {
            channel: ChannelKind::Discord,
            peer_id: "reply-channel-999".into(),
            timestamp: chrono::Utc::now(),
            kind: ChannelEventKind::Message {
                sender_id: Some(sender.into()),
                text: "check access".into(),
                message_id: "message-1".into(),
                sender_name: None,
                group_id: None,
                reply_to: None,

                mentioned_bot: None,
            },
        }
    }
    fn config(directory: &std::path::Path) -> waseemos_config::WaseemosConfig {
        let mut config = waseemos_config::WaseemosConfig::default();
        config.agents.defaults.workspace = directory.join("workspace").to_string_lossy().into();
        // Authorized routing reaches the real factory and fails honestly without a configured provider.
        config.agent.model = "unconfigured/model".into();
        config.channels.discord.dm.policy = DmPolicy::Closed;
        config
    }
    #[tokio::test]
    async fn discord_allowlist_authorizes_sender_not_reply_channel() {
        let dir = tempfile::tempdir().unwrap();
        let mut allowed = config(dir.path());
        allowed.channels.discord.dm.allow_from = vec!["allowed-user".into()];
        let state = GatewayState::new(allowed, dir.path().join("allowed"))
            .await
            .unwrap();
        let failure = route_message(&state, direct_message("allowed-user"))
            .await
            .unwrap_err();
        assert!(failure.to_string().contains("Unknown provider"));
        assert_eq!(
            state.sessions.list().await,
            vec!["discord:reply-channel-999"]
        );
        let mut wrong_identity = config(dir.path());
        wrong_identity.channels.discord.dm.allow_from = vec!["reply-channel-999".into()];
        let state = GatewayState::new(wrong_identity, dir.path().join("denied"))
            .await
            .unwrap();
        route_message(&state, direct_message("unauthorized-user"))
            .await
            .unwrap();
        assert!(state.sessions.list().await.is_empty());
    }
    #[tokio::test]
    async fn discord_pairing_grant_binds_to_user_and_keeps_actual_reply_target() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = config(dir.path());
        config.channels.discord.dm.policy = DmPolicy::Pairing;
        let state = GatewayState::new(config, dir.path().join("data"))
            .await
            .unwrap();
        // No channel account is installed in this regression: delivery must fail, not be simulated.
        assert!(route_message(&state, direct_message("pair-user"))
            .await
            .is_err());
        let pending = state.pairing.list().await;
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].metadata["peer"], "pair-user");
        assert_eq!(
            state
                .pairing
                .approve(ChannelKind::Discord, &pending[0].code)
                .await
                .unwrap(),
            "pair-user"
        );
        assert!(
            state
                .pairing
                .is_allowed(ChannelKind::Discord, "pair-user")
                .await
        );
        assert!(
            !state
                .pairing
                .is_allowed(ChannelKind::Discord, "reply-channel-999")
                .await
        );
    }

    fn telegram_group(sender_id: Option<&str>) -> ChannelEvent {
        ChannelEvent {
            channel: ChannelKind::Telegram,
            peer_id: "-100123456".into(),
            timestamp: chrono::Utc::now(),
            kind: ChannelEventKind::Message {
                sender_id: sender_id.map(str::to_owned),
                text: "@waseemos hello".into(),
                message_id: "42".into(),
                sender_name: None,
                group_id: Some("-100123456".into()),
                reply_to: None,

                mentioned_bot: None,
            },
        }
    }

    #[tokio::test]
    async fn telegram_group_allowlist_checks_sender_not_chat_id() {
        let dir = tempfile::tempdir().unwrap();
        let mut allowed = config(dir.path());
        allowed.channels.telegram.dm_policy = DmPolicy::Closed;
        allowed.channels.telegram.allow_from = vec!["424242".into()];
        let state = GatewayState::new(allowed, dir.path().join("allowed"))
            .await
            .unwrap();
        // Authorized sender reaches the real provider factory and fails honestly.
        let failure = route_message(&state, telegram_group(Some("424242")))
            .await
            .unwrap_err();
        assert!(failure.to_string().contains("Unknown provider"));
        assert_eq!(state.sessions.list().await, vec!["telegram:-100123456"]);

        // Chat ID in allow_from must NOT authorize a different user.
        let mut wrong = config(dir.path());
        wrong.channels.telegram.dm_policy = DmPolicy::Closed;
        wrong.channels.telegram.allow_from = vec!["-100123456".into()];
        let state = GatewayState::new(wrong, dir.path().join("wrong"))
            .await
            .unwrap();
        route_message(&state, telegram_group(Some("424242")))
            .await
            .unwrap();
        assert!(state.sessions.list().await.is_empty());

        // Group message with no sender identity is rejected fail-closed.
        let state = GatewayState::new(config(dir.path()), dir.path().join("nosender"))
            .await
            .unwrap();
        route_message(&state, telegram_group(None)).await.unwrap();
        assert!(state.sessions.list().await.is_empty());
    }

    fn group_event(
        channel: ChannelKind,
        peer_id: &str,
        sender_id: &str,
        text: &str,
        mentioned_bot: Option<bool>,
    ) -> ChannelEvent {
        ChannelEvent {
            channel,
            peer_id: peer_id.into(),
            timestamp: chrono::Utc::now(),
            kind: ChannelEventKind::Message {
                sender_id: Some(sender_id.into()),
                text: text.into(),
                message_id: "m-1".into(),
                sender_name: None,
                group_id: Some(peer_id.into()),
                reply_to: None,
                mentioned_bot,
            },
        }
    }

    #[tokio::test]
    async fn mention_activation_trusts_structured_metadata_over_literal_text() {
        use waseemos_types::session::ActivationMode;
        let dir = tempfile::tempdir().unwrap();
        let mut mention = config(dir.path());
        mention.channels.telegram.dm_policy = DmPolicy::Closed;
        mention.channels.telegram.allow_from = vec!["424242".into()];
        mention.agents.defaults.activation = ActivationMode::Mention;
        let state = GatewayState::new(mention.clone(), dir.path().join("mention"))
            .await
            .unwrap();
        // Trusted metadata says "not mentioned": literal text must not trigger.
        route_message(
            &state,
            group_event(
                ChannelKind::Telegram,
                "-100123456",
                "424242",
                "@waseemos literal text",
                Some(false),
            ),
        )
        .await
        .unwrap();
        assert!(state.sessions.list().await.is_empty());
        // Trusted metadata says "mentioned": routed even without literal text.
        let failure = route_message(
            &state,
            group_event(
                ChannelKind::Telegram,
                "-100123456",
                "424242",
                "please check this",
                Some(true),
            ),
        )
        .await
        .unwrap_err();
        assert!(failure.to_string().contains("Unknown provider"));
        assert_eq!(state.sessions.list().await, vec!["telegram:-100123456"]);
        // Adapter without structured metadata (None): documented literal fallback.
        let state = GatewayState::new(mention.clone(), dir.path().join("fallback"))
            .await
            .unwrap();
        route_message(
            &state,
            group_event(
                ChannelKind::Telegram,
                "-100123457",
                "424242",
                "no mention here",
                None,
            ),
        )
        .await
        .unwrap();
        assert!(state.sessions.list().await.is_empty());
        assert!(route_message(
            &state,
            group_event(
                ChannelKind::Telegram,
                "-100123457",
                "424242",
                "@waseemos hello",
                None,
            ),
        )
        .await
        .is_err());
        assert_eq!(state.sessions.list().await, vec!["telegram:-100123457"]);
        // ActivationMode::Always ignores mention metadata entirely.
        let mut always = mention;
        always.agents.defaults.activation = ActivationMode::Always;
        let state = GatewayState::new(always, dir.path().join("always"))
            .await
            .unwrap();
        let failure = route_message(
            &state,
            group_event(
                ChannelKind::Telegram,
                "-100123458",
                "424242",
                "ordinary message",
                Some(false),
            ),
        )
        .await
        .unwrap_err();
        assert!(failure.to_string().contains("Unknown provider"));
        assert_eq!(state.sessions.list().await, vec!["telegram:-100123458"]);
    }

    #[tokio::test]
    async fn discord_group_mention_uses_native_mention_metadata() {
        use waseemos_types::session::ActivationMode;
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = config(dir.path());
        cfg.channels.discord.dm.policy = DmPolicy::Open;
        cfg.agents.defaults.activation = ActivationMode::Mention;
        let state = GatewayState::new(cfg, dir.path().join("discord-mention"))
            .await
            .unwrap();
        // Discord user typed "@waseemos" but did not actually mention the bot.
        route_message(
            &state,
            group_event(
                ChannelKind::Discord,
                "channel-77",
                "user-1",
                "@waseemos hi",
                Some(false),
            ),
        )
        .await
        .unwrap();
        assert!(state.sessions.list().await.is_empty());
        // Native <@bot_id> mention arrives as mentioned_bot = Some(true).
        let failure = route_message(
            &state,
            group_event(
                ChannelKind::Discord,
                "channel-77",
                "user-1",
                "<@123456> hi",
                Some(true),
            ),
        )
        .await
        .unwrap_err();
        assert!(failure.to_string().contains("Unknown provider"));
        assert_eq!(state.sessions.list().await, vec!["discord:channel-77"]);
    }

    #[tokio::test]
    async fn whatsapp_allowlist_normalizes_phones_jids_lids_and_groups() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = config(dir.path());
        cfg.channels.whatsapp.dm_policy = DmPolicy::Closed;
        cfg.channels.whatsapp.allow_from = vec!["+92 316-4290739".into(), "123456@lid".into()];
        let state = GatewayState::new(cfg, dir.path().join("wa-norm"))
            .await
            .unwrap();

        // Phone JID matches formatted phone allowlist entry.
        let allowed_dm = ChannelEvent {
            channel: ChannelKind::Whatsapp,
            peer_id: "923164290739@s.whatsapp.net".into(),
            timestamp: chrono::Utc::now(),
            kind: ChannelEventKind::Message {
                sender_id: Some("923164290739:2@s.whatsapp.net".into()),
                text: "hi".into(),
                message_id: "w1".into(),
                sender_name: None,
                group_id: None,
                reply_to: None,
                mentioned_bot: None,
            },
        };
        let err = route_message(&state, allowed_dm).await.unwrap_err();
        assert!(err.to_string().contains("Unknown provider"));

        // Lookalike suffix must NOT match.
        let lookalike = ChannelEvent {
            channel: ChannelKind::Whatsapp,
            peer_id: "92316429073999@s.whatsapp.net".into(),
            timestamp: chrono::Utc::now(),
            kind: ChannelEventKind::Message {
                sender_id: Some("92316429073999@s.whatsapp.net".into()),
                text: "hi".into(),
                message_id: "w2".into(),
                sender_name: None,
                group_id: None,
                reply_to: None,
                mentioned_bot: None,
            },
        };
        route_message(&state, lookalike).await.unwrap();
        assert_eq!(
            state.sessions.list().await,
            vec!["whatsapp:923164290739@s.whatsapp.net"]
        );

        // Exact LID match authorized; different LID denied.
        let allowed_lid = ChannelEvent {
            channel: ChannelKind::Whatsapp,
            peer_id: "123456@lid".into(),
            timestamp: chrono::Utc::now(),
            kind: ChannelEventKind::Message {
                sender_id: Some("123456@lid".into()),
                text: "hi".into(),
                message_id: "w3".into(),
                sender_name: None,
                group_id: None,
                reply_to: None,
                mentioned_bot: None,
            },
        };
        let err = route_message(&state, allowed_lid).await.unwrap_err();
        assert!(err.to_string().contains("Unknown provider"));
    }

    #[tokio::test]
    async fn slack_channel_messages_isolate_sessions_per_thread_root() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = config(dir.path());
        cfg.channels.slack.dm.policy = DmPolicy::Open;
        let state = GatewayState::new(cfg, dir.path().join("slack-threads"))
            .await
            .unwrap();

        let root = ChannelEvent {
            channel: ChannelKind::Slack,
            peer_id: "U1".into(),
            timestamp: chrono::Utc::now(),
            kind: ChannelEventKind::Message {
                sender_id: Some("U1".into()),
                text: "start thread".into(),
                message_id: "1700000000.000100".into(),
                sender_name: Some("U1".into()),
                group_id: Some("C123".into()),
                reply_to: None,
                mentioned_bot: Some(true),
            },
        };
        let reply_same = ChannelEvent {
            channel: ChannelKind::Slack,
            peer_id: "U2".into(),
            timestamp: chrono::Utc::now(),
            kind: ChannelEventKind::Message {
                sender_id: Some("U2".into()),
                text: "follow up".into(),
                message_id: "1700000001.000200".into(),
                sender_name: Some("U2".into()),
                group_id: Some("C123".into()),
                reply_to: Some("1700000000.000100".into()),
                mentioned_bot: Some(true),
            },
        };
        let other_thread = ChannelEvent {
            channel: ChannelKind::Slack,
            peer_id: "U3".into(),
            timestamp: chrono::Utc::now(),
            kind: ChannelEventKind::Message {
                sender_id: Some("U3".into()),
                text: "different topic".into(),
                message_id: "1700000099.000900".into(),
                sender_name: Some("U3".into()),
                group_id: Some("C123".into()),
                reply_to: None,
                mentioned_bot: Some(true),
            },
        };
        let dm = ChannelEvent {
            channel: ChannelKind::Slack,
            peer_id: "U1".into(),
            timestamp: chrono::Utc::now(),
            kind: ChannelEventKind::Message {
                sender_id: Some("U1".into()),
                text: "dm hi".into(),
                message_id: "1700000100.000100".into(),
                sender_name: Some("U1".into()),
                group_id: Some("D555".into()),
                reply_to: None,
                mentioned_bot: Some(false),
            },
        };
        assert!(route_message(&state, root).await.is_err());
        assert!(route_message(&state, reply_same).await.is_err());
        assert!(route_message(&state, other_thread).await.is_err());
        assert!(route_message(&state, dm).await.is_err());

        let mut sessions = state.sessions.list().await;
        sessions.sort();
        assert_eq!(
            sessions,
            vec![
                "slack:C123:1700000000.000100",
                "slack:C123:1700000099.000900",
                "slack:D555",
            ]
        );
    }
}
