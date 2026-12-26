//! Actual atomic configuration persistence; unrelated stored credentials stay unchanged.
use serde_json::json;
use waseemos_config::{schema::ProviderConfig, WaseemosConfig};
use waseemos_gateway::settings::RuntimeSettings;
#[tokio::test]
async fn settings_validate_persist_and_preserve_disk_credentials() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    let mut disk = WaseemosConfig::default();
    disk.providers.insert(
        "openai".into(),
        ProviderConfig {
            api_key: Some("stored-test-key".into()),
            ..Default::default()
        },
    );
    waseemos_config::io::save_config(&path, &disk).unwrap();
    let mut runtime = disk.clone();
    runtime.providers.get_mut("openai").unwrap().api_key = Some("runtime-only-env-test-key".into());
    let settings = RuntimeSettings::new(runtime, Some(path.clone()));
    settings.configure_agent(&json!({"agent":{"access":"workspace","thinking":"high","max_rounds":96,"context_tokens":16384,"coding_mode":true},"browser_enabled":true})).await.unwrap();
    let stored = waseemos_config::io::load_config(&path).unwrap();
    assert_eq!(stored.agent.max_rounds, 96);
    assert!(stored.browser.enabled);
    assert_eq!(
        stored.providers["openai"].api_key.as_deref(),
        Some("stored-test-key")
    );
    assert_eq!(
        settings.snapshot().await.providers["openai"]
            .api_key
            .as_deref(),
        Some("runtime-only-env-test-key")
    );
    let before = std::fs::read(&path).unwrap();
    assert!(settings
        .configure_agent(&json!({"agent":{"max_rounds":0}}))
        .await
        .is_err());
    assert!(settings
        .configure_agent(&json!({"agent":{"admin_bypass":true}}))
        .await
        .is_err());
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert_eq!(settings.snapshot().await.agent.max_rounds, 96);
}
