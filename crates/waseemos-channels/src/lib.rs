//! # waseemos-channels
//!
//! Channel trait and adapters for messaging platforms.

use async_trait::async_trait;
use waseemos_types::WaseemError;

pub mod bluebubbles;
#[cfg(feature = "discord")]
pub mod discord;
pub mod imessage;
pub mod manager;
pub mod signal;
pub mod slack;
#[cfg(feature = "telegram")]
pub mod telegram;
#[cfg(feature = "whatsapp")]
pub mod whatsapp;

pub use bluebubbles::{BlueBubblesChannel, BlueBubblesClientConfig};
#[cfg(feature = "discord")]
pub use discord::DiscordChannel;
pub use imessage::IMessageChannel;
pub use manager::ChannelManager;
pub use signal::SignalChannel;
pub use slack::SlackChannel;
#[cfg(feature = "telegram")]
pub use telegram::TelegramChannel;
pub use waseemos_types::channel::{ChannelEvent, ChannelKind, OutboundMessage};
#[cfg(feature = "whatsapp")]
pub use whatsapp::WhatsAppChannel;

/// Trait for messaging channel adapters.
#[async_trait]
pub trait Channel: Send + Sync {
    /// Start the channel connection.
    async fn start(
        &mut self,
        event_tx: tokio::sync::mpsc::Sender<ChannelEvent>,
    ) -> Result<(), WaseemError>;

    /// Send a message via this channel.
    async fn send_message(
        &self,
        target: &str,
        message: &OutboundMessage,
    ) -> Result<(), WaseemError>;

    /// Stop the channel connection.
    async fn stop(&mut self) -> Result<(), WaseemError>;

    /// Get the channel kind.
    fn kind(&self) -> ChannelKind;

    /// Check if the channel is currently connected.
    fn is_connected(&self) -> bool;

    /// Whether this adapter supports a real session logout / unlink operation.
    /// Bot-token adapters (Telegram, Discord, Slack) and external daemons
    /// (Signal, iMessage, BlueBubbles) return `false` (`W-P1-16`).
    fn supports_logout(&self) -> bool {
        false
    }

    /// Log out and unlink the remote session, if supported by this adapter.
    async fn logout(&mut self) -> Result<(), WaseemError> {
        Err(WaseemError::channel(
            self.kind().as_str(),
            format!("{} does not support logout", self.kind()),
        ))
    }

    /// Optional non-secret adapter health/diagnostic metadata surfaced in
    /// `channels.status` (for example skipped `attributedBody` counts on iMessage).
    fn diagnostics(&self) -> Option<serde_json::Value> {
        None
    }
}
