//! Long-term memory tool for the agent.

use crate::tools::AgentTool;
use async_trait::async_trait;
use serde::Deserialize;
use waseemos_memory::SearchEngine;
use waseemos_types::session::SessionState;
use waseemos_types::tool::{ToolCall, ToolDefinition, ToolResult};
use waseemos_types::WaseemError;

pub struct MemoryTool {
    engine: std::sync::Arc<tokio::sync::OnceCell<std::sync::Arc<SearchEngine>>>,
    path: std::path::PathBuf,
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
    query: String,
    action: Option<String>,
}

#[async_trait]
impl AgentTool for MemoryTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "memory".to_string(),
            description: "Search or store text in persistent keyword BM25 memory shared across all sessions in this workspace (not vector semantic memory). action='search' (default) or 'recall' returns up to 5 distinct matching notes with their stored time and session. action='index' stores the 'query' text for future searches. Conversations are NOT saved automatically: call with action='index' to remember something. Notes are limited to 64 KiB."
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
                        "enum": ["search", "recall", "index"],
                        "default": "search",
                        "description": "'search' (default) and 'recall' find up to 5 distinct notes; 'index' stores 'query' as a new note."
                    }
                },
                "required": ["query"]
            }),
        }
    }

    async fn execute(
        &self,
        call: &ToolCall,
        _session: &mut SessionState,
    ) -> Result<ToolResult, WaseemError> {
        let args: MemoryArgs = serde_json::from_value(call.input.clone())
            .map_err(|e| WaseemError::Config(format!("Invalid memory arguments: {}", e)))?;

        let path = self.path.clone();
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
        let session_id = _session.key.canonical();
        let call_id = call.id.clone();
        tokio::task::spawn_blocking(move || {
            let action = args.action.as_deref().unwrap_or("search");
            let results = match action {
                "search" | "recall" => engine.search_hits(&args.query, 5)?,
                "index" => {
                    engine.index_message(&args.query, &session_id)?;
                    return Ok(ToolResult::success(&call_id, "Memory stored"));
                }
                other => {
                    return Ok(ToolResult::error(
                        &call_id,
                        format!(
                            "Unknown memory action: {other}. Use 'search', 'recall' or 'index'."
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
        assert_eq!(actions, vec!["search", "recall", "index"]);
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
}
