//! Discord's real gateway lifecycle and acknowledged HTTP message delivery.
use crate::Channel;
use async_trait::async_trait;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinHandle,
};
use twilight_gateway::{Event, EventTypeFlags, Intents, Shard, ShardId, StreamExt};
use twilight_http::Client as HttpClient;
use twilight_model::{channel::message::AllowedMentions, http::attachment::Attachment, id::Id};
use waseemos_config::schema::DiscordConfig;
use waseemos_types::{
    channel::{ChannelEvent, ChannelEventKind, ChannelKind, OutboundMessage},
    WaseemError,
};

pub struct DiscordChannel {
    config: DiscordConfig,
    client: Option<Arc<HttpClient>>,
    connected: Arc<AtomicBool>,
    shutdown: Option<oneshot::Sender<()>>,
    worker: Option<JoinHandle<()>>,
}
impl DiscordChannel {
    pub fn new(config: DiscordConfig) -> Self {
        Self {
            config,
            client: None,
            connected: Arc::new(AtomicBool::new(false)),
            shutdown: None,
            worker: None,
        }
    }
}
#[async_trait]
impl Channel for DiscordChannel {
    async fn start(&mut self, events: mpsc::Sender<ChannelEvent>) -> Result<(), WaseemError> {
        if self.worker.as_ref().is_some_and(|w| !w.is_finished()) {
            return Err(WaseemError::channel("discord", "Already started".into()));
        }
        let token = self
            .config
            .token
            .as_ref()
            .filter(|t| !t.trim().is_empty())
            .ok_or_else(|| WaseemError::channel("discord", "Discord token is missing".into()))?
            .clone();
        let client = Arc::new(HttpClient::new(token.clone()));
        // Authenticate before claiming a successfully started adapter; cache the
        // bot's own user id so group mentions can be detected from platform metadata.
        let current = client
            .current_user()
            .await
            .map_err(|e| WaseemError::channel("discord", format!("Authentication failed: {e}")))?
            .model()
            .await
            .map_err(|e| WaseemError::channel("discord", format!("Authentication failed: {e}")))?;
        let bot_id = current.id.get();
        self.client = Some(client);
        let (stop, mut stopped) = oneshot::channel();
        self.shutdown = Some(stop);
        let connected = self.connected.clone();
        let mut shard = Shard::new(
            ShardId::ONE,
            token,
            Intents::GUILD_MESSAGES | Intents::DIRECT_MESSAGES | Intents::MESSAGE_CONTENT,
        );
        self.worker = Some(tokio::spawn(async move {
            loop {
                let next = tokio::select! { _=&mut stopped=>{shard.close(twilight_gateway::CloseFrame::NORMAL);break;},event=shard.next_event(EventTypeFlags::all())=>event };
                let event = match next {
                    Some(Ok(event)) => event,
                    Some(Err(error)) => {
                        connected.store(false, Ordering::Release);
                        tracing::error!(%error,"Discord gateway error");
                        continue;
                    }
                    None => break,
                };
                let event = match event {
                    Event::Ready(_) | Event::Resumed => {
                        connected.store(true, Ordering::Release);
                        Some(ChannelEvent {
                            kind: ChannelEventKind::Connected,
                            channel: ChannelKind::Discord,
                            peer_id: "system".into(),
                            timestamp: chrono::Utc::now(),
                        })
                    }
                    Event::MessageCreate(message) if !message.author.bot => Some(ChannelEvent {
                        kind: ChannelEventKind::Message {
                            sender_id: Some(message.author.id.to_string()),
                            text: message.content.clone(),
                            message_id: message.id.to_string(),
                            sender_name: Some(message.author.name.clone()),
                            group_id: message.guild_id.map(|_| message.channel_id.to_string()),
                            reply_to: message
                                .referenced_message
                                .as_ref()
                                .map(|m| m.id.to_string()),
                            mentioned_bot: Some(discord_mentions_bot(
                                bot_id,
                                message.mentions.iter().map(|u| u.id.get()),
                                message
                                    .referenced_message
                                    .as_ref()
                                    .map(|m| m.author.id.get()),
                            )),
                        },
                        channel: ChannelKind::Discord,
                        peer_id: message.channel_id.to_string(),
                        timestamp: chrono::Utc::now(),
                    }),
                    _ => None,
                };
                if let Some(event) = event {
                    if events.send(event).await.is_err() {
                        break;
                    }
                }
            }
            connected.store(false, Ordering::Release);
        }));
        Ok(())
    }
    async fn send_message(
        &self,
        target: &str,
        message: &OutboundMessage,
    ) -> Result<(), WaseemError> {
        let client = self
            .client
            .as_ref()
            .ok_or_else(|| WaseemError::ChannelNotConnected("discord".into()))?;
        let id = target
            .parse::<u64>()
            .ok()
            .and_then(Id::new_checked)
            .ok_or_else(|| WaseemError::channel("discord", "Invalid nonzero channel ID".into()))?;
        let caption = message
            .text
            .as_deref()
            .or_else(|| message.media.as_ref().and_then(|m| m.caption.as_deref()));
        if caption.is_none_or(str::is_empty) && message.media.is_none() {
            return Err(WaseemError::channel("discord", "Message is empty".into()));
        }
        let limit = u64::from(self.config.media_max_mb.unwrap_or(10)) * 1024 * 1024;
        let mut attachments = Vec::new();
        if let Some(media) = &message.media {
            if media.data.len() as u64 > limit {
                return Err(WaseemError::channel(
                    "discord",
                    "Attachment exceeds configured limit".into(),
                ));
            }
            attachments.push(Attachment::from_bytes(
                media
                    .filename
                    .clone()
                    .unwrap_or_else(|| "attachment.bin".into()),
                media.data.clone(),
                0,
            ));
        }
        let mentions = AllowedMentions::default();
        let mut request = client.create_message(id).allowed_mentions(Some(&mentions));
        if let Some(text) = caption {
            request = request.content(text);
        }
        if !attachments.is_empty() {
            request = request.attachments(&attachments);
        }
        if let Some(reply) = &message.reply_to {
            let reply = reply
                .parse::<u64>()
                .ok()
                .and_then(Id::new_checked)
                .ok_or_else(|| {
                    WaseemError::channel("discord", "Invalid nonzero reply ID".into())
                })?;
            request = request.reply(reply).fail_if_not_exists(true);
        }
        request
            .await
            .map_err(|e| WaseemError::channel("discord", format!("Delivery failed: {e}")))?;
        Ok(())
    }
    async fn stop(&mut self) -> Result<(), WaseemError> {
        if let Some(stop) = self.shutdown.take() {
            let _ = stop.send(());
        }
        if let Some(mut worker) = self.worker.take() {
            if tokio::time::timeout(std::time::Duration::from_secs(5), &mut worker)
                .await
                .is_err()
            {
                worker.abort();
                let _ = worker.await;
            }
        }
        self.connected.store(false, Ordering::Release);
        self.client = None;
        Ok(())
    }
    fn kind(&self) -> ChannelKind {
        ChannelKind::Discord
    }
    fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Acquire)
    }
}
impl Drop for DiscordChannel {
    fn drop(&mut self) {
        if let Some(worker) = &self.worker {
            worker.abort();
        }
        self.connected.store(false, Ordering::Release);
    }
}
/// Structured mention detection from Discord's parsed `mentions` array and
/// reply reference. Never inspects raw message text: a literal `"@waseemos"`
/// without a real mention entity is not a mention.
fn discord_mentions_bot(
    bot_id: u64,
    mention_ids: impl IntoIterator<Item = u64>,
    referenced_author_id: Option<u64>,
) -> bool {
    mention_ids.into_iter().any(|id| id == bot_id) || referenced_author_id == Some(bot_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discord_mentions_use_structured_ids_not_literal_text() {
        // Native mention <@123456> resolves to mentions=[123456] for bot 123456.
        assert!(discord_mentions_bot(123456, [123456], None));
        // Mention of someone else is not a bot mention.
        assert!(!discord_mentions_bot(123456, [999999], None));
        // Text "@waseemos" without a real mention entity yields no mention id.
        assert!(!discord_mentions_bot(123456, [], None));
        // Replying to a bot message counts even without an explicit mention.
        assert!(discord_mentions_bot(123456, [], Some(123456)));
        assert!(!discord_mentions_bot(123456, [], Some(999999)));
    }
}
