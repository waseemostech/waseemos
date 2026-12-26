//! Slack Socket Mode events (with automatic reconnect supervision) and Web API
//! messaging, including external file uploads (`W-P1-13`).
use crate::Channel;
use async_trait::async_trait;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use tokio::{sync::mpsc, task::JoinHandle};
use tokio_tungstenite::{connect_async, tungstenite::Message};
use waseemos_config::schema::SlackConfig;
use waseemos_types::{
    channel::{ChannelEvent, ChannelEventKind, ChannelKind, OutboundMessage},
    WaseemError,
};

const DEFAULT_SLACK_API_BASE: &str = "https://slack.com/api";
const INITIAL_RECONNECT_DELAY: Duration = Duration::from_secs(1);
const MAX_RECONNECT_DELAY: Duration = Duration::from_secs(60);
const STABLE_CONNECTION_WINDOW: Duration = Duration::from_secs(60);

pub struct SlackChannel {
    config: SlackConfig,
    client: reqwest::Client,
    api_base: String,
    reconnect_delay: Duration,
    connected: Arc<AtomicBool>,
    stop_tx: Option<tokio::sync::watch::Sender<bool>>,
    worker: Option<JoinHandle<()>>,
}
impl SlackChannel {
    pub fn new(config: SlackConfig) -> Self {
        Self {
            config,
            client: reqwest::Client::new(),
            api_base: DEFAULT_SLACK_API_BASE.to_owned(),
            reconnect_delay: INITIAL_RECONNECT_DELAY,
            connected: Arc::new(AtomicBool::new(false)),
            stop_tx: None,
            worker: None,
        }
    }
    /// Override the Slack Web API base URL (used for local loopback HTTP/WS tests).
    pub fn with_api_base(mut self, base: impl Into<String>) -> Self {
        self.api_base = base.into().trim_end_matches('/').to_owned();
        self
    }
    /// Override the initial reconnect backoff delay (minimum 50 ms to prevent busy loops).
    pub fn with_reconnect_delay(mut self, delay: Duration) -> Self {
        self.reconnect_delay = delay.max(Duration::from_millis(50));
        self
    }
    fn token(&self) -> Result<&str, WaseemError> {
        self.config
            .bot_token
            .as_deref()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| slack_error("bot_token is required"))
    }
    async fn api(
        client: &reqwest::Client,
        api_base: &str,
        token: &str,
        method: &str,
        body: Value,
    ) -> Result<Value, WaseemError> {
        let response = client
            .post(format!("{api_base}/{method}"))
            .bearer_auth(token)
            .timeout(Duration::from_secs(30))
            .json(&body)
            .send()
            .await
            .map_err(|e| slack_error(&e.without_url().to_string()))?;
        let response = response
            .error_for_status()
            .map_err(|e| slack_error(&e.without_url().to_string()))?;
        validate_response(
            response
                .json()
                .await
                .map_err(|e| slack_error(&e.without_url().to_string()))?,
        )
    }
    async fn handle_event(value: &Value, tx: &mpsc::Sender<ChannelEvent>, bot_user_id: &str) {
        let event = &value["payload"]["event"];
        if !matches!(event["type"].as_str(), Some("message" | "app_mention"))
            || event.get("bot_id").is_some()
            || event.get("subtype").is_some()
        {
            return;
        }
        let (Some(text), Some(channel), Some(user), Some(ts)) = (
            event["text"].as_str(),
            event["channel"].as_str(),
            event["user"].as_str(),
            event["ts"].as_str(),
        ) else {
            return;
        };
        let group_id = Some(channel.to_string());
        let _ = tx
            .send(ChannelEvent {
                kind: ChannelEventKind::Message {
                    sender_id: Some(user.into()),
                    text: text.into(),
                    message_id: ts.into(),
                    sender_name: Some(user.into()),
                    group_id,
                    reply_to: event["thread_ts"].as_str().map(str::to_owned),
                    mentioned_bot: Some(
                        event["type"].as_str() == Some("app_mention")
                            || (!bot_user_id.is_empty()
                                && text.contains(&format!("<@{bot_user_id}>"))),
                    ),
                },
                channel: ChannelKind::Slack,
                peer_id: user.into(),
                timestamp: chrono::Utc::now(),
            })
            .await;
    }

    async fn run_socket_once(
        mut socket: tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
        tx: &mpsc::Sender<ChannelEvent>,
        bot_user_id: &str,
        stop_rx: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Option<String> {
        loop {
            tokio::select! {
                _ = async { let _ = stop_rx.wait_for(|stop| *stop).await; } => {
                    let _ = socket.send(Message::Close(None)).await;
                    return None;
                }
                incoming = socket.next() => match incoming {
                    Some(Ok(Message::Text(text))) => {
                        let Ok(value) = serde_json::from_str::<Value>(&text) else {
                            return Some("malformed_frame".into());
                        };
                        if let Some(envelope) = value["envelope_id"].as_str() {
                            if socket
                                .send(Message::Text(
                                    json!({"envelope_id": envelope}).to_string().into(),
                                ))
                                .await
                                .is_err()
                            {
                                return Some("ack_send_failed".into());
                            }
                            Self::handle_event(&value, tx, bot_user_id).await;
                        }
                        if value["type"] == "disconnect" {
                            let reason = value["reason"]
                                .as_str()
                                .unwrap_or("unspecified")
                                .to_owned();
                            return Some(reason);
                        }
                    }
                    Some(Ok(Message::Ping(data))) => {
                        if socket.send(Message::Pong(data)).await.is_err() {
                            return Some("pong_send_failed".into());
                        }
                    }
                    Some(Ok(Message::Close(_))) => return Some("server_close".into()),
                    Some(Err(_)) => return Some("socket_error".into()),
                    None => return Some("socket_eof".into()),
                    _ => {}
                }
            }
        }
    }
}
fn slack_error(message: &str) -> WaseemError {
    WaseemError::channel("slack", message.into())
}
fn validate_response(value: Value) -> Result<Value, WaseemError> {
    if value["ok"] == true {
        Ok(value)
    } else {
        Err(slack_error(
            value["error"]
                .as_str()
                .unwrap_or("Malformed Slack response"),
        ))
    }
}
#[async_trait]
impl Channel for SlackChannel {
    async fn start(&mut self, tx: mpsc::Sender<ChannelEvent>) -> Result<(), WaseemError> {
        if self.worker.is_some() {
            return Err(slack_error("Already started"));
        }
        let api_base = self.api_base.clone();
        let auth = Self::api(
            &self.client,
            &api_base,
            self.token()?,
            "auth.test",
            json!({}),
        )
        .await?;
        let bot_user_id = auth["user_id"].as_str().unwrap_or("").to_owned();
        let app_token = self
            .config
            .app_token
            .as_deref()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| slack_error("app_token is required for Socket Mode receiving"))?
            .to_string();
        let response = Self::api(
            &self.client,
            &api_base,
            &app_token,
            "apps.connections.open",
            json!({}),
        )
        .await?;
        let url = response["url"]
            .as_str()
            .ok_or_else(|| slack_error("Slack did not return a WebSocket URL"))?;
        let (initial_socket, _) = connect_async(url)
            .await
            .map_err(|_| slack_error("Slack WebSocket connection failed"))?;
        self.connected.store(true, Ordering::Release);
        let (stop_tx, mut stop_rx) = tokio::sync::watch::channel(false);
        self.stop_tx = Some(stop_tx);
        let connected = self.connected.clone();
        let client = self.client.clone();
        let base_delay = self.reconnect_delay;
        self.worker = Some(tokio::spawn(async move {
            let mut next_socket = Some(initial_socket);
            let mut delay = base_delay;
            loop {
                let socket = match next_socket.take() {
                    Some(socket) => socket,
                    None => {
                        let open = tokio::select! {
                            _ = stop_rx.wait_for(|stop| *stop) => break,
                            res = Self::api(
                                &client,
                                &api_base,
                                &app_token,
                                "apps.connections.open",
                                json!({}),
                            ) => res,
                        };
                        let url = match open.and_then(|v| {
                            v["url"]
                                .as_str()
                                .map(str::to_owned)
                                .ok_or_else(|| slack_error("Slack did not return a WebSocket URL"))
                        }) {
                            Ok(url) => url,
                            Err(error) => {
                                tracing::warn!(%error, delay_secs = delay.as_secs_f32(), "Slack reconnect open failed");
                                tokio::select! {
                                    _ = stop_rx.wait_for(|stop| *stop) => break,
                                    _ = tokio::time::sleep(delay) => {}
                                }
                                delay = (delay * 2).min(MAX_RECONNECT_DELAY);
                                continue;
                            }
                        };
                        let dial = tokio::select! {
                            _ = stop_rx.wait_for(|stop| *stop) => break,
                            res = connect_async(&url) => res,
                        };
                        match dial {
                            Ok((socket, _)) => socket,
                            Err(_) => {
                                tracing::warn!(
                                    delay_secs = delay.as_secs_f32(),
                                    "Slack WebSocket reconnect dial failed"
                                );
                                tokio::select! {
                                    _ = stop_rx.wait_for(|stop| *stop) => break,
                                    _ = tokio::time::sleep(delay) => {}
                                }
                                delay = (delay * 2).min(MAX_RECONNECT_DELAY);
                                continue;
                            }
                        }
                    }
                };
                connected.store(true, Ordering::Release);
                let connected_at = Instant::now();
                let reason = Self::run_socket_once(socket, &tx, &bot_user_id, &mut stop_rx).await;
                connected.store(false, Ordering::Release);
                if *stop_rx.borrow() {
                    break;
                }
                let reason = reason.unwrap_or_else(|| "stopped".into());
                if reason == "link_disabled" {
                    tracing::warn!(
                        "Slack Socket Mode reported disconnect reason=link_disabled; verify Socket Mode is enabled in Slack app settings"
                    );
                } else {
                    tracing::info!(reason = %reason, "Slack Socket Mode disconnected; scheduling reconnect");
                }
                if connected_at.elapsed() >= STABLE_CONNECTION_WINDOW {
                    delay = base_delay;
                }
                tokio::select! {
                    _ = stop_rx.wait_for(|stop| *stop) => break,
                    _ = tokio::time::sleep(delay) => {}
                }
                delay = (delay * 2).min(MAX_RECONNECT_DELAY);
            }
            connected.store(false, Ordering::Release);
        }));
        Ok(())
    }
    async fn send_message(
        &self,
        target: &str,
        message: &OutboundMessage,
    ) -> Result<(), WaseemError> {
        if !self.is_connected() {
            return Err(WaseemError::ChannelNotConnected("slack".into()));
        }
        let token = self.token()?;
        let api_base = &self.api_base;
        if let Some(media) = &message.media {
            let filename = media.filename.as_deref().unwrap_or("attachment");
            let response = self
                .client
                .post(format!("{api_base}/files.getUploadURLExternal"))
                .bearer_auth(token)
                .timeout(Duration::from_secs(30))
                .form(&[
                    ("filename", filename.to_string()),
                    ("length", media.data.len().to_string()),
                ])
                .send()
                .await
                .map_err(|e| slack_error(&e.without_url().to_string()))?;
            let data = validate_response(
                response
                    .error_for_status()
                    .map_err(|e| slack_error(&e.without_url().to_string()))?
                    .json()
                    .await
                    .map_err(|e| slack_error(&e.without_url().to_string()))?,
            )?;
            let url = data["upload_url"]
                .as_str()
                .ok_or_else(|| slack_error("Missing upload URL"))?;
            let file_id = data["file_id"]
                .as_str()
                .ok_or_else(|| slack_error("Missing file id"))?;
            self.client
                .post(url)
                .timeout(Duration::from_secs(120))
                .body(media.data.clone())
                .send()
                .await
                .map_err(|_| slack_error("File byte upload failed"))?
                .error_for_status()
                .map_err(|_| slack_error("File upload was rejected"))?;
            let mut complete =
                json!({"files":[{"id":file_id,"title":filename}],"channel_id":target});
            if let Some(caption) = message.text.as_ref().or(media.caption.as_ref()) {
                complete["initial_comment"] = json!(caption);
            }
            if let Some(thread) = &message.reply_to {
                complete["thread_ts"] = json!(thread);
            }
            Self::api(
                &self.client,
                api_base,
                token,
                "files.completeUploadExternal",
                complete,
            )
            .await?;
        } else {
            let text = message
                .text
                .as_deref()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| slack_error("Message is empty"))?;
            let mut body = json!({"channel":target,"text":text});
            if let Some(thread) = &message.reply_to {
                body["thread_ts"] = json!(thread);
            }
            let response =
                Self::api(&self.client, api_base, token, "chat.postMessage", body).await?;
            if response["ts"].as_str().is_none() {
                return Err(slack_error("Missing message acknowledgement"));
            }
        }
        Ok(())
    }
    async fn stop(&mut self) -> Result<(), WaseemError> {
        self.connected.store(false, Ordering::Release);
        if let Some(stop_tx) = self.stop_tx.take() {
            let _ = stop_tx.send(true);
        }
        if let Some(mut worker) = self.worker.take() {
            match tokio::time::timeout(Duration::from_secs(5), &mut worker).await {
                Ok(_) => {}
                Err(_) => {
                    worker.abort();
                    let _ = worker.await;
                }
            }
        }
        Ok(())
    }
    fn kind(&self) -> ChannelKind {
        ChannelKind::Slack
    }
    fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Acquire)
    }
}
impl Drop for SlackChannel {
    fn drop(&mut self) {
        if let Some(stop_tx) = self.stop_tx.take() {
            let _ = stop_tx.send(true);
        }
        if let Some(worker) = &self.worker {
            worker.abort();
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use axum::{extract::State, routing::post, Json, Router};
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn rejects_slack_error_payloads() {
        assert!(validate_response(json!({"ok":false,"error":"invalid_auth"})).is_err());
    }
    #[tokio::test]
    async fn socket_event_uses_sender_for_access_control() {
        let (tx, mut rx) = mpsc::channel(1);
        SlackChannel::handle_event(&json!({"payload":{"event":{"type":"message","text":"hi","channel":"D12","user":"U12","ts":"1.2"}}}),&tx,"").await;
        let event = rx.recv().await.unwrap();
        assert_eq!(event.peer_id, "U12");
        match event.kind {
            ChannelEventKind::Message {
                sender_id,
                mentioned_bot,
                ..
            } => {
                assert_eq!(sender_id.as_deref(), Some("U12"));
                assert_eq!(mentioned_bot, Some(false));
            }
            other => panic!("unexpected event kind: {other:?}"),
        }
    }
    #[tokio::test]
    async fn slack_mentions_use_app_mention_or_bot_user_tag() {
        let (tx, mut rx) = mpsc::channel(4);
        // app_mention event targeting the bot.
        SlackChannel::handle_event(
            &json!({"payload":{"event":{"type":"app_mention","text":"hello there","channel":"C42","user":"U1","ts":"1.1"}}}),
            &tx,
            "UBOT",
        )
        .await;
        let event = rx.recv().await.unwrap();
        assert!(matches!(
            event.kind,
            ChannelEventKind::Message {
                mentioned_bot: Some(true),
                ..
            }
        ));
        // Plain message containing a native <@UBOT> tag.
        SlackChannel::handle_event(
            &json!({"payload":{"event":{"type":"message","text":"<@UBOT> please help","channel":"C42","user":"U1","ts":"1.2"}}}),
            &tx,
            "UBOT",
        )
        .await;
        let event = rx.recv().await.unwrap();
        assert!(matches!(
            event.kind,
            ChannelEventKind::Message {
                mentioned_bot: Some(true),
                ..
            }
        ));
        // Literal "@waseemos" text without a Slack tag is not a mention.
        SlackChannel::handle_event(
            &json!({"payload":{"event":{"type":"message","text":"@waseemos hi","channel":"C42","user":"U1","ts":"1.3"}}}),
            &tx,
            "UBOT",
        )
        .await;
        let event = rx.recv().await.unwrap();
        assert!(matches!(
            event.kind,
            ChannelEventKind::Message {
                mentioned_bot: Some(false),
                ..
            }
        ));
    }

    #[tokio::test]
    async fn socket_mode_reconnects_after_disconnect_and_stops_cleanly() {
        struct Fixture {
            ws_url: String,
            open_calls: AtomicUsize,
            posted: tokio::sync::Mutex<Vec<Value>>,
        }
        let ws_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ws_addr = ws_listener.local_addr().unwrap();
        let ws_url = format!("ws://{ws_addr}/socket");
        let (ack_tx, mut ack_rx) = mpsc::channel::<Value>(4);
        let ws_task = tokio::spawn(async move {
            // Connection 1: send hello then disconnect warning.
            let (tcp1, _) = ws_listener.accept().await.unwrap();
            let mut ws1 = tokio_tungstenite::accept_async(tcp1).await.unwrap();
            ws1.send(Message::Text(json!({"type":"hello"}).to_string().into()))
                .await
                .unwrap();
            ws1.send(Message::Text(
                json!({"type":"disconnect","reason":"warning"})
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();
            let _ = ws1.close(None).await;

            // Connection 2: receive reconnected socket, emit app_mention envelope, capture ACK.
            let (tcp2, _) = ws_listener.accept().await.unwrap();
            let mut ws2 = tokio_tungstenite::accept_async(tcp2).await.unwrap();
            ws2.send(Message::Text(json!({"type":"hello"}).to_string().into()))
                .await
                .unwrap();
            ws2.send(Message::Text(
                json!({
                    "envelope_id": "env-42",
                    "type": "events_api",
                    "payload": {
                        "event": {
                            "type": "app_mention",
                            "text": "<@UBOT> reconnect ok",
                            "channel": "C99",
                            "user": "U7",
                            "ts": "1700000000.000100"
                        }
                    }
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap();
            if let Some(Ok(Message::Text(text))) = ws2.next().await {
                let value: Value = serde_json::from_str(&text).unwrap();
                let _ = ack_tx.send(value).await;
            }
            // Wait until channel stops.
            let _ = ws2.next().await;
        });

        let fixture = Arc::new(Fixture {
            ws_url,
            open_calls: AtomicUsize::new(0),
            posted: tokio::sync::Mutex::new(Vec::new()),
        });
        let http_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let http_addr = http_listener.local_addr().unwrap();
        let app = Router::new()
            .route(
                "/auth.test",
                post(|| async { Json(json!({"ok":true,"user_id":"UBOT"})) }),
            )
            .route(
                "/apps.connections.open",
                post(|State(f): State<Arc<Fixture>>| async move {
                    f.open_calls.fetch_add(1, Ordering::SeqCst);
                    Json(json!({"ok":true,"url":f.ws_url}))
                }),
            )
            .route(
                "/chat.postMessage",
                post(
                    |State(f): State<Arc<Fixture>>, Json(body): Json<Value>| async move {
                        f.posted.lock().await.push(body);
                        Json(json!({"ok":true,"ts":"1700000001.000200"}))
                    },
                ),
            )
            .with_state(fixture.clone());
        let http_task = tokio::spawn(async move {
            axum::serve(http_listener, app).await.unwrap();
        });

        let config = SlackConfig {
            enabled: true,
            bot_token: Some("xoxb-fixture".into()),
            app_token: Some("xapp-fixture".into()),
            ..Default::default()
        };
        let mut channel = SlackChannel::new(config)
            .with_api_base(format!("http://{http_addr}"))
            .with_reconnect_delay(Duration::from_millis(60));
        let (tx, mut rx) = mpsc::channel(8);
        channel.start(tx).await.unwrap();

        let event = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("timed out waiting for reconnected event")
            .expect("channel closed");
        assert!(matches!(
            event.kind,
            ChannelEventKind::Message {
                mentioned_bot: Some(true),
                ref text,
                ..
            } if text == "<@UBOT> reconnect ok"
        ));
        let ack = tokio::time::timeout(Duration::from_secs(2), ack_rx.recv())
            .await
            .expect("timed out waiting for envelope ACK")
            .expect("ack channel closed");
        assert_eq!(ack["envelope_id"], "env-42");
        assert!(fixture.open_calls.load(Ordering::SeqCst) >= 2);

        // Verify send_message sends thread_ts on the wire.
        channel
            .send_message(
                "C99",
                &OutboundMessage::reply("threaded reply", "1700000000.000100"),
            )
            .await
            .unwrap();
        let posted = fixture.posted.lock().await;
        assert_eq!(posted.len(), 1);
        assert_eq!(posted[0]["channel"], "C99");
        assert_eq!(posted[0]["thread_ts"], "1700000000.000100");
        drop(posted);

        // Stop completes promptly and clears connected state.
        let opens_before_stop = fixture.open_calls.load(Ordering::SeqCst);
        tokio::time::timeout(Duration::from_secs(3), channel.stop())
            .await
            .expect("stop timed out")
            .unwrap();
        assert!(!channel.is_connected());
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert_eq!(fixture.open_calls.load(Ordering::SeqCst), opens_before_stop);

        ws_task.abort();
        http_task.abort();
    }
}
