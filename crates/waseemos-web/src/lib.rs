//! Embedded browser application and local Canvas hosting.
use axum::{
    extract::Path,
    http::{header, StatusCode},
    response::{Html, IntoResponse},
    routing::get,
    Router,
};
mod assets;
pub mod canvas;
pub use canvas::{CanvasHost, CanvasHostConfig, CanvasHostError};
pub fn web_routes() -> Router {
    web_routes_with_gate(tokio::sync::watch::channel(true).1)
}
pub fn web_routes_with_gate(gate: tokio::sync::watch::Receiver<bool>) -> Router {
    let asset_gate = gate.clone();
    Router::new()
        .route(
            "/",
            get(move || {
                let gate = gate.clone();
                async move {
                    if !*gate.borrow() {
                        return (
                            StatusCode::SERVICE_UNAVAILABLE,
                            "Web UI is disabled. Enable it in the WaseemOS terminal.",
                        )
                            .into_response();
                    }
                    (
                        [
                            (header::CACHE_CONTROL, "no-store"),
                            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                        ],
                        Html(include_str!("../assets/index.html")),
                    )
                        .into_response()
                }
            }),
        )
        .route(
            "/assets/{*path}",
            get(move |Path(path): Path<String>| {
                let gate = asset_gate.clone();
                async move {
                    if !*gate.borrow() {
                        return StatusCode::SERVICE_UNAVAILABLE.into_response();
                    }
                    match assets::lookup(&path) {
                        Some((mime, content)) => (
                            [
                                (header::CONTENT_TYPE, mime),
                                (header::CACHE_CONTROL, "no-cache"),
                                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                            ],
                            content,
                        )
                            .into_response(),
                        None => StatusCode::NOT_FOUND.into_response(),
                    }
                }
            }),
        )
}
