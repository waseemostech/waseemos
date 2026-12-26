//! Persistent session-owned Chromium pages, using actual DOM and CDP input.
//! Uses slot reservation + per-page locks so the global map mutex is never held
//! across CDP/navigation awaits, and closes owned tabs on session reset/delete
//! and gateway shutdown (`W-P1-21`).
use super::AgentTool;
use async_trait::async_trait;
use base64::Engine;
use chromiumoxide::cdp::browser_protocol::input::InsertTextParams;
use chromiumoxide::{
    cdp::browser_protocol::page::{CaptureScreenshotFormat, CaptureScreenshotParams},
    page::Page,
};
use serde_json::{json, Value};
use std::{collections::HashMap, path::PathBuf, sync::Arc, time::Duration};
use tokio::sync::Mutex;
use waseemos_browser::BrowserManager;
use waseemos_types::{
    session::SessionState,
    tool::{ToolCall, ToolDefinition, ToolResult},
    WaseemError,
};

const MAX_PAGES_PER_SESSION: usize = 8;
const MAX_PAGES_TOTAL: usize = 32;
const PAGE_CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

struct PageSlot {
    owner: String,
    /// `None` while an `open` call has reserved this slot and is navigating.
    page: Option<Page>,
    /// Per-page lock serializing concurrent actions on the same tab without
    /// blocking other sessions or tabs.
    op_lock: Arc<Mutex<()>>,
}

pub struct BrowserTool {
    manager: Arc<BrowserManager>,
    pages: Mutex<HashMap<String, PageSlot>>,
    artifacts: PathBuf,
}
impl BrowserTool {
    pub fn new(artifacts: PathBuf) -> Self {
        Self {
            manager: Arc::new(BrowserManager::new()),
            pages: Mutex::new(HashMap::new()),
            artifacts,
        }
    }

    async fn close_pages_with_timeout(pages: Vec<Page>) {
        let mut set = tokio::task::JoinSet::new();
        for page in pages {
            set.spawn(async move {
                match tokio::time::timeout(PAGE_CLOSE_TIMEOUT, page.close()).await {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => tracing::warn!(%error, "Browser page close failed"),
                    Err(error) => tracing::warn!(%error, "Browser page close timed out"),
                }
            });
        }
        while set.join_next().await.is_some() {}
    }

    async fn close_browser(&self) {
        match tokio::time::timeout(Duration::from_secs(10), self.manager.close()).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => tracing::warn!(%error, "Browser shutdown failed"),
            Err(error) => tracing::warn!(%error, "Browser shutdown timed out"),
        }
    }

    async fn close_browser_if_empty(&self) {
        let empty = self.pages.lock().await.is_empty();
        if empty {
            self.close_browser().await;
        }
    }

    /// Close and release every page slot owned by `owner`. Always removes the
    /// slots from the map even if CDP close fails or times out.
    pub async fn close_session_pages(&self, owner: &str) {
        let to_close: Vec<Page> = {
            let mut map = self.pages.lock().await;
            let keys: Vec<String> = map
                .iter()
                .filter(|(_, slot)| slot.owner == owner)
                .map(|(id, _)| id.clone())
                .collect();
            let mut collected = Vec::new();
            for key in keys {
                if let Some(slot) = map.remove(&key) {
                    if let Some(page) = slot.page {
                        collected.push(page);
                    }
                }
            }
            collected
        };
        if !to_close.is_empty() {
            Self::close_pages_with_timeout(to_close).await;
            self.close_browser_if_empty().await;
        }
    }

    /// Close all open pages and shut down the managed Chromium instance.
    pub async fn close_all_pages(&self) {
        let to_close: Vec<Page> = {
            let mut map = self.pages.lock().await;
            map.drain().filter_map(|(_, slot)| slot.page).collect()
        };
        if !to_close.is_empty() {
            Self::close_pages_with_timeout(to_close).await;
        }
        self.close_browser().await;
    }
}
fn error(e: impl std::fmt::Display) -> WaseemError {
    WaseemError::Tool {
        tool: "browser".into(),
        message: e.to_string(),
    }
}
fn required<'a>(input: &'a Value, key: &str) -> Result<&'a str, WaseemError> {
    input[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| error(format!("{key} is required")))
}
fn bounded(text: String) -> Value {
    let mut end = text.len().min(128 * 1024);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    json!({"content":&text[..end],"truncated":end<text.len(),"total_bytes":text.len()})
}
#[async_trait]
impl AgentTool for BrowserTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition{name:"browser".into(),description:"Control an isolated Chromium/Edge browser. open returns a session-owned page_id; content, click, type, key, evaluate, screenshot and close use that ID. type appends text to a CSS-selected input; key supports browser key names. content with url alone reads/closes one page. Screenshots save real PNG files; their paths alone do not provide vision to a text model. This browser does not reuse the user's signed-in profile.".into(),input_schema:json!({"type":"object","properties":{"action":{"enum":["open","content","click","type","key","evaluate","screenshot","close","list"]},"url":{"type":"string"},"page_id":{"type":"string"},"selector":{"type":"string"},"text":{"type":"string"},"key":{"type":"string"},"expression":{"type":"string"}}})}
    }
    async fn execute(
        &self,
        call: &ToolCall,
        session: &mut SessionState,
    ) -> Result<ToolResult, WaseemError> {
        let action = call.input["action"].as_str().unwrap_or("content");
        let owner = session.key.canonical();
        let result = match action {
            "list" => {
                let map = self.pages.lock().await;
                let ids: Vec<String> = map
                    .iter()
                    .filter(|(_, slot)| slot.owner == owner && slot.page.is_some())
                    .map(|(id, _)| id.clone())
                    .collect();
                json!({"pages": ids})
            }
            "open" => {
                let url = required(&call.input, "url")?;
                let id = uuid::Uuid::new_v4().to_string();
                {
                    let mut map = self.pages.lock().await;
                    let session_count = map.values().filter(|slot| slot.owner == owner).count();
                    if map.len() >= MAX_PAGES_TOTAL || session_count >= MAX_PAGES_PER_SESSION {
                        return Err(error(format!(
                            "Close existing pages before opening more ({MAX_PAGES_PER_SESSION} per session, {MAX_PAGES_TOTAL} total)"
                        )));
                    }
                    // Reserve slot before dropping the lock so concurrent opens
                    // cannot exceed session/global quotas.
                    map.insert(
                        id.clone(),
                        PageSlot {
                            owner: owner.clone(),
                            page: None,
                            op_lock: Arc::new(Mutex::new(())),
                        },
                    );
                }
                let opened = match self.manager.open_page(url).await {
                    Ok(page) => page,
                    Err(err) => {
                        self.pages.lock().await.remove(&id);
                        return Err(err);
                    }
                };
                let title = match opened.get_title().await {
                    Ok(title) => title,
                    Err(err) => {
                        self.pages.lock().await.remove(&id);
                        let _ = tokio::time::timeout(PAGE_CLOSE_TIMEOUT, opened.close()).await;
                        self.close_browser_if_empty().await;
                        return Err(error(err));
                    }
                };
                let mut map = self.pages.lock().await;
                if let Some(slot) = map.get_mut(&id) {
                    slot.page = Some(opened);
                } else {
                    // Session was reset/deleted while the page was opening; close it immediately.
                    drop(map);
                    let _ = tokio::time::timeout(PAGE_CLOSE_TIMEOUT, opened.close()).await;
                    self.close_browser_if_empty().await;
                    return Err(error("Session closed while page was opening"));
                }
                json!({"page_id": id, "title": title})
            }
            "content" if call.input.get("page_id").is_none() => {
                let page = self
                    .manager
                    .open_page(required(&call.input, "url")?)
                    .await?;
                let content = page.content().await;
                let closed = page.close().await;
                let content = content.map_err(error)?;
                closed.map_err(error)?;
                self.close_browser_if_empty().await;
                bounded(content)
            }
            "close" => {
                let id = required(&call.input, "page_id")?;
                let page = {
                    let mut map = self.pages.lock().await;
                    if !map.get(id).is_some_and(|slot| slot.owner == owner) {
                        return Err(error("Page not found in this session"));
                    }
                    map.remove(id).and_then(|slot| slot.page)
                };
                if let Some(page) = page {
                    let _ = tokio::time::timeout(PAGE_CLOSE_TIMEOUT, page.close())
                        .await
                        .map_err(|_| error("Page close timed out"))?
                        .map_err(error)?;
                }
                self.close_browser_if_empty().await;
                json!({"closed": id})
            }
            "content" | "click" | "type" | "key" | "evaluate" | "screenshot" => {
                let id = required(&call.input, "page_id")?;
                let (page, op_lock) = {
                    let map = self.pages.lock().await;
                    let slot = map
                        .get(id)
                        .filter(|slot| slot.owner == owner)
                        .ok_or_else(|| error("Page not found in this session"))?;
                    let page = slot
                        .page
                        .clone()
                        .ok_or_else(|| error("Page is still opening"))?;
                    (page, slot.op_lock.clone())
                };
                let _guard = op_lock.lock().await;
                match action {
                    "content" => bounded(page.content().await.map_err(error)?),
                    "evaluate" => {
                        let expression = required(&call.input, "expression")?;
                        if expression.len() > 64 * 1024 {
                            return Err(error("Expression exceeds 64 KiB"));
                        }
                        bounded(
                            page.evaluate(expression)
                                .await
                                .map_err(error)?
                                .into_value::<Value>()
                                .map_err(error)?
                                .to_string(),
                        )
                    }
                    "screenshot" => {
                        let data = page
                            .execute(
                                CaptureScreenshotParams::builder()
                                    .format(CaptureScreenshotFormat::Png)
                                    .capture_beyond_viewport(false)
                                    .build(),
                            )
                            .await
                            .map_err(error)?
                            .result
                            .data;
                        let bytes = base64::engine::general_purpose::STANDARD
                            .decode(data)
                            .map_err(error)?;
                        if bytes.len() > 16 * 1024 * 1024 {
                            return Err(error("Screenshot exceeds 16 MiB"));
                        }
                        tokio::fs::create_dir_all(&self.artifacts).await?;
                        let path = self
                            .artifacts
                            .join(format!("browser-{}.png", uuid::Uuid::new_v4()));
                        tokio::fs::write(&path, &bytes).await?;
                        json!({"path": path, "bytes": bytes.len(), "media_type": "image/png"})
                    }
                    _ => {
                        let element = page
                            .find_element(required(&call.input, "selector")?)
                            .await
                            .map_err(error)?;
                        match action {
                            "click" => {
                                element.click().await.map_err(error)?;
                            }
                            "type" => {
                                let text = required(&call.input, "text")?;
                                if text.len() > 16384 {
                                    return Err(error("Input exceeds 16 KiB"));
                                }
                                element.focus().await.map_err(error)?;
                                page.execute(InsertTextParams::new(text))
                                    .await
                                    .map_err(error)?;
                            }
                            "key" => {
                                element
                                    .press_key(required(&call.input, "key")?)
                                    .await
                                    .map_err(error)?;
                            }
                            _ => unreachable!(),
                        }
                        json!({"page_id": id, "action": action, "dispatched": true})
                    }
                }
            }
            _ => return Err(error("Unknown browser action")),
        };
        Ok(ToolResult::success(&call.id, result.to_string()))
    }

    async fn close_session(&self, owner: &str) {
        self.close_session_pages(owner).await;
    }

    async fn close_all(&self) {
        self.close_all_pages().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn slot_cleanup_releases_only_matching_owner() {
        let dir = tempfile::tempdir().unwrap();
        let tool = BrowserTool::new(dir.path().to_path_buf());
        {
            let mut map = tool.pages.lock().await;
            for i in 0..MAX_PAGES_PER_SESSION {
                map.insert(
                    format!("a-{i}"),
                    PageSlot {
                        owner: "owner-a".into(),
                        page: None,
                        op_lock: Arc::new(Mutex::new(())),
                    },
                );
            }
            map.insert(
                "b-0".into(),
                PageSlot {
                    owner: "owner-b".into(),
                    page: None,
                    op_lock: Arc::new(Mutex::new(())),
                },
            );
        }
        tool.close_session_pages("owner-a").await;
        let map = tool.pages.lock().await;
        assert_eq!(map.len(), 1);
        assert!(map.contains_key("b-0"));
        drop(map);
        tool.close_all_pages().await;
        assert!(tool.pages.lock().await.is_empty());
    }
}
