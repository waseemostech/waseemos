//! Server-generated correlation IDs. Never record raw URLs, headers or bodies.
use axum::{
    extract::{MatchedPath, Request},
    middleware::Next,
    response::Response,
};
use tracing::Instrument;

pub async fn trace_request(request: Request, next: Next) -> Response {
    let request_id = uuid::Uuid::new_v4().to_string();
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map(|p| p.as_str())
        .unwrap_or("unmatched");
    let span = tracing::info_span!("http_request", %request_id, method = %request.method(), route);
    async move {
        let started = std::time::Instant::now();
        let mut response = next.run(request).await;
        response.headers_mut().insert(
            "x-request-id",
            request_id.parse().expect("UUID is an HTTP header"),
        );
        let status = response.status().as_u16();
        let elapsed_ms = started.elapsed().as_millis() as u64;
        if response.status().is_server_error() {
            tracing::error!(status, elapsed_ms, "HTTP response failed");
        } else if response.status().is_client_error() {
            tracing::warn!(status, elapsed_ms, "HTTP request rejected");
        } else {
            tracing::info!(status, elapsed_ms, "HTTP response ready");
        }
        response
    }
    .instrument(span)
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{routing::get, Router};
    use std::sync::{Arc, Mutex};
    use tracing_subscriber::prelude::*;

    #[derive(Clone, Default)]
    struct Capture(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Capture {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(data);
            Ok(data.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn real_http_errors_correlate_without_logging_secrets() {
        use tracing::instrument::WithSubscriber;
        let capture = Capture::default();
        let writer = capture.clone();
        let subscriber = tracing_subscriber::registry().with(
            tracing_subscriber::fmt::layer()
                .json()
                .with_ansi(false)
                .with_writer(move || writer.clone()),
        );
        let dispatch = tracing::Dispatch::new(subscriber);
        let app = Router::new()
            .route("/api/health", get(crate::http_handler::health_handler))
            .route(
                "/failure",
                get(|| async { axum::http::StatusCode::INTERNAL_SERVER_ERROR }),
            )
            .layer(axum::middleware::from_fn(
                move |request: Request, next: Next| {
                    trace_request(request, next).with_subscriber(dispatch.clone())
                },
            ));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(async move {
            axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = stopped.await;
                })
                .await
                .unwrap();
        });
        let client = reqwest::Client::new();
        let mut ids = Vec::new();
        for (path, status) in [
            ("/api/health?token=secret-query", 200),
            ("/failure", 500),
            ("/private-secret-path", 404),
        ] {
            let response = client
                .get(format!("http://{address}{path}"))
                .header("authorization", "Bearer secret-header")
                .header("x-request-id", "untrusted-client-id")
                .send()
                .await
                .unwrap();
            assert_eq!(response.status().as_u16(), status);
            let id = response.headers()["x-request-id"]
                .to_str()
                .unwrap()
                .to_owned();
            uuid::Uuid::parse_str(&id).unwrap();
            assert!(!ids.contains(&id));
            ids.push(id);
        }
        stop.send(()).unwrap();
        server.await.unwrap();
        let logs = String::from_utf8(capture.0.lock().unwrap().clone()).unwrap();
        for secret in [
            "secret-query",
            "secret-header",
            "private-secret-path",
            "untrusted-client-id",
        ] {
            assert!(!logs.contains(secret), "leaked {secret}");
        }
        for id in ids {
            assert!(logs.contains(&id));
        }
        let events = logs
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .collect::<Vec<_>>();
        assert!(events
            .iter()
            .any(|e| e["level"] == "ERROR" && e["fields"]["status"] == 500));
        assert!(events
            .iter()
            .any(|e| e["level"] == "WARN" && e["fields"]["status"] == 404));
    }
}
