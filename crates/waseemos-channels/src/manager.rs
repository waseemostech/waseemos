//! Central manager for messaging channels.
//! The registry lock is short-lived; one channel task owns each adapter across async I/O.

use crate::Channel;
use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex as StdMutex,
};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot, OwnedSemaphorePermit, RwLock, Semaphore};
use waseemos_types::channel::{ChannelEvent, ChannelKind, OutboundMessage};
use waseemos_types::WaseemError;

const LIFECYCLE_TIMEOUT: Duration = Duration::from_secs(30);
const CONTROL_REPLY_TIMEOUT: Duration = Duration::from_secs(36);
const SEND_TIMEOUT: Duration = Duration::from_secs(60);
const ACTOR_JOIN_TIMEOUT: Duration = Duration::from_secs(5);
const STATUS_POLL_INTERVAL: Duration = Duration::from_secs(1);
const CHANNEL_QUEUE_CAPACITY: usize = 16;
const GLOBAL_OUTBOUND_BUDGET_BYTES: u32 = 64 * 1024 * 1024;

struct AdmissionState {
    accepting: bool,
    shutting_down: bool,
    generation: u64,
}

#[derive(Clone)]
struct ChannelSnapshot {
    connected: bool,
    diagnostics: Option<serde_json::Value>,
}

enum ChannelCommand {
    Start {
        generation: u64,
        event_tx: mpsc::Sender<ChannelEvent>,
        reply: oneshot::Sender<Result<bool, WaseemError>>,
    },
    Send {
        target: String,
        message: OutboundMessage,
        _payload_permit: OwnedSemaphorePermit,
        reply: oneshot::Sender<Result<(), WaseemError>>,
    },
    Stop {
        generation: u64,
        reply: oneshot::Sender<Result<(), WaseemError>>,
    },
    Logout {
        generation: u64,
        reply: oneshot::Sender<Result<(), WaseemError>>,
    },
    Shutdown {
        generation: u64,
        reply: oneshot::Sender<Result<(), WaseemError>>,
    },
}

struct ManagedChannel {
    kind: ChannelKind,
    commands: mpsc::Sender<ChannelCommand>,
    admission: Arc<StdMutex<AdmissionState>>,
    snapshot: Arc<StdMutex<ChannelSnapshot>>,
    payload_budget: Arc<Semaphore>,
    task: StdMutex<Option<tokio::task::JoinHandle<()>>>,
}

impl ManagedChannel {
    fn spawn(channel: Box<dyn Channel>, payload_budget: Arc<Semaphore>) -> Arc<Self> {
        let kind = channel.kind();
        let connected = channel.is_connected();
        let admission = Arc::new(StdMutex::new(AdmissionState {
            accepting: connected,
            shutting_down: false,
            generation: 0,
        }));
        let snapshot = Arc::new(StdMutex::new(ChannelSnapshot {
            connected,
            diagnostics: channel.diagnostics(),
        }));
        let (commands, receiver) = mpsc::channel(CHANNEL_QUEUE_CAPACITY);
        let entry = Arc::new(Self {
            kind,
            commands,
            admission: admission.clone(),
            snapshot: snapshot.clone(),
            payload_budget,
            task: StdMutex::new(None),
        });
        let task = tokio::spawn(run_channel_actor(
            kind, channel, receiver, admission, snapshot,
        ));
        *entry.task.lock().unwrap_or_else(|e| e.into_inner()) = Some(task);
        entry
    }

    fn lock_admission(&self) -> std::sync::MutexGuard<'_, AdmissionState> {
        self.admission.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn snapshot(&self) -> ChannelSnapshot {
        let snapshot = self
            .snapshot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if self.commands.is_closed() {
            ChannelSnapshot {
                connected: false,
                diagnostics: Some(serde_json::json!({
                    "error": "channel owner task is unavailable"
                })),
            }
        } else {
            snapshot
        }
    }

    async fn reserve_control(
        &self,
        operation: &str,
    ) -> Result<mpsc::OwnedPermit<ChannelCommand>, WaseemError> {
        match tokio::time::timeout(LIFECYCLE_TIMEOUT, self.commands.clone().reserve_owned()).await {
            Ok(Ok(permit)) => Ok(permit),
            Ok(Err(_)) => Err(channel_error(
                self.kind,
                format!("channel owner stopped before {operation}"),
            )),
            Err(_) => Err(WaseemError::Overloaded(format!(
                "channel {} mailbox stayed full while queueing {operation}",
                self.kind
            ))),
        }
    }

    async fn start(&self, event_tx: mpsc::Sender<ChannelEvent>) -> Result<bool, WaseemError> {
        let permit = self.reserve_control("start").await?;
        let (reply, receiver) = oneshot::channel();
        {
            let mut admission = self.lock_admission();
            if admission.shutting_down {
                return Err(channel_error(self.kind, "channel is shutting down"));
            }
            admission.generation = admission.generation.wrapping_add(1);
            permit.send(ChannelCommand::Start {
                generation: admission.generation,
                event_tx,
                reply,
            });
        }
        receive_reply(self.kind, "start", receiver, CONTROL_REPLY_TIMEOUT).await?
    }

    async fn stop(&self) -> Result<(), WaseemError> {
        let permit = self.reserve_control("stop").await?;
        let (reply, receiver) = oneshot::channel();
        {
            let mut admission = self.lock_admission();
            if admission.shutting_down {
                return Err(channel_error(self.kind, "channel is shutting down"));
            }
            admission.generation = admission.generation.wrapping_add(1);
            admission.accepting = false;
            permit.send(ChannelCommand::Stop {
                generation: admission.generation,
                reply,
            });
        }
        receive_reply(self.kind, "stop", receiver, CONTROL_REPLY_TIMEOUT).await?
    }

    async fn logout(&self) -> Result<(), WaseemError> {
        let permit = self.reserve_control("logout").await?;
        let (reply, receiver) = oneshot::channel();
        {
            let mut admission = self.lock_admission();
            if admission.shutting_down {
                return Err(channel_error(self.kind, "channel is shutting down"));
            }
            admission.generation = admission.generation.wrapping_add(1);
            admission.accepting = false;
            permit.send(ChannelCommand::Logout {
                generation: admission.generation,
                reply,
            });
        }
        receive_reply(self.kind, "logout", receiver, CONTROL_REPLY_TIMEOUT).await?
    }

    async fn send_message(
        &self,
        target: &str,
        message: &OutboundMessage,
    ) -> Result<(), WaseemError> {
        let weight = outbound_weight(target, message)?;
        let payload_permit = self
            .payload_budget
            .clone()
            .try_acquire_many_owned(weight)
            .map_err(|_| {
                WaseemError::Overloaded(format!(
                    "channel {} outbound queue exceeded the shared 64 MiB payload budget",
                    self.kind
                ))
            })?;
        let (reply, receiver) = oneshot::channel();
        let command = ChannelCommand::Send {
            target: target.to_owned(),
            message: message.clone(),
            _payload_permit: payload_permit,
            reply,
        };
        {
            let admission = self.lock_admission();
            if admission.shutting_down || !admission.accepting {
                return Err(WaseemError::ChannelNotConnected(self.kind.to_string()));
            }
            match self.commands.try_send(command) {
                Ok(()) => {}
                Err(mpsc::error::TrySendError::Full(_)) => {
                    return Err(WaseemError::Overloaded(format!(
                        "channel {} outbound mailbox is full; retry after current sends complete",
                        self.kind
                    )))
                }
                Err(mpsc::error::TrySendError::Closed(_)) => {
                    return Err(channel_error(
                        self.kind,
                        "channel owner task is unavailable",
                    ))
                }
            }
        }
        receive_reply(
            self.kind,
            "send",
            receiver,
            SEND_TIMEOUT + Duration::from_secs(1),
        )
        .await?
    }

    async fn shutdown(&self) -> Result<(), WaseemError> {
        let generation = {
            let mut admission = self.lock_admission();
            admission.shutting_down = true;
            admission.accepting = false;
            admission.generation = admission.generation.wrapping_add(1);
            admission.generation
        };
        let permit = match self.reserve_control("shutdown").await {
            Ok(permit) => permit,
            Err(error) => {
                self.abort_and_join().await;
                return Err(error);
            }
        };
        let (reply, receiver) = oneshot::channel();
        permit.send(ChannelCommand::Shutdown { generation, reply });
        let result =
            match receive_reply(self.kind, "shutdown", receiver, CONTROL_REPLY_TIMEOUT).await {
                Ok(result) => result,
                Err(error) => Err(error),
            };
        let joined = self.join_actor().await;
        result.and(joined)
    }

    async fn join_actor(&self) -> Result<(), WaseemError> {
        let Some(mut task) = self.task.lock().unwrap_or_else(|e| e.into_inner()).take() else {
            return Ok(());
        };
        match tokio::time::timeout(ACTOR_JOIN_TIMEOUT, &mut task).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(error)) => Err(channel_error(
                self.kind,
                format!("channel owner task failed: {error}"),
            )),
            Err(_) => {
                task.abort();
                let _ = task.await;
                Err(channel_error(
                    self.kind,
                    "channel owner task did not stop before timeout",
                ))
            }
        }
    }

    async fn abort_and_join(&self) {
        let Some(mut task) = self.task.lock().unwrap_or_else(|e| e.into_inner()).take() else {
            return;
        };
        task.abort();
        let _ = tokio::time::timeout(ACTOR_JOIN_TIMEOUT, &mut task).await;
    }
}

impl Drop for ManagedChannel {
    fn drop(&mut self) {
        if let Ok(task) = self.task.get_mut() {
            if let Some(task) = task.take() {
                task.abort();
            }
        }
    }
}

/// Manages channels with one bounded-mailbox owner task per registered channel.
pub struct ChannelManager {
    channels: RwLock<HashMap<ChannelKind, Arc<ManagedChannel>>>,
    payload_budget: Arc<Semaphore>,
    shutting_down: AtomicBool,
}

impl ChannelManager {
    /// Create an empty channel registry with a shared bounded outbound payload budget.
    pub fn new() -> Self {
        Self {
            channels: RwLock::new(HashMap::new()),
            payload_budget: Arc::new(Semaphore::new(GLOBAL_OUTBOUND_BUDGET_BYTES as usize)),
            shutting_down: AtomicBool::new(false),
        }
    }

    /// Register a new channel adapter. The first registration for a kind wins.
    /// Duplicate registration is ignored so concurrent starts cannot replace a live owner.
    pub async fn register(&self, channel: Box<dyn Channel>) {
        let kind = channel.kind();
        let mut channels = self.channels.write().await;
        if self.shutting_down.load(Ordering::Acquire) {
            tracing::warn!(channel = %kind, "Ignoring channel registration during manager shutdown");
            return;
        }
        if channels.contains_key(&kind) {
            tracing::warn!(channel = %kind, "Ignoring duplicate channel registration");
            return;
        }
        let entry = ManagedChannel::spawn(channel, self.payload_budget.clone());
        channels.insert(kind, entry);
    }

    async fn get_entry(&self, kind: ChannelKind) -> Option<Arc<ManagedChannel>> {
        self.channels.read().await.get(&kind).cloned()
    }

    async fn snapshot(&self) -> Vec<(ChannelKind, Arc<ManagedChannel>)> {
        let channels = self.channels.read().await;
        let mut entries = channels
            .iter()
            .map(|(kind, entry)| (*kind, entry.clone()))
            .collect::<Vec<_>>();
        entries.sort_by_key(|(kind, _)| kind.as_str());
        entries
    }

    /// Start all registered channels sequentially without holding the registry lock during I/O.
    pub async fn start_all(&self, event_tx: mpsc::Sender<ChannelEvent>) -> Result<(), WaseemError> {
        for (kind, _) in self.snapshot().await {
            tracing::info!(channel = %kind, "Starting channel");
            self.start_channel(kind, event_tx.clone()).await?;
        }
        Ok(())
    }

    /// Start one registered channel. Returns true only when it actually transitioned to connected.
    pub async fn start_channel(
        &self,
        kind: ChannelKind,
        event_tx: mpsc::Sender<ChannelEvent>,
    ) -> Result<bool, WaseemError> {
        let entry = self
            .get_entry(kind)
            .await
            .ok_or_else(|| WaseemError::ChannelNotConnected(kind.to_string()))?;
        entry.start(event_tx).await
    }

    /// Stop every registered channel while retaining registrations for restart.
    pub async fn stop_all(&self) -> Result<(), WaseemError> {
        let mut errors = Vec::new();
        for (kind, entry) in self.snapshot().await {
            tracing::info!(channel = %kind, "Stopping channel");
            if let Err(error) = entry.stop().await {
                errors.push(format!("{kind}: {error}"));
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(WaseemError::channel("manager", errors.join("; ")))
        }
    }

    /// Stop and join every channel owner, removing registrations for gateway shutdown.
    pub async fn shutdown_all(&self) -> Result<(), WaseemError> {
        self.shutting_down.store(true, Ordering::Release);
        let entries = {
            let mut channels = self.channels.write().await;
            let mut entries = channels.drain().collect::<Vec<_>>();
            entries.sort_by_key(|(kind, _)| kind.as_str());
            entries
        };
        let mut errors = Vec::new();
        for (kind, entry) in entries {
            if let Err(error) = entry.shutdown().await {
                errors.push(format!("{kind}: {error}"));
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(WaseemError::channel("manager", errors.join("; ")))
        }
    }

    /// Send only while the channel is accepting; stopped and full-queue states are explicit errors.
    pub async fn send_message(
        &self,
        kind: ChannelKind,
        target: &str,
        message: &OutboundMessage,
    ) -> Result<(), WaseemError> {
        let entry = self.get_entry(kind).await.ok_or_else(|| {
            WaseemError::channel(
                "manager",
                format!("Channel {kind} not found or not registered"),
            )
        })?;
        entry.send_message(target, message).await
    }

    /// Stop one registered channel while retaining its owner for restart.
    pub async fn stop_channel(&self, kind: ChannelKind) -> Result<(), WaseemError> {
        let entry = self
            .get_entry(kind)
            .await
            .ok_or_else(|| WaseemError::ChannelNotConnected(kind.to_string()))?;
        entry.stop().await
    }

    /// Log out and unlink a registered channel if its adapter supports a real logout operation.
    pub async fn logout_channel(&self, kind: ChannelKind) -> Result<(), WaseemError> {
        let entry = self
            .get_entry(kind)
            .await
            .ok_or_else(|| WaseemError::ChannelNotConnected(kind.to_string()))?;
        entry.logout().await
    }

    /// Check whether a channel identity is registered.
    pub async fn is_registered(&self, kind: ChannelKind) -> bool {
        self.channels.read().await.contains_key(&kind)
    }

    /// Return the latest actor-published connection state without waiting behind network I/O.
    pub async fn is_connected(&self, kind: ChannelKind) -> bool {
        self.get_entry(kind)
            .await
            .is_some_and(|entry| entry.snapshot().connected)
    }

    /// Return actor-published status snapshots. Diagnostics may be up to one poll interval old.
    pub async fn status_rows(&self) -> Vec<(ChannelKind, bool, Option<serde_json::Value>)> {
        self.snapshot()
            .await
            .into_iter()
            .map(|(kind, entry)| {
                let snapshot = entry.snapshot();
                (kind, snapshot.connected, snapshot.diagnostics)
            })
            .collect()
    }

    /// List registered channel kinds in stable wire-name order.
    pub async fn list_channels(&self) -> Vec<ChannelKind> {
        self.snapshot()
            .await
            .into_iter()
            .map(|(kind, _)| kind)
            .collect()
    }
}

impl Default for ChannelManager {
    fn default() -> Self {
        Self::new()
    }
}

fn channel_error(kind: ChannelKind, message: impl Into<String>) -> WaseemError {
    WaseemError::channel(kind.as_str(), message.into())
}

fn outbound_weight(target: &str, message: &OutboundMessage) -> Result<u32, WaseemError> {
    let mut bytes = 512usize.saturating_add(target.len());
    if let Some(text) = &message.text {
        bytes = bytes.saturating_add(text.len());
    }
    if let Some(reply_to) = &message.reply_to {
        bytes = bytes.saturating_add(reply_to.len());
    }
    if let Some(media) = &message.media {
        bytes = bytes.saturating_add(media.data.len());
        bytes = bytes.saturating_add(media.filename.as_ref().map_or(0, String::len));
        bytes = bytes.saturating_add(media.mime_type.as_ref().map_or(0, String::len));
        bytes = bytes.saturating_add(media.caption.as_ref().map_or(0, String::len));
    }
    u32::try_from(bytes).map_err(|_| {
        WaseemError::Overloaded("outbound message is too large to queue safely".into())
    })
}

async fn receive_reply<T>(
    kind: ChannelKind,
    operation: &str,
    receiver: oneshot::Receiver<T>,
    timeout: Duration,
) -> Result<T, WaseemError> {
    match tokio::time::timeout(timeout, receiver).await {
        Ok(Ok(result)) => Ok(result),
        Ok(Err(_)) => Err(channel_error(
            kind,
            format!("channel owner stopped before replying to {operation}"),
        )),
        Err(_) => Err(channel_error(
            kind,
            format!("channel {operation} timed out; state may need inspection"),
        )),
    }
}

fn update_snapshot(
    channel: &dyn Channel,
    snapshot: &StdMutex<ChannelSnapshot>,
    admission: &StdMutex<AdmissionState>,
    generation: Option<(u64, bool)>,
) {
    let connected = channel.is_connected();
    let diagnostics = channel.diagnostics();
    *snapshot.lock().unwrap_or_else(|e| e.into_inner()) = ChannelSnapshot {
        connected,
        diagnostics,
    };
    let mut admission = admission.lock().unwrap_or_else(|e| e.into_inner());
    match generation {
        Some((expected_generation, accepting))
            if admission.generation == expected_generation && !admission.shutting_down =>
        {
            admission.accepting = accepting;
        }
        None if !connected => admission.accepting = false,
        _ => {}
    }
}

async fn start_channel_inner(
    kind: ChannelKind,
    channel: &mut dyn Channel,
    event_tx: mpsc::Sender<ChannelEvent>,
) -> Result<bool, WaseemError> {
    if channel.is_connected() {
        return Ok(false);
    }
    match tokio::time::timeout(LIFECYCLE_TIMEOUT, channel.start(event_tx)).await {
        Ok(Ok(())) => Ok(true),
        Ok(Err(error)) => {
            let _ = tokio::time::timeout(Duration::from_secs(5), channel.stop()).await;
            Err(error)
        }
        Err(_) => {
            let _ = tokio::time::timeout(Duration::from_secs(5), channel.stop()).await;
            Err(channel_error(
                kind,
                format!(
                    "channel start timed out after {}s",
                    LIFECYCLE_TIMEOUT.as_secs()
                ),
            ))
        }
    }
}

async fn stop_channel_inner(
    kind: ChannelKind,
    channel: &mut dyn Channel,
) -> Result<(), WaseemError> {
    match tokio::time::timeout(LIFECYCLE_TIMEOUT, channel.stop()).await {
        Ok(result) => result,
        Err(_) => Err(channel_error(
            kind,
            format!(
                "channel stop timed out after {}s",
                LIFECYCLE_TIMEOUT.as_secs()
            ),
        )),
    }
}

async fn run_channel_actor(
    kind: ChannelKind,
    mut channel: Box<dyn Channel>,
    mut receiver: mpsc::Receiver<ChannelCommand>,
    admission: Arc<StdMutex<AdmissionState>>,
    snapshot: Arc<StdMutex<ChannelSnapshot>>,
) {
    let mut monitor = tokio::time::interval(STATUS_POLL_INTERVAL);
    monitor.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut shutdown = false;
    loop {
        tokio::select! {
            command = receiver.recv() => {
                let Some(command) = command else { break; };
                match command {
                    ChannelCommand::Start { generation, event_tx, reply } => {
                        let mut result = start_channel_inner(kind, channel.as_mut(), event_tx).await;
                        let connected = channel.is_connected();
                        if matches!(result, Ok(true)) && !connected {
                            result = Err(channel_error(
                                kind,
                                "channel start returned success without reporting a connected state",
                            ));
                        }
                        let accepting = result.is_ok() && connected;
                        update_snapshot(channel.as_ref(), &snapshot, &admission, Some((generation, accepting)));
                        let _ = reply.send(result);
                    }
                    ChannelCommand::Send { target, message, _payload_permit, reply } => {
                        if reply.is_closed() {
                            drop(_payload_permit);
                            continue;
                        }
                        let result = if !channel.is_connected() {
                            Err(WaseemError::ChannelNotConnected(kind.to_string()))
                        } else {
                            match tokio::time::timeout(SEND_TIMEOUT, channel.send_message(&target, &message)).await {
                                Ok(result) => result,
                                Err(_) => Err(channel_error(kind, "send timed out; external delivery status may be unknown")),
                            }
                        };
                        update_snapshot(channel.as_ref(), &snapshot, &admission, None);
                        let _ = reply.send(result);
                        drop(_payload_permit);
                    }
                    ChannelCommand::Stop { generation, reply } => {
                        let result = stop_channel_inner(kind, channel.as_mut()).await;
                        update_snapshot(channel.as_ref(), &snapshot, &admission, Some((generation, false)));
                        let _ = reply.send(result);
                    }
                    ChannelCommand::Logout { generation, reply } => {
                        let result = if !channel.supports_logout() {
                            Err(WaseemError::Config(format!(
                                "Channel '{kind}' does not support logout. Use 'waseemos channels stop {kind}' to disconnect it, or remove its credentials from config."
                            )))
                        } else {
                            match tokio::time::timeout(LIFECYCLE_TIMEOUT, channel.logout()).await {
                                Ok(result) => result,
                                Err(_) => Err(channel_error(kind, format!(
                                    "channel logout timed out after {}s", LIFECYCLE_TIMEOUT.as_secs()
                                ))),
                            }
                        };
                        let accepting = channel.is_connected();
                        update_snapshot(channel.as_ref(), &snapshot, &admission, Some((generation, accepting)));
                        let _ = reply.send(result);
                    }
                    ChannelCommand::Shutdown { generation, reply } => {
                        let result = stop_channel_inner(kind, channel.as_mut()).await;
                        update_snapshot(channel.as_ref(), &snapshot, &admission, Some((generation, false)));
                        let _ = reply.send(result);
                        shutdown = true;
                    }
                }
                if shutdown { break; }
            }
            _ = monitor.tick() => {
                update_snapshot(channel.as_ref(), &snapshot, &admission, None);
            }
        }
    }
    if channel.is_connected() {
        let _ = tokio::time::timeout(LIFECYCLE_TIMEOUT, channel.stop()).await;
    }
    update_snapshot(channel.as_ref(), &snapshot, &admission, None);
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use tokio::sync::Notify;

    struct FixtureStats {
        starts: Arc<AtomicUsize>,
        sends: Arc<AtomicUsize>,
        stops: Arc<AtomicUsize>,
    }

    struct BarrierChannel {
        kind: ChannelKind,
        connected: Arc<AtomicBool>,
        starts: Arc<AtomicUsize>,
        sends: Arc<AtomicUsize>,
        stops: Arc<AtomicUsize>,
        block_start: Option<(Arc<Notify>, Arc<Notify>)>,
        block_send: Option<(Arc<Notify>, Arc<Notify>)>,
    }

    fn fixture(
        kind: ChannelKind,
        connected: bool,
        block_start: Option<(Arc<Notify>, Arc<Notify>)>,
        block_send: Option<(Arc<Notify>, Arc<Notify>)>,
    ) -> (Box<dyn Channel>, FixtureStats) {
        let starts = Arc::new(AtomicUsize::new(0));
        let sends = Arc::new(AtomicUsize::new(0));
        let stops = Arc::new(AtomicUsize::new(0));
        (
            Box::new(BarrierChannel {
                kind,
                connected: Arc::new(AtomicBool::new(connected)),
                starts: starts.clone(),
                sends: sends.clone(),
                stops: stops.clone(),
                block_start,
                block_send,
            }),
            FixtureStats {
                starts,
                sends,
                stops,
            },
        )
    }

    #[async_trait]
    impl Channel for BarrierChannel {
        async fn start(&mut self, _tx: mpsc::Sender<ChannelEvent>) -> Result<(), WaseemError> {
            self.starts.fetch_add(1, Ordering::SeqCst);
            if let Some((entered, release)) = &self.block_start {
                entered.notify_one();
                release.notified().await;
            }
            self.connected.store(true, Ordering::Release);
            Ok(())
        }

        async fn send_message(
            &self,
            _target: &str,
            _message: &OutboundMessage,
        ) -> Result<(), WaseemError> {
            let send_index = self.sends.fetch_add(1, Ordering::SeqCst);
            if send_index == 0 {
                if let Some((entered, release)) = &self.block_send {
                    entered.notify_one();
                    release.notified().await;
                }
            }
            Ok(())
        }

        async fn stop(&mut self) -> Result<(), WaseemError> {
            self.stops.fetch_add(1, Ordering::SeqCst);
            self.connected.store(false, Ordering::Release);
            Ok(())
        }

        fn kind(&self) -> ChannelKind {
            self.kind
        }
        fn is_connected(&self) -> bool {
            self.connected.load(Ordering::Acquire)
        }
        fn diagnostics(&self) -> Option<serde_json::Value> {
            Some(serde_json::json!({"connected": self.is_connected()}))
        }
    }

    struct FailureChannel {
        kind: ChannelKind,
        connected: Arc<AtomicBool>,
        starts: Arc<AtomicUsize>,
        stops: Arc<AtomicUsize>,
        fail_start: bool,
        fail_stop: bool,
        panic_start: bool,
    }

    #[async_trait]
    impl Channel for FailureChannel {
        async fn start(&mut self, _tx: mpsc::Sender<ChannelEvent>) -> Result<(), WaseemError> {
            self.starts.fetch_add(1, Ordering::SeqCst);
            if self.panic_start {
                panic!("fixture actor panic during start");
            }
            self.connected.store(true, Ordering::Release);
            if self.fail_start {
                Err(WaseemError::Config("fixture start failed".into()))
            } else {
                Ok(())
            }
        }

        async fn send_message(
            &self,
            _target: &str,
            _message: &OutboundMessage,
        ) -> Result<(), WaseemError> {
            Ok(())
        }

        async fn stop(&mut self) -> Result<(), WaseemError> {
            self.stops.fetch_add(1, Ordering::SeqCst);
            if self.fail_stop {
                Err(WaseemError::Config("fixture stop failed".into()))
            } else {
                self.connected.store(false, Ordering::Release);
                Ok(())
            }
        }

        fn kind(&self) -> ChannelKind {
            self.kind
        }

        fn is_connected(&self) -> bool {
            self.connected.load(Ordering::Acquire)
        }
    }

    struct StuckChannel {
        kind: ChannelKind,
        connected: Arc<AtomicBool>,
        starts: Arc<AtomicUsize>,
        stops: Arc<AtomicUsize>,
        block_start: bool,
        block_stop: bool,
        entered: Arc<Notify>,
    }

    #[async_trait]
    impl Channel for StuckChannel {
        async fn start(&mut self, _tx: mpsc::Sender<ChannelEvent>) -> Result<(), WaseemError> {
            self.starts.fetch_add(1, Ordering::SeqCst);
            if self.block_start {
                self.entered.notify_one();
                std::future::pending().await
            }
            self.connected.store(true, Ordering::Release);
            Ok(())
        }

        async fn send_message(
            &self,
            _target: &str,
            _message: &OutboundMessage,
        ) -> Result<(), WaseemError> {
            Ok(())
        }

        async fn stop(&mut self) -> Result<(), WaseemError> {
            self.stops.fetch_add(1, Ordering::SeqCst);
            if self.block_stop {
                self.entered.notify_one();
                std::future::pending().await
            }
            self.connected.store(false, Ordering::Release);
            Ok(())
        }

        fn kind(&self) -> ChannelKind {
            self.kind
        }

        fn is_connected(&self) -> bool {
            self.connected.load(Ordering::Acquire)
        }
    }

    fn event_tx() -> mpsc::Sender<ChannelEvent> {
        mpsc::channel(8).0
    }

    #[tokio::test]
    async fn slow_channel_start_does_not_block_other_channels() {
        let manager = Arc::new(ChannelManager::new());
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let (telegram, _) = fixture(
            ChannelKind::Telegram,
            false,
            Some((entered.clone(), release.clone())),
            None,
        );
        manager.register(telegram).await;
        let (slack, _) = fixture(ChannelKind::Slack, true, None, None);
        manager.register(slack).await;
        let starter = {
            let manager = manager.clone();
            tokio::spawn(async move {
                manager
                    .start_channel(ChannelKind::Telegram, event_tx())
                    .await
            })
        };
        entered.notified().await;
        tokio::time::timeout(Duration::from_millis(500), async {
            assert!(manager.is_connected(ChannelKind::Slack).await);
            manager
                .send_message(ChannelKind::Slack, "C1", &OutboundMessage::text("hi"))
                .await
                .unwrap();
            assert_eq!(manager.list_channels().await.len(), 2);
            manager.stop_channel(ChannelKind::Slack).await.unwrap();
            assert!(!manager.is_connected(ChannelKind::Slack).await);
        })
        .await
        .expect("other channel operations blocked by slow channel start");
        release.notify_one();
        assert!(starter.await.unwrap().unwrap());
    }

    #[tokio::test]
    async fn starting_channel_rejects_sends_until_connection_is_confirmed() {
        let manager = Arc::new(ChannelManager::new());
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let (channel, stats) = fixture(
            ChannelKind::Telegram,
            false,
            Some((entered.clone(), release.clone())),
            None,
        );
        manager.register(channel).await;
        let starter = {
            let manager = manager.clone();
            tokio::spawn(async move {
                manager
                    .start_channel(ChannelKind::Telegram, event_tx())
                    .await
            })
        };
        entered.notified().await;
        let error = manager
            .send_message(
                ChannelKind::Telegram,
                "chat",
                &OutboundMessage::text("too early"),
            )
            .await
            .unwrap_err();
        assert!(matches!(error, WaseemError::ChannelNotConnected(_)));
        assert_eq!(stats.sends.load(Ordering::SeqCst), 0);
        release.notify_one();
        assert!(starter.await.unwrap().unwrap());
        manager
            .send_message(
                ChannelKind::Telegram,
                "chat",
                &OutboundMessage::text("connected"),
            )
            .await
            .unwrap();
        assert_eq!(stats.sends.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn failed_start_runs_cleanup_and_never_opens_admission() {
        let manager = ChannelManager::new();
        let starts = Arc::new(AtomicUsize::new(0));
        let stops = Arc::new(AtomicUsize::new(0));
        manager
            .register(Box::new(FailureChannel {
                kind: ChannelKind::Telegram,
                connected: Arc::new(AtomicBool::new(false)),
                starts: starts.clone(),
                stops: stops.clone(),
                fail_start: true,
                fail_stop: false,
                panic_start: false,
            }))
            .await;

        let error = manager
            .start_channel(ChannelKind::Telegram, event_tx())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("fixture start failed"));
        assert_eq!(starts.load(Ordering::SeqCst), 1);
        assert_eq!(stops.load(Ordering::SeqCst), 1);
        assert!(!manager.is_connected(ChannelKind::Telegram).await);
        assert!(matches!(
            manager
                .send_message(
                    ChannelKind::Telegram,
                    "chat",
                    &OutboundMessage::text("hello")
                )
                .await,
            Err(WaseemError::ChannelNotConnected(_))
        ));
    }

    #[tokio::test]
    async fn failed_stop_returns_error_and_keeps_send_admission_closed() {
        let manager = ChannelManager::new();
        manager
            .register(Box::new(FailureChannel {
                kind: ChannelKind::Slack,
                connected: Arc::new(AtomicBool::new(true)),
                starts: Arc::new(AtomicUsize::new(0)),
                stops: Arc::new(AtomicUsize::new(0)),
                fail_start: false,
                fail_stop: true,
                panic_start: false,
            }))
            .await;

        let error = manager.stop_channel(ChannelKind::Slack).await.unwrap_err();
        assert!(error.to_string().contains("fixture stop failed"));
        assert!(manager.is_connected(ChannelKind::Slack).await);
        assert!(matches!(
            manager
                .send_message(
                    ChannelKind::Slack,
                    "channel",
                    &OutboundMessage::text("not accepted")
                )
                .await,
            Err(WaseemError::ChannelNotConnected(_))
        ));
    }

    #[tokio::test]
    async fn actor_panic_is_returned_as_channel_failure() {
        let manager = ChannelManager::new();
        manager
            .register(Box::new(FailureChannel {
                kind: ChannelKind::Discord,
                connected: Arc::new(AtomicBool::new(false)),
                starts: Arc::new(AtomicUsize::new(0)),
                stops: Arc::new(AtomicUsize::new(0)),
                fail_start: false,
                fail_stop: false,
                panic_start: true,
            }))
            .await;

        let start = manager
            .start_channel(ChannelKind::Discord, event_tx())
            .await
            .unwrap_err();
        assert!(start
            .to_string()
            .contains("owner stopped before replying to start"));
        assert!(!manager.is_connected(ChannelKind::Discord).await);
        let shutdown = manager.shutdown_all().await.unwrap_err();
        assert!(shutdown
            .to_string()
            .contains("owner stopped before shutdown"));
        assert!(manager.list_channels().await.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn stuck_start_times_out_and_attempts_stop_cleanup() {
        let manager = Arc::new(ChannelManager::new());
        let entered = Arc::new(Notify::new());
        let starts = Arc::new(AtomicUsize::new(0));
        let stops = Arc::new(AtomicUsize::new(0));
        manager
            .register(Box::new(StuckChannel {
                kind: ChannelKind::Telegram,
                connected: Arc::new(AtomicBool::new(false)),
                starts: starts.clone(),
                stops: stops.clone(),
                block_start: true,
                block_stop: false,
                entered: entered.clone(),
            }))
            .await;
        let task = {
            let manager = manager.clone();
            tokio::spawn(async move {
                manager
                    .start_channel(ChannelKind::Telegram, event_tx())
                    .await
            })
        };
        entered.notified().await;
        tokio::time::advance(Duration::from_secs(31)).await;
        let error = task.await.unwrap().unwrap_err();
        assert!(error
            .to_string()
            .contains("channel start timed out after 30s"));
        assert_eq!(starts.load(Ordering::SeqCst), 1);
        assert_eq!(stops.load(Ordering::SeqCst), 1);
        assert!(!manager.is_connected(ChannelKind::Telegram).await);
    }

    #[tokio::test(start_paused = true)]
    async fn stuck_stop_times_out_and_keeps_send_admission_closed() {
        let manager = Arc::new(ChannelManager::new());
        let entered = Arc::new(Notify::new());
        manager
            .register(Box::new(StuckChannel {
                kind: ChannelKind::Slack,
                connected: Arc::new(AtomicBool::new(true)),
                starts: Arc::new(AtomicUsize::new(0)),
                stops: Arc::new(AtomicUsize::new(0)),
                block_start: false,
                block_stop: true,
                entered: entered.clone(),
            }))
            .await;
        let task = {
            let manager = manager.clone();
            tokio::spawn(async move { manager.stop_channel(ChannelKind::Slack).await })
        };
        entered.notified().await;
        tokio::time::advance(Duration::from_secs(31)).await;
        let error = task.await.unwrap().unwrap_err();
        assert!(error
            .to_string()
            .contains("channel stop timed out after 30s"));
        assert!(manager.is_connected(ChannelKind::Slack).await);
        assert!(matches!(
            manager
                .send_message(
                    ChannelKind::Slack,
                    "channel",
                    &OutboundMessage::text("not accepted")
                )
                .await,
            Err(WaseemError::ChannelNotConnected(_))
        ));
    }

    #[tokio::test]
    async fn slow_channel_send_does_not_block_stop_of_other_channel() {
        let manager = Arc::new(ChannelManager::new());
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let (discord, _) = fixture(
            ChannelKind::Discord,
            true,
            None,
            Some((entered.clone(), release.clone())),
        );
        manager.register(discord).await;
        let (signal, _) = fixture(ChannelKind::Signal, true, None, None);
        manager.register(signal).await;
        let sender = {
            let manager = manager.clone();
            tokio::spawn(async move {
                manager
                    .send_message(ChannelKind::Discord, "ch", &OutboundMessage::text("slow"))
                    .await
            })
        };
        entered.notified().await;
        tokio::time::timeout(Duration::from_millis(500), async {
            manager.stop_channel(ChannelKind::Signal).await.unwrap();
            assert!(!manager.is_connected(ChannelKind::Signal).await);
        })
        .await
        .expect("other channel stop blocked by slow send");
        release.notify_one();
        sender.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn stopped_channel_rejects_send_before_calling_adapter() {
        let manager = ChannelManager::new();
        let (channel, stats) = fixture(ChannelKind::Telegram, false, None, None);
        manager.register(channel).await;
        let error = manager
            .send_message(
                ChannelKind::Telegram,
                "chat",
                &OutboundMessage::text("hello"),
            )
            .await
            .unwrap_err();
        assert!(matches!(error, WaseemError::ChannelNotConnected(_)));
        assert_eq!(stats.sends.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn stop_closes_admission_then_drains_accepted_send_and_allows_restart() {
        let manager = Arc::new(ChannelManager::new());
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let (channel, stats) = fixture(
            ChannelKind::Telegram,
            true,
            None,
            Some((entered.clone(), release.clone())),
        );
        manager.register(channel).await;
        let entry = manager.get_entry(ChannelKind::Telegram).await.unwrap();
        let sender = {
            let manager = manager.clone();
            tokio::spawn(async move {
                manager
                    .send_message(
                        ChannelKind::Telegram,
                        "chat",
                        &OutboundMessage::text("accepted"),
                    )
                    .await
            })
        };
        entered.notified().await;
        let stopper = {
            let manager = manager.clone();
            tokio::spawn(async move { manager.stop_channel(ChannelKind::Telegram).await })
        };
        tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                if !entry.lock_admission().accepting {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("stop did not close send admission");
        let rejected = manager
            .send_message(
                ChannelKind::Telegram,
                "chat",
                &OutboundMessage::text("late"),
            )
            .await
            .unwrap_err();
        assert!(matches!(rejected, WaseemError::ChannelNotConnected(_)));
        assert!(!stopper.is_finished(), "stop must wait for accepted send");
        release.notify_one();
        sender.await.unwrap().unwrap();
        stopper.await.unwrap().unwrap();
        assert!(!manager.is_connected(ChannelKind::Telegram).await);
        assert!(manager
            .start_channel(ChannelKind::Telegram, event_tx())
            .await
            .unwrap());
        assert_eq!(stats.starts.load(Ordering::SeqCst), 1);
        assert_eq!(stats.sends.load(Ordering::SeqCst), 1);
        assert_eq!(stats.stops.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn concurrent_starts_create_one_connected_transition() {
        let manager = Arc::new(ChannelManager::new());
        let (channel, stats) = fixture(ChannelKind::Slack, false, None, None);
        manager.register(channel).await;
        let first = {
            let manager = manager.clone();
            tokio::spawn(async move {
                manager
                    .start_channel(ChannelKind::Slack, event_tx())
                    .await
                    .unwrap()
            })
        };
        let second = {
            let manager = manager.clone();
            tokio::spawn(async move {
                manager
                    .start_channel(ChannelKind::Slack, event_tx())
                    .await
                    .unwrap()
            })
        };
        let transitioned = usize::from(first.await.unwrap()) + usize::from(second.await.unwrap());
        assert_eq!(transitioned, 1);
        assert_eq!(stats.starts.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn full_channel_mailbox_returns_overloaded_without_dropping_accepted_work() {
        let manager = Arc::new(ChannelManager::new());
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let (channel, _) = fixture(
            ChannelKind::Telegram,
            true,
            None,
            Some((entered.clone(), release.clone())),
        );
        manager.register(channel).await;
        let entry = manager.get_entry(ChannelKind::Telegram).await.unwrap();
        let first = {
            let manager = manager.clone();
            tokio::spawn(async move {
                manager
                    .send_message(ChannelKind::Telegram, "chat", &OutboundMessage::text("0"))
                    .await
            })
        };
        entered.notified().await;
        let mut queued = Vec::new();
        for index in 1..=CHANNEL_QUEUE_CAPACITY {
            let manager = manager.clone();
            queued.push(tokio::spawn(async move {
                manager
                    .send_message(
                        ChannelKind::Telegram,
                        "chat",
                        &OutboundMessage::text(index.to_string()),
                    )
                    .await
            }));
            tokio::task::yield_now().await;
        }
        assert_eq!(
            entry.commands.capacity(),
            0,
            "fixture must fill the bounded mailbox"
        );
        let error = manager
            .send_message(
                ChannelKind::Telegram,
                "chat",
                &OutboundMessage::text("overflow"),
            )
            .await
            .unwrap_err();
        assert!(matches!(error, WaseemError::Overloaded(_)));
        let stopper = {
            let manager = manager.clone();
            tokio::spawn(async move { manager.stop_channel(ChannelKind::Telegram).await })
        };
        let second_stopper = {
            let manager = manager.clone();
            tokio::spawn(async move { manager.stop_channel(ChannelKind::Telegram).await })
        };
        tokio::task::yield_now().await;
        assert!(
            !stopper.is_finished(),
            "stop must wait for mailbox capacity"
        );
        assert!(
            !second_stopper.is_finished(),
            "concurrent stop must wait for mailbox capacity"
        );
        release.notify_one();
        first.await.unwrap().unwrap();
        for task in queued {
            task.await.unwrap().unwrap();
        }
        stopper.await.unwrap().unwrap();
        second_stopper.await.unwrap().unwrap();
        assert!(!manager.is_connected(ChannelKind::Telegram).await);
    }

    #[tokio::test]
    async fn cancelled_queued_send_is_not_dispatched_after_the_actor_unblocks() {
        let manager = Arc::new(ChannelManager::new());
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let (channel, stats) = fixture(
            ChannelKind::Telegram,
            true,
            None,
            Some((entered.clone(), release.clone())),
        );
        manager.register(channel).await;
        let first = {
            let manager = manager.clone();
            tokio::spawn(async move {
                manager
                    .send_message(
                        ChannelKind::Telegram,
                        "chat",
                        &OutboundMessage::text("active"),
                    )
                    .await
            })
        };
        entered.notified().await;
        let queued = {
            let manager = manager.clone();
            tokio::spawn(async move {
                manager
                    .send_message(
                        ChannelKind::Telegram,
                        "chat",
                        &OutboundMessage::text("cancelled before dispatch"),
                    )
                    .await
            })
        };
        let entry = manager.get_entry(ChannelKind::Telegram).await.unwrap();
        tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                if entry.commands.capacity() < CHANNEL_QUEUE_CAPACITY {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("send was not queued");
        queued.abort();
        // Awaiting the aborted task guarantees its future (and therefore the
        // reply receiver) has been dropped before the actor is released, so
        // the queued command is observably cancelled rather than racing the
        // actor's `reply.is_closed()` check.
        assert!(
            queued.await.unwrap_err().is_cancelled(),
            "queued send task must be cancelled"
        );
        release.notify_one();
        first.await.unwrap().unwrap();
        tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                if entry.commands.capacity() == CHANNEL_QUEUE_CAPACITY {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("cancelled command was not drained");
        assert_eq!(stats.sends.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn shutdown_joins_actors_and_removes_registrations() {
        let manager = ChannelManager::new();
        let (channel, stats) = fixture(ChannelKind::Signal, true, None, None);
        manager.register(channel).await;
        manager.shutdown_all().await.unwrap();
        assert!(manager.list_channels().await.is_empty());
        assert_eq!(stats.stops.load(Ordering::SeqCst), 1);

        let (late_channel, late_stats) = fixture(ChannelKind::Slack, true, None, None);
        manager.register(late_channel).await;
        assert!(manager.list_channels().await.is_empty());
        assert_eq!(late_stats.stops.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn closed_actor_returns_errors_and_shutdown_drains_registration() {
        let manager = ChannelManager::new();
        let (channel, _) = fixture(ChannelKind::Slack, true, None, None);
        manager.register(channel).await;
        let entry = manager.get_entry(ChannelKind::Slack).await.unwrap();
        entry
            .task
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .unwrap()
            .abort();
        tokio::task::yield_now().await;

        let error = manager
            .send_message(
                ChannelKind::Slack,
                "channel",
                &OutboundMessage::text("hello"),
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("owner task is unavailable"));
        assert!(!manager.is_connected(ChannelKind::Slack).await);
        let shutdown = manager.shutdown_all().await.unwrap_err();
        assert!(shutdown
            .to_string()
            .contains("owner stopped before shutdown"));
        assert!(manager.list_channels().await.is_empty());
    }

    #[tokio::test]
    async fn logout_rejects_channels_without_logout_support() {
        let manager = ChannelManager::new();
        let (channel, _) = fixture(ChannelKind::Telegram, true, None, None);
        manager.register(channel).await;
        let error = manager
            .logout_channel(ChannelKind::Telegram)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("does not support logout"));
        assert!(error.to_string().contains("channels stop telegram"));
        assert!(manager.is_connected(ChannelKind::Telegram).await);
    }
}
