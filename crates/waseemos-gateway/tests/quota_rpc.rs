//! Real `/ws` regression for `quota.list`, `quota.set`, `quota.remove`, `quota.probe`.
//!
//! Runs against a real `GatewayService` and a real encrypted vault on disk. No
//! provider keys are used; probes without keys return `no_key` honestly.

use serde_json::json;
use waseemos_config::WaseemosConfig;
use waseemos_gateway::{client::GatewayClient, service::GatewayService};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quota_rpc_stores_encrypted_keys_and_lists_live_catalog() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    // Isolated test binary: these env vars are process-local to this test.
    std::env::set_var("WASEEMOS_HOME", &home);
    std::env::set_var("WASEEMOS_VAULT_PASSPHRASE", "quota-rpc-test-passphrase");

    let free_port = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = free_port.local_addr().unwrap().port();
    drop(free_port);
    let mut config = WaseemosConfig::default();
    config.gateway.port = port;
    config.gateway.auth.mode = Some("none".into());
    config.agents.defaults.workspace = dir.path().join("workspace").to_string_lossy().into();
    let config_path = dir.path().join("config.json");
    waseemos_config::io::save_config(&config_path, &config).unwrap();
    let mut service = GatewayService::start(config, config_path, dir.path().join("data"))
        .await
        .unwrap();
    let client = GatewayClient::new(&format!("ws://{}/ws", service.address));

    let listed = client.request("quota.list", json!({})).await.unwrap();
    let catalog = listed["catalog"].as_array().unwrap();
    assert_eq!(catalog.len(), 5);
    assert!(catalog
        .iter()
        .any(|item| item["provider"] == "openrouter" && item["free_tier_available"] == true));
    assert_eq!(listed["keys"].as_array().unwrap().len(), 0);
    assert_eq!(listed["router_enabled"], false);
    // The explicit passphrase from the environment wins: no local passphrase
    // file is generated for this vault.
    assert_eq!(listed["vault_mode"], "env_passphrase");

    let secret = "gsk_CANARY_QUOTA_RPC_778899";
    let saved = client
        .request("quota.set", json!({"provider": "groq", "api_key": secret}))
        .await
        .unwrap();
    assert_eq!(saved["saved"], true);
    assert_eq!(saved["provider"], "groq");
    assert!(!saved.to_string().contains(secret));

    // The gateway stores its vault in the data directory it was started with.
    let data_dir = dir.path().join("data");
    let vault_path = data_dir.join("free-tier-vault.json");
    let raw_vault = std::fs::read_to_string(&vault_path).unwrap();
    assert!(
        !raw_vault.contains(secret),
        "vault must encrypt key material"
    );
    assert!(
        !data_dir.join("vault.passphrase").exists(),
        "an explicit environment passphrase must not create a local passphrase file"
    );

    let listed = client.request("quota.list", json!({})).await.unwrap();
    assert_eq!(listed["keys"].as_array().unwrap().len(), 1);
    assert_eq!(listed["keys"][0]["provider"], "groq");
    assert!(!listed.to_string().contains(secret));

    let probe = client.request("quota.probe", json!({})).await.unwrap();
    let snapshots = probe["snapshots"].as_array().unwrap();
    assert!(snapshots.len() >= 5);
    assert!(snapshots
        .iter()
        .any(|snapshot| snapshot["provider"] == "ollama"));
    assert!(!probe.to_string().contains(secret));

    let removed = client
        .request("quota.remove", json!({"provider": "groq"}))
        .await
        .unwrap();
    assert_eq!(removed["removed"], true);
    let listed = client.request("quota.list", json!({})).await.unwrap();
    assert_eq!(listed["keys"].as_array().unwrap().len(), 0);

    let invalid = client
        .request(
            "quota.set",
            json!({"provider": "../escape", "api_key": "x"}),
        )
        .await
        .unwrap_err();
    assert!(invalid.to_string().contains("provider must be"));

    service.stop().await.unwrap();
}
