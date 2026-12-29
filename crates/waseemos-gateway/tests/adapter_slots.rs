//! Authenticated integration coverage for the source-backed read-only slot catalog.

use ed25519_dalek::{Signer, SigningKey};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{net::TcpListener, sync::oneshot};
use tokio_tungstenite::{connect_async, tungstenite::Message};
use waseemos_adapters::{
    package_digest, package_store::PackageStore, store::TrustStore, trusted_key_id,
    AdapterManifest, ApprovalBody, PackageArtifact, SignedApproval,
};
use waseemos_config::WaseemosConfig;
use waseemos_gateway::{runtime::GatewayState, GatewayServer};

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn rpc(socket: &mut Socket, id: &str, method: &str, params: Value) -> Value {
    socket
        .send(Message::Text(
            json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    loop {
        let frame = tokio::time::timeout(Duration::from_secs(10), socket.next())
            .await
            .expect("timed out waiting for WebSocket frame")
            .expect("WebSocket closed")
            .expect("WebSocket error");
        if let Message::Text(text) = frame {
            let value: Value = serde_json::from_str(&text).unwrap();
            if value["id"] == id {
                return value;
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn adapter_slot_list_is_authenticated_filtered_and_secret_free() {
    let dir = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let mut config = WaseemosConfig::default();
    config.gateway.port = address.port();
    config.gateway.auth.mode = Some("token".into());
    config.gateway.auth.token = Some("gateway-auth-canary".into());
    config.agents.defaults.workspace = dir.path().join("workspace").to_string_lossy().into_owned();
    config.channels.bluebubbles.server_url = "http://127.0.0.1:44321/private-session-path".into();
    config.channels.bluebubbles.api_password = "adapter-secret-canary".into();
    let state = GatewayState::new(config, dir.path().join("data"))
        .await
        .unwrap();
    let (stop, stopped) = oneshot::channel();
    let server_state = state.clone();
    let gateway = tokio::spawn(async move {
        GatewayServer::serve(listener, server_state, async {
            let _ = stopped.await;
        })
        .await
        .unwrap();
    });

    let (mut socket, _) = connect_async(format!("ws://{address}/ws")).await.unwrap();
    let unauthorized = rpc(&mut socket, "unauth", "adapters.slots.list", json!({})).await;
    assert_eq!(unauthorized["ok"], false);
    assert_eq!(unauthorized["error"]["code"], "UNAUTHORIZED");

    let connected = rpc(
        &mut socket,
        "connect",
        "connect",
        json!({"token":"gateway-auth-canary"}),
    )
    .await;
    assert_eq!(connected["ok"], true, "{connected}");

    let response = rpc(&mut socket, "all", "adapters.slots.list", json!({})).await;
    assert_eq!(response["ok"], true, "{response}");
    assert_eq!(response["result"]["schema_version"], 1);
    let slots = response["result"]["slots"].as_array().unwrap();
    assert_eq!(slots.len(), 23);
    let bluebubbles = slots
        .iter()
        .find(|slot| slot["id"] == "bluebubbles")
        .unwrap();
    assert_eq!(bluebubbles["configured"], true);
    assert_eq!(bluebubbles["enabled"], false);
    assert_eq!(bluebubbles["connected"], false);
    assert_eq!(bluebubbles["reason"], "disabled");
    let github = slots.iter().find(|slot| slot["id"] == "github").unwrap();
    assert_eq!(github["implemented"], false);
    assert_eq!(github["reason"], "not_implemented");
    let browser = slots.iter().find(|slot| slot["id"] == "browser").unwrap();
    assert_eq!(browser["source_refs"], json!(["browser"]));
    assert_eq!(browser["implemented"], true);
    assert_eq!(browser["available"], true);
    assert_eq!(browser["enabled"], false);
    assert_eq!(browser["connected"], Value::Null);
    let terminal = slots.iter().find(|slot| slot["id"] == "terminal").unwrap();
    assert_eq!(terminal["implemented"], true);
    assert_eq!(terminal["connected"], Value::Null);
    let websocket = slots.iter().find(|slot| slot["id"] == "websocket").unwrap();
    assert_eq!(websocket["source"], "missing");
    assert_eq!(websocket["implemented"], false);
    assert_eq!(websocket["reason"], "not_implemented");
    let rendered = response.to_string();
    assert!(!rendered.contains("gateway-auth-canary"));
    assert!(!rendered.contains("adapter-secret-canary"));
    assert!(!rendered.contains("private-session-path"));

    let filtered = rpc(
        &mut socket,
        "channels",
        "adapters.slots.list",
        json!({"source":"channel"}),
    )
    .await;
    assert_eq!(filtered["ok"], true);
    assert_eq!(filtered["result"]["slots"].as_array().unwrap().len(), 7);
    let invalid_filter = rpc(
        &mut socket,
        "bad-filter",
        "adapters.slots.list",
        json!({"source":"untrusted-value"}),
    )
    .await;
    assert_eq!(invalid_filter["ok"], false);

    let _ = stop.send(());
    gateway.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn approved_wasm_package_runs_through_authenticated_gateway_rpc() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let adapter_root = data.join("adapters");
    let trust = TrustStore::open(adapter_root.join("trust.db")).unwrap();
    let package_store = PackageStore::open(adapter_root.join("packages")).unwrap();
    let wasm = wat::parse_str(
        r#"(module
          (import "wasi_snapshot_preview1" "fd_write" (func $write (param i32 i32 i32 i32) (result i32)))
          (memory (export "memory") 1)
          (data (i32.const 32) "{\"from\":\"gateway\"}")
          (func (export "_start")
            i32.const 0 i32.const 32 i32.store
            i32.const 4 i32.const 18 i32.store
            i32.const 1 i32.const 0 i32.const 1 i32.const 8 call $write drop))"#,
    )
    .unwrap();
    let package = PackageArtifact {
        manifest: AdapterManifest {
            schema_version: 1,
            id: "example.gateway-test".into(),
            version: "1.0.0".into(),
            api_version: 1,
            target: "wasm32-wasip1".into(),
            entrypoint: "module.wasm".into(),
            capabilities: vec!["test.run".into()],
            permissions: vec!["test.run".into()],
        },
        files: BTreeMap::from([("module.wasm".into(), wasm)]),
    };
    let signing = SigningKey::from_bytes(&[92; 32]);
    trust
        .trust_key(
            &hex::encode(signing.verifying_key().to_bytes()),
            "gateway test",
            1,
        )
        .unwrap();
    let issued = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let body = ApprovalBody {
        schema_version: 1,
        adapter_id: package.manifest.id.clone(),
        version: package.manifest.version.clone(),
        package_sha256: hex::encode(package_digest(&package).unwrap()),
        permissions: package.manifest.permissions.clone(),
        policy_revision: 1,
        issued_at_unix: issued,
        expires_at_unix: issued + 3600,
    };
    let approval = SignedApproval {
        key_id: trusted_key_id(&signing.verifying_key().to_bytes()),
        signature_hex: hex::encode(signing.sign(&serde_json::to_vec(&body).unwrap()).to_bytes()),
        body,
    };
    package_store
        .install(&package, &approval, &trust, issued)
        .unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let mut config = WaseemosConfig::default();
    config.gateway.port = address.port();
    config.gateway.auth.mode = Some("token".into());
    config.gateway.auth.token = Some("adapter-gateway-token".into());
    config.agents.defaults.workspace = dir.path().join("workspace").to_string_lossy().into_owned();
    let state = GatewayState::new(config, data).await.unwrap();
    let (stop, stopped) = oneshot::channel();
    let server_state = state.clone();
    let gateway = tokio::spawn(async move {
        GatewayServer::serve(listener, server_state, async {
            let _ = stopped.await;
        })
        .await
        .unwrap();
    });
    let (mut socket, _) = connect_async(format!("ws://{address}/ws")).await.unwrap();
    let denied = rpc(
        &mut socket,
        "denied",
        "adapters.packages.run",
        json!({"adapter_id":"example.gateway-test","version":"1.0.0","permission":"test.run","input":{}}),
    )
    .await;
    assert_eq!(denied["error"]["code"], "UNAUTHORIZED");
    let connected = rpc(
        &mut socket,
        "connect",
        "connect",
        json!({"token":"adapter-gateway-token"}),
    )
    .await;
    assert_eq!(connected["ok"], true);
    let invoked = rpc(
        &mut socket,
        "invoke",
        "adapters.packages.run",
        json!({"adapter_id":"example.gateway-test","version":"1.0.0","permission":"test.run","input":{"probe":true}}),
    )
    .await;
    assert_eq!(invoked["ok"], true, "{invoked}");
    assert_eq!(invoked["result"], json!({"from":"gateway"}));
    let _ = stop.send(());
    gateway.await.unwrap();
}
