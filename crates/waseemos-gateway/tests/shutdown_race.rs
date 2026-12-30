//! Regression proof for the run-admission shutdown race.
//!
//! A second turn queued behind an active run on the same session must never
//! start after `gateway.stop` began: once shutdown is signalled the queued
//! caller has to fail fast with the documented shutdown error and must not
//! reach the provider. The provider here is a local SSE fixture; the gateway
//! state, per-session run gate, session writer and shutdown path are real.
use axum::{extract::State, http::header, response::Response, routing::post, Json, Router};
use serde_json::Value;
use std::{
    convert::Infallible,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::net::TcpListener;
use waseemos_config::{schema::ProviderConfig, WaseemosConfig};
use waseemos_gateway::{runtime::GatewayState, GatewayServer};

async fn completion(
    State(calls): State<Arc<AtomicUsize>>,
    Json(_request): Json<Value>,
) -> Response {
    let call = calls.fetch_add(1, Ordering::SeqCst);
    if call == 0 {
        // Hold the first provider response open so the run stays active while
        // the second run queues behind the per-session gate.
        tokio::time::sleep(Duration::from_secs(30)).await;
    }
    let body = "data: {\"choices\":[{\"delta\":{\"content\":\"late\"},\"finish_reason\":\"stop\"}]}\r\n\r\ndata: [DONE]\r\n\r\n";
    let chunks = body.bytes().map(|byte| Ok::<_, Infallible>(vec![byte]));
    Response::builder()
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(axum::body::Body::from_stream(futures_util::stream::iter(
            chunks.collect::<Vec<_>>(),
        )))
        .unwrap()
}

async fn wait_for_calls(calls: &AtomicUsize, expected: usize) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while calls.load(Ordering::SeqCst) < expected {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("provider call did not arrive in time");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queued_run_is_rejected_once_shutdown_begins() {
    let dir = tempfile::tempdir().unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = upstream.local_addr().unwrap();
    let provider = tokio::spawn({
        let calls = calls.clone();
        async move {
            axum::serve(
                upstream,
                Router::new()
                    .route("/v1/chat/completions", post(completion))
                    .with_state(calls),
            )
            .await
            .unwrap();
        }
    });

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut config = WaseemosConfig::default();
    config.gateway.port = listener.local_addr().unwrap().port();
    config.agent.model = "openai/shutdown-race-fixture".into();
    config.agents.defaults.workspace = dir.path().join("workspace").to_string_lossy().into();
    config.providers.insert(
        "openai".into(),
        ProviderConfig {
            api_format: Some(waseemos_types::model::ProviderKind::OpenAi),
            api_key: Some("fixture-credential".into()),
            base_url: Some(format!("http://{upstream_addr}/v1")),
            ..Default::default()
        },
    );
    let state = GatewayState::new(config, dir.path().join("data"))
        .await
        .unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn({
        let state = state.clone();
        async move {
            GatewayServer::serve(listener, state, async {
                let _ = stopped.await;
            })
            .await
            .unwrap();
        }
    });

    // First run occupies the session gate and blocks inside the provider call.
    let (tx_a, _rx_a) = tokio::sync::mpsc::channel(8);
    let run_a = tokio::spawn({
        let state = state.clone();
        async move { state.run_message("shared", "first", None, None, tx_a).await }
    });
    wait_for_calls(&calls, 1).await;

    // Second run on the same session queues behind the gate.
    let (tx_b, _rx_b) = tokio::sync::mpsc::channel(8);
    let run_b = tokio::spawn({
        let state = state.clone();
        async move {
            state
                .run_message("shared", "second", None, None, tx_b)
                .await
        }
    });
    tokio::time::sleep(Duration::from_millis(150)).await;

    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(15), server)
        .await
        .expect("gateway did not shut down in time")
        .unwrap();

    let result_b = tokio::time::timeout(Duration::from_secs(10), run_b)
        .await
        .expect("queued run did not finish after shutdown")
        .unwrap();
    let error_b = result_b.unwrap_err().to_string();
    assert!(
        error_b.contains("Gateway is shutting down"),
        "queued run must be rejected once shutdown begins, got: {error_b}"
    );
    let result_a = tokio::time::timeout(Duration::from_secs(10), run_a)
        .await
        .expect("active run did not finish after shutdown")
        .unwrap();
    assert!(
        result_a.is_err(),
        "active run must be cancelled by shutdown"
    );
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "the queued run must never reach the provider"
    );

    // Any later call on the stopped state is rejected up front as well.
    let (tx_c, _rx_c) = tokio::sync::mpsc::channel(8);
    let result_c = state
        .run_message("other", "after stop", None, None, tx_c)
        .await;
    let error_c = result_c.unwrap_err().to_string();
    assert!(
        error_c.contains("Gateway is shutting down"),
        "stopped state must reject new runs, got: {error_c}"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    provider.abort();
    let _ = provider.await;
}
