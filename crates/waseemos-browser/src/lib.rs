//! Managed Chromium DevTools browser sessions.
use chromiumoxide::browser::Browser;
use chromiumoxide::handler::{viewport::Viewport, HandlerConfig};
use chromiumoxide::page::Page;
use futures::StreamExt;
use std::time::Duration;
use tokio::{sync::Mutex, task::JoinHandle};
use waseemos_types::WaseemError;

struct BrowserInstance {
    browser: Browser,
    handler: JoinHandle<()>,
    // The profile belongs to this instance, never the user's normal browser profile.
    _profile: tempfile::TempDir,
    child: Option<tokio::process::Child>,
}
impl Drop for BrowserInstance {
    fn drop(&mut self) {
        self.handler.abort();
        if let Some(child) = self.child.as_mut() {
            #[cfg(windows)]
            if let Some(pid) = child.id() {
                let _ = std::process::Command::new("taskkill")
                    .args(["/PID", &pid.to_string(), "/T", "/F"])
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status();
            }
            #[cfg(not(windows))]
            let _ = child.start_kill();
        }
    }
}

#[derive(Default)]
pub struct BrowserManager {
    instance: Mutex<Option<BrowserInstance>>,
    viewport: Viewport,
}
impl BrowserManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Configure the initial viewport. Capture with CDP clipping to avoid upstream full-page resize side effects.
    pub fn with_viewport(width: u32, height: u32) -> Result<Self, WaseemError> {
        if !(320..=7680).contains(&width) || !(240..=4320).contains(&height) {
            return Err(browser_error(
                "Viewport must be 320..7680 × 240..4320 pixels".into(),
            ));
        }
        Ok(Self {
            instance: Mutex::new(None),
            viewport: Viewport {
                width,
                height,
                ..Viewport::default()
            },
        })
    }

    pub async fn open_page(&self, url: &str) -> Result<Page, WaseemError> {
        let parsed = reqwest::Url::parse(url).map_err(|error| browser_error(error.to_string()))?;
        if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
            return Err(browser_error("Browser URLs must use HTTP or HTTPS".into()));
        }
        let mut instance = self.instance.lock().await;
        if instance
            .as_ref()
            .is_some_and(|state| state.handler.is_finished())
        {
            *instance = None;
        }
        if instance.is_none() {
            let profile = tempfile::tempdir()?;
            *instance = Some(self.launch_instance(profile).await?);
        }
        let browser = &instance.as_ref().expect("instance was initialized").browser;
        // new_page waits for the target's navigation; waiting a second time can hang on an already-loaded page.
        browser
            .new_page(url)
            .await
            .map_err(|error| browser_error(format!("Navigation failed: {error}")))
    }

    /// Launch Chromium/Edge on an explicit loopback CDP port and connect through
    /// `/json/version`. Windows GUI-subsystem Edge builds do not print the
    /// `DevTools listening on ws://` line to stderr and reject ephemeral port 0,
    /// so relying on stderr parsing leaves the browser tool unusable there.
    async fn launch_instance(
        &self,
        profile: tempfile::TempDir,
    ) -> Result<BrowserInstance, WaseemError> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")
            .map_err(|error| browser_error(error.to_string()))?;
        let port = listener
            .local_addr()
            .map_err(|error| browser_error(error.to_string()))?
            .port();
        drop(listener);
        let executable = resolve_browser_path()
            .ok_or_else(|| browser_error("No Chromium/Edge executable found".into()))?;
        let mut command = tokio::process::Command::new(&executable);
        command
            .arg("--headless=new")
            .arg(format!("--remote-debugging-port={port}"))
            .arg(format!("--user-data-dir={}", profile.path().display()))
            .arg("--no-first-run")
            .arg("--disable-extensions")
            .arg("--disable-background-networking")
            .arg("--disable-dev-shm-usage")
            .arg("--hide-scrollbars")
            .arg("--mute-audio")
            .arg(format!(
                "--window-size={},{}",
                self.viewport.width, self.viewport.height
            ))
            .arg("about:blank")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let child = command
            .spawn()
            .map_err(|error| browser_error(error.to_string()))?;
        let version_url = format!("http://127.0.0.1:{port}/json/version");
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(2))
            .build()
            .map_err(|error| browser_error(error.to_string()))?;
        let mut ws_url = None;
        for _ in 0..150 {
            if let Ok(response) = client.get(&version_url).send().await {
                if let Ok(body) = response.json::<serde_json::Value>().await {
                    if let Some(url) = body["webSocketDebuggerUrl"].as_str() {
                        ws_url = Some(url.to_string());
                        break;
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        let ws_url = ws_url.ok_or_else(|| {
            browser_error(
                "Chromium DevTools endpoint did not become ready within 30 seconds".into(),
            )
        })?;
        let config = HandlerConfig {
            ignore_https_errors: true,
            ignore_invalid_messages: true,
            viewport: Some(self.viewport.clone()),
            context_ids: Vec::new(),
            request_timeout: Duration::from_secs(30),
            request_intercept: false,
            cache_enabled: true,
        };
        let (browser, mut handler) = Browser::connect_with_config(ws_url, config)
            .await
            .map_err(|error| browser_error(format!("Failed to connect to Chromium: {error}")))?;
        let handler = tokio::spawn(async move {
            while let Some(result) = handler.next().await {
                if let Err(error) = result {
                    tracing::warn!(%error, "Browser event handler stopped");
                    break;
                }
            }
        });
        Ok(BrowserInstance {
            browser,
            handler,
            _profile: profile,
            child: Some(child),
        })
    }

    pub async fn close(&self) -> Result<(), WaseemError> {
        let mut slot = self.instance.lock().await;
        if let Some(mut instance) = slot.take() {
            tokio::time::timeout(Duration::from_secs(5), instance.browser.close())
                .await
                .map_err(|_| browser_error("Browser close timed out".into()))?
                .map_err(|error| browser_error(error.to_string()))?;
            tokio::time::timeout(Duration::from_secs(5), instance.browser.wait())
                .await
                .map_err(|_| browser_error("Browser exit timed out".into()))??;
        }
        Ok(())
    }
}
fn browser_error(message: String) -> WaseemError {
    WaseemError::Tool {
        tool: "browser".into(),
        message,
    }
}

fn resolve_browser_path() -> Option<std::path::PathBuf> {
    let explicit = std::env::var_os("WASEEMOS_BROWSER_PATH")
        .or_else(|| std::env::var_os("WASEEMBOT_BROWSER_PATH"))
        .map(std::path::PathBuf::from);
    #[cfg(windows)]
    let explicit = explicit.or_else(|| {
        ["ProgramFiles(x86)", "ProgramFiles", "LOCALAPPDATA"]
            .into_iter()
            .filter_map(std::env::var_os)
            .flat_map(|root| {
                [
                    "Microsoft/Edge/Application/msedge.exe",
                    "Google/Chrome/Application/chrome.exe",
                ]
                .map(|suffix| std::path::PathBuf::from(&root).join(suffix))
            })
            .find(|path| path.is_file())
    });
    explicit
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn unsupported_urls_fail_without_launching_browser() {
        let manager = BrowserManager::new();
        for url in ["file:///secret", "javascript:alert(1)", "not-a-url"] {
            assert!(manager.open_page(url).await.is_err());
        }
        assert!(manager.instance.lock().await.is_none());
        manager.close().await.unwrap();
    }
}

#[cfg(test)]
mod live_browser_tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    #[ignore = "Requires an installed Chromium browser; set WASEEMOS_BROWSER_PATH when needed"]
    async fn actual_chromium_renders_page_and_exits() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                tokio::spawn(async move {
                    let mut request = [0; 4096];
                    let mut headers = Vec::new();
                    loop {
                        let count = socket.read(&mut request).await.unwrap();
                        if count == 0 {
                            return;
                        }
                        headers.extend_from_slice(&request[..count]);
                        if headers.len() > 8192 {
                            return;
                        }
                        if headers.windows(4).any(|window| window == b"\r\n\r\n") {
                            break;
                        }
                    }
                    let body = "<!doctype html><meta charset=utf-8><p id=result>pending</p><script>document.getElementById('result').textContent='rendered-اردو🦀';</script>";
                    socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
                });
            }
        });
        let browser = BrowserManager::new();
        let page = browser
            .open_page(&format!("http://{address}"))
            .await
            .unwrap();
        let content = page.content().await.unwrap();
        assert!(content.contains(">rendered-اردو🦀</p>"), "{content}");
        page.close().await.unwrap();
        browser.close().await.unwrap();
        assert!(browser.instance.lock().await.is_none());
        server.abort();
    }
}
