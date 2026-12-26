//! Managed Chromium DevTools browser sessions.
use chromiumoxide::browser::{Browser, BrowserConfig};
use chromiumoxide::{handler::viewport::Viewport, page::Page};
use futures::StreamExt;
use std::time::Duration;
use tokio::{sync::Mutex, task::JoinHandle};
use waseemos_types::WaseemError;

struct BrowserInstance {
    browser: Browser,
    handler: JoinHandle<()>,
    // The profile belongs to this instance, never the user's normal browser profile.
    _profile: tempfile::TempDir,
}
impl Drop for BrowserInstance {
    fn drop(&mut self) {
        self.handler.abort();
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
            let mut builder = BrowserConfig::builder()
                .new_headless_mode()
                .viewport(self.viewport.clone())
                .respect_https_errors()
                .user_data_dir(profile.path())
                .launch_timeout(Duration::from_secs(30))
                .request_timeout(Duration::from_secs(30));
            let browser_path = std::env::var_os("WASEEMOS_BROWSER_PATH")
                .or_else(|| std::env::var_os("WASEEMBOT_BROWSER_PATH"))
                .map(std::path::PathBuf::from);
            #[cfg(windows)]
            let browser_path = browser_path.or_else(|| {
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
            if let Some(path) = browser_path {
                builder = builder.chrome_executable(path);
            }
            let config = builder.build().map_err(browser_error)?;
            let (browser, mut handler) = Browser::launch(config)
                .await
                .map_err(|error| browser_error(format!("Failed to launch Chromium: {error}")))?;
            let handler = tokio::spawn(async move {
                while let Some(result) = handler.next().await {
                    if let Err(error) = result {
                        tracing::warn!(%error, "Browser event handler stopped");
                        break;
                    }
                }
            });
            *instance = Some(BrowserInstance {
                browser,
                handler,
                _profile: profile,
            });
        }
        let browser = &instance.as_ref().expect("instance was initialized").browser;
        // new_page waits for the target's navigation; waiting a second time can hang on an already-loaded page.
        browser
            .new_page(url)
            .await
            .map_err(|error| browser_error(format!("Navigation failed: {error}")))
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
