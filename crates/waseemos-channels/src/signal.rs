//! Signal transport using signal-cli's real stdin/stdout JSON-RPC interface.
//!
//! Lifecycle (`W-P1-11`): a supervised `signal-cli jsonRpc` child process runs
//! with a generation-tagged stdout reader. Unexpected EOF/exit flips `connected`
//! to `false` immediately, fails all pending RPC callers promptly, and — when
//! `auto_reconnect` is enabled — respawns the child after `reconnect_delay_secs`
//! backoff, re-running the `listAccounts` handshake before marking connected.
//! `stop()` (and `Drop`) cancels supervision and kills/reaps the child so no
//! respawn can occur after intentional shutdown.

use crate::Channel;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    process::Stdio,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::{mpsc, oneshot, watch, Mutex},
    task::JoinHandle,
};
use waseemos_config::schema::SignalConfig;
use waseemos_types::{
    channel::{ChannelEvent, ChannelEventKind, ChannelKind, OutboundMessage},
    WaseemError,
};

const MAX_KNOWN_GROUPS: usize = 4096;

/// Signal connection states.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignalState {
    Disconnected,
    Connecting,
    Registering,
    AwaitingQr,
    Linked,
    Connected,
    Reconnecting,
    Failed,
}

impl std::fmt::Display for SignalState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Disconnected => write!(f, "disconnected"),
            Self::Connecting => write!(f, "connecting"),
            Self::Registering => write!(f, "registering"),
            Self::AwaitingQr => write!(f, "awaiting_qr"),
            Self::Linked => write!(f, "linked"),
            Self::Connected => write!(f, "connected"),
            Self::Reconnecting => write!(f, "reconnecting"),
            Self::Failed => write!(f, "failed"),
        }
    }
}

/// Signal channel configuration (internal runtime config built from schema).
#[derive(Debug, Clone)]
pub struct SignalChannelConfig {
    /// signal-cli executable path (or "signal-cli" for PATH lookup).
    pub cli_path: String,
    /// Account phone number (if already registered).
    pub account: Option<String>,
    /// Data directory for signal-cli.
    pub data_dir: Option<PathBuf>,
    /// Enable verbose logging from signal-cli.
    pub verbose: bool,
    /// Supervise and respawn `signal-cli` after unexpected exit (default false).
    pub auto_reconnect: bool,
    /// Reconnect backoff in seconds (`1..=300`, default 5).
    pub reconnect_delay_secs: u64,
    /// Max respawn attempts per disconnect incident; `0` = unlimited (default 0).
    pub max_reconnect_attempts: u32,
    /// Extra argv elements inserted before signal-cli subcommands (used to run a
    /// test process-protocol fixture via its interpreter; empty in production).
    pub args_prefix: Vec<String>,
    /// Extra environment entries applied to the child (empty in production).
    pub extra_env: Vec<(String, String)>,
}

impl Default for SignalChannelConfig {
    fn default() -> Self {
        Self {
            cli_path: "signal-cli".to_string(),
            account: None,
            data_dir: None,
            verbose: false,
            auto_reconnect: false,
            reconnect_delay_secs: 5,
            max_reconnect_attempts: 0,
            args_prefix: Vec::new(),
            extra_env: Vec::new(),
        }
    }
}

/// Signal account information.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignalAccount {
    pub number: String,
    pub device_id: Option<i32>,
    pub username: Option<String>,
    pub profile_name: Option<String>,
}

/// Signal message envelope.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignalMessage {
    pub envelope: Envelope,
}

/// Signal envelope (container for messages).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Envelope {
    pub source: Option<String>,
    #[serde(rename = "sourceNumber")]
    pub source_number: Option<String>,
    #[serde(rename = "sourceUuid")]
    pub source_uuid: Option<String>,
    #[serde(rename = "sourceName")]
    pub source_name: Option<String>,
    #[serde(rename = "sourceDevice")]
    pub source_device: Option<i32>,
    pub timestamp: u64,
    #[serde(rename = "serverTimestamp")]
    pub server_timestamp: Option<u64>,
    pub data_message: Option<DataMessage>,
    pub sync_message: Option<SyncMessage>,
    pub call_message: Option<Value>,
    pub receipt_message: Option<Value>,
    pub typing_message: Option<Value>,
}

/// Signal data message (text, attachments, etc.).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DataMessage {
    pub timestamp: u64,
    pub message: Option<String>,
    pub expires_in_seconds: Option<i32>,
    pub view_once: Option<bool>,
    pub attachments: Vec<Attachment>,
    pub quote: Option<Value>,
    pub mentions: Option<Vec<Value>>,
}

/// Signal sync message (sent/delivered/read receipts).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncMessage {
    #[serde(rename = "sentMessage")]
    pub sent_message: Option<SentMessage>,
}

/// Sent message sync.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SentMessage {
    pub timestamp: u64,
    pub message: Option<String>,
    pub destination: Option<String>,
    #[serde(rename = "destinationNumber")]
    pub destination_number: Option<String>,
}

/// Signal attachment.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Attachment {
    pub content_type: String,
    pub filename: Option<String>,
    pub id: String,
    pub size: Option<i64>,
    pub width: Option<i32>,
    pub height: Option<i32>,
    pub voice_note: Option<bool>,
    pub caption: Option<String>,
}

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;

struct SignalIo {
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    reader: Option<JoinHandle<()>>,
}

struct SignalInner {
    config: SignalChannelConfig,
    io: Mutex<SignalIo>,
    pending: Pending,
    next_id: AtomicU64,
    connected: AtomicBool,
    connected_watch: watch::Sender<bool>,
    stop_tx: watch::Sender<bool>,
    generation: AtomicU64,
    known_groups: std::sync::Mutex<HashSet<String>>,
}

impl SignalInner {
    fn set_connected(&self, value: bool) {
        self.connected.store(value, Ordering::Release);
        self.connected_watch.send_replace(value);
    }

    fn remember_group(&self, group_id: &str) {
        if group_id.is_empty() {
            return;
        }
        let mut set = self.known_groups.lock().unwrap_or_else(|e| e.into_inner());
        if set.len() < MAX_KNOWN_GROUPS || set.contains(group_id) {
            set.insert(group_id.to_owned());
        }
    }

    fn is_known_group(&self, target: &str) -> bool {
        self.known_groups
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(target)
    }

    fn known_groups_snapshot(&self) -> Vec<String> {
        self.known_groups
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect()
    }
}

pub struct SignalChannel {
    config: SignalChannelConfig,
    inner: Arc<SignalInner>,
    supervisor: Option<JoinHandle<()>>,
}

impl Drop for SignalChannel {
    fn drop(&mut self) {
        self.inner.stop_tx.send_replace(true);
        self.inner.set_connected(false);
        if let Some(task) = self.supervisor.take() {
            task.abort();
        }
        if let Ok(mut io) = self.inner.io.try_lock() {
            if let Some(reader) = io.reader.take() {
                reader.abort();
            }
            io.stdin.take();
            if let Some(mut child) = io.child.take() {
                let _ = child.start_kill();
            }
        }
    }
}

fn spawn_signal_process(
    config: &SignalChannelConfig,
) -> Result<(Child, ChildStdout, ChildStdin), WaseemError> {
    let mut command = Command::new(&config.cli_path);
    command.args(&config.args_prefix);
    if config.verbose {
        command.arg("--verbose");
    }
    if let Some(path) = &config.data_dir {
        command.arg("--data-dir").arg(path);
    }
    if let Some(account) = &config.account {
        command.arg("-a").arg(account);
    }
    command.arg("jsonRpc");
    for (key, value) in &config.extra_env {
        command.env(key, value);
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| WaseemError::channel("signal", "Missing stdout pipe".into()))?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| WaseemError::channel("signal", "Missing stdin pipe".into()))?;
    Ok((child, stdout, stdin))
}

async fn cleanup_io(inner: &Arc<SignalInner>) {
    let (child, stdin, reader) = {
        let mut io = inner.io.lock().await;
        (io.child.take(), io.stdin.take(), io.reader.take())
    };
    drop(stdin);
    if let Some(mut child) = child {
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
    if let Some(reader) = reader {
        reader.abort();
        let _ = reader.await;
    }
}

async fn rpc_on(
    inner: &Arc<SignalInner>,
    method: &str,
    params: Value,
    timeout: Duration,
) -> Result<Value, WaseemError> {
    let id = inner.next_id.fetch_add(1, Ordering::Relaxed);
    let (tx, rx) = oneshot::channel();
    inner.pending.lock().await.insert(id, tx);
    let line = format!(
        "{}\n",
        json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
    );
    let write_result = async {
        let mut guard = inner.io.lock().await;
        let stdin = guard
            .stdin
            .as_mut()
            .ok_or_else(|| WaseemError::ChannelNotConnected("signal".into()))?;
        stdin.write_all(line.as_bytes()).await?;
        stdin.flush().await?;
        Ok::<(), WaseemError>(())
    }
    .await;
    if let Err(error) = write_result {
        inner.pending.lock().await.remove(&id);
        return Err(error);
    }
    let response = tokio::time::timeout(timeout, rx).await;
    inner.pending.lock().await.remove(&id);
    match response {
        Ok(Ok(Ok(value))) => Ok(value),
        Ok(Ok(Err(error))) => Err(WaseemError::channel("signal", error)),
        Ok(Err(_)) => Err(WaseemError::channel(
            "signal",
            "signal-cli exited before RPC response".into(),
        )),
        Err(_) => Err(WaseemError::channel(
            "signal",
            format!("JSON-RPC {method} timed out"),
        )),
    }
}

async fn handle_notification(inner: &SignalInner, value: &Value, tx: &mpsc::Sender<ChannelEvent>) {
    if value["method"] != "receive" {
        return;
    }
    let envelope = &value["params"]["envelope"];
    let Some(text) = envelope["dataMessage"]["message"].as_str() else {
        return;
    };
    let group = envelope["dataMessage"]["groupInfo"]["groupId"]
        .as_str()
        .filter(|g| !g.is_empty())
        .map(str::to_owned);
    if let Some(group_id) = &group {
        inner.remember_group(group_id);
    }
    let number = envelope["sourceNumber"].as_str();
    let uuid_str = envelope["sourceUuid"].as_str();
    let raw_source = envelope["source"].as_str();
    // DM reply address prefers phone number when present, falling back to UUID/source.
    let Some(peer) = number.or(uuid_str).or(raw_source) else {
        return;
    };
    // Stable policy/pairing identity prefers sourceUuid, then sourceNumber, then source.
    let sender_identity = uuid_str.or(number).or(raw_source);
    let event = ChannelEvent {
        kind: ChannelEventKind::Message {
            sender_id: sender_identity.map(str::to_owned),
            text: text.into(),
            message_id: envelope["timestamp"].to_string(),
            sender_name: envelope["sourceName"].as_str().map(str::to_owned),
            group_id: group,
            reply_to: None,
            mentioned_bot: None,
        },
        channel: ChannelKind::Signal,
        peer_id: peer.into(),
        timestamp: chrono::Utc::now(),
    };
    let _ = tx.send(event).await;
}

/// Spawn a fresh `signal-cli jsonRpc` process, wire its reader and run the
/// `listAccounts` handshake probe before marking `connected = true`.
async fn connect_once(
    inner: &Arc<SignalInner>,
    tx: &mpsc::Sender<ChannelEvent>,
) -> Result<(), WaseemError> {
    // Clean any previous process/reader before spawning so there are never two
    // live readers or writers on different generations of child stdin.
    cleanup_io(inner).await;
    if *inner.stop_tx.borrow() {
        return Err(WaseemError::ChannelNotConnected("signal".into()));
    }
    let (child, stdout, stdin) = spawn_signal_process(&inner.config)?;
    let gen = inner.generation.fetch_add(1, Ordering::SeqCst) + 1;
    let weak_inner = Arc::downgrade(inner);
    let event_tx = tx.clone();
    let reader = tokio::spawn(async move {
        let mut lines = BufReader::new(stdout).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let Ok(value) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let Some(inner) = weak_inner.upgrade() else {
                break;
            };
            if let Some(id) = value["id"].as_u64() {
                if let Some(sender) = inner.pending.lock().await.remove(&id) {
                    let result = if let Some(error) = value.get("error") {
                        Err(error.to_string())
                    } else if let Some(result) = value.get("result") {
                        Ok(result.clone())
                    } else {
                        Err("Malformed JSON-RPC response".into())
                    };
                    let _ = sender.send(result);
                }
            } else if value.get("method").is_some() {
                handle_notification(&inner, &value, &event_tx).await;
            }
        }
        // stdout EOF: process exited (or stdout closed). Only the CURRENT
        // generation may mark disconnected and fail pending callers.
        if let Some(inner) = weak_inner.upgrade() {
            if inner.generation.load(Ordering::SeqCst) == gen {
                inner.set_connected(false);
                let mut pending = inner.pending.lock().await;
                for (_, sender) in pending.drain() {
                    let _ = sender.send(Err("signal-cli exited".to_owned()));
                }
            }
        }
    });
    {
        let mut io = inner.io.lock().await;
        io.child = Some(child);
        io.stdin = Some(stdin);
        io.reader = Some(reader);
    }

    if let Err(error) = rpc_on(inner, "listAccounts", json!({}), Duration::from_secs(15)).await {
        inner.set_connected(false);
        cleanup_io(inner).await;
        return Err(error);
    }
    // Best-effort group list seed (inbound groupInfo.groupId also populates
    // known_groups at any time). Never fail connection if listGroups unsupported.
    if let Ok(groups) = rpc_on(inner, "listGroups", json!({}), Duration::from_secs(2)).await {
        let list = groups.as_array().or_else(|| groups["groups"].as_array());
        if let Some(list) = list {
            for item in list {
                if let Some(id) = item["id"].as_str() {
                    inner.remember_group(id);
                }
            }
        }
    }
    if *inner.stop_tx.borrow() {
        cleanup_io(inner).await;
        return Err(WaseemError::ChannelNotConnected("signal".into()));
    }
    inner.set_connected(true);
    Ok(())
}

async fn run_supervisor(
    inner: Arc<SignalInner>,
    tx: mpsc::Sender<ChannelEvent>,
    mut stop_rx: watch::Receiver<bool>,
    mut connected_rx: watch::Receiver<bool>,
) {
    loop {
        // Wait for an unexpected disconnect (connected -> false) or stop.
        loop {
            if *stop_rx.borrow() {
                return;
            }
            if !*connected_rx.borrow() {
                break;
            }
            tokio::select! {
                _ = connected_rx.changed() => {}
                _ = stop_rx.changed() => {
                    if *stop_rx.borrow() {
                        return;
                    }
                }
            }
        }
        if *stop_rx.borrow() || !inner.config.auto_reconnect {
            // Intentional stop or supervision disabled: stay disconnected.
            return;
        }
        let mut attempts = 0u32;
        let mut reconnected = false;
        loop {
            if *stop_rx.borrow() {
                return;
            }
            let delay = inner.config.reconnect_delay_secs.clamp(1, 300);
            tokio::select! {
                biased;
                _ = stop_rx.changed() => {
                    if *stop_rx.borrow() {
                        return;
                    }
                }
                _ = tokio::time::sleep(Duration::from_secs(delay)) => {}
            }
            if *stop_rx.borrow() {
                return;
            }
            attempts += 1;
            match connect_once(&inner, &tx).await {
                Ok(()) => {
                    reconnected = true;
                    tracing::info!(attempts, "signal-cli reconnected after supervision restart");
                    break;
                }
                Err(error) => {
                    tracing::warn!(attempt = attempts, %error, "signal-cli reconnect attempt failed");
                    inner.set_connected(false);
                    if inner.config.max_reconnect_attempts > 0
                        && attempts >= inner.config.max_reconnect_attempts
                    {
                        tracing::error!(
                            attempts,
                            "signal-cli reconnect attempts exhausted; staying disconnected"
                        );
                        break;
                    }
                }
            }
        }
        if !reconnected {
            return;
        }
    }
}

impl SignalChannel {
    pub fn new(config: SignalChannelConfig) -> Self {
        let (connected_watch, _) = watch::channel(false);
        let (stop_tx, _) = watch::channel(false);
        Self {
            config: config.clone(),
            inner: Arc::new(SignalInner {
                config,
                io: Mutex::new(SignalIo {
                    child: None,
                    stdin: None,
                    reader: None,
                }),
                pending: Arc::new(Mutex::new(HashMap::new())),
                next_id: AtomicU64::new(1),
                connected: AtomicBool::new(false),
                connected_watch,
                stop_tx,
                generation: AtomicU64::new(0),
                known_groups: std::sync::Mutex::new(HashSet::new()),
            }),
            supervisor: None,
        }
    }
    pub fn from_schema_config(config: &SignalConfig) -> Self {
        Self::new(SignalChannelConfig {
            cli_path: config
                .cli_path
                .clone()
                .unwrap_or_else(|| "signal-cli".into()),
            account: config.account.clone(),
            data_dir: config.data_dir.as_ref().map(PathBuf::from),
            verbose: config.verbose.unwrap_or(false),
            auto_reconnect: config.auto_reconnect,
            reconnect_delay_secs: config.reconnect_delay_secs,
            max_reconnect_attempts: config.max_reconnect_attempts,
            args_prefix: Vec::new(),
            extra_env: Vec::new(),
        })
    }
    pub async fn state(&self) -> SignalState {
        if self.is_connected() {
            SignalState::Connected
        } else if !*self.inner.stop_tx.borrow() && self.supervisor.is_some() {
            SignalState::Reconnecting
        } else {
            SignalState::Disconnected
        }
    }
    pub async fn check_cli_available() -> bool {
        Command::new("signal-cli")
            .arg("--version")
            .output()
            .await
            .is_ok_and(|o| o.status.success())
    }
    pub async fn rpc(&self, method: &str, params: Value) -> Result<Value, WaseemError> {
        rpc_on(&self.inner, method, params, Duration::from_secs(60)).await
    }

    fn normalize_phone(target: &str) -> Result<String, WaseemError> {
        let trimmed = target.trim();
        if trimmed.is_empty() || trimmed.chars().any(|c| c.is_ascii_alphabetic()) {
            return Err(WaseemError::channel(
                "signal",
                format!("Invalid Signal recipient (expected E.164 number, UUID or known group ID): {target}"),
            ));
        }
        let body = trimmed.strip_prefix('+').unwrap_or(trimmed);
        if !body
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, ' ' | '-' | '(' | ')'))
        {
            return Err(WaseemError::channel(
                "signal",
                format!("Invalid Signal recipient (expected E.164 number, UUID or known group ID): {target}"),
            ));
        }
        let digits: String = body.chars().filter(|c| c.is_ascii_digit()).collect();
        if !(7..=15).contains(&digits.len()) {
            return Err(WaseemError::channel(
                "signal",
                format!("Invalid Signal phone length (expected 7-15 digits after +): {target}"),
            ));
        }
        Ok(format!("+{digits}"))
    }

    /// Pure target/message JSON params builder for `send` RPC (`W-P1-11`).
    /// Never mangles group base64 IDs, UUIDs or non-phone text into digit strings.
    pub fn build_send_params(
        &self,
        target: &str,
        message: &OutboundMessage,
    ) -> Result<Value, WaseemError> {
        if let Some(group_id) = target.strip_prefix("group:") {
            if group_id.trim().is_empty() {
                return Err(WaseemError::channel(
                    "signal",
                    "Signal group target 'group:' requires a non-empty group ID".into(),
                ));
            }
            Ok(json!({"message": message.text.as_deref().unwrap_or(""), "groupId": group_id}))
        } else if self.inner.is_known_group(target) {
            Ok(json!({"message": message.text.as_deref().unwrap_or(""), "groupId": target}))
        } else if uuid::Uuid::parse_str(target).is_ok() {
            // Preserve exact UUID string (hyphens intact); signal-cli accepts UUID recipients.
            Ok(json!({"message": message.text.as_deref().unwrap_or(""), "recipient": [target]}))
        } else {
            let phone = Self::normalize_phone(target)?;
            Ok(json!({"message": message.text.as_deref().unwrap_or(""), "recipient": [phone]}))
        }
    }

    /// Known group IDs learned from `listGroups` or inbound `groupInfo.groupId`.
    pub fn known_groups(&self) -> Vec<String> {
        self.inner.known_groups_snapshot()
    }
}

#[async_trait]
impl Channel for SignalChannel {
    async fn start(&mut self, tx: mpsc::Sender<ChannelEvent>) -> Result<(), WaseemError> {
        if self.supervisor.is_some() {
            return Err(WaseemError::channel("signal", "Already started".into()));
        }
        self.inner.stop_tx.send_replace(false);
        self.inner.set_connected(false);
        connect_once(&self.inner, &tx).await?;

        if self.config.auto_reconnect {
            let stop_rx = self.inner.stop_tx.subscribe();
            let connected_rx = self.inner.connected_watch.subscribe();
            let inner = self.inner.clone();
            self.supervisor = Some(tokio::spawn(run_supervisor(
                inner,
                tx,
                stop_rx,
                connected_rx,
            )));
        }
        Ok(())
    }

    async fn send_message(
        &self,
        target: &str,
        message: &OutboundMessage,
    ) -> Result<(), WaseemError> {
        if !self.is_connected() {
            return Err(WaseemError::ChannelNotConnected("signal".into()));
        }
        let mut params = self.build_send_params(target, message)?;
        let mut attachment = None;
        if let Some(media) = &message.media {
            let file = tempfile::NamedTempFile::new()?;
            tokio::fs::write(file.path(), &media.data).await?;
            params["attachments"] = json!([file.path().to_string_lossy()]);
            attachment = Some(file);
        }
        if message.text.as_deref().unwrap_or("").is_empty() && attachment.is_none() {
            return Err(WaseemError::channel("signal", "Message is empty".into()));
        }
        let response = self.rpc("send", params).await?;
        if response["timestamp"].as_u64().is_none() {
            return Err(WaseemError::channel(
                "signal",
                "Missing send timestamp in acknowledgement".into(),
            ));
        }
        drop(attachment);
        Ok(())
    }

    async fn stop(&mut self) -> Result<(), WaseemError> {
        self.inner.stop_tx.send_replace(true);
        self.inner.set_connected(false);
        self.inner.generation.fetch_add(1, Ordering::SeqCst);
        // Stop supervisor task FIRST so it cannot spawn another child during cleanup.
        if let Some(task) = self.supervisor.take() {
            task.abort();
            let _ = task.await;
        }
        cleanup_io(&self.inner).await;
        let mut pending = self.inner.pending.lock().await;
        for (_, sender) in pending.drain() {
            let _ = sender.send(Err("signal-cli stopped".to_owned()));
        }
        Ok(())
    }

    fn kind(&self) -> ChannelKind {
        ChannelKind::Signal
    }

    fn is_connected(&self) -> bool {
        self.inner.connected.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn out(text: &str) -> OutboundMessage {
        OutboundMessage::text(text.to_owned())
    }

    #[tokio::test]
    async fn disconnected_send_returns_error() {
        let channel = SignalChannel::new(SignalChannelConfig::default());
        assert!(!channel.is_connected());
        assert!(channel
            .send_message("+123456789", &out("hello"))
            .await
            .is_err());
    }

    #[tokio::test]
    async fn receive_notification_preserves_sender_group_and_uuid_identity() {
        let channel = SignalChannel::new(SignalChannelConfig::default());
        let (tx, mut rx) = mpsc::channel(4);
        let uuid = "550e8400-e29b-41d4-a716-446655440000";
        handle_notification(
            &channel.inner,
            &json!({"method":"receive","params":{"envelope":{
                "sourceNumber":"+49301234567",
                "sourceUuid":uuid,
                "source":"+49301234567",
                "timestamp":42,
                "dataMessage":{"message":"hello group","groupInfo":{"groupId":"aB9+/cdEF12+xyz/GroupBase64=="} }
            }}}),
            &tx,
        )
        .await;
        let event = rx.recv().await.unwrap();
        assert_eq!(event.peer_id, "+49301234567");
        assert!(matches!(
            event.kind,
            ChannelEventKind::Message { ref text, ref group_id, ref sender_id, .. }
            if text == "hello group"
                && group_id.as_deref() == Some("aB9+/cdEF12+xyz/GroupBase64==")
                && sender_id.as_deref() == Some(uuid)
        ));
        // Raw base64 group ID was learned into known_groups from ingress.
        assert!(channel
            .inner
            .is_known_group("aB9+/cdEF12+xyz/GroupBase64=="));
    }

    #[test]
    fn build_send_params_routes_groups_uuids_and_phones_without_mangling() {
        let channel = SignalChannel::new(SignalChannelConfig::default());
        let base64 = "aB9+/cdEF12+xyz/GroupBase64==";
        // Explicit group: prefix.
        let p = channel
            .build_send_params(&format!("group:{base64}"), &out("hi"))
            .unwrap();
        assert_eq!(p["groupId"], base64);
        assert!(p.get("recipient").is_none());

        // Empty group: suffix rejected.
        assert!(channel.build_send_params("group:", &out("hi")).is_err());

        // Raw known base64 group from ingress is recognized and preserved verbatim (+ / = intact).
        channel.inner.remember_group(base64);
        let p = channel.build_send_params(base64, &out("hi")).unwrap();
        assert_eq!(p["groupId"], base64);
        assert!(p.get("recipient").is_none());

        // UUID with hyphens passes unchanged as recipient.
        let uuid = "550e8400-e29b-41d4-a716-446655440000";
        let p = channel.build_send_params(uuid, &out("hi")).unwrap();
        assert_eq!(p["recipient"], json!([uuid]));

        // Formatted phone normalized to +<digits>.
        let p = channel
            .build_send_params("+49 30-12345", &out("hi"))
            .unwrap();
        assert_eq!(p["recipient"], json!(["+493012345"]));

        // Non-phone text / base64-looking non-group / invalid length fail explicitly.
        for bad in [
            "abcd-not-a-number",
            "unknownGroupWith+Slash==",
            "123",
            "++12345678",
            "+123456789012345678",
        ] {
            let err = channel.build_send_params(bad, &out("hi")).unwrap_err();
            assert!(err.to_string().contains("Invalid Signal"), "{bad}: {err}");
        }
    }

    #[test]
    fn schema_defaults_and_mapping_for_reconnect_fields() {
        let schema = SignalConfig::default();
        assert!(!schema.auto_reconnect);
        assert_eq!(schema.reconnect_delay_secs, 5);
        assert_eq!(schema.max_reconnect_attempts, 0);
        let ch = SignalChannel::from_schema_config(&schema);
        assert!(!ch.config.auto_reconnect);
        assert_eq!(ch.config.reconnect_delay_secs, 5);
    }
}
