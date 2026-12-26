//! Long-term memory tool for the agent.

use crate::tools::AgentTool;
use async_trait::async_trait;
use serde::Deserialize;
use waseemos_memory::SearchEngine;
use waseemos_types::message::{ContentBlock, MessageRole};
use waseemos_types::session::SessionState;
use waseemos_types::tool::{ToolCall, ToolDefinition, ToolResult};
use waseemos_types::WaseemError;

pub struct MemoryTool {
    engine: std::sync::Arc<tokio::sync::OnceCell<std::sync::Arc<SearchEngine>>>,
    path: std::path::PathBuf,
}

fn user_explicitly_requested_memory_clear(session: &SessionState) -> bool {
    let Some(message) = session
        .messages
        .iter()
        .rev()
        .find(|message| message.role == MessageRole::User)
    else {
        return false;
    };
    let text = message
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    let normalized = text.trim_matches(|character: char| {
        character.is_ascii_whitespace() || character.is_ascii_punctuation()
    });
    matches!(
        normalized,
        "clear memory"
            | "clear all memory"
            | "please clear memory"
            | "please clear all memory"
            | "delete all memory"
            | "please delete all memory"
            | "erase all memory"
            | "please erase all memory"
    )
}

impl MemoryTool {
    pub fn new() -> Result<Self, WaseemError> {
        let path = waseemos_config::paths::waseemos_home().join("memory");
        Self::at_path(path)
    }
    pub fn at_path(path: std::path::PathBuf) -> Result<Self, WaseemError> {
        Ok(Self {
            engine: std::sync::Arc::new(tokio::sync::OnceCell::new()),
            path,
        })
    }
}

#[derive(Deserialize)]
struct MemoryArgs {
    query: Option<String>,
    action: Option<String>,
}

#[async_trait]
impl AgentTool for MemoryTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "memory".to_string(),
            description: "Search or store text in persistent keyword BM25 memory shared across all sessions in this workspace (not vector semantic memory). action='search' (default) or 'recall' returns up to 5 distinct matching notes with their stored time and session. action='index' stores the 'query' text once for future searches. action='clear' deletes every persistent memory note and requires explicit user authorization for that destructive action. Conversations are NOT saved automatically: call with action='index' to remember something. Notes are limited to 64 KiB."
                .to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "For search/recall: plain keywords to match (punctuation is ignored; multiple words must all appear). For action='index': the exact text note to store (1 byte..=64 KiB)."
                    },
                    "action": {
                        "type": "string",
                        "enum": ["search", "recall", "index", "clear"],
                        "default": "search",
                        "description": "'search' (default) and 'recall' find up to 5 distinct notes; 'index' stores 'query' without duplicate notes; 'clear' deletes all persistent memory and needs explicit user authorization."
                    }
                },
                "required": []
            }),
        }
    }

    async fn execute(
        &self,
        call: &ToolCall,
        session: &mut SessionState,
    ) -> Result<ToolResult, WaseemError> {
        let args: MemoryArgs = serde_json::from_value(call.input.clone())
            .map_err(|e| WaseemError::Config(format!("Invalid memory arguments: {}", e)))?;

        let action = args.action.as_deref().unwrap_or("search");
        if action == "clear" && !user_explicitly_requested_memory_clear(session) {
            return Ok(ToolResult::error(
                &call.id,
                "Clearing persistent memory requires an explicit user request in the current message.",
            ));
        }

        let path = self.path.clone();
        let query = args.query.unwrap_or_default();
        let engine = self
            .engine
            .get_or_try_init(|| async move {
                tokio::task::spawn_blocking(move || {
                    SearchEngine::new(path).map(std::sync::Arc::new)
                })
                .await
                .map_err(|e| WaseemError::Agent(e.to_string()))?
            })
            .await?
            .clone();
        let session_id = session.key.canonical();
        let call_id = call.id.clone();
        tokio::task::spawn_blocking(move || {
            let action = args.action.as_deref().unwrap_or("search");
            let results = match action {
                "search" | "recall" => engine.search_hits(&query, 5)?,
                "index" => {
                    engine.index_message(&query, &session_id)?;
                    return Ok(ToolResult::success(&call_id, "Memory stored"));
                }
                "clear" => {
                    engine.clear()?;
                    return Ok(ToolResult::success(&call_id, "Persistent memory cleared"));
                }
                other => {
                    return Ok(ToolResult::error(
                        &call_id,
                        format!(
                            "Unknown memory action: {other}. Use 'search', 'recall', 'index' or 'clear'."
                        ),
                    ))
                }
            };
            let output = if results.is_empty() {
                "No relevant information found in memory.".to_string()
            } else {
                results
                    .into_iter()
                    .map(|hit| {
                        let time = chrono::DateTime::from_timestamp(hit.timestamp, 0)
                            .map(|dt| dt.to_rfc3339())
                            .unwrap_or_else(|| hit.timestamp.to_string());
                        format!("[{time} | session: {}] {}", hit.session_id, hit.body)
                    })
                    .collect::<Vec<_>>()
                    .join("\n---\n")
            };
            Ok(ToolResult::success(&call_id, output))
        })
        .await
        .map_err(|error| WaseemError::Agent(format!("Memory worker failed: {error}")))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use waseemos_types::channel::ChannelKind;
    use waseemos_types::session::SessionKey;

    fn tool_call(name_action: &str, query: &str) -> ToolCall {
        ToolCall {
            id: "m-test".into(),
            name: "memory".into(),
            input: serde_json::json!({"action": name_action, "query": query}),
            thought_signature: None,
        }
    }

    #[test]
    fn description_and_schema_advertise_index_search_recall_truthfully() {
        let tool = MemoryTool::at_path(std::path::PathBuf::from("unused-memory-test-dir")).unwrap();
        let def = tool.definition();
        assert!(def.description.contains("index"), "{}", def.description);
        assert!(def.description.contains("shared across all sessions"));
        assert!(def.description.contains("BM25"));
        assert!(!def.description.to_lowercase().contains("semantic memory,"));
        let actions: Vec<&str> = def.input_schema["properties"]["action"]["enum"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap())
            .collect();
        assert_eq!(actions, vec!["search", "recall", "index", "clear"]);
        assert_eq!(
            def.input_schema["properties"]["action"]["default"],
            "search"
        );
    }

    #[tokio::test]
    async fn tool_index_then_immediate_search_dedups_and_shows_provenance() {
        let dir = tempfile::tempdir().unwrap();
        let tool = MemoryTool::at_path(dir.path().join("memory")).unwrap();
        let mut session_a = SessionState::new(SessionKey::main(ChannelKind::Telegram, "alice"));
        let mut session_b = SessionState::new(SessionKey::main(ChannelKind::Discord, "bob"));

        let before = tool
            .execute(&tool_call("search", "freeze"), &mut session_b)
            .await
            .unwrap();
        assert_eq!(before.content, "No relevant information found in memory.");

        for _ in 0..5 {
            let stored = tool
                .execute(
                    &tool_call("index", "release freeze is Friday"),
                    &mut session_a,
                )
                .await
                .unwrap();
            assert!(!stored.is_error, "{}", stored.content);
            assert_eq!(stored.content, "Memory stored");
        }
        // Immediate search from a different session (no sleep) sees one hit
        // with provenance.
        let found = tool
            .execute(&tool_call("search", "release freeze"), &mut session_b)
            .await
            .unwrap();
        assert!(!found.is_error, "{}", found.content);
        assert_eq!(
            found.content.matches("release freeze is Friday").count(),
            1,
            "{}",
            found.content
        );
        assert!(
            found.content.contains(&session_a.key.canonical()),
            "{}",
            found.content
        );
        assert!(found.content.contains("session: "), "{}", found.content);

        let unknown = tool
            .execute(&tool_call("bogus", "x"), &mut session_a)
            .await
            .unwrap();
        assert!(unknown.is_error);
        assert!(
            unknown.content.contains("Unknown memory action"),
            "{}",
            unknown.content
        );
    }

    #[tokio::test]
    async fn clear_requires_current_user_request_and_deletes_persistent_notes() {
        let dir = tempfile::tempdir().unwrap();
        let tool = MemoryTool::at_path(dir.path().join("memory")).unwrap();
        let mut session = SessionState::new(SessionKey::main(ChannelKind::Telegram, "alice"));
        tool.execute(&tool_call("index", "private note to clear"), &mut session)
            .await
            .unwrap();

        let denied = tool
            .execute(&tool_call("clear", ""), &mut session)
            .await
            .unwrap();
        assert!(denied.is_error);
        assert!(denied.content.contains("explicit user request"));

        session
            .messages
            .push(waseemos_types::message::ChatMessage::user(
                "Do not clear all memory.",
            ));
        let negated = tool
            .execute(&tool_call("clear", ""), &mut session)
            .await
            .unwrap();
        assert!(negated.is_error, "negated request authorized a clear");

        session
            .messages
            .push(waseemos_types::message::ChatMessage::user(
                "Please clear all memory.",
            ));
        let cleared = tool
            .execute(&tool_call("clear", ""), &mut session)
            .await
            .unwrap();
        assert!(!cleared.is_error, "{}", cleared.content);
        assert_eq!(cleared.content, "Persistent memory cleared");

        let found = tool
            .execute(&tool_call("search", "private note"), &mut session)
            .await
            .unwrap();
        assert_eq!(found.content, "No relevant information found in memory.");
    }
}
