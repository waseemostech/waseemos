//! Auth profile management for AI providers.
//! Loads and saves API keys from ~/.waseemos/auth-profiles.json.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use tokio::fs;
use waseemos_types::WaseemError;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthProfile {
    pub provider: String,
    pub model: String,
    pub api_key: String,
    #[serde(default)]
    pub base_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AuthStoreData {
    pub profiles: HashMap<String, AuthProfile>,
    pub default_profile: Option<String>,
}

pub struct AuthStore {
    path: PathBuf,
    data: AuthStoreData,
}

impl AuthStore {
    /// Create a new AuthStore. Attempts to load from the default path.
    pub async fn load() -> Result<Self, WaseemError> {
        let path = waseemos_config::paths::auth_profiles_path();

        let data = if path.exists() {
            let content = fs::read_to_string(&path)
                .await
                .map_err(|e| WaseemError::Config(format!("Failed to read auth store: {}", e)))?;
            serde_json::from_str(&content)
                .map_err(|e| WaseemError::Config(format!("Failed to parse auth store: {}", e)))?
        } else {
            AuthStoreData::default()
        };

        Ok(Self { path, data })
    }

    /// Save the current auth store to disk.
    pub async fn save(&self) -> Result<(), WaseemError> {
        let path = self.path.clone();
        let data = self.data.clone();
        tokio::task::spawn_blocking(move || waseemos_config::io::save_private_json(&path, &data))
            .await
            .map_err(|error| WaseemError::Config(error.to_string()))??;

        Ok(())
    }

    pub fn get_profile(&self, name: &str) -> Option<&AuthProfile> {
        self.data.profiles.get(name)
    }

    pub fn set_profile(&mut self, name: String, profile: AuthProfile) {
        self.data.profiles.insert(name, profile);
    }

    pub fn default_profile(&self) -> Option<&AuthProfile> {
        self.data
            .default_profile
            .as_ref()
            .and_then(|name| self.get_profile(name))
    }
}
