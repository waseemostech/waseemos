//! Local canvas file host with filesystem-driven reload notifications.
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        State,
    },
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
    Router,
};
use notify::Watcher;
use std::{
    net::SocketAddr,
    path::{Component, Path, PathBuf},
    sync::Arc,
};
use tokio::{
    fs,
    net::TcpListener,
    sync::{broadcast, oneshot},
    task::JoinHandle,
};

const LIVE_RELOAD_SCRIPT: &str = r#"<script>(()=>{const w=new WebSocket(`${location.protocol==='https:'?'wss:':'ws:'}//${location.host}/_canvas_ws`);w.onmessage=e=>{if(e.data==='reload')location.reload()}})()</script>"#;

#[derive(Debug, Clone)]
pub struct CanvasHostConfig {
    pub root_dir: PathBuf,
    pub bind_addr: SocketAddr,
    pub live_reload: bool,
    pub base_path: String,
}
impl Default for CanvasHostConfig {
    fn default() -> Self {
        Self {
            root_dir: waseemos_config::paths::waseemos_home().join("canvas"),
            bind_addr: ([127, 0, 0, 1], 0).into(),
            live_reload: true,
            base_path: "/canvas".into(),
        }
    }
}
#[derive(Clone)]
struct CanvasState {
    config: Arc<CanvasHostConfig>,
    reload: broadcast::Sender<()>,
}
pub struct CanvasHost {
    pub root_dir: PathBuf,
    pub port: u16,
    config: CanvasHostConfig,
    shutdown: Option<oneshot::Sender<()>>,
    server: Option<JoinHandle<std::io::Result<()>>>,
    watcher: Option<notify::RecommendedWatcher>,
}
#[derive(Debug, thiserror::Error)]
pub enum CanvasHostError {
    #[error("canvas I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("canvas watcher: {0}")]
    Watch(#[from] notify::Error),
    #[error("invalid canvas configuration: {0}")]
    Config(String),
}
impl CanvasHost {
    pub async fn new(mut config: CanvasHostConfig) -> Result<Self, CanvasHostError> {
        if !config.bind_addr.ip().is_loopback() {
            return Err(CanvasHostError::Config(
                "Canvas host has no authentication and must bind to a loopback address".into(),
            ));
        }
        if !config.base_path.starts_with('/') || config.base_path.contains(['{', '}', '\\']) {
            return Err(CanvasHostError::Config(
                "base_path must be an absolute URL path".into(),
            ));
        }
        config.base_path = config.base_path.trim_end_matches('/').into();
        fs::create_dir_all(&config.root_dir).await?;
        config.root_dir = fs::canonicalize(&config.root_dir).await?;
        Ok(Self {
            root_dir: config.root_dir.clone(),
            port: 0,
            config,
            shutdown: None,
            server: None,
            watcher: None,
        })
    }
    pub async fn start(&mut self) -> Result<u16, CanvasHostError> {
        if self.server.is_some() {
            return Err(CanvasHostError::Config("already running".into()));
        }
        let listener = TcpListener::bind(self.config.bind_addr).await?;
        let (reload, _) = broadcast::channel(32);
        if self.config.live_reload {
            let tx = reload.clone();
            let mut watcher =
                notify::recommended_watcher(move |event: Result<notify::Event, notify::Error>| {
                    if event.is_ok_and(|event| !matches!(event.kind, notify::EventKind::Access(_)))
                    {
                        let _ = tx.send(());
                    }
                })?;
            watcher.watch(&self.root_dir, notify::RecursiveMode::Recursive)?;
            self.watcher = Some(watcher);
        }
        let state = CanvasState {
            config: Arc::new(self.config.clone()),
            reload,
        };
        let mut app = Router::new().fallback(get(file_handler));
        if self.config.live_reload {
            app = app.route("/_canvas_ws", get(ws_handler));
        }
        let app = app.with_state(state);
        self.port = listener.local_addr()?.port();
        let (tx, rx) = oneshot::channel();
        self.shutdown = Some(tx);
        self.server = Some(tokio::spawn(async move {
            axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = rx.await;
                })
                .await
        }));
        Ok(self.port)
    }
    pub fn url(&self) -> Option<String> {
        if self.port == 0 {
            return None;
        }
        Some(format!(
            "http://{}:{}{}/",
            self.config.bind_addr.ip(),
            self.port,
            self.config.base_path
        ))
    }
    pub async fn stop(&mut self) {
        self.watcher.take();
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(mut server) = self.server.take() {
            if tokio::time::timeout(std::time::Duration::from_secs(5), &mut server)
                .await
                .is_err()
            {
                server.abort();
                let _ = server.await;
            }
        }
        self.port = 0;
    }
    pub async fn start_default() -> Result<(Self, u16), CanvasHostError> {
        let mut host = Self::new(CanvasHostConfig::default()).await?;
        let port = host.start().await?;
        Ok((host, port))
    }
}
impl Drop for CanvasHost {
    fn drop(&mut self) {
        if let Some(server) = &self.server {
            server.abort();
        }
    }
}
fn is_loopback_host(headers: &axum::http::HeaderMap) -> bool {
    let Some(host) = headers.get("host").and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let hostname = if let Some(rest) = host.strip_prefix('[') {
        rest.split_once(']').map(|(ip, _)| ip).unwrap_or("")
    } else {
        host.split_once(':').map(|(h, _)| h).unwrap_or(host)
    };
    hostname.eq_ignore_ascii_case("localhost")
        || hostname
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

fn origin_matches_host(headers: &axum::http::HeaderMap) -> bool {
    let Some(origin) = headers.get("origin").and_then(|v| v.to_str().ok()) else {
        return true;
    };
    let authority = origin
        .strip_prefix("http://")
        .or_else(|| origin.strip_prefix("https://"))
        .map(|s| s.trim_end_matches('/'));
    authority.is_some() && authority == headers.get("host").and_then(|v| v.to_str().ok())
}

async fn ws_handler(
    ws: WebSocketUpgrade,
    headers: axum::http::HeaderMap,
    State(state): State<CanvasState>,
) -> Response {
    if !is_loopback_host(&headers) || !origin_matches_host(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let rx = state.reload.subscribe();
    ws.on_upgrade(move |socket| handle_socket(socket, rx))
        .into_response()
}
async fn handle_socket(mut socket: WebSocket, mut rx: broadcast::Receiver<()>) {
    loop {
        tokio::select! {
            message=socket.recv()=>match message { Some(Ok(Message::Close(_)))|None|Some(Err(_))=>break, _=>{} },
            event=rx.recv()=>{
                if matches!(event,Err(broadcast::error::RecvError::Closed)) {break;}
                if socket.send(Message::Text("reload".into())).await.is_err(){break;}
            }
        }
    }
}
async fn file_handler(
    State(state): State<CanvasState>,
    request: axum::http::Request<axum::body::Body>,
) -> Response {
    if !is_loopback_host(request.headers()) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let decoded = match percent_encoding::percent_decode_str(request.uri().path()).decode_utf8() {
        Ok(path) => path,
        Err(_) => return StatusCode::BAD_REQUEST.into_response(),
    };
    let prefix = &state.config.base_path;
    let relative = if decoded == *prefix || decoded == format!("{prefix}/") {
        ""
    } else if let Some(path) = decoded.strip_prefix(&format!("{prefix}/")) {
        path
    } else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if relative.contains(['\\', ':', '\0'])
        || Path::new(relative)
            .components()
            .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut path = state.config.root_dir.join(relative);
    if fs::metadata(&path).await.is_ok_and(|m| m.is_dir()) {
        path = path.join("index.html");
    }
    let path = match fs::canonicalize(path).await {
        Ok(path) => path,
        Err(_) => return StatusCode::NOT_FOUND.into_response(),
    };
    if !path.starts_with(&state.config.root_dir) {
        return StatusCode::FORBIDDEN.into_response();
    }
    serve_file(&path, state.config.live_reload).await
}
async fn serve_file(path: &Path, live_reload: bool) -> Response {
    let bytes = match fs::read(path).await {
        Ok(bytes) => bytes,
        Err(_) => return StatusCode::NOT_FOUND.into_response(),
    };
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    let bytes = if live_reload && mime == "text/html" {
        let Ok(content) = String::from_utf8(bytes) else {
            return StatusCode::UNPROCESSABLE_ENTITY.into_response();
        };
        let at = content.rfind("</body>").unwrap_or(content.len());
        format!("{}{}{}", &content[..at], LIVE_RELOAD_SCRIPT, &content[at..]).into_bytes()
    } else {
        bytes
    };
    ([(axum::http::header::CONTENT_TYPE, mime.as_ref())], bytes).into_response()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn serves_configured_root_binary_and_rejects_traversal() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("index.html"), "<body>real canvas</body>")
            .await
            .unwrap();
        fs::write(dir.path().join("image.bin"), [0, 255, 128, 0])
            .await
            .unwrap();
        let mut host = CanvasHost::new(CanvasHostConfig {
            root_dir: dir.path().into(),
            live_reload: false,
            ..Default::default()
        })
        .await
        .unwrap();
        let port = host.start().await.unwrap();
        let client = reqwest::Client::new();
        let base = format!("http://127.0.0.1:{port}/canvas");
        assert_eq!(
            client
                .get(&base)
                .send()
                .await
                .unwrap()
                .text()
                .await
                .unwrap(),
            "<body>real canvas</body>"
        );
        assert_eq!(
            client
                .get(format!("{base}/image.bin"))
                .send()
                .await
                .unwrap()
                .bytes()
                .await
                .unwrap()
                .as_ref(),
            [0, 255, 128, 0]
        );
        assert_eq!(
            client
                .get(format!("{base}/%2e%2e%5csecret"))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        host.stop().await;
        assert!(client.get(base).send().await.is_err());
    }
}

#[cfg(test)]
mod watcher_tests {
    use super::*;
    use futures_util::StreamExt;
    #[tokio::test]
    async fn actual_filesystem_write_triggers_websocket_reload() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("index.html");
        fs::write(&file, "<body>before</body>").await.unwrap();
        let mut host = CanvasHost::new(CanvasHostConfig {
            root_dir: directory.path().into(),
            ..Default::default()
        })
        .await
        .unwrap();
        let port = host.start().await.unwrap();
        let (mut socket, _) =
            tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}/_canvas_ws"))
                .await
                .unwrap();
        fs::write(&file, "<body>after actual write</body>")
            .await
            .unwrap();
        let event = tokio::time::timeout(std::time::Duration::from_secs(5), socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(event.into_text().unwrap(), "reload");
        let html = reqwest::get(format!("http://127.0.0.1:{port}/canvas"))
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(html.contains("after actual write"));
        assert!(html.contains("/_canvas_ws"));
        socket.close(None).await.unwrap();
        host.stop().await;
    }
}
