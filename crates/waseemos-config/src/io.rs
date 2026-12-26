//! Configuration file I/O: load, save, and hot-reload.

use crate::schema::WaseemosConfig;
use std::path::Path;
use tracing::{info, warn};

/// Load configuration from a JSON or JSON5 file.
pub fn load_config(path: &Path) -> Result<WaseemosConfig, waseemos_types::WaseemError> {
    if !path.exists() {
        info!(
            "Config file not found at {}, using defaults",
            path.display()
        );
        return Ok(WaseemosConfig::default());
    }

    let content = std::fs::read_to_string(path).map_err(|e| {
        waseemos_types::WaseemError::Config(format!(
            "Failed to read config file {}: {}",
            path.display(),
            e
        ))
    })?;

    // Try JSON5 first (supports comments, trailing commas)
    let config: WaseemosConfig = json5::from_str(&content).map_err(|e| {
        waseemos_types::WaseemError::Config(format!(
            "Failed to parse config file {}: {}",
            path.display(),
            e
        ))
    })?;

    info!("Loaded config from {}", path.display());
    Ok(config)
}

/// Save configuration to a JSON file (pretty-printed).
pub fn save_config(
    path: &Path,
    config: &WaseemosConfig,
) -> Result<(), waseemos_types::WaseemError> {
    save_private_json(path, config)?;

    info!("Saved config to {}", path.display());
    Ok(())
}

/// Atomically replace a JSON file; temporary files have owner-only permissions
/// on Unix and inherit the destination directory's access controls on Windows.
pub fn save_private_json(
    path: &Path,
    value: &impl serde::Serialize,
) -> Result<(), waseemos_types::WaseemError> {
    use std::io::Write;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer_pretty(temporary.as_file_mut(), value)?;
    temporary.write_all(b"\n")?;
    temporary.as_file().sync_all()?;
    temporary.persist(path).map_err(|error| {
        waseemos_types::WaseemError::Config(format!("Atomic JSON save failed: {}", error.error))
    })?;
    Ok(())
}

/// Load config from the default path.
pub fn load_default_config() -> Result<WaseemosConfig, waseemos_types::WaseemError> {
    let path = crate::paths::config_path();
    load_config(&path)
}

/// Apply environment variable overrides to a config.
pub fn apply_env_overrides(config: &mut WaseemosConfig) {
    // TELEGRAM_BOT_TOKEN
    if let Ok(token) = std::env::var("TELEGRAM_BOT_TOKEN") {
        config.channels.telegram.bot_token = Some(token);
        config.channels.telegram.enabled = true;
    }

    // DISCORD_BOT_TOKEN
    if let Ok(token) = std::env::var("DISCORD_BOT_TOKEN") {
        config.channels.discord.token = Some(token);
        config.channels.discord.enabled = true;
    }

    // SLACK_BOT_TOKEN + SLACK_APP_TOKEN
    if let Ok(token) = std::env::var("SLACK_BOT_TOKEN") {
        config.channels.slack.bot_token = Some(token);
        if let Ok(app_token) = std::env::var("SLACK_APP_TOKEN") {
            config.channels.slack.app_token = Some(app_token);
        }
        config.channels.slack.enabled = true;
    }

    // WASEEMOS_PORT
    if let Ok(port) = crate::env_compat::var("WASEEMOS_PORT") {
        if let Ok(p) = port.parse::<u16>() {
            config.gateway.port = p;
        } else {
            warn!("Invalid WASEEMOS_PORT: {}", port);
        }
    }

    // WASEEMOS_OLLAMA_URL
    if let Ok(url) = crate::env_compat::var("WASEEMOS_OLLAMA_URL") {
        config
            .providers
            .entry("ollama".into())
            .or_default()
            .base_url = Some(url);
    }

    // WASEEMOS_MODEL
    if let Ok(model) = crate::env_compat::var("WASEEMOS_MODEL") {
        config.agent.model = model;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn load_nonexistent_returns_defaults() {
        let config = load_config(&PathBuf::from("/tmp/nonexistent_waseemos_config.json")).unwrap();
        assert_eq!(config.gateway.port, 18789);
    }

    #[test]
    fn save_and_reload() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test-config.json");

        let mut config = WaseemosConfig::default();
        config.gateway.port = 9999;

        save_config(&path, &config).unwrap();
        let loaded = load_config(&path).unwrap();
        assert_eq!(loaded.gateway.port, 9999);
    }
}
