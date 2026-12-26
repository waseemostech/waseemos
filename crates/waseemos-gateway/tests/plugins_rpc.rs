//! Real `/ws` regression for WorkBuddy-style plugin packs: install copies a
//! real directory tree, enable/disable persists the manifest, remove deletes
//! it, and invalid packs/names fail honestly.
use serde_json::json;
use waseemos_config::WaseemosConfig;
use waseemos_gateway::{client::GatewayClient, service::GatewayService};

fn write_pack(dir: &std::path::Path, name: &str, skill: Option<&str>) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(
        dir.join("plugin.json"),
        json!({"name": name, "version": "1.2.3", "description": "test pack"}).to_string(),
    )
    .unwrap();
    if let Some(skill_name) = skill {
        let skill_dir = dir.join("skills").join(skill_name);
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            format!("---\nname: {skill_name}\ndescription: |\n  Test skill.\n---\nMarker code: ZX-42.\n"),
        )
        .unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plugin_packs_install_enable_and_remove_over_real_ws() {
    let dir = tempfile::tempdir().unwrap();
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

    // Empty catalog before any install.
    let catalog = client.request("plugins.list", json!({})).await.unwrap();
    assert_eq!(catalog["plugins"].as_array().unwrap().len(), 0);
    assert!(catalog["root"].as_str().unwrap().ends_with("plugins"));

    // Install a real pack from a source directory.
    let source = dir.path().join("source-pack");
    write_pack(&source, "demo-pack", Some("demo-skill"));
    let row = client
        .request("plugins.install", json!({"path": source.to_string_lossy()}))
        .await
        .unwrap();
    assert_eq!(row["name"], "demo-pack");
    assert_eq!(row["version"], "1.2.3");
    assert_eq!(row["enabled"], true);
    assert_eq!(row["skills"][0]["name"], "demo-skill");
    let installed = dir.path().join("data/plugins/demo-pack");
    assert!(installed.join("plugin.json").is_file());
    assert!(installed.join("skills/demo-skill/SKILL.md").is_file());

    // Duplicate install is an actionable error, not a silent overwrite.
    let error = client
        .request("plugins.install", json!({"path": source.to_string_lossy()}))
        .await
        .err()
        .unwrap();
    assert!(error.to_string().contains("already installed"), "{error}");

    // Disable persists to the manifest on disk.
    let row = client
        .request(
            "plugins.set_enabled",
            json!({"name": "demo-pack", "enabled": false}),
        )
        .await
        .unwrap();
    assert_eq!(row["enabled"], false);
    let manifest: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(installed.join("plugin.json")).unwrap())
            .unwrap();
    assert_eq!(manifest["enabled"], false);
    let catalog = client.request("plugins.list", json!({})).await.unwrap();
    assert_eq!(catalog["plugins"][0]["enabled"], false);

    // Re-enable, then remove deletes the real directory.
    client
        .request(
            "plugins.set_enabled",
            json!({"name": "demo-pack", "enabled": true}),
        )
        .await
        .unwrap();
    let removed = client
        .request("plugins.remove", json!({"name": "demo-pack"}))
        .await
        .unwrap();
    assert_eq!(removed["removed"], "demo-pack");
    assert!(!installed.exists());
    let catalog = client.request("plugins.list", json!({})).await.unwrap();
    assert_eq!(catalog["plugins"].as_array().unwrap().len(), 0);

    // Honest failures: unknown plugin, pack without skills, invalid names,
    // manifest/directory mismatch and missing parameters.
    let error = client
        .request("plugins.remove", json!({"name": "ghost"}))
        .await
        .err()
        .unwrap();
    assert!(error.to_string().contains("not installed"), "{error}");
    let empty_pack = dir.path().join("empty-pack");
    write_pack(&empty_pack, "empty-pack", None);
    let error = client
        .request(
            "plugins.install",
            json!({"path": empty_pack.to_string_lossy()}),
        )
        .await
        .err()
        .unwrap();
    assert!(error.to_string().contains("no SKILL.md"), "{error}");
    let bad_name = dir.path().join("bad-name");
    write_pack(&bad_name, "../escape", Some("x"));
    let error = client
        .request(
            "plugins.install",
            json!({"path": bad_name.to_string_lossy()}),
        )
        .await
        .err()
        .unwrap();
    assert!(error.to_string().contains("Invalid plugin name"), "{error}");
    // Source folder names are arbitrary; the installed directory always uses
    // the manifest name.
    let mismatch = dir.path().join("mismatch");
    write_pack(&mismatch, "other-name", Some("x"));
    let row = client
        .request(
            "plugins.install",
            json!({"path": mismatch.to_string_lossy()}),
        )
        .await
        .unwrap();
    assert_eq!(row["name"], "other-name");
    assert!(dir.path().join("data/plugins/other-name").is_dir());
    client
        .request("plugins.remove", json!({"name": "other-name"}))
        .await
        .unwrap();
    for params in [json!({}), json!({"path": "   "})] {
        let error = client
            .request("plugins.install", params)
            .await
            .err()
            .unwrap();
        assert!(error.to_string().contains("path"), "{error}");
    }
    let error = client
        .request("plugins.set_enabled", json!({"name": "demo-pack"}))
        .await
        .err()
        .unwrap();
    assert!(
        error.to_string().contains("enabled must be boolean"),
        "{error}"
    );

    service.stop().await.unwrap();
}

// Enabled plugin skills reach the real model request; disabled and broken
// packs contribute nothing; workspace/pack conflicts fail before inference.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plugin_skills_reach_model_prompt_and_broken_packs_never_break_runs() {
    use axum::{
        body::Body, extract::State, http::header, response::Response, routing::post, Json, Router,
    };
    use serde_json::{json, Value};
    use std::sync::{Arc, Mutex};
    use waseemos_config::schema::ProviderConfig;

    async fn completion(
        State(bodies): State<Arc<Mutex<Vec<Value>>>>,
        Json(body): Json<Value>,
    ) -> Response {
        bodies.lock().unwrap().push(body);
        let payload = "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\r\n\r\ndata: [DONE]\r\n\r\n";
        Response::builder()
            .header(header::CONTENT_TYPE, "text/event-stream")
            .body(Body::from(payload.to_owned()))
            .unwrap()
    }

    let bodies = Arc::new(Mutex::new(Vec::new()));
    let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = upstream.local_addr().unwrap();
    let app = Router::new()
        .route("/v1/chat/completions", post(completion))
        .with_state(bodies.clone());
    let provider_task = tokio::spawn(async move {
        axum::serve(upstream, app).await.unwrap();
    });

    let dir = tempfile::tempdir().unwrap();
    let free_port = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = free_port.local_addr().unwrap().port();
    drop(free_port);
    let workspace = dir.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let mut config = WaseemosConfig::default();
    config.gateway.port = port;
    config.gateway.auth.mode = Some("none".into());
    config.agent.model = "openai/plugin-fixture".into();
    config.agents.defaults.workspace = workspace.to_string_lossy().into();
    config.providers.insert(
        "openai".into(),
        ProviderConfig {
            api_format: Some(waseemos_types::model::ProviderKind::OpenAi),
            api_key: Some("sk-plugin-test-key".into()),
            base_url: Some(format!("http://{upstream_addr}/v1")),
            ..Default::default()
        },
    );
    let config_path = dir.path().join("config.json");
    waseemos_config::io::save_config(&config_path, &config).unwrap();
    let mut service = GatewayService::start(config, config_path, dir.path().join("data"))
        .await
        .unwrap();
    let client = GatewayClient::new(&format!("ws://{}/ws", service.address));

    let last_system_prompt = |bodies: &Arc<Mutex<Vec<Value>>>| -> String {
        let guard = bodies.lock().unwrap();
        let last = guard.last().expect("provider should have been called");
        serde_json::to_string(&last["messages"]).unwrap()
    };

    let source = dir.path().join("source-alpha");
    write_pack(&source, "alpha-pack", Some("alpha-skill"));
    let skill_file = source.join("skills/alpha-skill/SKILL.md");
    std::fs::write(
        &skill_file,
        "---\nname: alpha-skill\ndescription: |\n  Alpha pack skill.\n---\nPLUGIN-SKILL-MARKER-ALPHA\n",
    )
    .unwrap();
    client
        .request("plugins.install", json!({"path": source.to_string_lossy()}))
        .await
        .unwrap();

    // 1. Enabled pack skill body is present in the real provider system prompt.
    let before = bodies.lock().unwrap().len();
    client
        .request(
            "agent.send",
            json!({"session_id": "plugin-enabled", "message": "hello from enabled pack"}),
        )
        .await
        .unwrap();
    assert_eq!(bodies.lock().unwrap().len(), before + 1);
    assert!(last_system_prompt(&bodies).contains("PLUGIN-SKILL-MARKER-ALPHA"));

    // 2. Disabled pack contributes nothing.
    client
        .request(
            "plugins.set_enabled",
            json!({"name": "alpha-pack", "enabled": false}),
        )
        .await
        .unwrap();
    client
        .request(
            "agent.send",
            json!({"session_id": "plugin-disabled", "message": "hello from disabled pack"}),
        )
        .await
        .unwrap();
    assert!(!last_system_prompt(&bodies).contains("PLUGIN-SKILL-MARKER-ALPHA"));

    // 3. Corrupted enabled pack is surfaced as ERROR and skipped, never fails the run.
    client
        .request(
            "plugins.set_enabled",
            json!({"name": "alpha-pack", "enabled": true}),
        )
        .await
        .unwrap();
    let installed_skill = dir
        .path()
        .join("data/plugins/alpha-pack/skills/alpha-skill/SKILL.md");
    let saved_content = std::fs::read_to_string(&installed_skill).unwrap();
    std::fs::write(&installed_skill, "broken skill without yaml frontmatter").unwrap();
    let listed = client.request("plugins.list", json!({})).await.unwrap();
    assert!(listed["plugins"][0]["error"].is_string(), "{listed}");
    let before = bodies.lock().unwrap().len();
    client
        .request(
            "agent.send",
            json!({"session_id": "plugin-broken", "message": "run despite broken pack"}),
        )
        .await
        .expect("a broken enabled pack must not fail unrelated agent runs");
    assert_eq!(bodies.lock().unwrap().len(), before + 1);
    assert!(!last_system_prompt(&bodies).contains("PLUGIN-SKILL-MARKER-ALPHA"));

    // 4. Restored pack skill conflicts with a same-named workspace skill and
    // fails before any model call is spent.
    std::fs::write(&installed_skill, saved_content).unwrap();
    let ws_skill_dir = workspace.join("skills/alpha-skill");
    std::fs::create_dir_all(&ws_skill_dir).unwrap();
    std::fs::write(
        ws_skill_dir.join("SKILL.md"),
        "---\nname: alpha-skill\ndescription: |\n  Workspace skill with colliding name.\n---\nWorkspace body.\n",
    )
    .unwrap();
    let before = bodies.lock().unwrap().len();
    let error = client
        .request(
            "agent.send",
            json!({"session_id": "plugin-conflict", "message": "conflicting skills"}),
        )
        .await
        .expect_err("workspace/pack skill name collision must fail the run");
    assert!(error.to_string().contains("is provided twice"), "{error}");
    assert_eq!(
        bodies.lock().unwrap().len(),
        before,
        "conflicting skills must not spend a model call"
    );

    service.stop().await.unwrap();
    provider_task.abort();
}
