//! Native WhatsApp Web adapter backed by the open-source Rust protocol stack.
//! Pairing material and connection events originate from WhatsApp; sends await protocol acknowledgements.
use crate::Channel;
use async_trait::async_trait;
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicU8, Ordering},
        Arc,
    },
};
use tokio::sync::mpsc;
use waseemos_config::schema::WhatsAppConfig;
use waseemos_types::{
    channel::{
        normalize_whatsapp_address, ChannelEvent, ChannelEventKind, ChannelKind, MediaType,
        OutboundMessage,
    },
    WaseemError,
};
use whatsapp_rust::{media, prelude::*, wacore::download::MediaType as WaMediaType};

#[derive(Debug, Clone)]
pub struct WhatsAppChannelConfig {
    pub session_dir: PathBuf,
}
impl Default for WhatsAppChannelConfig {
    fn default() -> Self {
        Self {
            session_dir: waseemos_config::paths::waseemos_home().join("whatsapp"),
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhatsAppState {
    Disconnected,
    Connecting,
    AwaitingQr,
    Connected,
}
pub struct WhatsAppChannel {
    config: WhatsAppChannelConfig,
    bot: Option<BotHandle>,
    state: Arc<AtomicU8>,
}
impl WhatsAppChannel {
    pub fn new(config: WhatsAppChannelConfig) -> Self {
        Self {
            config,
            bot: None,
            state: Arc::new(AtomicU8::new(0)),
        }
    }
    pub fn from_schema_config(config: &WhatsAppConfig) -> Self {
        Self::new(WhatsAppChannelConfig {
            session_dir: config
                .session_path
                .as_ref()
                .map(PathBuf::from)
                .unwrap_or_else(|| WhatsAppChannelConfig::default().session_dir),
        })
    }
    pub async fn state(&self) -> WhatsAppState {
        match self.state.load(Ordering::Acquire) {
            1 => WhatsAppState::Connecting,
            2 => WhatsAppState::AwaitingQr,
            3 => WhatsAppState::Connected,
            _ => WhatsAppState::Disconnected,
        }
    }
    fn target_jid(target: &str) -> Result<Jid, WaseemError> {
        let normalized = normalize_whatsapp_address(target).ok_or_else(|| {
            WaseemError::channel(
                "whatsapp",
                "Use an international phone number (7-15 digits), @lid, or full group JID".into(),
            )
        })?;
        normalized
            .parse()
            .map_err(|e| WaseemError::channel("whatsapp", format!("Invalid JID: {e}")))
    }
    /// Validate an outbound media attachment type BEFORE uploading bytes (`W-P1-14`).
    /// `whatsapp-rust 0.9.0` does not provide a sticker message builder, so stickers
    /// are rejected here with zero upload bandwidth wasted.
    pub fn validate_outbound_media(media_type: MediaType) -> Result<WaMediaType, WaseemError> {
        match media_type {
            MediaType::Image => Ok(WaMediaType::Image),
            MediaType::Audio | MediaType::Voice => Ok(WaMediaType::Audio),
            MediaType::Video => Ok(WaMediaType::Video),
            MediaType::Document => Ok(WaMediaType::Document),
            MediaType::Sticker => Err(WaseemError::channel(
                "whatsapp",
                "Sticker messages are not supported by this adapter in this build".into(),
            )),
            _ => Err(WaseemError::channel(
                "whatsapp",
                "This attachment type requires a structured contact or location message".into(),
            )),
        }
    }
}
#[async_trait]
impl Channel for WhatsAppChannel {
    async fn start(&mut self, tx: mpsc::Sender<ChannelEvent>) -> Result<(), WaseemError> {
        if self.bot.is_some() {
            return Err(WaseemError::channel("whatsapp", "Already started".into()));
        }
        tokio::fs::create_dir_all(&self.config.session_dir).await?;
        let database = self.config.session_dir.join("session.db");
        let backend = SqliteStore::open(database.to_string_lossy().as_ref())
            .await
            .map_err(|e| WaseemError::channel("whatsapp", e.to_string()))?;
        let qr_tx = tx.clone();
        let qr_state = self.state.clone();
        let event_tx = tx.clone();
        let event_state = self.state.clone();
        let bot = Bot::builder()
            .with_backend(backend)
            .on_qr_code(move |code, _timeout| {
                let tx = qr_tx.clone();
                let state = qr_state.clone();
                async move {
                    state.store(2, Ordering::Release);
                    let _ = tx
                        .send(ChannelEvent {
                            kind: ChannelEventKind::QrCode { data: code },
                            channel: ChannelKind::Whatsapp,
                            peer_id: "system".into(),
                            timestamp: chrono::Utc::now(),
                        })
                        .await;
                }
            })
            .on_event(move |event, _client| {
                let tx = event_tx.clone();
                let state = event_state.clone();
                async move {
                    let kind = match &*event {
                        Event::Connected(_) => {
                            state.store(3, Ordering::Release);
                            Some(ChannelEventKind::Connected)
                        }
                        Event::Disconnected(_) | Event::LoggedOut(_) => {
                            state.store(0, Ordering::Release);
                            Some(ChannelEventKind::Disconnected {
                                reason: Some("WhatsApp connection closed".into()),
                            })
                        }
                        _ => None,
                    };
                    if let Some(kind) = kind {
                        let _ = tx
                            .send(ChannelEvent {
                                kind,
                                channel: ChannelKind::Whatsapp,
                                peer_id: "system".into(),
                                timestamp: chrono::Utc::now(),
                            })
                            .await;
                    }
                }
            })
            .on_message(move |ctx| {
                let tx = tx.clone();
                async move {
                    if ctx.info.source.is_from_me {
                        return;
                    }
                    if let Some(text) = ctx.message.text_content() {
                        let chat = ctx.info.source.chat.to_string();
                        let sender = ctx.info.source.sender.to_string();
                        let _ = tx
                            .send(ChannelEvent {
                                kind: ChannelEventKind::Message {
                                    sender_id: Some(sender),
                                    text: text.into(),
                                    message_id: ctx.info.id.to_string(),
                                    sender_name: Some(ctx.info.push_name.to_string()),
                                    group_id: ctx.info.source.is_group.then_some(chat.clone()),
                                    reply_to: None,
                                    mentioned_bot: None,
                                },
                                channel: ChannelKind::Whatsapp,
                                peer_id: chat,
                                timestamp: chrono::DateTime::from_timestamp(
                                    ctx.info.timestamp.as_secs(),
                                    (ctx.info.timestamp.as_millis().rem_euclid(1_000) as u32)
                                        * 1_000_000,
                                )
                                .unwrap_or_else(chrono::Utc::now),
                            })
                            .await;
                    }
                }
            })
            .build()
            .await
            .map_err(|e| WaseemError::channel("whatsapp", e.to_string()))?;
        self.state.store(1, Ordering::Release);
        self.bot = Some(bot.spawn());
        Ok(())
    }
    async fn send_message(
        &self,
        target: &str,
        message: &OutboundMessage,
    ) -> Result<(), WaseemError> {
        if !self.is_connected() {
            return Err(WaseemError::ChannelNotConnected("whatsapp".into()));
        }
        let client = self
            .bot
            .as_ref()
            .ok_or_else(|| WaseemError::ChannelNotConnected("whatsapp".into()))?
            .client();
        let jid = Self::target_jid(target)?;
        let body = if let Some(attachment) = &message.media {
            // Validate BEFORE uploading bytes so unsupported media (stickers,
            // contacts, locations) never waste bandwidth or leave orphan blobs.
            let kind = Self::validate_outbound_media(attachment.media_type)?;
            let uploaded = client
                .upload(attachment.data.clone(), kind, Default::default())
                .await
                .map_err(|e| WaseemError::channel("whatsapp", e.to_string()))?;
            let caption = attachment.caption.clone().or_else(|| message.text.clone());
            let mimetype = attachment.mime_type.clone();
            match attachment.media_type {
                MediaType::Image => {
                    let mut options = media::ImageOptions::default();
                    if let Some(mimetype) = mimetype {
                        options = options.with_mimetype(mimetype);
                    }
                    if let Some(caption) = caption {
                        options = options.with_caption(caption);
                    }
                    media::image_message(uploaded, options)
                }
                MediaType::Video => {
                    let mut options = media::VideoOptions::default();
                    if let Some(mimetype) = mimetype {
                        options = options.with_mimetype(mimetype);
                    }
                    if let Some(caption) = caption {
                        options = options.with_caption(caption);
                    }
                    media::video_message(uploaded, options)
                }
                MediaType::Audio | MediaType::Voice => {
                    let mut options = media::AudioOptions::default()
                        .with_ptt(attachment.media_type == MediaType::Voice);
                    if let Some(mimetype) = mimetype {
                        options = options.with_mimetype(mimetype);
                    }
                    media::audio_message(uploaded, options)
                }
                MediaType::Document => {
                    let mut options = media::DocumentOptions::default();
                    if let Some(mimetype) = mimetype {
                        options = options.with_mimetype(mimetype);
                    }
                    if let Some(filename) = attachment.filename.clone() {
                        options = options.with_file_name(filename);
                    }
                    if let Some(caption) = caption {
                        options = options.with_caption(caption);
                    }
                    media::document_message(uploaded, options)
                }
                other => return Err(Self::validate_outbound_media(other).unwrap_err()),
            }
        } else {
            let text = message
                .text
                .as_ref()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| WaseemError::channel("whatsapp", "Message is empty".into()))?;
            wa::Message::text(text.clone())
        };
        client
            .send_message(jid, body)
            .await
            .map_err(|e| WaseemError::channel("whatsapp", e.to_string()))?;
        Ok(())
    }
    async fn stop(&mut self) -> Result<(), WaseemError> {
        if let Some(bot) = self.bot.take() {
            bot.shutdown()
                .await
                .into_result()
                .map_err(|error| WaseemError::channel("whatsapp", error.to_string()))?;
        }
        self.state.store(0, Ordering::Release);
        Ok(())
    }
    fn kind(&self) -> ChannelKind {
        ChannelKind::Whatsapp
    }
    fn is_connected(&self) -> bool {
        self.bot.as_ref().is_some_and(|bot| {
            let c = bot.client();
            c.is_socket_connected() && c.is_logged_in()
        })
    }
    fn supports_logout(&self) -> bool {
        true
    }
    async fn logout(&mut self) -> Result<(), WaseemError> {
        if let Some(bot) = self.bot.take() {
            let report = bot.client().logout().await;
            if !report.shutdown.is_clean()
                || !matches!(
                    report.deregistration,
                    whatsapp_rust::DeregistrationOutcome::Confirmed
                )
            {
                return Err(WaseemError::channel(
                    "whatsapp",
                    format!("Logout did not confirm clean deregistration: {report:?}"),
                ));
            }
            bot.shutdown()
                .await
                .into_result()
                .map_err(|error| WaseemError::channel("whatsapp", error.to_string()))?;
        }
        self.state.store(0, Ordering::Release);
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn cannot_send_without_authenticated_connection() {
        let channel = WhatsAppChannel::new(Default::default());
        assert!(!channel.is_connected());
        assert!(channel
            .send_message("+123456789", &OutboundMessage::text("hello"))
            .await
            .is_err());
    }
    #[test]
    fn preserves_group_jids_and_normalizes_phone_numbers() {
        assert_eq!(
            WhatsAppChannel::target_jid("+1 (234) 567890")
                .unwrap()
                .to_string(),
            "1234567890@s.whatsapp.net"
        );
        assert_eq!(
            WhatsAppChannel::target_jid("123456789-12345@g.us")
                .unwrap()
                .to_string(),
            "123456789-12345@g.us"
        );
        assert_eq!(
            WhatsAppChannel::target_jid("123456@lid")
                .unwrap()
                .to_string(),
            "123456@lid"
        );
        assert!(WhatsAppChannel::target_jid("").is_err());
        assert!(WhatsAppChannel::target_jid("abc").is_err());
    }

    #[test]
    fn rejects_stickers_and_structured_types_before_upload() {
        assert!(WhatsAppChannel::validate_outbound_media(MediaType::Image).is_ok());
        assert!(WhatsAppChannel::validate_outbound_media(MediaType::Video).is_ok());
        assert!(WhatsAppChannel::validate_outbound_media(MediaType::Audio).is_ok());
        assert!(WhatsAppChannel::validate_outbound_media(MediaType::Voice).is_ok());
        assert!(WhatsAppChannel::validate_outbound_media(MediaType::Document).is_ok());
        let sticker_err = WhatsAppChannel::validate_outbound_media(MediaType::Sticker).unwrap_err();
        assert!(sticker_err.to_string().contains("not supported"));
        assert!(WhatsAppChannel::validate_outbound_media(MediaType::Location).is_err());
        assert!(WhatsAppChannel::validate_outbound_media(MediaType::Contact).is_err());
    }
}
