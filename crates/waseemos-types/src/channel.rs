//! Channel kind definitions and channel-related types.

use serde::{Deserialize, Serialize};
use std::fmt;

/// All supported messaging channels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChannelKind {
    Whatsapp,
    Telegram,
    Discord,
    Slack,
    Signal,
    Imessage,
    Webchat,
    Matrix,
    Msteams,
    #[serde(rename = "bluebubbles")]
    BlueBubbles,
    Zalo,
    #[serde(rename = "zalouser")]
    ZaloUser,
    Nostr,
    Mattermost,
    #[serde(rename = "nextcloud-talk")]
    NextcloudTalk,
    Cli,
    Tui,
}

impl fmt::Display for ChannelKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl ChannelKind {
    /// Every channel variant in declaration order.
    pub const ALL: [Self; 17] = [
        Self::Whatsapp,
        Self::Telegram,
        Self::Discord,
        Self::Slack,
        Self::Signal,
        Self::Imessage,
        Self::Webchat,
        Self::Matrix,
        Self::Msteams,
        Self::BlueBubbles,
        Self::Zalo,
        Self::ZaloUser,
        Self::Nostr,
        Self::Mattermost,
        Self::NextcloudTalk,
        Self::Cli,
        Self::Tui,
    ];

    /// Canonical lowercase wire name used by `Display`, serde and session-id
    /// prefixes such as `telegram:-100123456` or `discord:channel-77`.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Whatsapp => "whatsapp",
            Self::Telegram => "telegram",
            Self::Discord => "discord",
            Self::Slack => "slack",
            Self::Signal => "signal",
            Self::Imessage => "imessage",
            Self::Webchat => "webchat",
            Self::Matrix => "matrix",
            Self::Msteams => "msteams",
            Self::BlueBubbles => "bluebubbles",
            Self::Zalo => "zalo",
            Self::ZaloUser => "zalouser",
            Self::Nostr => "nostr",
            Self::Mattermost => "mattermost",
            Self::NextcloudTalk => "nextcloud-talk",
            Self::Cli => "cli",
            Self::Tui => "tui",
        }
    }

    /// Parse the canonical lowercase channel name (inverse of `as_str`).
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == name)
    }

    /// Maximum message length for this channel (characters); `0` means no
    /// network adapter is implemented in this build. `Cli`/`Tui` are local
    /// session kinds and have no network length limit.
    pub fn max_message_length(&self) -> usize {
        match self {
            Self::Whatsapp => 65_536,
            Self::Telegram => 4_096,
            Self::Discord => 2_000,
            Self::Slack => 3_900,
            Self::Signal => 6_000,
            Self::Imessage => 20_000,
            Self::BlueBubbles => 20_000,
            Self::Cli | Self::Tui => usize::MAX,
            // Metadata-only enum variants kept for serde parsing and existing
            // SessionState.key JSON; no adapter exists, so no message length.
            Self::Webchat
            | Self::Matrix
            | Self::Msteams
            | Self::Zalo
            | Self::ZaloUser
            | Self::Nostr
            | Self::Mattermost
            | Self::NextcloudTalk => 0,
        }
    }

    /// The exact set of channel kinds backed by a real registered network
    /// adapter (`W-P1-15`). `Webchat` and `Cli`/`Tui` are internal/session
    /// kinds; the remaining variants are serde metadata only.
    pub const ADAPTER_CHANNELS: [ChannelKind; 7] = [
        Self::Whatsapp,
        Self::Telegram,
        Self::Discord,
        Self::Slack,
        Self::Signal,
        Self::Imessage,
        Self::BlueBubbles,
    ];

    /// Whether this channel kind has a real network adapter in this build.
    pub fn has_network_adapter(&self) -> bool {
        Self::ADAPTER_CHANNELS.contains(self)
    }

    /// Whether this channel's adapter supports outbound media attachments.
    /// `Imessage` and `BlueBubbles` explicitly reject media in `send_message`;
    /// metadata-only variants have no adapter at all.
    pub fn supports_media(&self) -> bool {
        matches!(
            self,
            Self::Whatsapp | Self::Telegram | Self::Discord | Self::Slack | Self::Signal
        )
    }

    /// Whether this channel's adapter supports group conversations.
    /// `BlueBubbles` routes group chat GUIDs verbatim (`W-P0-08`); `Imessage`
    /// joins `chat`/`chat_message_join` and replies via AppleScript `chat id`
    /// on macOS (`W-P1-12`).
    pub fn supports_groups(&self) -> bool {
        matches!(
            self,
            Self::Whatsapp
                | Self::Telegram
                | Self::Discord
                | Self::Slack
                | Self::Signal
                | Self::Imessage
                | Self::BlueBubbles
        )
    }

    /// Whether reactions are implemented. No adapter sends or handles reactions.
    pub fn supports_reactions(&self) -> bool {
        false
    }

    /// Whether typing indicators are implemented. No adapter sends them.
    pub fn supports_typing(&self) -> bool {
        false
    }
}

/// Canonicalize a WhatsApp phone number or JID for matching and outbound sends (`W-P1-14`).
///
/// - `@lid` identifiers are preserved verbatim (never coerced to phone digits).
/// - `@g.us` group JIDs are preserved verbatim (never phone-normalized).
/// - `@s.whatsapp.net` JIDs strip an optional `:device` suffix and validate
///   the phone user part (`7..=15` ASCII digits).
/// - Bare phone numbers (digits with optional `+`, spaces, hyphens, or
///   parentheses) normalize to `<digits>@s.whatsapp.net` when `7..=15` digits.
/// - Unknown domains, empty strings, or arbitrary text return `None`.
pub fn normalize_whatsapp_address(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some((local, domain)) = trimmed.split_once('@') {
        if local.is_empty() || domain.is_empty() || domain.contains('@') {
            return None;
        }
        let domain_lower = domain.to_ascii_lowercase();
        match domain_lower.as_str() {
            "lid" => {
                if local.chars().any(char::is_whitespace) {
                    return None;
                }
                Some(format!("{local}@lid"))
            }
            "g.us" => {
                if local.chars().any(char::is_whitespace) {
                    return None;
                }
                Some(format!("{local}@g.us"))
            }
            "s.whatsapp.net" => {
                let user_part = match local.split_once(':') {
                    Some((user, device)) => {
                        if device.is_empty() || !device.chars().all(|c| c.is_ascii_digit()) {
                            return None;
                        }
                        user
                    }
                    None => local,
                };
                normalize_phone_digits(user_part).map(|digits| format!("{digits}@s.whatsapp.net"))
            }
            _ => None,
        }
    } else {
        normalize_phone_digits(trimmed).map(|digits| format!("{digits}@s.whatsapp.net"))
    }
}

fn normalize_phone_digits(raw: &str) -> Option<String> {
    if !raw
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | ' ' | '(' | ')'))
    {
        return None;
    }
    let digits: String = raw.chars().filter(char::is_ascii_digit).collect();
    (7..=15).contains(&digits.len()).then_some(digits)
}

/// Inbound event from a channel adapter.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelEvent {
    pub kind: ChannelEventKind,
    pub channel: ChannelKind,
    pub peer_id: String,
    pub timestamp: chrono::DateTime<chrono::Utc>,
}

/// Types of channel events.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ChannelEventKind {
    /// Incoming text message.
    Message {
        /// Actual sender identity when the reply target differs (for example Discord DMs).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sender_id: Option<String>,
        text: String,
        message_id: String,
        sender_name: Option<String>,
        group_id: Option<String>,
        reply_to: Option<String>,
        /// Structured platform confirmation that the bot was mentioned or replied to.
        /// `None` = adapter does not compute mentions (use documented fallback);
        /// `Some(true)` = platform metadata confirms a real bot mention/reply;
        /// `Some(false)` = platform metadata confirms the bot was NOT mentioned.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mentioned_bot: Option<bool>,
    },
    /// Incoming media message.
    Media {
        media_type: MediaType,
        url: Option<String>,
        data: Option<Vec<u8>>,
        caption: Option<String>,
        message_id: String,
        sender_name: Option<String>,
        group_id: Option<String>,
    },
    /// Reaction to a message.
    Reaction {
        emoji: String,
        message_id: String,
        sender_name: Option<String>,
    },
    /// Channel connected.
    Connected,
    /// Channel disconnected.
    Disconnected { reason: Option<String> },
    /// QR code for pairing.
    QrCode { data: String },
}

/// Media types supported across channels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MediaType {
    Image,
    Audio,
    Video,
    Document,
    Sticker,
    Voice,
    Location,
    Contact,
}

/// Outbound message to send via a channel.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutboundMessage {
    pub text: Option<String>,
    pub media: Option<OutboundMedia>,
    pub reply_to: Option<String>,
}

/// Media attachment for outbound messages.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutboundMedia {
    pub media_type: MediaType,
    pub data: Vec<u8>,
    pub filename: Option<String>,
    pub mime_type: Option<String>,
    pub caption: Option<String>,
}

impl OutboundMessage {
    /// Create a text-only outbound message.
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: Some(text.into()),
            media: None,
            reply_to: None,
        }
    }

    /// Create a text reply to a specific message.
    pub fn reply(text: impl Into<String>, reply_to: impl Into<String>) -> Self {
        Self {
            text: Some(text.into()),
            media: None,
            reply_to: Some(reply_to.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_display_roundtrip() {
        let channels = [
            ChannelKind::Whatsapp,
            ChannelKind::Telegram,
            ChannelKind::Discord,
            ChannelKind::Slack,
            ChannelKind::Signal,
        ];
        for ch in channels {
            let s = ch.to_string();
            let parsed: ChannelKind = serde_json::from_str(&format!("\"{}\"", s)).unwrap();
            assert_eq!(ch, parsed);
        }
    }

    #[test]
    fn channel_names_roundtrip_through_from_name_and_serde() {
        for ch in ChannelKind::ALL {
            assert_eq!(ChannelKind::from_name(ch.as_str()), Some(ch));
            let parsed: ChannelKind = serde_json::from_str(&format!("\"{}\"", ch)).unwrap();
            assert_eq!(ch, parsed);
            assert_eq!(ch.to_string(), ch.as_str());
        }
        assert_eq!(ChannelKind::from_name("Telegram"), None);
        assert_eq!(ChannelKind::from_name("unknown"), None);
        assert_eq!(ChannelKind::from_name(""), None);
    }

    #[test]
    fn max_message_length_is_reasonable() {
        assert!(ChannelKind::Telegram.max_message_length() <= 4_096);
        assert!(ChannelKind::Discord.max_message_length() <= 2_000);
        assert_eq!(ChannelKind::Cli.max_message_length(), usize::MAX);
    }

    #[test]
    fn outbound_message_text_helper() {
        let msg = OutboundMessage::text("Hello");
        assert_eq!(msg.text.as_deref(), Some("Hello"));
        assert!(msg.media.is_none());
    }

    #[test]
    fn adapter_and_capability_metadata_are_truthful_for_all_17_variants() {
        let all = [
            ChannelKind::Whatsapp,
            ChannelKind::Telegram,
            ChannelKind::Discord,
            ChannelKind::Slack,
            ChannelKind::Signal,
            ChannelKind::Imessage,
            ChannelKind::BlueBubbles,
            ChannelKind::Webchat,
            ChannelKind::Matrix,
            ChannelKind::Msteams,
            ChannelKind::Zalo,
            ChannelKind::ZaloUser,
            ChannelKind::Nostr,
            ChannelKind::Mattermost,
            ChannelKind::NextcloudTalk,
            ChannelKind::Cli,
            ChannelKind::Tui,
        ];
        assert_eq!(all.len(), 17);
        for kind in all {
            assert_eq!(
                kind.has_network_adapter(),
                ChannelKind::ADAPTER_CHANNELS.contains(&kind),
                "{kind}: network adapter flag mismatch"
            );
            assert!(
                !kind.supports_media() || kind.has_network_adapter(),
                "{kind}: media without adapter"
            );
            assert!(
                !kind.supports_groups() || kind.has_network_adapter(),
                "{kind}: groups without adapter"
            );
            assert!(
                !kind.supports_reactions(),
                "{kind}: reactions not implemented"
            );
            assert!(!kind.supports_typing(), "{kind}: typing not implemented");
            if !kind.has_network_adapter() && !matches!(kind, ChannelKind::Cli | ChannelKind::Tui) {
                assert_eq!(kind.max_message_length(), 0, "{kind}: metadata-only length");
            }
        }
        assert_eq!(ChannelKind::ADAPTER_CHANNELS.len(), 7);
        assert!(ChannelKind::Whatsapp.supports_media());
        assert!(ChannelKind::Telegram.supports_media());
        assert!(ChannelKind::Discord.supports_media());
        assert!(ChannelKind::Slack.supports_media());
        assert!(ChannelKind::Signal.supports_media());
        assert!(!ChannelKind::Imessage.supports_media());
        assert!(!ChannelKind::BlueBubbles.supports_media());
        assert!(ChannelKind::BlueBubbles.supports_groups());
        assert!(ChannelKind::Imessage.supports_groups());
        assert_eq!(ChannelKind::Slack.max_message_length(), 3_900);
        assert!(!ChannelKind::Matrix.has_network_adapter());
        assert!(!ChannelKind::Webchat.has_network_adapter());
    }

    #[test]
    fn normalize_whatsapp_address_handles_phones_jids_lids_and_groups() {
        assert_eq!(
            normalize_whatsapp_address("923164290739").as_deref(),
            Some("923164290739@s.whatsapp.net")
        );
        assert_eq!(
            normalize_whatsapp_address("+92 316-4290739").as_deref(),
            Some("923164290739@s.whatsapp.net")
        );
        assert_eq!(
            normalize_whatsapp_address("+1 (234) 567890").as_deref(),
            Some("1234567890@s.whatsapp.net")
        );
        assert_eq!(
            normalize_whatsapp_address("923164290739@s.whatsapp.net").as_deref(),
            Some("923164290739@s.whatsapp.net")
        );
        assert_eq!(
            normalize_whatsapp_address("923164290739:2@S.WHATSAPP.NET").as_deref(),
            Some("923164290739@s.whatsapp.net")
        );
        assert_eq!(
            normalize_whatsapp_address("123456@lid").as_deref(),
            Some("123456@lid")
        );
        assert_eq!(
            normalize_whatsapp_address("120363012345678901@g.us").as_deref(),
            Some("120363012345678901@g.us")
        );
        assert_eq!(
            normalize_whatsapp_address("123456789-12345@g.us").as_deref(),
            Some("123456789-12345@g.us")
        );
        assert_eq!(normalize_whatsapp_address(""), None);
        assert_eq!(normalize_whatsapp_address("abc"), None);
        assert_eq!(normalize_whatsapp_address("12345"), None);
        assert_eq!(normalize_whatsapp_address("1234567890123456"), None);
        assert_eq!(normalize_whatsapp_address("923164290739@unknown.net"), None);
        assert_eq!(
            normalize_whatsapp_address("923164290739:bad@s.whatsapp.net"),
            None
        );
        assert_ne!(
            normalize_whatsapp_address("92316429073999@s.whatsapp.net"),
            normalize_whatsapp_address("923164290739")
        );
    }
}
