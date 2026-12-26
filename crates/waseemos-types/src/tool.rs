//! Tool definitions, tool calls, and tool results.

use serde::{Deserialize, Serialize};

/// A tool definition describing a callable tool for the AI model.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDefinition {
    /// Tool name (e.g., "bash", "read_file", "browser_navigate").
    pub name: String,
    /// Human-readable description.
    pub description: String,
    /// JSON Schema for the tool's input parameters.
    pub input_schema: serde_json::Value,
}

/// A tool call requested by the AI model.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {
    /// Unique ID for this tool invocation.
    pub id: String,
    /// Name of the tool to call.
    pub name: String,
    /// Input arguments (JSON object).
    pub input: serde_json::Value,
    /// Opaque Gemini signature returned with this exact function call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thought_signature: Option<String>,
}

/// Result of executing a tool.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolResult {
    /// ID matching the original tool call.
    pub tool_use_id: String,
    /// Output content (text).
    pub content: String,
    /// Whether the tool execution resulted in an error.
    #[serde(default)]
    pub is_error: bool,
}

impl ToolResult {
    /// Create a successful tool result.
    pub fn success(tool_use_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            tool_use_id: tool_use_id.into(),
            content: content.into(),
            is_error: false,
        }
    }

    /// Create an error tool result.
    pub fn error(tool_use_id: impl Into<String>, error: impl Into<String>) -> Self {
        Self {
            tool_use_id: tool_use_id.into(),
            content: error.into(),
            is_error: true,
        }
    }
}

/// Tool execution policy — which tools are allowed/denied.
///
/// Matching is exact-name or the literal `"*"` wildcard only; patterns such as
/// `"file_*"` are **not** globs. `deny` always wins over `allow`, and an empty
/// `allow` list allows every tool not denied. This is the single policy type
/// used by `ToolRegistry` (`W-P1-02`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ToolPolicy {
    /// Allowlist of exact tool names or `"*"`. Empty = all allowed.
    #[serde(default)]
    pub allow: Vec<String>,
    /// Denylist of exact tool names or `"*"`. Takes precedence over allow.
    #[serde(default)]
    pub deny: Vec<String>,
}

impl ToolPolicy {
    /// Check whether a tool is allowed by this policy.
    pub fn is_allowed(&self, tool_name: &str) -> bool {
        // Deny always wins, including a literal "*" deny-all entry.
        if self
            .deny
            .iter()
            .any(|pattern| pattern == "*" || pattern == tool_name)
        {
            return false;
        }
        // If allowlist is empty, everything (not denied) is allowed.
        if self.allow.is_empty() {
            return true;
        }
        self.allow
            .iter()
            .any(|pattern| pattern == "*" || pattern == tool_name)
    }
}

/// Streaming chunk from an AI provider during tool/text generation.
#[derive(Debug, Clone)]
pub enum StreamChunk {
    /// Incremental text content.
    TextDelta(String),
    /// A complete tool call (accumulated from deltas).
    ToolCall(ToolCall),
    /// Thinking/reasoning content.
    ThinkingDelta(String),
    /// Complete signature for the preceding thinking block.
    ThinkingSignature(String),
    /// Complete encrypted reasoning for a stateless OpenAI continuation.
    ReasoningItem(crate::message::OpenAiReasoningItem),
    /// Opaque Anthropic reasoning block that must be replayed unchanged.
    RedactedThinking(String),
    /// Usage statistics.
    Usage {
        input_tokens: u64,
        output_tokens: u64,
    },
    /// Stream is done.
    Done,
    /// Error during streaming.
    Error(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_policy_default_allows_all() {
        let policy = ToolPolicy::default();
        assert!(policy.is_allowed("bash"));
        assert!(policy.is_allowed("anything"));
    }

    #[test]
    fn tool_policy_deny_overrides_allow() {
        let policy = ToolPolicy {
            allow: vec!["bash".into(), "read_file".into()],
            deny: vec!["bash".into()],
        };
        assert!(!policy.is_allowed("bash"));
        assert!(policy.is_allowed("read_file"));
        assert!(!policy.is_allowed("unknown"));
    }

    #[test]
    fn tool_policy_star_is_wildcard_and_other_patterns_are_literal() {
        let star_allow = ToolPolicy {
            allow: vec!["*".into()],
            deny: vec![],
        };
        assert!(star_allow.is_allowed("bash"));
        assert!(star_allow.is_allowed("anything"));

        let star_deny = ToolPolicy {
            allow: vec!["*".into()],
            deny: vec!["*".into()],
        };
        assert!(!star_deny.is_allowed("bash"));
        assert!(!star_deny.is_allowed("anything"));

        let deny_one = ToolPolicy {
            allow: vec!["*".into()],
            deny: vec!["bash".into()],
        };
        assert!(!deny_one.is_allowed("bash"));
        assert!(deny_one.is_allowed("read"));

        // "file_*" is a literal tool name, not a glob pattern.
        let literal_allow = ToolPolicy {
            allow: vec!["file_*".into()],
            deny: vec![],
        };
        assert!(literal_allow.is_allowed("file_*"));
        assert!(!literal_allow.is_allowed("file_read"));

        let literal_deny = ToolPolicy {
            allow: vec![],
            deny: vec!["file_*".into()],
        };
        assert!(literal_deny.is_allowed("file_read"));
        assert!(!literal_deny.is_allowed("file_*"));
    }

    #[test]
    fn tool_result_helpers() {
        let ok = ToolResult::success("id-1", "output data");
        assert!(!ok.is_error);

        let err = ToolResult::error("id-2", "command failed");
        assert!(err.is_error);
    }
}
