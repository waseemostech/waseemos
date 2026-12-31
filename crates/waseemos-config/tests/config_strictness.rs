//! Strict configuration tests for `W-P1-08`:
//! - unknown/misspelled keys fail loudly with the field name and file path;
//! - removed inert fields are rejected as unknown keys (and cannot come back
//!   silently);
//! - repository `configs/*.json` parse, round-trip and save without dropping keys;
//! - defaults come from one source (`WaseemosConfig::default()`).

use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use waseemos_config::{
    io::{load_config, save_config},
    schema::WaseemosConfig,
    validation::validate_config,
};

fn leaf_paths(value: &Value, prefix: &str, out: &mut BTreeSet<String>) {
    if let Value::Object(map) = value {
        if map.is_empty() {
            out.insert(prefix.to_string());
            return;
        }
        for (key, child) in map {
            let path = if prefix.is_empty() {
                key.clone()
            } else {
                format!("{prefix}.{key}")
            };
            leaf_paths(child, &path, out);
        }
    } else {
        out.insert(prefix.to_string());
    }
}

#[test]
fn typo_unknown_key_fails_with_field_name_and_file_path() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("waseemos.json");
    std::fs::write(&path, r#"{"agent":{"max_token": 5000}}"#).unwrap();
    let error = load_config(&path).expect_err("max_token typo must be rejected");
    let message = error.to_string();
    assert!(message.contains("max_token"), "{message}");
    assert!(
        message.contains(&path.display().to_string()),
        "error must name the offending config file path: {message}"
    );

    // Unknown top-level and nested section keys are also rejected.
    for json in [
        r#"{"agnt": {}}"#,
        r#"{"gateway": {"prt": 123}}"#,
        r#"{"channels": {"telegrm": {}}}"#,
        r#"{"tools": {"media": {"enabeld": true}}}"#,
    ] {
        std::fs::write(&path, json).unwrap();
        let error = load_config(&path).expect_err("unknown key must fail");
        assert!(error.to_string().contains(&path.display().to_string()));
    }
}

#[test]
fn removed_inert_fields_are_rejected_and_absent_from_defaults() {
    let cases: Vec<(&str, Value)> = vec![
        ("verbose", serde_json::json!({"gateway": {"verbose": true}})),
        (
            "allow_tailscale",
            serde_json::json!({"gateway": {"auth": {"allow_tailscale": true}}}),
        ),
        (
            "tailscale",
            serde_json::json!({"gateway": {"tailscale": {"mode": "serve"}}}),
        ),
        (
            "queue_mode",
            serde_json::json!({"agents": {"defaults": {"queue_mode": "queue"}}}),
        ),
        (
            "sandbox",
            serde_json::json!({"agents": {"defaults": {"sandbox": {"mode": "all"}}}}),
        ),
        (
            "groups",
            serde_json::json!({"channels": {"whatsapp": {"groups": {}}}}),
        ),
        (
            "webhook_url",
            serde_json::json!({"channels": {"telegram": {"webhook_url": "https://example.test"}}}),
        ),
        (
            "guilds",
            serde_json::json!({"channels": {"discord": {"guilds": {}}}}),
        ),
        ("color", serde_json::json!({"browser": {"color": "#fff"}})),
        (
            "control_url",
            serde_json::json!({"browser": {"control_url": "http://127.0.0.1:1"}}),
        ),
    ];
    for (field, json) in cases {
        let error = serde_json::from_value::<WaseemosConfig>(json)
            .expect_err("removed inert field must be rejected");
        assert!(
            error.to_string().contains(field),
            "removed field {field} should be named in error, got: {error}"
        );
    }

    let defaults = serde_json::to_value(WaseemosConfig::default()).unwrap();
    let mut paths = BTreeSet::new();
    leaf_paths(&defaults, "", &mut paths);
    for removed in [
        "gateway.verbose",
        "gateway.tailscale",
        "gateway.auth.allow_tailscale",
        "agents.defaults.queue_mode",
        "agents.defaults.sandbox",
        "channels.whatsapp.groups",
        "channels.telegram.groups",
        "channels.telegram.webhook_url",
        "channels.discord.guilds",
        "channels.imessage.groups",
        "browser.color",
        "browser.control_url",
    ] {
        assert!(
            !paths.contains(removed),
            "default config still has {removed}"
        );
    }

    // Reviewed field inventory: adding a new config key intentionally fails
    // this test until its runtime behavior is wired and documented.
    let expected: BTreeSet<String> = [
        "agent.access",
        "agent.coding_mode",
        "agent.context_tokens",
        "agent.exec_approval_required",
        "agent.max_rounds",
        "agent.max_tokens",
        "agent.model",
        "agent.response_timeout_secs",
        "agent.thinking",
        "agent.tool_allow",
        "agent.tool_deny",
        "agents.defaults.activation",
        "agents.defaults.max_concurrent_jobs",
        "agents.defaults.max_concurrent_runs",
        "agents.defaults.workspace",
        "agents.model_aliases",
        "browser.enabled",
        "canvas.bind",
        "canvas.enabled",
        "canvas.live_reload",
        "canvas.port",
        "canvas.root",
        "channels.bluebubbles.api_password",
        "channels.bluebubbles.auto_reconnect",
        "channels.bluebubbles.device_id",
        "channels.bluebubbles.dm_policy",
        "channels.bluebubbles.enabled",
        "channels.bluebubbles.max_reconnect_attempts",
        "channels.bluebubbles.reconnect_delay_secs",
        "channels.bluebubbles.server_url",
        "channels.bluebubbles.timeout_secs",
        "channels.discord.dm.allow_from",
        "channels.discord.dm.policy",
        "channels.discord.enabled",
        "channels.discord.media_max_mb",
        "channels.discord.token",
        "channels.imessage.dm_policy",
        "channels.imessage.enabled",
        "channels.slack.app_token",
        "channels.slack.bot_token",
        "channels.slack.dm.allow_from",
        "channels.slack.dm.policy",
        "channels.slack.enabled",
        "channels.signal.account",
        "channels.signal.cli_path",
        "channels.signal.data_dir",
        "channels.signal.dm_policy",
        "channels.signal.auto_reconnect",
        "channels.signal.reconnect_delay_secs",
        "channels.signal.max_reconnect_attempts",
        "channels.signal.enabled",
        "channels.signal.verbose",
        "channels.telegram.allow_from",
        "channels.telegram.bot_token",
        "channels.telegram.dm_policy",
        "channels.telegram.enabled",
        "channels.whatsapp.allow_from",
        "channels.whatsapp.dm_policy",
        "channels.whatsapp.enabled",
        "channels.whatsapp.session_path",
        "gateway.auth.mode",
        "gateway.auth.password",
        "gateway.auth.token",
        "gateway.bind",
        "gateway.port",
        "gateway.session_corruption_policy",
        "gateway.web_ui",
        "providers",
        "router.candidates",
        "router.enabled",
        "router.fallback",
        "router.probe_ttl_secs",
        "tools.media.enabled",
        "tools.media.ffmpeg_path",
        "tools.media.ffprobe_path",
        "tools.media.max_duration_secs",
        "tools.media.max_input_mb",
        "tools.media.timeout_secs",
        "tools.media.transcription.api_key_env",
        "tools.media.transcription.backend",
        "tools.media.transcription.base_url",
        "tools.media.transcription.local_executable",
        "tools.media.transcription.local_model_path",
        "tools.media.transcription.model",
        "webhooks.base_path",
        "webhooks.default_secret",
        "webhooks.max_payload_size",
        "webhooks.rate_limit_per_minute",
        "webhooks.replay_protection",
        "webhooks.replay_window_secs",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    assert_eq!(paths, expected, "serialized config key set drifted");
}

#[test]
fn repo_configs_parse_round_trip_and_save_without_dropping_fields() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let configs_dir = root.join("configs");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&configs_dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().map(|ext| ext == "json").unwrap_or(false))
        .collect();
    files.sort();
    assert!(
        files.len() >= 3,
        "expected configs/*.json files, found {files:?}"
    );
    for file in &files {
        assert_repo_config_round_trips(file);
    }
}

fn assert_repo_config_round_trips(file: &Path) {
    let config =
        load_config(file).unwrap_or_else(|error| panic!("{} must parse: {error}", file.display()));
    let value = serde_json::to_value(&config).unwrap();
    let back: WaseemosConfig = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(
        serde_json::to_value(&back).unwrap(),
        value,
        "round-trip mismatch for {}",
        file.display()
    );

    let dir = tempfile::tempdir().unwrap();
    let saved_path = dir.path().join("saved.json");
    save_config(&saved_path, &config).unwrap();
    let reloaded = load_config(&saved_path).unwrap();
    assert_eq!(
        serde_json::to_value(&reloaded).unwrap(),
        value,
        "save must not drop fields for {}",
        file.display()
    );

    if config.gateway.bind == "loopback"
        || config.gateway.bind == "127.0.0.1"
        || config.gateway.bind == "localhost"
    {
        assert!(
            validate_config(&config).is_ok(),
            "{} should pass validate_config",
            file.display()
        );
    }
}

#[test]
fn defaults_come_from_single_source() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("does-not-exist.json");
    let loaded = load_config(&missing).unwrap();
    assert_eq!(
        serde_json::to_value(&loaded).unwrap(),
        serde_json::to_value(WaseemosConfig::default()).unwrap()
    );
    assert_eq!(loaded.agent.max_rounds, 64);
    assert_eq!(loaded.agent.context_tokens, 32768);
    assert_eq!(loaded.agent.response_timeout_secs, 300);
    assert_eq!(loaded.agent.max_tokens, 8192);
    assert_eq!(loaded.agent.model, "anthropic/claude-sonnet-4-20250514");
    assert_eq!(loaded.gateway.port, 18789);
    assert_eq!(loaded.agents.defaults.max_concurrent_runs, 4);
    assert_eq!(loaded.agents.defaults.max_concurrent_jobs, 4);
    assert!(validate_config(&loaded).is_ok());
}
