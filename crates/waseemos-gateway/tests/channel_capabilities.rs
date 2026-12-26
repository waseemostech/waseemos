//! WS channel-capability guards (`W-P1-15`): unsupported channel kinds are
//! rejected with an explicit "no network adapter" error before any pairing
//! grant or outbound send is attempted.

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::{net::TcpListener, sync::oneshot};
use tokio_tungstenite::{connect_async, tungstenite::Message};
use waseemos_config::WaseemosConfig;
use waseemos_gateway::{runtime::GatewayState, GatewayServer};

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn send_raw(socket: &mut Socket, frame: Value) {
    socket
        .send(Message::Text(frame.to_string().into()))
        .await
        .unwrap();
}

async fn next_frame(socket: &mut Socket) -> Value {
    let frame = tokio::time::timeout(Duration::from_secs(10), socket.next())
        .await
        .expect("timed out waiting for frame")
        .expect("websocket closed")
        .expect("frame error");
    if let Message::Text(text) = frame {
        serde_json::from_str(&text).unwrap()
    } else {
        panic!("unexpected non-text frame: {frame:?}");
    }
}

async fn rpc(socket: &mut Socket, id: &str, method: &str, params: Value) -> Value {
    send_raw(
        socket,
        json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}),
    )
    .await;
    next_frame(socket).await
}

#[tokio::test]
async fn unsupported_channel_kinds_are_rejected_with_clear_error() {
    let dir = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let mut config = WaseemosConfig::default();
    config.gateway.port = address.port();
    config.gateway.auth.mode = Some("token".into());
    config.gateway.auth.token = Some("capability-secret".into());
    config.agents.defaults.workspace = dir.path().join("workspace").to_string_lossy().into_owned();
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
    let connected = rpc(
        &mut socket,
        "conn-1",
        "connect",
        json!({"token":"capability-secret"}),
    )
    .await;
    assert_eq!(connected["ok"], true, "{connected}");

    for (id, method, params) in [
        (
            "p-matrix",
            "pairing.approve",
            json!({"channel":"matrix","code":"123456"}),
        ),
        (
            "p-cli",
            "pairing.approve",
            json!({"channel":"cli","code":"123456"}),
        ),
        ("s-matrix", "channels.stop", json!({"channel":"matrix"})),
        (
            "g-matrix",
            "gateway.send",
            json!({"channel":"matrix","to":"peer","message":"hi"}),
        ),
        (
            "g-webchat",
            "gateway.send",
            json!({"channel":"webchat","to":"peer","message":"hi"}),
        ),
    ] {
        let reply = rpc(&mut socket, id, method, params).await;
        assert_eq!(reply["ok"], false, "{}: {reply}", id);
        let message = reply["error"]["message"].as_str().unwrap_or("");
        assert!(
            message.contains("no network adapter"),
            "{id} should explicitly report missing adapter: {reply}"
        );
    }

    // No pairing grant was written for unsupported kinds.
    let pairing = rpc(&mut socket, "pair-list", "pairing.list", json!({})).await;
    assert_eq!(pairing["ok"], true, "{pairing}");
    assert!(
        pairing["result"].as_array().unwrap().is_empty(),
        "{pairing}"
    );

    // A supported adapter kind that is not registered keeps the distinct
    // "not connected" error (not "no network adapter").
    let stopped = rpc(
        &mut socket,
        "s-telegram",
        "channels.stop",
        json!({"channel":"telegram"}),
    )
    .await;
    assert_eq!(stopped["ok"], false, "{stopped}");
    let message = stopped["error"]["message"].as_str().unwrap_or("");
    assert!(
        !message.contains("no network adapter"),
        "telegram has an adapter; should report not connected: {stopped}"
    );

    let _ = stop.send(());
    let _ = gateway.await;
}
