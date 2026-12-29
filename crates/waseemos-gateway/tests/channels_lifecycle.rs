//! Real `/ws` integration tests for dynamic `channels.start`, `channels.stop`,
//! `channels.logout`, and `channels.status` lifecycle (`W-P1-16`).
//! Uses a local loopback HTTP fixture speaking the documented BlueBubbles
//! REST endpoints (not a live macOS/BlueBubbles server).

use axum::{
    routing::{get, post},
    Json, Router,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{net::TcpListener, sync::oneshot};
use tokio_tungstenite::{connect_async, tungstenite::Message};
use waseemos_config::{io::save_config, WaseemosConfig};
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
            .expect("timed out waiting for ws frame")
            .expect("ws closed")
            .expect("ws error");
        if let Message::Text(text) = frame {
            let value: Value = serde_json::from_str(&text).unwrap();
            if value["id"] == id {
                return value;
            }
        }
    }
}

#[tokio::test]
async fn channels_start_stop_logout_and_persistence_over_real_ws() {
    let polls = Arc::new(AtomicUsize::new(0));
    let bb_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let bb_addr = bb_listener.local_addr().unwrap();
    let poll_counter = polls.clone();
    let bb_app = Router::new()
        .route(
            "/api/v1/ping",
            get(|| async { Json(json!({"status":200,"message":"pong","data":"pong"})) }),
        )
        .route(
            "/api/v1/chat/query",
            post(move || {
                let poll_counter = poll_counter.clone();
                async move {
                    poll_counter.fetch_add(1, Ordering::SeqCst);
                    Json(json!({"status":200,"message":"ok","data":[]}))
                }
            }),
        );
    let bb_task = tokio::spawn(async move {
        axum::serve(bb_listener, bb_app).await.unwrap();
    });

    let dir = tempfile::tempdir().unwrap();
    let config_path = dir.path().join("waseemos.json");
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();

    let mut config = WaseemosConfig::default();
    config.gateway.port = address.port();
    config.gateway.auth.mode = Some("token".into());
    config.gateway.auth.token = Some("chan-lifecycle-secret".into());
    config.agents.defaults.workspace = dir.path().join("workspace").to_string_lossy().into_owned();
    config.channels.bluebubbles.enabled = false;
    config.channels.bluebubbles.server_url = format!("http://{bb_addr}");
    config.channels.bluebubbles.api_password = "bb-secret".into();
    save_config(&config_path, &config).unwrap();

    let state = GatewayState::new_with_config_path(
        config,
        dir.path().join("data"),
        Some(config_path.clone()),
    )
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
    let connected = rpc(
        &mut socket,
        "c1",
        "connect",
        json!({"token":"chan-lifecycle-secret"}),
    )
    .await;
    assert_eq!(connected["ok"], true, "{connected}");

    // Unsupported kind rejected explicitly.
    let bad = rpc(
        &mut socket,
        "s-bad",
        "channels.start",
        json!({"channel":"matrix"}),
    )
    .await;
    assert_eq!(bad["ok"], false, "{bad}");
    assert!(bad["error"]["message"]
        .as_str()
        .unwrap()
        .contains("no network adapter"));

    // Start dynamically when enabled was false at boot.
    let started = rpc(
        &mut socket,
        "s1",
        "channels.start",
        json!({"channel":"bluebubbles"}),
    )
    .await;
    assert_eq!(started["ok"], true, "{started}");
    assert_eq!(started["result"]["running"], true);
    assert_eq!(started["result"]["already_running"], false);
    assert_eq!(started["result"]["persisted"], true);

    let slots = rpc(&mut socket, "slot-live", "adapters.slots.list", json!({})).await;
    assert_eq!(slots["ok"], true, "{slots}");
    let bluebubbles_slot = slots["result"]["slots"]
        .as_array()
        .unwrap()
        .iter()
        .find(|slot| slot["id"] == "bluebubbles")
        .unwrap();
    assert_eq!(bluebubbles_slot["configured"], true);
    assert_eq!(bluebubbles_slot["enabled"], true);
    assert_eq!(bluebubbles_slot["available"], true);
    assert_eq!(bluebubbles_slot["connected"], true);
    assert_eq!(bluebubbles_slot["reason"], "ready");
    assert!(!slots.to_string().contains("bb-secret"));

    // Disk config now persists enabled=true.
    let on_disk = waseemos_config::io::load_config(&config_path).unwrap();
    assert!(on_disk.channels.bluebubbles.enabled);

    // Wait for at least one real HTTP poll (BlueBubbles default poll interval is 5s).
    tokio::time::timeout(Duration::from_secs(10), async {
        while polls.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("bluebubbles never polled local fixture");

    // Calling start again while running is idempotent.
    let already = rpc(
        &mut socket,
        "s2",
        "channels.start",
        json!({"channel":"bluebubbles"}),
    )
    .await;
    assert_eq!(already["ok"], true, "{already}");
    assert_eq!(already["result"]["already_running"], true);

    // Logout is honestly rejected for non-logout-capable adapters.
    let logout = rpc(
        &mut socket,
        "l1",
        "channels.logout",
        json!({"channel":"bluebubbles"}),
    )
    .await;
    assert_eq!(logout["ok"], false, "{logout}");
    assert!(logout["error"]["message"]
        .as_str()
        .unwrap()
        .contains("does not support logout"));

    // Stop halts polling and persists enabled=false.
    let stopped_reply = rpc(
        &mut socket,
        "st1",
        "channels.stop",
        json!({"channel":"bluebubbles"}),
    )
    .await;
    assert_eq!(stopped_reply["ok"], true, "{stopped_reply}");
    assert_eq!(stopped_reply["result"]["stopped"], true);
    assert_eq!(stopped_reply["result"]["persisted"], true);
    let on_disk = waseemos_config::io::load_config(&config_path).unwrap();
    assert!(!on_disk.channels.bluebubbles.enabled);

    let polls_at_stop = polls.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_secs(6)).await;
    assert_eq!(
        polls.load(Ordering::SeqCst),
        polls_at_stop,
        "polling continued after channels.stop"
    );

    let status = rpc(&mut socket, "stat1", "channels.status", json!({})).await;
    assert_eq!(status["ok"], true, "{status}");
    let row = status["result"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["channel"] == "bluebubbles")
        .unwrap();
    assert_eq!(row["connected"], false);
    let slots = rpc(
        &mut socket,
        "slot-stopped",
        "adapters.slots.list",
        json!({}),
    )
    .await;
    let bluebubbles_slot = slots["result"]["slots"]
        .as_array()
        .unwrap()
        .iter()
        .find(|slot| slot["id"] == "bluebubbles")
        .unwrap();
    assert_eq!(bluebubbles_slot["available"], true);
    assert_eq!(bluebubbles_slot["enabled"], false);
    assert_eq!(bluebubbles_slot["connected"], false);
    assert_eq!(bluebubbles_slot["reason"], "disabled");

    // Restart dynamically without restarting the gateway.
    let restarted = rpc(
        &mut socket,
        "s3",
        "channels.start",
        json!({"channel":"bluebubbles"}),
    )
    .await;
    assert_eq!(restarted["ok"], true, "{restarted}");
    assert_eq!(restarted["result"]["already_running"], false);
    tokio::time::timeout(Duration::from_secs(10), async {
        while polls.load(Ordering::SeqCst) == polls_at_stop {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("polling did not resume after channels.start");

    let _ = stop.send(());
    let _ = gateway.await;
    bb_task.abort();
}
