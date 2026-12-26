//! W-P0-08 integration proofs against a local HTTP fixture implementing the
//! documented BlueBubbles Server REST routes (`GET /api/v1/ping`,
//! `POST /api/v1/chat/query`, `GET /api/v1/chat/{guid}/message`,
//! `POST /api/v1/message/text`, `POST /api/v1/chat/new`).
//! The fixture is a local HTTP server, not a live BlueBubbles/macOS instance;
//! live macOS acceptance remains tracked in `W-P2-06`.
use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use waseemos_channels::{bluebubbles::BlueBubblesClientConfig, BlueBubblesChannel, Channel};
use waseemos_types::channel::{ChannelEvent, ChannelEventKind, OutboundMessage};

const PASSWORD: &str = "bb-fixture-pass-7f3a2b1c";
const GROUP_GUID: &str = "iMessage;+;chat123";
const DM_GUID: &str = "iMessage;-;+15551234567";

#[derive(Debug, Clone)]
struct Recorded {
    method: &'static str,
    path: String,
    query: HashMap<String, String>,
    body: Option<Value>,
}

struct Fixture {
    requests: Mutex<Vec<Recorded>>,
    group_messages: Mutex<Vec<Value>>,
    dm_messages: Mutex<Vec<Value>>,
    fail_messages: AtomicBool,
    hang_messages: AtomicBool,
}

impl Fixture {
    fn record(
        &self,
        method: &'static str,
        path: String,
        query: HashMap<String, String>,
        body: Option<Value>,
    ) {
        self.requests.lock().unwrap().push(Recorded {
            method,
            path,
            query,
            body,
        });
    }
    fn count(&self, method: &'static str, path_prefix: &str) -> usize {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.method == method && r.path.starts_with(path_prefix))
            .count()
    }
    fn last_body_for(&self, path: &str) -> Option<Value> {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|r| r.path == path)
            .and_then(|r| r.body.clone())
    }
}

async fn ping(
    State(fixture): State<Arc<Fixture>>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    fixture.record("GET", "/api/v1/ping".into(), query.clone(), None);
    let supplied = query.get("password").cloned().unwrap_or_default();
    if supplied != PASSWORD {
        return (
            StatusCode::UNAUTHORIZED,
            format!("invalid password {supplied}"),
        )
            .into_response();
    }
    Json(json!({"status": 200, "message": "Ping received!", "data": "pong"})).into_response()
}

async fn chat_query(
    State(fixture): State<Arc<Fixture>>,
    Query(query): Query<HashMap<String, String>>,
    Json(body): Json<Value>,
) -> Response {
    fixture.record("POST", "/api/v1/chat/query".into(), query, Some(body));
    Json(json!({
        "status": 200,
        "message": "Success",
        "data": [
            {
                "guid": GROUP_GUID,
                "chatIdentifier": "chat123",
                "isArchived": false,
                "isGroup": true,
                "displayName": "Family",
                "participants": ["+15551234567", "+15557654321"]
            },
            {
                "guid": DM_GUID,
                "chatIdentifier": "+15551234567",
                "isArchived": false,
                "isGroup": false,
                "displayName": null,
                "participants": ["+15551234567"]
            }
        ]
    }))
    .into_response()
}

async fn chat_messages(
    State(fixture): State<Arc<Fixture>>,
    Path(guid): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    fixture.record("GET", format!("/api/v1/chat/{guid}/message"), query, None);
    let response = if fixture.hang_messages.load(Ordering::SeqCst) {
        tokio::time::sleep(Duration::from_secs(30)).await;
        Json(json!({"status": 200, "message": "Success", "data": []})).into_response()
    } else if fixture.fail_messages.load(Ordering::SeqCst) {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({
                "status": 500,
                "message": format!("message fetch denied for password={PASSWORD}")
            })),
        )
            .into_response()
    } else if guid == GROUP_GUID {
        let messages = fixture.group_messages.lock().unwrap().clone();
        Json(json!({"status": 200, "message": "Success", "data": messages})).into_response()
    } else {
        let messages = fixture.dm_messages.lock().unwrap().clone();
        Json(json!({"status": 200, "message": "Success", "data": messages})).into_response()
    };
    response
}

async fn send_text(
    State(fixture): State<Arc<Fixture>>,
    Query(query): Query<HashMap<String, String>>,
    Json(body): Json<Value>,
) -> Response {
    fixture.record(
        "POST",
        "/api/v1/message/text".into(),
        query,
        Some(body.clone()),
    );
    let chat_guid = body["chatGuid"].as_str().unwrap_or_default().to_owned();
    let message = body["message"].as_str().unwrap_or_default().to_owned();
    Json(json!({
        "status": 200,
        "message": "Message sent!",
        "data": {
            "guid": "sent-0001",
            "text": message,
            "isFromMe": true,
            "chats": [{"guid": chat_guid, "chatIdentifier": chat_guid, "isGroup": chat_guid.contains(";+;")}]
        }
    }))
    .into_response()
}

async fn chat_new(
    State(fixture): State<Arc<Fixture>>,
    Query(query): Query<HashMap<String, String>>,
    Json(body): Json<Value>,
) -> Response {
    fixture.record("POST", "/api/v1/chat/new".into(), query, Some(body.clone()));
    let address = body["addresses"][0].as_str().unwrap_or_default();
    Json(json!({
        "status": 200,
        "message": "Successfully created chat!",
        "data": {
            "guid": format!("iMessage;-;{address}"),
            "chatIdentifier": address,
            "isArchived": false,
            "isGroup": false,
            "displayName": null,
            "participants": [address]
        }
    }))
    .into_response()
}

fn group_message(guid: &str, text: &str, created_ms: u64) -> Value {
    json!({
        "guid": guid,
        "text": text,
        "handle": {"address": "+15551234567", "service": "iMessage", "country": "US"},
        "dateCreated": created_ms,
        "isFromMe": false,
        "hasAttachments": false,
        "hasReactions": false,
        "attachments": [],
        "chats": [{
            "guid": GROUP_GUID,
            "chatIdentifier": "chat123",
            "isArchived": false,
            "isGroup": true,
            "displayName": "Family",
            "participants": ["+15551234567", "+15557654321"]
        }]
    })
}

fn dm_message(guid: &str, text: &str, created_ms: u64) -> Value {
    json!({
        "guid": guid,
        "text": text,
        "handle": {"address": "+15551234567", "service": "iMessage"},
        "dateCreated": created_ms,
        "isFromMe": false,
        "hasAttachments": false,
        "hasReactions": false,
        "attachments": [],
        "chats": [{
            "guid": DM_GUID,
            "chatIdentifier": "+15551234567",
            "isArchived": false,
            "isGroup": false,
            "participants": ["+15551234567"]
        }]
    })
}

async fn start_fixture() -> (Arc<Fixture>, String, tokio::task::JoinHandle<()>) {
    let fixture = Arc::new(Fixture {
        requests: Mutex::new(Vec::new()),
        group_messages: Mutex::new(vec![group_message("seed-group", "old history", 1_000)]),
        dm_messages: Mutex::new(vec![dm_message("seed-dm", "old dm", 1_000)]),
        fail_messages: AtomicBool::new(false),
        hang_messages: AtomicBool::new(false),
    });
    let app = Router::new()
        .route("/api/v1/ping", get(ping))
        .route("/api/v1/chat/query", post(chat_query))
        .route("/api/v1/chat/new", post(chat_new))
        .route("/api/v1/chat/{guid}/message", get(chat_messages))
        .route("/api/v1/message/text", post(send_text))
        .with_state(fixture.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (fixture, format!("http://{address}"), task)
}

fn channel_config(server_url: String, poll_interval_secs: u64) -> BlueBubblesClientConfig {
    BlueBubblesClientConfig {
        server_url,
        api_password: PASSWORD.into(),
        device_id: "fixture-device".into(),
        timeout_secs: 5,
        auto_reconnect: false,
        reconnect_delay_secs: 1,
        max_reconnect_attempts: 1,
        poll_interval_secs,
    }
}

async fn wait_for_event(
    rx: &mut mpsc::Receiver<ChannelEvent>,
    predicate: impl Fn(&ChannelEvent) -> bool,
) -> ChannelEvent {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let event = tokio::time::timeout(remaining, rx.recv())
            .await
            .expect("timed out waiting for channel event")
            .expect("channel closed");
        if predicate(&event) {
            return event;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn polling_and_routing_use_documented_routes_and_never_mangle_group_guids() {
    let (fixture, server_url, task) = start_fixture().await;
    let mut channel = BlueBubblesChannel::new(channel_config(server_url, 1));
    let (tx, mut rx) = mpsc::channel::<ChannelEvent>(16);
    channel.start(tx).await.unwrap();
    assert!(channel.is_connected());

    // Authentication uses the documented protected ping route (start probe and
    // the worker's connection check both send the password query parameter).
    assert!(fixture.count("GET", "/api/v1/ping") >= 1);
    assert!(fixture
        .requests
        .lock()
        .unwrap()
        .iter()
        .filter(|r| r.path == "/api/v1/ping")
        .all(|r| r.query.get("password").map(String::as_str) == Some(PASSWORD)));

    // First poll cycle seeds the cursor (no event emitted for old history).
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while fixture.count("GET", "/api/v1/chat/iMessage;+;chat123/message") == 0 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "poll never fetched the group chat messages"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(fixture
        .requests
        .lock()
        .unwrap()
        .iter()
        .any(|r| r.method == "POST" && r.path == "/api/v1/chat/query"));
    let message_request = fixture
        .requests
        .lock()
        .unwrap()
        .iter()
        .find(|r| r.path == "/api/v1/chat/iMessage;+;chat123/message")
        .cloned()
        .unwrap();
    assert_eq!(
        message_request.query.get("limit").map(String::as_str),
        Some("20")
    );
    assert_eq!(
        message_request.query.get("sort").map(String::as_str),
        Some("DESC")
    );
    assert_eq!(
        message_request.query.get("with").map(String::as_str),
        Some("attachment")
    );

    // New group message arrives after the seed cursor.
    fixture
        .group_messages
        .lock()
        .unwrap()
        .push(group_message("new-group-1", "group ping", 5_000));
    let event = wait_for_event(&mut rx, |event| {
        matches!(&event.kind, ChannelEventKind::Message { message_id, .. } if message_id == "new-group-1")
    })
    .await;
    assert_eq!(event.peer_id, GROUP_GUID);
    match event.kind {
        ChannelEventKind::Message {
            sender_id,
            group_id,
            text,
            ..
        } => {
            assert_eq!(sender_id.as_deref(), Some("+15551234567"));
            assert_eq!(group_id.as_deref(), Some(GROUP_GUID));
            assert_eq!(text, "group ping");
        }
        other => panic!("unexpected event: {other:?}"),
    }

    // Group reply goes to the exact inbound chat GUID and never creates a chat.
    channel
        .send_message(GROUP_GUID, &OutboundMessage::text("reply in group"))
        .await
        .unwrap();
    let body = fixture.last_body_for("/api/v1/message/text").unwrap();
    assert_eq!(body["chatGuid"], GROUP_GUID);
    assert_eq!(body["message"], "reply in group");
    assert_eq!(fixture.count("POST", "/api/v1/chat/new"), 0);

    // Known DM handle resolves through the cached DM chat without creating a chat.
    channel
        .send_message("+15551234567", &OutboundMessage::text("dm reply"))
        .await
        .unwrap();
    let body = fixture.last_body_for("/api/v1/message/text").unwrap();
    assert_eq!(body["chatGuid"], DM_GUID);
    assert_eq!(fixture.count("POST", "/api/v1/chat/new"), 0);

    // Unknown DM handle uses the documented POST /api/v1/chat/new route.
    channel
        .send_message("+15559999999", &OutboundMessage::text("new dm"))
        .await
        .unwrap();
    let create = fixture.last_body_for("/api/v1/chat/new").unwrap();
    assert_eq!(create["addresses"], json!(["+15559999999"]));
    assert_eq!(create["service"], "iMessage");
    let body = fixture.last_body_for("/api/v1/message/text").unwrap();
    assert_eq!(body["chatGuid"], "iMessage;-;+15559999999");

    // Media is rejected honestly and never sent.
    let mut media = OutboundMessage::text("with media");
    media.media = Some(waseemos_types::channel::OutboundMedia {
        media_type: waseemos_types::channel::MediaType::Image,
        data: vec![1, 2, 3],
        filename: Some("a.png".into()),
        mime_type: None,
        caption: None,
    });
    let err = channel.send_message(DM_GUID, &media).await.unwrap_err();
    assert!(err.to_string().contains("attachment"));

    channel.stop().await.unwrap();
    assert_eq!(
        channel.state().await,
        waseemos_channels::bluebubbles::BlueBubblesState::Disconnected
    );
    task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn repeated_poll_failures_surface_scrubbed_health_and_disconnect() {
    let (fixture, server_url, task) = start_fixture().await;
    fixture.fail_messages.store(true, Ordering::SeqCst);
    let mut channel = BlueBubblesChannel::new(channel_config(server_url, 1));
    let (tx, _rx) = mpsc::channel::<ChannelEvent>(16);
    channel.start(tx).await.unwrap();
    assert!(channel.is_connected());

    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let health = channel.poll_health().await;
        if health.consecutive_poll_failures >= 3 {
            assert!(
                !channel.is_connected(),
                "channel must not report connected after repeated poll failures"
            );
            let error = health.last_poll_error.expect("last poll error recorded");
            assert!(
                !error.contains(PASSWORD),
                "poll error leaked password: {error}"
            );
            assert!(
                error.contains("[redacted]"),
                "poll error must be scrubbed: {error}"
            );
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "poll failures were not tracked: {:?}",
            health
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    channel.stop().await.unwrap();
    task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_is_bounded_and_no_requests_continue_after_stop() {
    let (fixture, server_url, task) = start_fixture().await;
    fixture.hang_messages.store(true, Ordering::SeqCst);
    let mut channel = BlueBubblesChannel::new(channel_config(server_url, 1));
    let (tx, _rx) = mpsc::channel::<ChannelEvent>(16);
    channel.start(tx).await.unwrap();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while fixture.count("GET", "/api/v1/chat/iMessage;+;chat123/message") == 0 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "hung message request was never issued"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let started = Instant::now();
    channel.stop().await.unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(6),
        "stop took {:?}",
        started.elapsed()
    );
    assert_eq!(
        channel.state().await,
        waseemos_channels::bluebubbles::BlueBubblesState::Disconnected
    );
    let requests_after_stop = fixture.requests.lock().unwrap().len();
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    assert_eq!(
        fixture.requests.lock().unwrap().len(),
        requests_after_stop,
        "worker issued requests after stop() completed"
    );
    task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn authentication_failure_scrubs_and_bounds_server_response() {
    let (fixture, server_url, task) = start_fixture().await;
    let mut channel = BlueBubblesChannel::new(BlueBubblesClientConfig {
        server_url,
        api_password: "wrong-password-canary-1234".into(),
        ..channel_config("http://127.0.0.1:1".into(), 1)
    });
    let (tx, _rx) = mpsc::channel::<ChannelEvent>(16);
    let err = channel.start(tx).await.unwrap_err().to_string();
    assert!(
        !err.contains("wrong-password-canary-1234"),
        "password leaked: {err}"
    );
    assert!(err.contains("[redacted]"), "expected scrubbed error: {err}");
    assert!(err.len() < 4_500, "error not bounded: {} bytes", err.len());
    assert_eq!(fixture.count("GET", "/api/v1/ping"), 1);
    task.abort();
}
