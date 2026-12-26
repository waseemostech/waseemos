//! Persistent channel access grants; pending codes expire and are consumed once.
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
};
use tokio::sync::Mutex;
use waseemos_types::{channel::ChannelKind, WaseemError};

pub struct ChannelPairing {
    pending: waseemos_infra::device_pairing::PairingManager,
    allowed: Mutex<HashMap<ChannelKind, HashSet<String>>>,
    path: PathBuf,
    request_lock: Mutex<()>,
}
impl ChannelPairing {
    pub async fn open(path: PathBuf) -> Result<Self, WaseemError> {
        let allowed = match tokio::fs::read(&path).await {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => HashMap::new(),
            Err(e) => return Err(e.into()),
        };
        Ok(Self {
            pending: Default::default(),
            allowed: Mutex::new(allowed),
            path,
            request_lock: Mutex::new(()),
        })
    }
    pub async fn is_allowed(&self, channel: ChannelKind, peer: &str) -> bool {
        self.allowed
            .lock()
            .await
            .get(&channel)
            .is_some_and(|peers| peers.contains(peer))
    }
    pub async fn request(&self, channel: ChannelKind, peer: &str) -> Option<String> {
        let _guard = self.request_lock.lock().await;
        let channel = channel.to_string();
        if self.pending.list().await.iter().any(|r| {
            r.metadata.get("channel") == Some(&channel)
                && r.metadata.get("peer").is_some_and(|p| p == peer)
        }) {
            return None;
        }
        Some(
            self.pending
                .generate_code(HashMap::from([
                    ("channel".into(), channel),
                    ("peer".into(), peer.into()),
                ]))
                .await,
        )
    }
    pub async fn list(&self) -> Vec<waseemos_infra::device_pairing::PairingRequest> {
        self.pending.list().await
    }
    pub async fn approve(&self, channel: ChannelKind, code: &str) -> Result<String, WaseemError> {
        let request = self
            .pending
            .validate_channel_code(code, &channel.to_string())
            .await?;
        let peer = request
            .metadata
            .get("peer")
            .ok_or_else(|| WaseemError::Config("Pairing request has no peer".into()))?
            .clone();
        let mut allowed = self.allowed.lock().await;
        let mut next = allowed.clone();
        next.entry(channel).or_default().insert(peer.clone());
        let path = self.path.clone();
        let data = next.clone();
        tokio::task::spawn_blocking(move || waseemos_config::io::save_private_json(&path, &data))
            .await
            .map_err(|e| WaseemError::Gateway(e.to_string()))??;
        *allowed = next;
        Ok(peer)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn pairing_is_channel_bound_one_time_and_durable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pairing.json");
        let pairing = ChannelPairing::open(path.clone()).await.unwrap();
        assert!(!pairing.is_allowed(ChannelKind::Telegram, "123").await);
        let code = pairing.request(ChannelKind::Telegram, "123").await.unwrap();
        assert!(pairing
            .request(ChannelKind::Telegram, "123")
            .await
            .is_none());
        assert!(pairing.approve(ChannelKind::Discord, &code).await.is_err());
        assert_eq!(
            pairing.approve(ChannelKind::Telegram, &code).await.unwrap(),
            "123"
        );
        assert!(pairing.approve(ChannelKind::Telegram, &code).await.is_err());
        let reopened = ChannelPairing::open(path).await.unwrap();
        assert!(reopened.is_allowed(ChannelKind::Telegram, "123").await);
        assert!(!reopened.is_allowed(ChannelKind::Discord, "123").await);
    }

    #[tokio::test]
    async fn concurrent_pairing_approvals_preserve_every_persisted_peer() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pairing.json");
        let pairing = std::sync::Arc::new(ChannelPairing::open(path.clone()).await.unwrap());
        let mut codes = Vec::new();
        for index in 0..48 {
            let peer = format!("peer-{index}");
            codes.push((
                peer.clone(),
                pairing.request(ChannelKind::Telegram, &peer).await.unwrap(),
            ));
        }

        let approvals = codes.iter().map(|(peer, code)| {
            let pairing = pairing.clone();
            let peer = peer.clone();
            let code = code.clone();
            async move {
                assert_eq!(
                    pairing.approve(ChannelKind::Telegram, &code).await.unwrap(),
                    peer
                );
            }
        });
        futures_util::future::join_all(approvals).await;

        let reopened = ChannelPairing::open(path).await.unwrap();
        for (peer, _) in codes {
            assert!(reopened.is_allowed(ChannelKind::Telegram, &peer).await);
        }
    }
}
