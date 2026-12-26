//! Codex model inference through the installed official Codex CLI.
//!
//! Account access is delegated to the official client (`codex login`); this
//! adapter never reads or exports auth tokens. Every request runs a real,
//! non-interactive `codex exec --json` turn in a read-only sandbox and streams
//! the CLI's JSONL events (`item.completed` / `turn.completed`) as provider
//! chunks. Transient `error` events emitted while the CLI retries a dropped
//! upstream connection are tolerated; only `turn.failed` or a process exit
//! without a completed turn fails the request. The CLI runs its own internal
//! agent loop; WaseemOS consumes the final assistant text and usage, never
//! re-executing CLI-side tool activity.
use crate::{login, AiProvider};
use async_trait::async_trait;
use std::{collections::HashMap, pin::Pin, process::Stdio, time::Duration};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use waseemos_types::{
    message::{ChatMessage, ContentBlock, MessageRole},
    tool::{StreamChunk, ToolDefinition},
    WaseemError,
};

/// Hard cap for one CLI turn; the runtime response timeout applies on top.
const TURN_TIMEOUT: Duration = Duration::from_secs(600);
/// Bound for captured CLI stderr kept for error messages.
const STDERR_CAP: usize = 4096;

pub struct CodexProvider {
    model_id: String,
    reasoning_effort: Option<String>,
}

impl CodexProvider {
    pub fn new(model_id: String) -> Self {
        Self {
            model_id,
            reasoning_effort: None,
        }
    }
    pub fn with_reasoning_effort(mut self, effort: Option<String>) -> Self {
        self.reasoning_effort = effort;
        self
    }
    fn command(&self) -> tokio::process::Command {
        let mut command = login::command();
        command.args([
            "exec",
            "--json",
            "--color",
            "never",
            "--skip-git-repo-check",
            "--ephemeral",
            "-s",
            "read-only",
            "-m",
            &self.model_id,
        ]);
        if let Some(effort) = &self.reasoning_effort {
            command.args(["-c", &format!("model_reasoning_effort=\"{effort}\"")]);
        }
        // "-" reads the turn prompt from stdin, avoiding command-line length
        // limits and keeping the transcript out of process argument listings.
        command
            .arg("-")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }
}

fn codex_error(message: String) -> WaseemError {
    WaseemError::Provider {
        provider: "codex".into(),
        message,
    }
}

/// Model slugs from the official CLI's local account model catalog
/// (`models_cache.json`). Read-only metadata, never credentials; missing or
/// unreadable cache yields an empty list so callers fall back to free entry.
pub fn account_models() -> Vec<String> {
    let home = std::env::var_os("CODEX_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| waseemos_config::paths::dirs::home_dir().map(|home| home.join(".codex")));
    let Some(home) = home else {
        return Vec::new();
    };
    let Ok(text) = std::fs::read_to_string(home.join("models_cache.json")) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Vec::new();
    };
    value["models"]
        .as_array()
        .map(|models| {
            models
                .iter()
                .filter_map(|model| model["slug"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// Serialize the conversation into the single prompt the CLI accepts.
fn build_prompt(system: &str, messages: &[ChatMessage]) -> Result<String, WaseemError> {
    let mut prompt = String::new();
    if !system.trim().is_empty() {
        prompt.push_str(system.trim());
        prompt.push_str("\n\n");
    }
    for message in messages {
        let role = match message.role {
            MessageRole::System => "System",
            MessageRole::User => "User",
            MessageRole::Assistant => "Assistant",
            MessageRole::Tool => "Tool",
        };
        let mut body = String::new();
        for block in &message.content {
            match block {
                ContentBlock::Text { text } => body.push_str(text),
                ContentBlock::ToolUse { name, input, .. } => {
                    body.push_str(&format!("[tool call {name}: {input}]"));
                }
                ContentBlock::ToolResult {
                    tool_use_id,
                    content,
                    is_error,
                } => {
                    body.push_str(&format!(
                        "[tool result {tool_use_id}{}: {content}]",
                        if *is_error { " (error)" } else { "" }
                    ));
                }
                ContentBlock::Image { .. } => {
                    return Err(codex_error(
                        "The Codex CLI adapter accepts text transcripts only; use a vision-capable API provider for image attachments".into(),
                    ));
                }
                ContentBlock::Thinking { .. }
                | ContentBlock::OpenAiReasoning { .. }
                | ContentBlock::RedactedThinking { .. } => {}
            }
        }
        if !body.trim().is_empty() {
            prompt.push_str(role);
            prompt.push_str(": ");
            prompt.push_str(body.trim());
            prompt.push('\n');
        }
    }
    if prompt.trim().is_empty() {
        return Err(codex_error(
            "Empty conversation; nothing to send to Codex".into(),
        ));
    }
    Ok(prompt)
}

#[async_trait]
impl AiProvider for CodexProvider {
    async fn chat_stream(
        &self,
        system: &str,
        messages: &[ChatMessage],
        _tools: &[ToolDefinition],
    ) -> Result<
        Pin<Box<dyn futures_util::Stream<Item = Result<StreamChunk, WaseemError>> + Send>>,
        WaseemError,
    > {
        // Fail honestly before spawning a turn when the official account is
        // not signed in (or the CLI is missing).
        if let Err(message) = login::status().await {
            return Err(WaseemError::AuthError {
                provider: "codex".into(),
                message,
            });
        }
        let prompt = build_prompt(system, messages)?;
        let mut child = self.command().spawn().map_err(|e| {
            codex_error(format!(
                "Official Codex CLI could not start; install it or set WASEEMOS_CODEX_PATH: {e}"
            ))
        })?;
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");
        let mut stdin = child.stdin.take().expect("piped stdin");
        let stderr_task = tokio::spawn(async move {
            let mut captured = String::new();
            let mut reader = BufReader::new(stderr);
            let mut line = String::new();
            while let Ok(read) = reader.read_line(&mut line).await {
                if read == 0 {
                    break;
                }
                if captured.len() < STDERR_CAP {
                    captured.push_str(&line);
                    captured.truncate(STDERR_CAP);
                }
                line.clear();
            }
            captured
        });
        Ok(Box::pin(async_stream::stream! {
            if let Err(e) = stdin.write_all(prompt.as_bytes()).await {
                yield Err(codex_error(format!("Could not write the turn prompt to Codex stdin: {e}")));
                return;
            }
            let _ = stdin.shutdown().await;
            drop(stdin);
            let mut reader = BufReader::new(stdout).lines();
            let deadline = tokio::time::Instant::now() + TURN_TIMEOUT;
            let mut seen: HashMap<String, String> = HashMap::new();
            let mut done = false;
            // The CLI emits transient `error` events while it retries a
            // dropped upstream connection ("Reconnecting... n/5") and can
            // still complete the turn. Only `turn.failed` or an ended process
            // without `turn.completed` is terminal; the latest transient
            // message is kept for honest failure reporting.
            let mut last_error: Option<String> = None;
            loop {
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                let line = match tokio::time::timeout(remaining, reader.next_line()).await {
                    Err(_) => {
                        let detail = last_error
                            .clone()
                            .unwrap_or_else(|| "no CLI error event received".into());
                        yield Err(codex_error(format!(
                            "Codex turn timed out after 600s: {detail}"
                        )));
                        return;
                    }
                    Ok(Ok(Some(line))) => line,
                    Ok(Ok(None)) => break,
                    Ok(Err(e)) => {
                        yield Err(codex_error(format!("Could not read Codex output: {e}")));
                        return;
                    }
                };
                let event: serde_json::Value = match serde_json::from_str(line.trim()) {
                    Ok(value) => value,
                    Err(_) => {
                        yield Err(codex_error(format!("Codex CLI emitted non-JSON output: {}", line.chars().take(200).collect::<String>())));
                        return;
                    }
                };
                match event["type"].as_str().unwrap_or("") {
                    "item.completed" | "item.updated" => {
                        let item = &event["item"];
                        match item["type"].as_str().unwrap_or("") {
                            "agent_message" => {
                                if let Some(text) = item["text"].as_str() {
                                    let id = item["id"].as_str().unwrap_or("message").to_string();
                                    let previous = seen.get(&id).cloned().unwrap_or_default();
                                    let delta = if text.starts_with(&previous) {
                                        &text[previous.len()..]
                                    } else if event["type"] == "item.completed" {
                                        text
                                    } else {
                                        ""
                                    };
                                    if !delta.is_empty() {
                                        yield Ok(StreamChunk::TextDelta(delta.to_string()));
                                    }
                                    seen.insert(id, text.to_string());
                                }
                            }
                            "reasoning" if event["type"] == "item.completed" => {
                                if let Some(text) = item["text"].as_str().filter(|t| !t.is_empty()) {
                                    yield Ok(StreamChunk::ThinkingDelta(text.to_string()));
                                }
                            }
                            _ => {}
                        }
                    }
                    "turn.completed" => {
                        let usage = &event["usage"];
                        yield Ok(StreamChunk::Usage {
                            input_tokens: usage["input_tokens"].as_u64().unwrap_or(0),
                            output_tokens: usage["output_tokens"].as_u64().unwrap_or(0),
                        });
                        yield Ok(StreamChunk::Done);
                        done = true;
                    }
                    "error" => {
                        let message = event["message"]
                            .as_str()
                            .or_else(|| event["error"]["message"].as_str())
                            .unwrap_or("Codex reported an unknown error");
                        last_error = Some(message.to_string());
                    }
                    "turn.failed" => {
                        let message = event["message"]
                            .as_str()
                            .or_else(|| event["error"]["message"].as_str())
                            .or(last_error.as_deref())
                            .unwrap_or("Codex turn failed");
                        yield Err(codex_error(message.to_string()));
                        return;
                    }
                    _ => {}
                }
            }
            let status = child.wait().await;
            let stderr_tail = stderr_task.await.unwrap_or_default();
            let status_text = match &status {
                Ok(status) => status.to_string(),
                Err(e) => format!("wait failed: {e}"),
            };
            if !done {
                let mut detail = last_error.clone().unwrap_or_default();
                let tail = stderr_tail.trim();
                if !tail.is_empty() {
                    if !detail.is_empty() {
                        detail.push_str(" | ");
                    }
                    detail.push_str(tail);
                }
                yield Err(codex_error(format!(
                    "Codex CLI ended ({status_text}) without a completed turn: {detail}"
                )));
                return;
            }
            if !status.map(|s| s.success()).unwrap_or(false) {
                yield Err(codex_error(format!(
                    "Codex CLI exited with {status_text}: {}",
                    stderr_tail.trim()
                )));
            }
        }))
    }
    fn provider_name(&self) -> &str {
        "codex"
    }
    fn model_id(&self) -> &str {
        &self.model_id
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn prompt_serializes_roles_and_tool_activity() {
        let messages = vec![
            ChatMessage::user("hello"),
            ChatMessage::assistant("hi there"),
            ChatMessage::tool_result("t1", "42"),
        ];
        let prompt = build_prompt("Be brief.", &messages).unwrap();
        assert!(prompt.starts_with("Be brief.\n\n"));
        assert!(prompt.contains("User: hello"));
        assert!(prompt.contains("Assistant: hi there"));
        assert!(prompt.contains("[tool result t1: 42]"));
    }
    #[test]
    fn images_and_empty_conversations_fail_honestly() {
        let image = ChatMessage {
            content: vec![ContentBlock::Image {
                url: None,
                media_type: Some("image/png".into()),
                base64: Some("AAAA".into()),
            }],
            ..ChatMessage::user("")
        };
        assert!(build_prompt("", &[image]).is_err());
        assert!(build_prompt("", &[]).is_err());
    }
}
