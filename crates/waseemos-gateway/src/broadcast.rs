//! Broadcast event fan-out for authenticated operator WebSocket connections.
//!
//! Honest scope model (`W-P1-17`): WaseemOS currently uses a single gateway
//! token/password without multi-role token definitions, so every authenticated
//! WebSocket client is a full operator and receives all gateway broadcast events.
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::{mpsc, RwLock};

pub use crate::protocol::{BroadcastFrame, StateVersion};

#[derive(Debug, Clone)]
pub struct GatewayWsClient {
    pub conn_id: String,
    pub tx: mpsc::Sender<String>,
    pub role: String,
}

#[derive(Clone)]
pub struct BroadcastManager {
    seq: Arc<RwLock<u64>>,
    clients: Arc<RwLock<HashMap<String, GatewayWsClient>>>,
}

impl BroadcastManager {
    pub fn new() -> Self {
        Self {
            seq: Arc::new(RwLock::new(0)),
            clients: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    pub async fn add_client(&self, client: GatewayWsClient) {
        self.clients
            .write()
            .await
            .insert(client.conn_id.clone(), client);
    }

    pub async fn remove_client(&self, conn_id: &str) {
        self.clients.write().await.remove(conn_id);
    }

    /// Number of currently registered broadcast clients (diagnostics/tests).
    pub async fn client_count(&self) -> usize {
        self.clients.read().await.len()
    }

    pub async fn broadcast(
        &self,
        event: &str,
        payload: serde_json::Value,
        drop_if_slow: bool,
        state_version: Option<StateVersion>,
    ) -> Vec<String> {
        let event_seq = {
            let mut seq = self.seq.write().await;
            *seq += 1;
            *seq
        };

        let frame = BroadcastFrame::event(event, payload, event_seq, state_version);

        let frame_json = match serde_json::to_string(&frame) {
            Ok(json) => json,
            Err(_) => return Vec::new(),
        };

        let clients = self
            .clients
            .read()
            .await
            .values()
            .cloned()
            .collect::<Vec<_>>();
        let mut accepted = Vec::new();
        for client in clients {
            let sent = if drop_if_slow {
                client.tx.try_send(frame_json.clone()).is_ok()
            } else {
                tokio::time::timeout(
                    std::time::Duration::from_secs(5),
                    client.tx.send(frame_json.clone()),
                )
                .await
                .is_ok_and(|result| result.is_ok())
            };
            if sent {
                accepted.push(client.conn_id);
            }
        }
        accepted
    }
}

impl Default for BroadcastManager {
    fn default() -> Self {
        Self::new()
    }
}
