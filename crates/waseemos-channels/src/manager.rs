//! Central manager for messaging channels.
//! Handles per-channel lifecycle (start/stop/logout) and message routing without
//! holding the global channel map lock across async I/O (`W-P1-16`).

use crate::Channel;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, Mutex, RwLock};
use waseemos_types::channel::{ChannelEvent, ChannelKind, OutboundMessage};
use waseemos_types::WaseemError;

/// Maximum time allowed for a single adapter `start()` or `stop()` transition.
const LIFECYCLE_TIMEOUT: Duration = Duration::from_secs(30);

struct ManagedChannel {
    inner: Mutex<Box<dyn Channel>>,
}

/// Manages a collection of messaging channels using per-channel locks.
pub struct ChannelManager {
    channels: Arc<RwLock<HashMap<ChannelKind, Arc<ManagedChannel>>>>,
}

impl ChannelManager {
    /// Create a new ChannelManager.
    pub fn new() -> Self {
        Self {
            channels: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    /// Register a new channel adapter.
    pub async fn register(&self, channel: Box<dyn Channel>) {
        let kind = channel.kind();
        let entry = Arc::new(ManagedChannel {
            inner: Mutex::new(channel),
        });
        let mut channels = self.channels.write().await;
        channels.insert(kind, entry);
    }

    async fn get_entry(&self, kind: ChannelKind) -> Option<Arc<ManagedChannel>> {
        let channels = self.channels.read().await;
        channels.get(&kind).cloned()
    }

    async fn snapshot(&self) -> Vec<(ChannelKind, Arc<ManagedChannel>)> {
        let channels = self.channels.read().await;
        channels
            .iter()
            .map(|(kind, entry)| (*kind, entry.clone()))
            .collect()
    }

    /// Start all registered channels sequentially without holding the global map lock.
    pub async fn start_all(&self, event_tx: mpsc::Sender<ChannelEvent>) -> Result<(), WaseemError> {
        for (kind, entry) in self.snapshot().await {
            tracing::info!("Starting channel: {}", kind);
            let mut channel = entry.inner.lock().await;
            if channel.is_connected() {
                continue;
            }
            match tokio::time::timeout(LIFECYCLE_TIMEOUT, channel.start(event_tx.clone())).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => {
                    let _ = tokio::time::timeout(Duration::from_secs(5), channel.stop()).await;
                    return Err(error);
                }
                Err(_) => {
                    let _ = tokio::time::timeout(Duration::from_secs(5), channel.stop()).await;
                    return Err(WaseemError::channel(
                        kind.as_str(),
                        format!(
                            "Channel '{kind}' timed out starting after {}s",
                            LIFECYCLE_TIMEOUT.as_secs()
                        ),
                    ));
                }
            }
        }
        Ok(())
    }

    /// Start a single registered channel. Returns `Ok(true)` if it transitioned
    /// from stopped to running, or `Ok(false)` if it was already connected.
    pub async fn start_channel(
        &self,
        kind: ChannelKind,
        event_tx: mpsc::Sender<ChannelEvent>,
    ) -> Result<bool, WaseemError> {
        let entry = self
            .get_entry(kind)
            .await
            .ok_or_else(|| WaseemError::ChannelNotConnected(kind.to_string()))?;
        let mut channel = entry.inner.lock().await;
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
                Err(WaseemError::channel(
                    kind.as_str(),
                    format!(
                        "Channel '{kind}' timed out starting after {}s",
                        LIFECYCLE_TIMEOUT.as_secs()
                    ),
                ))
            }
        }
    }

    /// Stop all active channels without holding the global map lock.
    pub async fn stop_all(&self) -> Result<(), WaseemError> {
        let mut errors = Vec::new();
        for (kind, entry) in self.snapshot().await {
            tracing::info!("Stopping channel: {}", kind);
            let mut channel = entry.inner.lock().await;
            match tokio::time::timeout(LIFECYCLE_TIMEOUT, channel.stop()).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => errors.push(format!("{kind}: {error}")),
                Err(_) => errors.push(format!(
                    "{kind}: timed out stopping after {}s",
                    LIFECYCLE_TIMEOUT.as_secs()
                )),
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(WaseemError::channel("manager", errors.join("; ")))
        }
    }

    /// Send a message via a specific channel without holding the global map lock.
    pub async fn send_message(
        &self,
        kind: ChannelKind,
        target: &str,
        message: &OutboundMessage,
    ) -> Result<(), WaseemError> {
        let entry = self.get_entry(kind).await.ok_or_else(|| {
            WaseemError::channel(
                "manager",
                format!("Channel {} not found or not registered", kind),
            )
        })?;
        let channel = entry.inner.lock().await;
        channel.send_message(target, message).await
    }

    /// Stop a registered channel without holding the global map lock.
    pub async fn stop_channel(&self, kind: ChannelKind) -> Result<(), WaseemError> {
        let entry = self
            .get_entry(kind)
            .await
            .ok_or_else(|| WaseemError::ChannelNotConnected(kind.to_string()))?;
        let mut channel = entry.inner.lock().await;
        match tokio::time::timeout(LIFECYCLE_TIMEOUT, channel.stop()).await {
            Ok(result) => result,
            Err(_) => Err(WaseemError::channel(
                kind.as_str(),
                format!(
                    "Channel '{kind}' timed out stopping after {}s",
                    LIFECYCLE_TIMEOUT.as_secs()
                ),
            )),
        }
    }

    /// Log out and unlink a registered channel if its adapter supports logout.
    pub async fn logout_channel(&self, kind: ChannelKind) -> Result<(), WaseemError> {
        let entry = self
            .get_entry(kind)
            .await
            .ok_or_else(|| WaseemError::ChannelNotConnected(kind.to_string()))?;
        let mut channel = entry.inner.lock().await;
        if !channel.supports_logout() {
            return Err(WaseemError::Config(format!(
                "Channel '{kind}' does not support logout. Use 'waseemos channels stop {kind}' to disconnect it, or remove its credentials from config."
            )));
        }
        match tokio::time::timeout(LIFECYCLE_TIMEOUT, channel.logout()).await {
            Ok(result) => result,
            Err(_) => Err(WaseemError::channel(
                kind.as_str(),
                format!(
                    "Channel '{kind}' timed out logging out after {}s",
                    LIFECYCLE_TIMEOUT.as_secs()
                ),
            )),
        }
    }

    /// Check if a channel is registered in the manager.
    pub async fn is_registered(&self, kind: ChannelKind) -> bool {
        let channels = self.channels.read().await;
        channels.contains_key(&kind)
    }

    /// Check if a channel is connected.
    pub async fn is_connected(&self, kind: ChannelKind) -> bool {
        let Some(entry) = self.get_entry(kind).await else {
            return false;
        };
        let channel = entry.inner.lock().await;
        channel.is_connected()
    }

    /// Collect live connection status and optional diagnostics for every registered channel.
    pub async fn status_rows(&self) -> Vec<(ChannelKind, bool, Option<serde_json::Value>)> {
        let mut rows = Vec::new();
        for (kind, entry) in self.snapshot().await {
            let channel = entry.inner.lock().await;
            rows.push((kind, channel.is_connected(), channel.diagnostics()));
        }
        rows
    }

    /// List currently registered channels.
    pub async fn list_channels(&self) -> Vec<ChannelKind> {
        let channels = self.channels.read().await;
        channels.keys().cloned().collect()
    }
}

impl Default for ChannelManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio::sync::Notify;

    /// Unit-test Channel trait fixture (controlled barrier, not product code).
    struct BarrierChannel {
        kind: ChannelKind,
        connected: Arc<AtomicBool>,
        block_start: Option<(Arc<Notify>, Arc<Notify>)>,
        block_send: Option<(Arc<Notify>, Arc<Notify>)>,
    }

    #[async_trait]
    impl Channel for BarrierChannel {
        async fn start(&mut self, _tx: mpsc::Sender<ChannelEvent>) -> Result<(), WaseemError> {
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
            if let Some((entered, release)) = &self.block_send {
                entered.notify_one();
                release.notified().await;
            }
            Ok(())
        }
        async fn stop(&mut self) -> Result<(), WaseemError> {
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

    #[tokio::test]
    async fn slow_channel_start_does_not_block_other_channels() {
        let manager = Arc::new(ChannelManager::new());
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        manager
            .register(Box::new(BarrierChannel {
                kind: ChannelKind::Telegram,
                connected: Arc::new(AtomicBool::new(false)),
                block_start: Some((entered.clone(), release.clone())),
                block_send: None,
            }))
            .await;
        let slack_connected = Arc::new(AtomicBool::new(true));
        manager
            .register(Box::new(BarrierChannel {
                kind: ChannelKind::Slack,
                connected: slack_connected,
                block_start: None,
                block_send: None,
            }))
            .await;
        let (tx, _rx) = mpsc::channel(8);
        let starter = {
            let manager = manager.clone();
            tokio::spawn(async move { manager.start_channel(ChannelKind::Telegram, tx).await })
        };
        entered.notified().await;
        // Slack operations must complete immediately while Telegram start is blocked.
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
        assert!(manager.is_connected(ChannelKind::Telegram).await);
    }

    #[tokio::test]
    async fn slow_channel_send_does_not_block_stop_of_other_channel() {
        let manager = Arc::new(ChannelManager::new());
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        manager
            .register(Box::new(BarrierChannel {
                kind: ChannelKind::Discord,
                connected: Arc::new(AtomicBool::new(true)),
                block_start: None,
                block_send: Some((entered.clone(), release.clone())),
            }))
            .await;
        manager
            .register(Box::new(BarrierChannel {
                kind: ChannelKind::Signal,
                connected: Arc::new(AtomicBool::new(true)),
                block_start: None,
                block_send: None,
            }))
            .await;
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
            assert_eq!(manager.list_channels().await.len(), 2);
        })
        .await
        .expect("other channel stop blocked by slow send");
        release.notify_one();
        sender.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn logout_rejects_adapters_without_logout_support() {
        let manager = ChannelManager::new();
        manager
            .register(Box::new(BarrierChannel {
                kind: ChannelKind::Telegram,
                connected: Arc::new(AtomicBool::new(true)),
                block_start: None,
                block_send: None,
            }))
            .await;
        let err = manager
            .logout_channel(ChannelKind::Telegram)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("does not support logout"));
        assert!(err.to_string().contains("channels stop telegram"));
        assert!(manager.is_connected(ChannelKind::Telegram).await);
    }
}
