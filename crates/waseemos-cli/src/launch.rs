//! First launch creates a usable local configuration; existing files are never overwritten.
use std::path::Path;
use waseemos_config::WaseemosConfig;
pub fn prepare_terminal(
    mut config: WaseemosConfig,
    path: &Path,
) -> Result<WaseemosConfig, waseemos_types::WaseemError> {
    if !path.exists() {
        config = WaseemosConfig::default();
        config.agent.model = "ollama/qwen3:1.7b".into();
        config.agent.max_tokens = 2048;
        config.agent.context_tokens = 6144;
        config.agent.thinking = Some(waseemos_types::session::ThinkingLevel::High);
        config.browser.enabled = true;
        config.providers.insert(
            "ollama".into(),
            waseemos_config::schema::ProviderConfig {
                base_url: Some("http://127.0.0.1:11434".into()),
                request_options: std::collections::BTreeMap::from([(
                    "options".into(),
                    serde_json::json!({"num_ctx":8192}),
                )]),
                ..Default::default()
            },
        );
        waseemos_config::io::save_config(path, &config)?;
    }
    waseemos_config::io::apply_env_overrides(&mut config);
    std::fs::create_dir_all(&config.agents.defaults.workspace)?;
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_launch_config_saves_and_reloads_under_strict_schema() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("waseemos.json");
        let mut base = WaseemosConfig::default();
        base.agents.defaults.workspace = dir.path().join("ws").to_string_lossy().into_owned();
        let prepared = prepare_terminal(base, &config_path).unwrap();
        assert_eq!(prepared.agent.model, "ollama/qwen3:1.7b");
        assert!(config_path.exists());
        let loaded = waseemos_config::io::load_config(&config_path).unwrap();
        assert_eq!(
            serde_json::to_value(&loaded).unwrap(),
            serde_json::to_value(&prepared).unwrap()
        );
    }
}
