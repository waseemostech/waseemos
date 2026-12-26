//! Bounded code navigation and atomic, conflict-aware source edits.
use super::AgentTool;
use async_trait::async_trait;
use serde_json::{json, Value};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
};
use waseemos_types::{
    session::SessionState,
    tool::{ToolCall, ToolDefinition, ToolResult},
    WaseemError,
};

const LIMIT: usize = 1024 * 1024;
pub struct FileTool {
    name: &'static str,
    edits: std::sync::Arc<std::sync::Mutex<()>>,
}
impl FileTool {
    pub fn new(name: &'static str, edits: std::sync::Arc<std::sync::Mutex<()>>) -> Self {
        Self { name, edits }
    }
}
fn invalid(message: impl Into<String>) -> WaseemError {
    WaseemError::Tool {
        tool: "files".into(),
        message: message.into(),
    }
}
fn text(input: &Value, field: &str) -> Result<String, WaseemError> {
    input[field]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| invalid(format!("{field} must be a string")))
}
fn read(path: &Path) -> Result<String, WaseemError> {
    let file = std::fs::File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err(invalid("Only regular files are supported"));
    }
    let mut bytes = Vec::new();
    file.take((LIMIT + 1) as u64).read_to_end(&mut bytes)?;
    if bytes.len() > LIMIT {
        return Err(invalid(
            "File exceeds 1 MiB; use a shell command for larger files",
        ));
    }
    String::from_utf8(bytes).map_err(|e| invalid(e.to_string()))
}
fn atomic_write(path: &Path, content: &str, create: bool) -> Result<(), WaseemError> {
    if content.len() > LIMIT {
        return Err(invalid("New content exceeds 1 MiB"));
    }
    let parent = path
        .parent()
        .ok_or_else(|| invalid("Path requires a parent"))?;
    // Parents must already exist: an accidental path cannot silently create a directory tree.
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    if let Ok(metadata) = path.metadata() {
        temp.as_file().set_permissions(metadata.permissions())?;
    }
    temp.write_all(content.as_bytes())?;
    temp.as_file().sync_all()?;
    if create {
        temp.persist_noclobber(path)
    } else {
        temp.persist(path)
    }
    .map_err(|e| invalid(format!("Atomic save failed: {}", e.error)))?;
    Ok(())
}
fn modify(name: &str, input: &Value) -> Result<Value, WaseemError> {
    let path = PathBuf::from(text(input, "path")?);
    if name == "write" {
        let content = text(input, "content")?;
        let exists = path.try_exists()?;
        if exists {
            let expected = text(input, "expected_content").map_err(|_| {
                invalid("Existing file requires exact expected_content; read it first")
            })?;
            if read(&path)? != expected {
                return Err(invalid(
                    "File changed; read the current contents before overwriting",
                ));
            }
        } else if input.get("expected_content").is_some() {
            return Err(invalid("Expected an existing file, but it is missing"));
        }
        atomic_write(&path, &content, !exists)?;
        return Ok(json!({"path":path,"bytes":content.len(),"created":!exists}));
    }
    let old = text(input, "old_text")?;
    let new = text(input, "new_text")?;
    if old.is_empty() || old == new {
        return Err(invalid(
            "old_text must be nonempty and different from new_text",
        ));
    }
    let content = read(&path)?;
    let expected = input
        .get("expected_matches")
        .map_or(Some(1), Value::as_u64)
        .filter(|n| (1..=10000).contains(n))
        .ok_or_else(|| invalid("expected_matches must be 1..10000"))?;
    let actual = content.matches(&old).count();
    if actual as u64 != expected {
        return Err(invalid(format!(
            "Edit conflict: expected {expected} matches, found {actual}; file unchanged"
        )));
    }
    let updated = content.replace(&old, &new);
    atomic_write(&path, &updated, false)?;
    Ok(json!({"path":path,"replacements":actual,"bytes":updated.len()}))
}
fn navigate(input: &Value) -> Result<Value, WaseemError> {
    let root = PathBuf::from(text(input, "path")?);
    std::fs::symlink_metadata(&root)?;
    let started = std::time::Instant::now();
    let mut read_bytes = 0u64;
    let pattern = input
        .get("pattern")
        .map(|_| text(input, "pattern"))
        .transpose()?;
    let regex = pattern
        .as_ref()
        .map(|s| regex::RegexBuilder::new(s).size_limit(1024 * 1024).build())
        .transpose()
        .map_err(|e| invalid(e.to_string()))?;
    let max = input
        .get("max_results")
        .map_or(Some(100), Value::as_u64)
        .filter(|n| (1..=500).contains(n))
        .ok_or_else(|| invalid("max_results must be 1..500"))? as usize;
    let mut stack = vec![(root, 0usize)];
    let mut results = Vec::new();
    let mut scanned = 0usize;
    let mut skipped = 0usize;
    let mut truncated = false;
    let mut output_bytes = 0usize;
    while let Some((path, depth)) = stack.pop() {
        if scanned >= 10000
            || results.len() >= max
            || output_bytes >= 64 * 1024
            || read_bytes >= 16 * 1024 * 1024
            || started.elapsed() > std::time::Duration::from_secs(10)
        {
            truncated = true;
            break;
        }
        scanned += 1;
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(_) => {
                skipped += 1;
                continue;
            }
        };
        if metadata.is_symlink() {
            skipped += 1;
            continue;
        }
        if metadata.is_dir() {
            if depth >= 32 {
                truncated = true;
                continue;
            }
            let entries = match std::fs::read_dir(&path) {
                Ok(e) => e,
                Err(_) => {
                    skipped += 1;
                    continue;
                }
            };
            // Bounded even when a single directory contains millions of entries.
            let mut children = Vec::new();
            for entry in entries.take(10001) {
                if children.len() == 10000 {
                    truncated = true;
                    break;
                }
                let Ok(entry) = entry else {
                    skipped += 1;
                    continue;
                };
                if matches!(
                    entry.file_name().to_str(),
                    Some(".git" | "target" | "node_modules" | ".waseemos")
                ) {
                    continue;
                }
                children.push(entry.path());
            }
            children.sort();
            stack.extend(children.into_iter().rev().map(|p| (p, depth + 1)));
        } else if metadata.is_file() {
            if let Some(regex) = &regex {
                read_bytes = read_bytes.saturating_add(metadata.len().min(LIMIT as u64));
                let Ok(content) = read(&path) else {
                    skipped += 1;
                    continue;
                };
                for (line, text) in content.lines().enumerate() {
                    if regex.is_match(text) {
                        if results.len() >= max || output_bytes >= 64 * 1024 {
                            truncated = true;
                            break;
                        }
                        let snippet: String = text.chars().take(1000).collect();
                        output_bytes += snippet.len() + path.as_os_str().len();
                        results.push(json!({"path":path,"line":line+1,"text":snippet,"line_truncated":snippet.len()<text.len()}));
                    }
                }
            } else {
                output_bytes += path.as_os_str().len();
                results.push(json!({"path":path,"bytes":metadata.len()}));
            }
        }
    }
    Ok(
        json!({"results":results,"scanned_entries":scanned,"skipped_entries":skipped,"truncated":truncated}),
    )
}
#[async_trait]
impl AgentTool for FileTool {
    fn definition(&self) -> ToolDefinition {
        let (description, schema) = match self.name {
            "write" => ("Atomically create a UTF-8 file or replace it only when expected_content exactly matches the current file. Parent directory must exist.",json!({"type":"object","properties":{"path":{"type":"string"},"content":{"type":"string"},"expected_content":{"type":"string"}},"required":["path","content"]})),
            "edit" => ("Atomically replace exact literal text in a UTF-8 file. Default requires exactly one match; conflicts leave the file unchanged.",json!({"type":"object","properties":{"path":{"type":"string"},"old_text":{"type":"string"},"new_text":{"type":"string"},"expected_matches":{"type":"integer","minimum":1,"maximum":10000}},"required":["path","old_text","new_text"]})),
            _ => ("List real files recursively, or search UTF-8 file lines with a regex pattern. Skips symlinks, .git, target, node_modules and .waseemos; reports limits and unreadable entries.",json!({"type":"object","properties":{"path":{"type":"string"},"pattern":{"type":"string"},"max_results":{"type":"integer","minimum":1,"maximum":500}},"required":["path"]})),
        };
        ToolDefinition {
            name: self.name.into(),
            description: description.into(),
            input_schema: schema,
        }
    }
    async fn execute(
        &self,
        call: &ToolCall,
        _session: &mut SessionState,
    ) -> Result<ToolResult, WaseemError> {
        let input = call.input.clone();
        let name = self.name;
        let edits = self.edits.clone();
        let value = tokio::task::spawn_blocking(move || {
            if name == "search" {
                navigate(&input)
            } else {
                // The blocking worker retains the edit lock even when its caller is cancelled.
                let _guard = edits.lock().map_err(|_| invalid("File edit lock failed"))?;
                modify(name, &input)
            }
        })
        .await
        .map_err(|e| invalid(e.to_string()))?;
        Ok(match value {
            Ok(v) => ToolResult::success(&call.id, v.to_string()),
            Err(e) => ToolResult::error(&call.id, e.to_string()),
        })
    }
}
