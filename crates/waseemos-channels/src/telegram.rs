//! Telegram osAPI adapter with authenticated startup and managed dispatcher lifetime.
use crate::Channel;
use async_trait::async_trait;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use teloxide::{
    payloads::{
        SendAudioSetters, SendDocumentSetters, SendMessageSetters, SendPhotoSetters,
        SendVideoSetters,
    },
    prelude::*,
    types::{InputFile, MessageId, ReplyParameters},
};
use tokio::{sync::mpsc, task::JoinHandle};
use waseemos_config::schema::TelegramConfig;
use waseemos_types::{
    channel::{ChannelEvent, ChannelEventKind, ChannelKind, MediaType, OutboundMessage},
    WaseemError,
};
pub struct TelegramChannel {
    config: TelegramConfig,
    bot: Option<Bot>,
    connected: Arc<AtomicBool>,
    task: Option<JoinHandle<()>>,
    shutdown: Option<teloxide::dispatching::ShutdownToken>,
}
impl TelegramChannel {
    pub fn new(config: TelegramConfig) -> Self {
        Self {
            config,
            bot: None,
            connected: Arc::new(AtomicBool::new(false)),
            task: None,
            shutdown: None,
        }
    }
}
/// Determine from structured Telegram entities / reply metadata whether the bot
/// was actually mentioned. Uses teloxide's UTF-16→UTF-8 entity parsing so
/// multi-byte Unicode preceding a mention never shifts offsets.
fn telegram_mentions_bot(
    entities: Option<Vec<teloxide::types::MessageEntityRef<'_>>>,
    bot_username: &str,
    bot_id: teloxide::types::UserId,
    reply_to_bot: bool,
) -> bool {
    use teloxide::types::MessageEntityKind;
    if reply_to_bot {
        return true;
    }
    let Some(entities) = entities else {
        return false;
    };
    for entity in entities {
        match entity.kind() {
            MessageEntityKind::Mention => {
                let tag = entity.text().trim_start_matches('@').to_ascii_lowercase();
                if !bot_username.is_empty() && tag == bot_username {
                    return true;
                }
            }
            MessageEntityKind::TextMention { user } if user.id == bot_id => return true,
            _ => {}
        }
    }
    false
}

fn telegram_error(error: impl std::fmt::Display) -> WaseemError {
    let text = error.to_string();
    let safe = waseemos_utils::secrets::scrub_telegram_token_urls(&text);
    WaseemError::channel("telegram", safe)
}
fn telegram_error_with_token(error: impl std::fmt::Display, token: &str) -> WaseemError {
    let text = error.to_string();
    let safe = waseemos_utils::secrets::scrub_telegram_token_urls(
        &waseemos_utils::secrets::scrub_secrets(&text, [token]),
    );
    WaseemError::channel("telegram", safe)
}
#[async_trait]
impl Channel for TelegramChannel {
    async fn start(&mut self, tx: mpsc::Sender<ChannelEvent>) -> Result<(), WaseemError> {
        if self.task.is_some() {
            return Err(telegram_error("Already started"));
        }
        let token = self
            .config
            .bot_token
            .as_ref()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| telegram_error("bot_token is required"))?;
        let bot = Bot::new(token);
        let me = bot
            .get_me()
            .await
            .map_err(|e| telegram_error_with_token(e, token))?;
        let bot_id = me.id;
        let bot_username = Arc::new(me.username.as_deref().unwrap_or("").to_ascii_lowercase());
        let handler = Update::filter_message().endpoint(move |message: Message| {
            let tx = tx.clone();
            let bot_username = Arc::clone(&bot_username);
            async move {
                if message.from.as_ref().is_some_and(|user| user.is_bot) {
                    return respond(());
                }
                if let Some(text) = message.text().or(message.caption()) {
                    let _ = tx
                        .send(ChannelEvent {
                            kind: ChannelEventKind::Message {
                                sender_id: message.from.as_ref().map(|u| u.id.to_string()),
                                text: text.into(),
                                message_id: message.id.to_string(),
                                sender_name: message.from.as_ref().map(|u| u.full_name()),
                                group_id: (!message.chat.is_private())
                                    .then(|| message.chat.id.to_string()),
                                reply_to: message.reply_to_message().map(|m| m.id.to_string()),
                                mentioned_bot: Some(telegram_mentions_bot(
                                    message
                                        .parse_entities()
                                        .or_else(|| message.parse_caption_entities()),
                                    &bot_username,
                                    bot_id,
                                    message.reply_to_message().is_some_and(|m| {
                                        m.from.as_ref().is_some_and(|u| u.id == bot_id)
                                    }),
                                )),
                            },
                            channel: ChannelKind::Telegram,
                            peer_id: message.chat.id.to_string(),
                            timestamp: chrono::Utc::now(),
                        })
                        .await;
                }
                respond(())
            }
        });
        let mut dispatcher = Dispatcher::builder(bot.clone(), handler).build();
        self.shutdown = Some(dispatcher.shutdown_token());
        let connected = self.connected.clone();
        connected.store(true, Ordering::Release);
        self.task = Some(tokio::spawn(async move {
            dispatcher.dispatch().await;
            connected.store(false, Ordering::Release);
        }));
        self.bot = Some(bot);
        Ok(())
    }
    async fn send_message(
        &self,
        target: &str,
        message: &OutboundMessage,
    ) -> Result<(), WaseemError> {
        if !self.is_connected() {
            return Err(WaseemError::ChannelNotConnected("telegram".into()));
        }
        let bot = self
            .bot
            .as_ref()
            .ok_or_else(|| telegram_error("osis not started"))?;
        let chat = ChatId(target.parse().map_err(telegram_error)?);
        if let Some(media) = &message.media {
            let file = InputFile::memory(media.data.clone()).file_name(
                media
                    .filename
                    .clone()
                    .unwrap_or_else(|| "attachment".into()),
            );
            let caption = media
                .caption
                .clone()
                .or(message.text.clone())
                .unwrap_or_default();
            match media.media_type {
                MediaType::Image => {
                    bot.send_photo(chat, file)
                        .caption(caption)
                        .await
                        .map_err(telegram_error)?;
                }
                MediaType::Video => {
                    bot.send_video(chat, file)
                        .caption(caption)
                        .await
                        .map_err(telegram_error)?;
                }
                MediaType::Audio => {
                    bot.send_audio(chat, file)
                        .caption(caption)
                        .await
                        .map_err(telegram_error)?;
                }
                MediaType::Voice => {
                    bot.send_voice(chat, file).await.map_err(telegram_error)?;
                }
                MediaType::Document => {
                    bot.send_document(chat, file)
                        .caption(caption)
                        .await
                        .map_err(telegram_error)?;
                }
                MediaType::Sticker => {
                    bot.send_sticker(chat, file).await.map_err(telegram_error)?;
                }
                _ => {
                    return Err(telegram_error(
                        "Contact and location require structured message parameters",
                    ))
                }
            }
        } else {
            let text = message
                .text
                .as_ref()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| telegram_error("Message is empty"))?;
            let mut request = bot.send_message(chat, text);
            if let Some(reply) = &message.reply_to {
                request = request.reply_parameters(ReplyParameters::new(MessageId(
                    reply.parse().map_err(telegram_error)?,
                )));
            }
            request.await.map_err(telegram_error)?;
        }
        Ok(())
    }
    async fn stop(&mut self) -> Result<(), WaseemError> {
        self.connected.store(false, Ordering::Release);
        if let Some(shutdown) = self.shutdown.take() {
            if let Ok(wait) = shutdown.shutdown() {
                let _ = tokio::time::timeout(std::time::Duration::from_secs(5), wait).await;
            }
        }
        if let Some(task) = self.task.take() {
            task.abort();
            let _ = task.await;
        }
        self.bot = None;
        Ok(())
    }
    fn kind(&self) -> ChannelKind {
        ChannelKind::Telegram
    }
    fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Acquire)
    }
}
impl Drop for TelegramChannel {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use teloxide::types::{Message, UserId};

    fn parse(json: serde_json::Value) -> Message {
        serde_json::from_value(json).expect("valid Telegram message fixture")
    }

    fn group_message(text: &str, entities: serde_json::Value) -> Message {
        parse(serde_json::json!({
            "message_id": 10,
            "date": 1_700_000_000,
            "chat": {"id": -100123456, "type": "supergroup", "title": "Ops"},
            "from": {"id": 424242, "is_bot": false, "first_name": "Waseem"},
            "text": text,
            "entities": entities
        }))
    }

    #[test]
    fn telegram_mention_uses_utf16_entity_offsets() {
        // "اردو 🙂 " is 4 + 1 + 2 + 1 = 8 UTF-16 code units, so the entity starts at 8.
        let text = "اردو 🙂 @waseem_real_bot please";
        let entities = serde_json::json!([{"type": "mention", "offset": 8, "length": 16}]);
        let message = group_message(text, entities);
        let bot_id = UserId(424242);
        assert!(telegram_mentions_bot(
            message.parse_entities(),
            "waseem_real_bot",
            bot_id,
            false
        ));
        assert!(!telegram_mentions_bot(
            message.parse_entities(),
            "other_bot",
            bot_id,
            false
        ));
    }

    #[test]
    fn telegram_mention_requires_entity_or_reply_not_literal_text() {
        let bot_id = UserId(424242);
        let literal = group_message("@waseem_real_bot hi", serde_json::json!([]));
        assert!(!telegram_mentions_bot(
            literal.parse_entities(),
            "waseem_real_bot",
            bot_id,
            false
        ));
        let text_mention = group_message(
            "WaseemOS run this",
            serde_json::json!([{"type":"text_mention","offset":0,"length":9,"user":{"id":424242,"is_bot":true,"first_name":"WaseemOS"}}]),
        );
        assert!(telegram_mentions_bot(
            text_mention.parse_entities(),
            "waseem_real_bot",
            bot_id,
            false
        ));
        // Replying to a bot message counts even without an entity.
        assert!(telegram_mentions_bot(None, "waseem_real_bot", bot_id, true));
    }
}
