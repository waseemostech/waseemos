//! Device pairing flow logic for WaseemOS.

use chrono::{DateTime, Duration, Utc};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::Mutex;
use uuid::Uuid;
use waseemos_types::WaseemError;

#[derive(Debug, Clone, serde::Serialize)]
pub struct PairingRequest {
    pub code: String,
    pub expires_at: DateTime<Utc>,
    pub metadata: HashMap<String, String>,
}

pub struct PairingManager {
    pending: Arc<Mutex<HashMap<String, PairingRequest>>>,
}

impl PairingManager {
    pub fn new() -> Self {
        Self {
            pending: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Generate a new 6-digit pairing code.
    pub async fn generate_code(&self, metadata: HashMap<String, String>) -> String {
        let mut pending = self.pending.lock().await;

        pending.retain(|_, request| request.expires_at > Utc::now());
        if pending.len() >= 4096 {
            if let Some(oldest) = pending
                .values()
                .min_by_key(|r| r.expires_at)
                .map(|r| r.code.clone())
            {
                pending.remove(&oldest);
            }
        }
        // UUID v4 is backed by the operating system's cryptographic RNG.
        let code = loop {
            let code = format!("{:06}", Uuid::new_v4().as_u128() % 1_000_000);
            if !pending.contains_key(&code) {
                break code;
            }
        };

        pending.insert(
            code.clone(),
            PairingRequest {
                code: code.clone(),
                expires_at: Utc::now() + Duration::minutes(10),
                metadata,
            },
        );

        code
    }

    pub async fn list(&self) -> Vec<PairingRequest> {
        let mut pending = self.pending.lock().await;
        pending.retain(|_, request| request.expires_at > Utc::now());
        pending.values().cloned().collect()
    }
    pub async fn validate_channel_code(
        &self,
        code: &str,
        channel: &str,
    ) -> Result<PairingRequest, WaseemError> {
        let mut pending = self.pending.lock().await;
        let request = pending
            .get(code)
            .filter(|r| {
                r.expires_at > Utc::now() && r.metadata.get("channel").is_some_and(|c| c == channel)
            })
            .cloned()
            .ok_or_else(|| {
                WaseemError::Unauthorized("Invalid, expired or mismatched pairing code".into())
            })?;
        pending.remove(code);
        Ok(request)
    }
    /// Validate a pairing code.
    pub async fn validate_code(&self, code: &str) -> Result<PairingRequest, WaseemError> {
        let mut pending = self.pending.lock().await;

        if let Some(request) = pending.remove(code) {
            if request.expires_at > Utc::now() {
                Ok(request)
            } else {
                Err(WaseemError::Unauthorized("Pairing code expired".into()))
            }
        } else {
            Err(WaseemError::Unauthorized("Invalid pairing code".into()))
        }
    }
}

impl Default for PairingManager {
    fn default() -> Self {
        Self::new()
    }
}
