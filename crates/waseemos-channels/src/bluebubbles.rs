//! BlueBubbles channel adapter for cross-platform iMessage support.
//!
//! BlueBubbles (https://bluebubbles.app) is an open-source iMessage bridge that runs on macOS
//! and provides a REST API for sending/receiving iMessage from any platform.
//!
//! Implemented behavior (verified against BlueBubbles Server routes in
//! `packages/server/src/server/api/http/api/v1/httpRoutes.ts` and validators):
//! - Authentication probe `GET /api/v1/ping?password=...` during `start`
//! - Chat list via `POST /api/v1/chat/query`
//! - Message polling via `GET /api/v1/chat/{guid}/message` (5s interval, top 5 chats, 20 messages each)
//! - Text sending via `POST /api/v1/message/text` addressed by chat GUID; group replies use the
//!   inbound chat GUID directly, DM handles resolve through the cache or `POST /api/v1/chat/new`
//! - Bounded dedup cache (5,000 GUIDs) plus per-chat high-water cursors; startup seeds the
//!   cursor from the newest message per chat so restarts do not replay older history
//! - Tracked polling health: 3 consecutive failed poll cycles mark the channel disconnected
//!   and surface the last scrubbed error through [`BlueBubblesChannel::poll_health`]
//!
//! Media sending, reactions, typing indicators and WebSocket notifications are not
//! implemented here; outbound media is rejected with an error.
//!
//! This adapter enables iMessage functionality on Windows/Linux by connecting
//! to a BlueBubbles server running on a macOS device.

use async_trait::async_trait;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, RwLock};
use tokio::time::{sleep, timeout};
use tracing::{error, info, warn};

use waseemos_config::schema::BlueBubblesConfig;
use waseemos_types::channel::{ChannelEvent, ChannelEventKind, ChannelKind, OutboundMessage};
use waseemos_types::WaseemError;

use crate::Channel;

/// Maximum number of message GUIDs kept in the bounded dedup cache.
const SEEN_CACHE_CAPACITY: usize = 5_000;
/// Failed poll cycles before the channel reports disconnected and reconnects.
const POLL_FAILURE_THRESHOLD: u32 = 3;
/// Chats polled per cycle (most recent first).
const POLL_CHAT_LIMIT: usize = 5;
/// Messages fetched per chat per poll.
const POLL_MESSAGE_LIMIT: i32 = 20;
/// Overlap window (milliseconds) tolerated when comparing message timestamps.
const CURSOR_OVERLAP_MS: u64 = 2_000;

/// BlueBubbles API client configuration.
#[derive(Debug, Clone)]
pub struct BlueBubblesClientConfig {
    /// BlueBubbles server URL (e.g., http://192.168.1.100:1234).
    pub server_url: String,
    /// API password for BlueBubbles server.
    pub api_password: String,
    /// Device ID for this client.
    pub device_id: String,
    /// Request timeout in seconds.
    pub timeout_secs: u64,
    /// Auto-reconnect on disconnect.
    pub auto_reconnect: bool,
    /// Reconnect delay in seconds.
    pub reconnect_delay_secs: u64,
    /// Maximum reconnect attempts (0 = unlimited).
    pub max_reconnect_attempts: u32,
    /// Polling interval in seconds (default 5).
    pub poll_interval_secs: u64,
}

impl Default for BlueBubblesClientConfig {
    fn default() -> Self {
        Self {
            server_url: "http://localhost:1234".to_string(),
            api_password: String::new(),
            device_id: format!(
                "waseemos-{}",
                uuid::Uuid::new_v4()
                    .to_string()
                    .split('-')
                    .next()
                    .unwrap_or("unknown")
            ),
            timeout_secs: 30,
            auto_reconnect: true,
            reconnect_delay_secs: 5,
            max_reconnect_attempts: 10,
            poll_interval_secs: 5,
        }
    }
}

/// BlueBubbles connection states.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlueBubblesState {
    Disconnected,
    Connecting,
    Connected,
    Reconnecting,
    Failed,
}

impl std::fmt::Display for BlueBubblesState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Disconnected => write!(f, "disconnected"),
            Self::Connecting => write!(f, "connecting"),
            Self::Connected => write!(f, "connected"),
            Self::Reconnecting => write!(f, "reconnecting"),
            Self::Failed => write!(f, "failed"),
        }
    }
}

/// BlueBubbles message types.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BlueBubblesMessage {
    #[serde(default)]
    pub guid: String,
    pub text: Option<String>,
    pub handle: Option<BlueBubblesHandle>,
    pub handle_id: Option<String>,
    pub date_created: Option<u64>,
    pub date_delivered: Option<u64>,
    pub date_read: Option<u64>,
    pub date_edited: Option<u64>,
    pub is_from_me: bool,
    pub has_attachments: bool,
    pub has_reactions: bool,
    pub attachments: Vec<BlueBubblesAttachment>,
    pub error: Option<i32>,
    pub chat: Option<BlueBubblesChat>,
    /// Chat records returned by `GET /api/v1/chat/{guid}/message` (`chats` array).
    pub chats: Vec<BlueBubblesChat>,
    #[serde(alias = "original_guid")]
    pub original_guid: Option<String>,
    #[serde(alias = "thread_originator_guid")]
    pub thread_originator_guid: Option<String>,
    #[serde(alias = "thread_originator_part")]
    pub thread_originator_part: Option<String>,
}
impl BlueBubblesMessage {
    /// Chat record attached to the message: the singular `chat` field from older
    /// payloads or the first entry of the `chats` array from the chat messages endpoint.
    pub fn primary_chat(&self) -> Option<&BlueBubblesChat> {
        self.chat.as_ref().or_else(|| self.chats.first())
    }
    /// Sender handle address when present.
    pub fn sender_handle(&self) -> Option<&str> {
        self.handle
            .as_ref()
            .map(|handle| handle.address.as_str())
            .or(self.handle_id.as_deref())
            .filter(|value| !value.is_empty())
    }
}

/// Handle (contact) information.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BlueBubblesHandle {
    pub address: String,
    pub service: String,
    pub country: Option<String>,
}

/// Chat information.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BlueBubblesChat {
    pub guid: String,
    pub chat_identifier: String,
    pub is_archived: bool,
    pub is_group: bool,
    pub display_name: Option<String>,
    pub participants: Vec<String>,
}

/// Attachment information.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BlueBubblesAttachment {
    pub guid: String,
    pub blur_hash: Option<String>,
    pub file_size: Option<i64>,
    pub height: Option<i32>,
    pub width: Option<i32>,
    pub mime_type: Option<String>,
    pub transfer_name: Option<String>,
}

/// Send message request (`POST /api/v1/message/text`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SendMessageRequest {
    pub chat_guid: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temp_guid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected_message_guid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effect_id: Option<String>,
}

/// API response wrapper.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiResponse<T> {
    pub status: i32,
    pub message: String,
    pub data: Option<T>,
}

/// Public snapshot of polling health for status reporting and tests.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PollHealthSnapshot {
    pub consecutive_poll_failures: u32,
    pub last_poll_error: Option<String>,
    pub last_success_unix: Option<u64>,
}

#[derive(Debug, Clone, Default)]
struct PollHealth {
    consecutive_poll_failures: u32,
    last_poll_error: Option<String>,
    last_success_unix: Option<u64>,
}

/// Bounded FIFO dedup cache: remembers at most `capacity` recently seen GUIDs.
#[derive(Debug)]
struct SeenCache {
    order: VecDeque<String>,
    set: HashSet<String>,
    capacity: usize,
}
impl SeenCache {
    fn new(capacity: usize) -> Self {
        Self {
            order: VecDeque::new(),
            set: HashSet::new(),
            capacity: capacity.max(1),
        }
    }
    fn contains(&self, id: &str) -> bool {
        self.set.contains(id)
    }
    /// Insert `id`; returns true if it was newly inserted.
    fn insert(&mut self, id: String) -> bool {
        if !self.set.insert(id.clone()) {
            return false;
        }
        self.order.push_back(id);
        while self.order.len() > self.capacity {
            if let Some(old) = self.order.pop_front() {
                self.set.remove(&old);
            }
        }
        true
    }
    fn len(&self) -> usize {
        self.set.len()
    }
}

/// BlueBubbles channel adapter.
pub struct BlueBubblesChannel {
    config: BlueBubblesClientConfig,
    state: Arc<RwLock<BlueBubblesState>>,
    health: Arc<RwLock<PollHealth>>,
    client: Client,
    event_tx: Option<mpsc::Sender<ChannelEvent>>,
    /// Shutdown signal.
    shutdown_tx: Option<tokio::sync::oneshot::Sender<()>>,
    /// Worker handle.
    worker_handle: Option<tokio::task::JoinHandle<()>>,
    /// Active chats cache.
    active_chats: Arc<RwLock<HashMap<String, BlueBubblesChat>>>,
}

impl BlueBubblesChannel {
    /// Create a new BlueBubbles channel.
    pub fn new(config: BlueBubblesClientConfig) -> Self {
        let client = Client::builder()
            .timeout(Duration::from_secs(config.timeout_secs))
            .build()
            .expect("Failed to build HTTP client");

        Self {
            config,
            state: Arc::new(RwLock::new(BlueBubblesState::Disconnected)),
            health: Arc::new(RwLock::new(PollHealth::default())),
            client,
            event_tx: None,
            shutdown_tx: None,
            worker_handle: None,
            active_chats: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    /// Create from schema config.
    pub fn from_schema_config(config: &BlueBubblesConfig) -> Self {
        let client_config = BlueBubblesClientConfig {
            server_url: config.server_url.clone(),
            api_password: config.api_password.clone(),
            device_id: config.device_id.clone().unwrap_or_else(|| {
                format!(
                    "waseemos-{}",
                    uuid::Uuid::new_v4()
                        .to_string()
                        .split('-')
                        .next()
                        .unwrap_or("unknown")
                )
            }),
            timeout_secs: config.timeout_secs.unwrap_or(30),
            auto_reconnect: config.auto_reconnect.unwrap_or(true),
            reconnect_delay_secs: config.reconnect_delay_secs.unwrap_or(5),
            max_reconnect_attempts: config.max_reconnect_attempts.unwrap_or(10),
            poll_interval_secs: 5,
        };
        Self::new(client_config)
    }

    /// Get current connection state.
    pub async fn state(&self) -> BlueBubblesState {
        *self.state.read().await
    }

    /// Snapshot of the worker's polling health (consecutive failures, last
    /// scrubbed poll error and last successful poll time).
    pub async fn poll_health(&self) -> PollHealthSnapshot {
        let health = self.health.read().await;
        PollHealthSnapshot {
            consecutive_poll_failures: health.consecutive_poll_failures,
            last_poll_error: health.last_poll_error.clone(),
            last_success_unix: health.last_success_unix,
        }
    }

    /// Build API URL.
    fn api_url(&self, endpoint: &str) -> String {
        format!(
            "{}/api/v1{}",
            self.config.server_url.trim_end_matches('/'),
            endpoint
        )
    }

    /// Construct a channel error with all configured credentials scrubbed from
    /// the message and bounded body text (reqwest error Display includes the full
    /// URL with `?password=...`, and servers can echo it in HTTP error bodies).
    fn safe_error(&self, context: &str, detail: &str) -> WaseemError {
        let bounded = waseemos_utils::secrets::bound_body(detail, 4096);
        let safe =
            waseemos_utils::secrets::scrub_secrets(bounded, [self.config.api_password.as_str()]);
        WaseemError::channel("bluebubbles", format!("{context}: {safe}"))
    }

    /// Verify credentials against `GET /api/v1/ping` (the BlueBubbles server has
    /// no `/request-auth` route; `ping` is protected by the same auth middleware).
    async fn authenticate(&self) -> Result<(), WaseemError> {
        let url = self.api_url("/ping");

        let response = self
            .client
            .get(&url)
            .query(&[("password", self.config.api_password.as_str())])
            .send()
            .await
            .map_err(|e| {
                self.safe_error(
                    "Failed to connect to BlueBubbles",
                    &e.without_url().to_string(),
                )
            })?;

        if !response.status().is_success() {
            let status = response.status();
            let text = response.text().await.unwrap_or_default();
            return Err(self.safe_error(
                &format!("BlueBubbles authentication failed ({status})"),
                &text,
            ));
        }

        let api_response: ApiResponse<String> = response.json().await.map_err(|e| {
            self.safe_error("Failed to parse BlueBubbles ping response", &e.to_string())
        })?;

        if api_response.status != 200 || api_response.data.as_deref() != Some("pong") {
            return Err(self.safe_error("BlueBubbles authentication error", &api_response.message));
        }

        info!("Authenticated with BlueBubbles server (ping ok)");
        Ok(())
    }

    /// Send a message via `POST /api/v1/message/text`.
    async fn send_message_api(
        &self,
        chat_guid: &str,
        message: &str,
    ) -> Result<BlueBubblesMessage, WaseemError> {
        let url = self.api_url("/message/text");

        let request = SendMessageRequest {
            chat_guid: chat_guid.to_string(),
            message: message.to_string(),
            temp_guid: Some(uuid::Uuid::new_v4().to_string()),
            method: Some("private-api".to_string()),
            subject: None,
            selected_message_guid: None,
            effect_id: None,
        };

        let response = self
            .client
            .post(&url)
            .query(&[("password", self.config.api_password.as_str())])
            .json(&request)
            .send()
            .await
            .map_err(|e| self.safe_error("Failed to send message", &e.without_url().to_string()))?;

        if !response.status().is_success() {
            let status = response.status();
            let text = response.text().await.unwrap_or_default();
            return Err(self.safe_error(&format!("BlueBubbles send failed ({status})"), &text));
        }

        let api_response: ApiResponse<BlueBubblesMessage> = response
            .json()
            .await
            .map_err(|e| self.safe_error("Failed to parse send response", &e.to_string()))?;

        if api_response.status != 200 {
            return Err(self.safe_error("BlueBubbles send error", &api_response.message));
        }

        let msg = api_response.data.ok_or_else(|| {
            WaseemError::channel(
                "bluebubbles",
                "BlueBubbles did not return message data".to_string(),
            )
        })?;

        Ok(msg)
    }

    /// Fetch recent chats via `POST /api/v1/chat/query`.
    async fn fetch_chats(&self) -> Result<Vec<BlueBubblesChat>, WaseemError> {
        let url = self.api_url("/chat/query");

        let response = self
            .client
            .post(&url)
            .query(&[("password", self.config.api_password.as_str())])
            .json(&serde_json::json!({"limit": 50, "offset": 0}))
            .send()
            .await
            .map_err(|e| self.safe_error("Failed to fetch chats", &e.without_url().to_string()))?;

        if !response.status().is_success() {
            let status = response.status();
            let text = response.text().await.unwrap_or_default();
            return Err(
                self.safe_error(&format!("BlueBubbles fetch chats failed ({status})"), &text)
            );
        }

        let api_response: ApiResponse<Vec<BlueBubblesChat>> = response
            .json()
            .await
            .map_err(|e| self.safe_error("Failed to parse chats response", &e.to_string()))?;

        if api_response.status != 200 {
            return Err(self.safe_error("BlueBubbles fetch chats error", &api_response.message));
        }

        let chats = api_response.data.unwrap_or_default();

        // Update cache
        {
            let mut cache = self.active_chats.write().await;
            for chat in &chats {
                cache.insert(chat.guid.clone(), chat.clone());
            }
        }

        Ok(chats)
    }

    /// Fetch messages from a chat via `GET /api/v1/chat/{guid}/message`.
    async fn fetch_messages(
        &self,
        chat_guid: &str,
        limit: i32,
    ) -> Result<Vec<BlueBubblesMessage>, WaseemError> {
        let mut url = reqwest::Url::parse(&self.config.server_url)
            .map_err(|e| self.safe_error("Invalid BlueBubbles server URL", &e.to_string()))?;
        url.path_segments_mut()
            .map_err(|_| {
                self.safe_error(
                    "Invalid BlueBubbles server URL",
                    "URL cannot be used as a base",
                )
            })?
            .extend(["api", "v1", "chat", chat_guid, "message"]);
        url.query_pairs_mut()
            .append_pair("password", &self.config.api_password)
            .append_pair("limit", &limit.to_string())
            .append_pair("sort", "DESC")
            .append_pair("with", "attachment");

        let response = self.client.get(url).send().await.map_err(|e| {
            self.safe_error("Failed to fetch messages", &e.without_url().to_string())
        })?;

        if !response.status().is_success() {
            let status = response.status();
            let text = response.text().await.unwrap_or_default();
            return Err(self.safe_error(
                &format!("BlueBubbles fetch messages failed ({status})"),
                &text,
            ));
        }

        let api_response: ApiResponse<Vec<BlueBubblesMessage>> = response
            .json()
            .await
            .map_err(|e| self.safe_error("Failed to parse messages response", &e.to_string()))?;

        if api_response.status != 200 {
            return Err(self.safe_error("BlueBubbles fetch messages error", &api_response.message));
        }

        Ok(api_response.data.unwrap_or_default())
    }

    /// Convert phone number or email to iMessage handle.
    fn normalize_handle(target: &str) -> String {
        if target.contains('@') {
            // Email address
            target.to_lowercase()
        } else {
            // Phone number - remove non-digits
            let digits: String = target.chars().filter(|c| c.is_ascii_digit()).collect();
            format!("+{}", digits)
        }
    }

    /// BlueBubbles chat GUIDs have the form `<service>;<type>;<identifier>`
    /// (for example `iMessage;-;+12345678900` or `iMessage;+;chat123`).
    fn looks_like_chat_guid(target: &str) -> bool {
        target.contains(';')
    }

    /// Resolve an outbound target to a chat GUID. Chat GUIDs (including inbound
    /// group `group_id`s) are used verbatim and never normalized as phone
    /// handles; plain handles resolve through the DM chat cache or `/chat/new`.
    async fn resolve_target_chat_guid(&self, target: &str) -> Result<String, WaseemError> {
        if Self::looks_like_chat_guid(target) {
            return Ok(target.to_string());
        }
        if let Some(guid) = self
            .active_chats
            .read()
            .await
            .get(target)
            .map(|chat| chat.guid.clone())
        {
            return Ok(guid);
        }
        self.get_chat_guid_for_target(target).await
    }

    /// Get or create chat GUID for a DM handle.
    async fn get_chat_guid_for_target(&self, target: &str) -> Result<String, WaseemError> {
        let handle = Self::normalize_handle(target);

        // Check cache first
        {
            let cache = self.active_chats.read().await;
            for (guid, chat) in cache.iter() {
                if chat.participants.contains(&handle) && !chat.is_group {
                    return Ok(guid.clone());
                }
            }
        }

        // Create a new chat via the documented route
        let url = self.api_url("/chat/new");

        #[derive(Serialize)]
        struct CreateChatRequest {
            addresses: Vec<String>,
            service: String,
        }

        let request = CreateChatRequest {
            addresses: vec![handle.clone()],
            service: "iMessage".to_string(),
        };

        let response = self
            .client
            .post(&url)
            .query(&[("password", self.config.api_password.as_str())])
            .json(&request)
            .send()
            .await
            .map_err(|e| self.safe_error("Failed to create chat", &e.without_url().to_string()))?;

        if !response.status().is_success() {
            let status = response.status();
            let text = response.text().await.unwrap_or_default();
            // Chat might already exist, try to find it
            self.fetch_chats().await?;

            let cache = self.active_chats.read().await;
            for (guid, chat) in cache.iter() {
                if chat.participants.contains(&handle) && !chat.is_group {
                    return Ok(guid.clone());
                }
            }

            return Err(self.safe_error(
                &format!("Could not create or find chat for handle: {handle} ({status})"),
                &text,
            ));
        }

        let api_response: ApiResponse<BlueBubblesChat> = response
            .json()
            .await
            .map_err(|e| self.safe_error("Failed to parse create chat response", &e.to_string()))?;

        if api_response.status != 200 {
            return Err(self.safe_error("BlueBubbles create chat error", &api_response.message));
        }

        let chat = api_response.data.ok_or_else(|| {
            WaseemError::channel(
                "bluebubbles",
                "BlueBubbles did not return chat data".to_string(),
            )
        })?;

        // Add to cache
        let guid = chat.guid.clone();
        {
            let mut cache = self.active_chats.write().await;
            cache.insert(guid.clone(), chat);
        }

        Ok(guid)
    }

    /// Poll for new messages from the most recent chats. A cycle fails when the
    /// chat list cannot be fetched or every chat message fetch fails, so silent
    /// total ingestion failure cannot masquerade as `connected`.
    async fn poll_messages(&self) -> Result<Vec<BlueBubblesMessage>, WaseemError> {
        let chats = self.fetch_chats().await?;
        let mut all_messages = Vec::new();
        let mut attempted = 0usize;
        let mut failed = 0usize;
        let mut first_error: Option<WaseemError> = None;

        for chat in chats.iter().take(POLL_CHAT_LIMIT) {
            attempted += 1;
            match self.fetch_messages(&chat.guid, POLL_MESSAGE_LIMIT).await {
                Ok(messages) => {
                    for msg in messages {
                        if !msg.is_from_me {
                            all_messages.push(msg);
                        }
                    }
                }
                Err(e) => {
                    failed += 1;
                    if first_error.is_none() {
                        first_error = Some(e);
                    }
                }
            }
        }
        if attempted > 0 && failed == attempted {
            return Err(first_error.unwrap_or_else(|| {
                WaseemError::channel("bluebubbles", "All chat message fetches failed".to_string())
            }));
        }
        if failed > 0 {
            warn!(
                failed,
                attempted,
                error = %first_error.as_ref().map(ToString::to_string).unwrap_or_default(),
                "Some BlueBubbles chat message fetches failed"
            );
        }

        Ok(all_messages)
    }

    /// Convert a polled message into a gateway `ChannelEvent`.
    /// Returns `None` for outbound echoes and messages without text.
    fn message_to_event(message: BlueBubblesMessage) -> Option<ChannelEvent> {
        if message.is_from_me {
            return None;
        }
        let text = message
            .text
            .clone()
            .filter(|text| !text.trim().is_empty())?;
        let chat = message.primary_chat();
        let group_id = chat
            .filter(|chat| chat.is_group)
            .map(|chat| chat.guid.clone());
        let chat_guid = chat.map(|chat| chat.guid.clone());
        let sender = message.sender_handle().map(str::to_owned);
        // `peer_id` is the conversation/reply target; `sender_id` is the human sender.
        let peer_id = chat_guid.or_else(|| sender.clone()).unwrap_or_default();
        if peer_id.is_empty() {
            return None;
        }
        Some(ChannelEvent {
            kind: ChannelEventKind::Message {
                sender_id: sender,
                text,
                message_id: message.guid,
                sender_name: None,
                group_id,
                reply_to: message.thread_originator_guid,
                mentioned_bot: None,
            },
            channel: ChannelKind::BlueBubbles,
            peer_id,
            timestamp: chrono::Utc::now(),
        })
    }

    /// Main connection worker.
    async fn connection_worker(
        config: BlueBubblesClientConfig,
        state: Arc<RwLock<BlueBubblesState>>,
        health: Arc<RwLock<PollHealth>>,
        client: Client,
        event_tx: mpsc::Sender<ChannelEvent>,
        mut shutdown_rx: tokio::sync::oneshot::Receiver<()>,
        active_chats: Arc<RwLock<HashMap<String, BlueBubblesChat>>>,
    ) {
        let worker = Self::new(config.clone());
        let mut seen = SeenCache::new(SEEN_CACHE_CAPACITY);
        let mut cursors: HashMap<String, u64> = HashMap::new();
        let mut seeded = false;
        let mut reconnect_attempts = 0;
        let password = config.api_password.clone();

        loop {
            *state.write().await = BlueBubblesState::Connecting;

            // Test connection using the protected ping route.
            let url = worker.api_url("/ping");
            let connection_result = timeout(
                Duration::from_secs(config.timeout_secs),
                client
                    .get(&url)
                    .query(&[("password", password.as_str())])
                    .send(),
            )
            .await;

            match connection_result {
                Ok(Ok(response)) if response.status().is_success() => {
                    *state.write().await = BlueBubblesState::Connected;
                    reconnect_attempts = 0;
                    info!("Connected to BlueBubbles server at {}", config.server_url);

                    let event = ChannelEvent {
                        kind: ChannelEventKind::Connected,
                        channel: ChannelKind::BlueBubbles,
                        peer_id: "system".into(),
                        timestamp: chrono::Utc::now(),
                    };
                    let _ = event_tx.send(event).await;

                    let mut ticker = tokio::time::interval(Duration::from_secs(
                        config.poll_interval_secs.max(1),
                    ));
                    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                    ticker.tick().await;
                    loop {
                        tokio::select! {
                            _ = ticker.tick() => {
                                let poll = worker.poll_messages();
                                tokio::pin!(poll);
                                let result = tokio::select! {
                                    _ = &mut shutdown_rx => {
                                        info!("BlueBubbles connection worker shutting down");
                                        *state.write().await = BlueBubblesState::Disconnected;
                                        return;
                                    }
                                    result = &mut poll => result,
                                };
                                match result {
                                    Ok(messages) => {
                                        {
                                            let mut h = health.write().await;
                                            h.consecutive_poll_failures = 0;
                                            h.last_poll_error = None;
                                            h.last_success_unix = Some(
                                                std::time::SystemTime::now()
                                                    .duration_since(std::time::UNIX_EPOCH)
                                                    .map(|d| d.as_secs())
                                                    .unwrap_or(0),
                                            );
                                        }
                                        if !seeded {
                                            // First successful cycle seeds cursors and dedup
                                            // so startup does not replay older history.
                                            for message in messages {
                                                if let Some(chat) = message.primary_chat() {
                                                    let cursor = cursors
                                                        .entry(chat.guid.clone())
                                                        .or_default();
                                                    *cursor = (*cursor).max(
                                                        message.date_created.unwrap_or(0),
                                                    );
                                                }
                                                seen.insert(message.guid);
                                            }
                                            seeded = true;
                                            tracing::debug!(
                                                cached = seen.len(),
                                                "BlueBubbles dedup cache seeded from history"
                                            );
                                        } else {
                                            for message in messages {
                                                let chat_key = message
                                                    .primary_chat()
                                                    .map(|chat| chat.guid.clone())
                                                    .unwrap_or_default();
                                                let created = message.date_created.unwrap_or(0);
                                                let cursor =
                                                    cursors.get(&chat_key).copied().unwrap_or(0);
                                                if created != 0
                                                    && cursor != 0
                                                    && created + CURSOR_OVERLAP_MS < cursor
                                                {
                                                    continue;
                                                }
                                                if seen.contains(&message.guid)
                                                    || !seen.insert(message.guid.clone())
                                                {
                                                    continue;
                                                }
                                                if created != 0 {
                                                    let entry =
                                                        cursors.entry(chat_key).or_default();
                                                    *entry = (*entry).max(created);
                                                }
                                                if let Some(event) =
                                                    Self::message_to_event(message)
                                                {
                                                    let _ = event_tx.send(event).await;
                                                }
                                            }
                                        }
                                        *active_chats.write().await =
                                            worker.active_chats.read().await.clone();
                                    }
                                    Err(error) => {
                                        let message = error.to_string();
                                        let mut h = health.write().await;
                                        h.consecutive_poll_failures =
                                            h.consecutive_poll_failures.saturating_add(1);
                                        h.last_poll_error = Some(message.clone());
                                        let failures = h.consecutive_poll_failures;
                                        drop(h);
                                        if failures >= POLL_FAILURE_THRESHOLD {
                                            warn!(failures, error = %message, "BlueBubbles polling failed repeatedly; reconnecting");
                                            *state.write().await = BlueBubblesState::Reconnecting;
                                            break;
                                        }
                                        warn!(failures, error = %message, "BlueBubbles polling failed");
                                    }
                                }
                            }
                            _ = &mut shutdown_rx => {
                                info!("BlueBubbles connection worker shutting down");
                                *state.write().await = BlueBubblesState::Disconnected;
                                return;
                            }
                        }
                    }
                }
                _ => {
                    warn!("Failed to connect to BlueBubbles server");
                    *state.write().await = BlueBubblesState::Reconnecting;
                }
            }

            if !config.auto_reconnect {
                break;
            }

            if config.max_reconnect_attempts > 0
                && reconnect_attempts >= config.max_reconnect_attempts
            {
                error!("Max reconnect attempts reached");
                *state.write().await = BlueBubblesState::Failed;
                break;
            }

            reconnect_attempts += 1;
            info!(
                "Reconnecting to BlueBubbles in {} seconds (attempt {})",
                config.reconnect_delay_secs, reconnect_attempts
            );

            tokio::select! {
                _ = &mut shutdown_rx => {
                    info!("BlueBubbles connection worker shutting down");
                    *state.write().await = BlueBubblesState::Disconnected;
                    return;
                }
                _ = sleep(Duration::from_secs(config.reconnect_delay_secs)) => {}
            }
        }
    }
}

#[async_trait]
impl Channel for BlueBubblesChannel {
    async fn start(&mut self, event_tx: mpsc::Sender<ChannelEvent>) -> Result<(), WaseemError> {
        if *self.state.read().await != BlueBubblesState::Disconnected {
            return Err(WaseemError::channel(
                "bluebubbles",
                "BlueBubbles channel already started".into(),
            ));
        }

        if self.config.api_password.is_empty() {
            return Err(WaseemError::channel(
                "bluebubbles",
                "BlueBubbles API password is required".into(),
            ));
        }

        self.authenticate().await?;
        info!("Starting BlueBubbles channel...");
        info!("Server URL: {}", self.config.server_url);

        self.event_tx = Some(event_tx.clone());

        // Create shutdown channel
        let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel();
        self.shutdown_tx = Some(shutdown_tx);

        // Start connection worker
        let state = self.state.clone();
        let health = self.health.clone();
        let client = self.client.clone();
        let config = self.config.clone();
        let active_chats = self.active_chats.clone();

        let handle = tokio::spawn(async move {
            Self::connection_worker(
                config,
                state,
                health,
                client,
                event_tx,
                shutdown_rx,
                active_chats,
            )
            .await;
        });

        self.worker_handle = Some(handle);

        // Wait for the worker to report Connected (bounded) instead of assuming readiness.
        let deadline = tokio::time::Instant::now()
            + Duration::from_secs(self.config.timeout_secs.clamp(1, 10));
        loop {
            let current = *self.state.read().await;
            match current {
                BlueBubblesState::Connected => return Ok(()),
                BlueBubblesState::Failed => {
                    self.stop().await?;
                    return Err(WaseemError::channel(
                        "bluebubbles",
                        "BlueBubbles worker failed to connect".into(),
                    ));
                }
                _ if tokio::time::Instant::now() >= deadline => {
                    self.stop().await?;
                    return Err(WaseemError::channel(
                        "bluebubbles",
                        "BlueBubbles did not become ready before the startup deadline".into(),
                    ));
                }
                _ => sleep(Duration::from_millis(25)).await,
            }
        }
    }

    async fn send_message(
        &self,
        target: &str,
        message: &OutboundMessage,
    ) -> Result<(), WaseemError> {
        let state = self.state.read().await;
        if *state != BlueBubblesState::Connected {
            return Err(WaseemError::channel(
                "bluebubbles",
                format!("BlueBubbles not connected (current state: {})", state),
            ));
        }
        drop(state);

        if message.media.is_some() {
            return Err(WaseemError::channel(
                "bluebubbles",
                "Use the BlueBubbles attachment API for media; no attachment was sent".into(),
            ));
        }
        let chat_guid = self.resolve_target_chat_guid(target).await?;
        let text = message.text.clone().unwrap_or_default();

        let sent_msg = self.send_message_api(&chat_guid, &text).await?;

        info!(
            "Sent BlueBubbles message to {} (guid: {})",
            target, sent_msg.guid
        );

        Ok(())
    }

    async fn stop(&mut self) -> Result<(), WaseemError> {
        info!("Stopping BlueBubbles channel...");

        // Send shutdown signal
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }

        // Wait for worker to stop; abort if it outlives the grace period so no
        // poller can keep running after `stop()` reports disconnected.
        if let Some(mut handle) = self.worker_handle.take() {
            if timeout(Duration::from_secs(5), &mut handle).await.is_err() {
                handle.abort();
                let _ = handle.await;
            }
        }

        *self.state.write().await = BlueBubblesState::Disconnected;
        self.event_tx = None;

        info!("BlueBubbles channel stopped");
        Ok(())
    }

    fn kind(&self) -> ChannelKind {
        ChannelKind::BlueBubbles
    }

    fn is_connected(&self) -> bool {
        self.state
            .try_read()
            .is_ok_and(|state| *state == BlueBubblesState::Connected)
    }
}

impl Drop for BlueBubblesChannel {
    fn drop(&mut self) {
        if let Some(handle) = &self.worker_handle {
            handle.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_bluebubbles_state_display() {
        assert_eq!(BlueBubblesState::Connected.to_string(), "connected");
        assert_eq!(BlueBubblesState::Disconnected.to_string(), "disconnected");
        assert_eq!(BlueBubblesState::Reconnecting.to_string(), "reconnecting");
    }

    #[test]
    fn test_normalize_handle() {
        // Phone number
        assert_eq!(
            BlueBubblesChannel::normalize_handle("+1 (234) 567-8900"),
            "+12345678900"
        );

        // Email
        assert_eq!(
            BlueBubblesChannel::normalize_handle("Test@Example.com"),
            "test@example.com"
        );
    }

    #[test]
    fn chat_guid_detection_never_normalizes_guids_as_handles() {
        assert!(BlueBubblesChannel::looks_like_chat_guid(
            "iMessage;-;+12345678900"
        ));
        assert!(BlueBubblesChannel::looks_like_chat_guid(
            "iMessage;+;chat123"
        ));
        assert!(!BlueBubblesChannel::looks_like_chat_guid("+12345678900"));
        assert!(!BlueBubblesChannel::looks_like_chat_guid(
            "user@example.com"
        ));
    }

    #[test]
    fn test_bluebubbles_config_default() {
        let config = BlueBubblesClientConfig::default();
        assert_eq!(config.timeout_secs, 30);
        assert!(config.auto_reconnect);
        assert_eq!(config.reconnect_delay_secs, 5);
    }

    #[tokio::test]
    async fn test_bluebubbles_channel_creation() {
        let config = BlueBubblesClientConfig::default();
        let channel = BlueBubblesChannel::new(config);

        assert_eq!(channel.state().await, BlueBubblesState::Disconnected);
    }

    #[test]
    fn test_api_response_parsing() {
        let json = r#"{
            "status": 200,
            "message": "Success",
            "data": "test-guid"
        }"#;

        let response: ApiResponse<String> = serde_json::from_str(json).unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.message, "Success");
        assert_eq!(response.data, Some("test-guid".to_string()));
    }

    #[test]
    fn camel_case_message_fixture_deserializes_all_real_fields() {
        // Shape captured from the BlueBubbles chat messages endpoint documentation:
        // camelCase keys, `chats` array, attachment entries, nullable text/handle.
        let json = serde_json::json!({
            "guid": "msg-1",
            "text": "Hello from iMessage",
            "handle": {"address": "+15551234567", "service": "iMessage", "country": "US"},
            "dateCreated": 1_720_000_000_000u64,
            "isFromMe": false,
            "hasAttachments": true,
            "hasReactions": false,
            "attachments": [{
                "guid": "att-1",
                "blurHash": "abc",
                "fileSize": 1234,
                "mimeType": "image/jpeg",
                "transferName": "photo.jpg",
                "height": 10,
                "width": 20
            }],
            "chats": [{
                "guid": "iMessage;+;chat123",
                "chatIdentifier": "chat123",
                "isArchived": false,
                "isGroup": true,
                "displayName": "Family",
                "participants": ["+15551234567", "+15557654321"]
            }],
            "threadOriginatorGuid": "root-msg"
        });
        let message: BlueBubblesMessage = serde_json::from_value(json).unwrap();
        assert_eq!(message.guid, "msg-1");
        assert_eq!(message.text.as_deref(), Some("Hello from iMessage"));
        assert_eq!(message.date_created, Some(1_720_000_000_000));
        assert!(!message.is_from_me);
        assert!(message.has_attachments);
        assert_eq!(message.attachments.len(), 1);
        assert_eq!(
            message.attachments[0].transfer_name.as_deref(),
            Some("photo.jpg")
        );
        assert_eq!(
            message.attachments[0].mime_type.as_deref(),
            Some("image/jpeg")
        );
        assert_eq!(message.attachments[0].file_size, Some(1234));
        let chat = message.primary_chat().unwrap();
        assert_eq!(chat.guid, "iMessage;+;chat123");
        assert_eq!(chat.chat_identifier, "chat123");
        assert!(chat.is_group);
        assert_eq!(chat.display_name.as_deref(), Some("Family"));
        assert_eq!(chat.participants.len(), 2);
        assert_eq!(message.thread_originator_guid.as_deref(), Some("root-msg"));
        assert_eq!(message.sender_handle(), Some("+15551234567"));
    }

    #[test]
    fn message_fixture_with_missing_optional_fields_deserializes() {
        let json = serde_json::json!({
            "guid": "msg-2",
            "handle": null,
            "isFromMe": false,
            "chats": [{"guid": "iMessage;-;+15550001111", "chatIdentifier": "+15550001111", "isGroup": false}]
        });
        let message: BlueBubblesMessage = serde_json::from_value(json).unwrap();
        assert_eq!(message.text, None);
        assert!(message.handle.is_none());
        assert!(message.attachments.is_empty());
        assert!(!message.has_attachments);
        assert_eq!(
            message.primary_chat().unwrap().guid,
            "iMessage;-;+15550001111"
        );
        assert!(message.primary_chat().unwrap().participants.is_empty());
    }

    #[test]
    fn group_and_direct_messages_map_to_sender_and_conversation_targets() {
        let group: BlueBubblesMessage = serde_json::from_value(serde_json::json!({
            "guid": "g-1",
            "text": "hi group",
            "handle": {"address": "+15551234567", "service": "iMessage"},
            "isFromMe": false,
            "chats": [{"guid": "iMessage;+;chat123", "chatIdentifier": "chat123", "isGroup": true}]
        }))
        .unwrap();
        let event = BlueBubblesChannel::message_to_event(group).unwrap();
        assert_eq!(event.peer_id, "iMessage;+;chat123");
        assert_eq!(event.channel, ChannelKind::BlueBubbles);
        match event.kind {
            ChannelEventKind::Message {
                sender_id,
                group_id,
                mentioned_bot,
                text,
                ..
            } => {
                assert_eq!(sender_id.as_deref(), Some("+15551234567"));
                assert_eq!(group_id.as_deref(), Some("iMessage;+;chat123"));
                assert_eq!(mentioned_bot, None);
                assert_eq!(text, "hi group");
            }
            other => panic!("unexpected kind: {other:?}"),
        }

        let direct: BlueBubblesMessage = serde_json::from_value(serde_json::json!({
            "guid": "d-1",
            "text": "hi dm",
            "handle": {"address": "+15551234567", "service": "iMessage"},
            "isFromMe": false,
            "chats": [{"guid": "iMessage;-;+15551234567", "chatIdentifier": "+15551234567", "isGroup": false}]
        }))
        .unwrap();
        let event = BlueBubblesChannel::message_to_event(direct).unwrap();
        assert_eq!(event.peer_id, "iMessage;-;+15551234567");
        assert!(matches!(
            event.kind,
            ChannelEventKind::Message {
                group_id: None,
                sender_id: Some(ref sender),
                ..
            } if sender == "+15551234567"
        ));

        // Outbound echoes and text-less messages are ignored.
        let echo: BlueBubblesMessage = serde_json::from_value(serde_json::json!({
            "guid": "d-2", "text": "sent", "isFromMe": true,
            "chats": [{"guid": "iMessage;-;+15551234567"}]
        }))
        .unwrap();
        assert!(BlueBubblesChannel::message_to_event(echo).is_none());
        let empty: BlueBubblesMessage = serde_json::from_value(serde_json::json!({
            "guid": "d-3", "text": null, "isFromMe": false,
            "chats": [{"guid": "iMessage;-;+15551234567"}]
        }))
        .unwrap();
        assert!(BlueBubblesChannel::message_to_event(empty).is_none());
    }

    #[test]
    fn seen_cache_is_bounded_at_capacity() {
        let mut cache = SeenCache::new(SEEN_CACHE_CAPACITY);
        for index in 0..20_000 {
            assert!(cache.insert(format!("guid-{index}")));
        }
        assert_eq!(cache.len(), SEEN_CACHE_CAPACITY);
        assert!(cache.contains("guid-19999"));
        assert!(!cache.contains("guid-0"));
        // Duplicate insert does not grow or reorder.
        assert!(!cache.insert("guid-19999".into()));
        assert_eq!(cache.len(), SEEN_CACHE_CAPACITY);
    }

    #[test]
    fn test_bluebubbles_message_serialization() {
        let msg = BlueBubblesMessage {
            guid: "test-guid".to_string(),
            text: Some("Hello".to_string()),
            handle: Some(BlueBubblesHandle {
                address: "+1234567890".to_string(),
                service: "iMessage".to_string(),
                country: Some("US".to_string()),
            }),
            handle_id: Some("1".to_string()),
            date_created: Some(1234567890),
            date_delivered: None,
            date_read: None,
            date_edited: None,
            is_from_me: false,
            has_attachments: false,
            has_reactions: false,
            attachments: vec![],
            error: None,
            chat: Some(BlueBubblesChat {
                guid: "chat-guid".to_string(),
                chat_identifier: "+1234567890".to_string(),
                is_archived: false,
                is_group: false,
                display_name: Some("Test".to_string()),
                participants: vec!["+1234567890".to_string()],
            }),
            chats: Vec::new(),
            original_guid: None,
            thread_originator_guid: None,
            thread_originator_part: None,
        };

        let json = serde_json::to_string(&msg).unwrap();
        assert!(json.contains("test-guid"));
        assert!(json.contains("Hello"));
        // Serialization uses the same camelCase wire shape as the server.
        assert!(json.contains("\"isFromMe\":false"));
        assert!(json.contains("\"chatIdentifier\""));

        let deserialized: BlueBubblesMessage = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized.guid, "test-guid");
        assert_eq!(deserialized.text, Some("Hello".to_string()));
    }

    #[test]
    fn test_send_message_request() {
        let request = SendMessageRequest {
            chat_guid: "chat-123".to_string(),
            message: "Test message".to_string(),
            temp_guid: Some("temp-456".to_string()),
            method: Some("private-api".to_string()),
            subject: None,
            selected_message_guid: None,
            effect_id: None,
        };

        let json = serde_json::to_string(&request).unwrap();
        assert!(json.contains("chat-123"));
        assert!(json.contains("Test message"));
        assert!(json.contains("private-api"));
    }
}
