//! Chat message types used across the agent, gateway, and providers.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Role of a message in a conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MessageRole {
    System,
    User,
    Assistant,
    Tool,
}

/// A single chat message in a conversation history.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: MessageRole,
    pub content: Vec<ContentBlock>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<crate::tool::ToolCall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<chrono::DateTime<chrono::Utc>>,
}

/// Complete stateless Responses reasoning item, received from the actual provider.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenAiReasoningItem {
    pub id: String,
    pub summary: Vec<OpenAiReasoningSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encrypted_content: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum OpenAiReasoningSummary {
    SummaryText { text: String },
}

/// A content block within a message, including provider-owned continuation data.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ContentBlock {
    #[serde(rename = "text")]
    Text { text: String },

    #[serde(rename = "image")]
    Image {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base64: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        media_type: Option<String>,
    },

    #[serde(rename = "tool_use")]
    ToolUse {
        id: String,
        name: String,
        input: serde_json::Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thought_signature: Option<String>,
    },

    #[serde(rename = "tool_result")]
    ToolResult {
        tool_use_id: String,
        content: String,
        #[serde(default)]
        is_error: bool,
    },

    #[serde(rename = "openai_reasoning")]
    OpenAiReasoning { item: OpenAiReasoningItem },
    #[serde(rename = "redacted_thinking")]
    RedactedThinking { data: String },
    #[serde(rename = "thinking")]
    Thinking {
        thinking: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signature: Option<String>,
    },
}

impl ChatMessage {
    /// Create a user message with text content.
    pub fn user(text: impl Into<String>) -> Self {
        Self {
            role: MessageRole::User,
            content: vec![ContentBlock::Text { text: text.into() }],
            name: None,
            tool_call_id: None,
            tool_calls: Vec::new(),
            timestamp: Some(chrono::Utc::now()),
        }
    }

    /// Create an assistant message with text content.
    pub fn assistant(text: impl Into<String>) -> Self {
        Self {
            role: MessageRole::Assistant,
            content: vec![ContentBlock::Text { text: text.into() }],
            name: None,
            tool_call_id: None,
            tool_calls: Vec::new(),
            timestamp: Some(chrono::Utc::now()),
        }
    }

    /// Create a system message.
    pub fn system(text: impl Into<String>) -> Self {
        Self {
            role: MessageRole::System,
            content: vec![ContentBlock::Text { text: text.into() }],
            name: None,
            tool_call_id: None,
            tool_calls: Vec::new(),
            timestamp: Some(chrono::Utc::now()),
        }
    }

    /// Create a tool result message.
    pub fn tool_result(tool_use_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: MessageRole::Tool,
            content: vec![ContentBlock::ToolResult {
                tool_use_id: tool_use_id.into(),
                content: content.into(),
                is_error: false,
            }],
            name: None,
            tool_call_id: None,
            tool_calls: Vec::new(),
            timestamp: Some(chrono::Utc::now()),
        }
    }

    /// Create a tool error result message.
    pub fn tool_error(tool_use_id: impl Into<String>, error: impl Into<String>) -> Self {
        Self {
            role: MessageRole::Tool,
            content: vec![ContentBlock::ToolResult {
                tool_use_id: tool_use_id.into(),
                content: error.into(),
                is_error: true,
            }],
            name: None,
            tool_call_id: None,
            tool_calls: Vec::new(),
            timestamp: Some(chrono::Utc::now()),
        }
    }

    /// Extract all text content from this message.
    pub fn text_content(&self) -> String {
        self.content
            .iter()
            .filter_map(|block| match block {
                ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("")
    }

    /// Generate a unique message ID.
    pub fn new_id() -> String {
        Uuid::new_v4().to_string()
    }
}

/// Append synthetic error tool results for assistant `tool_use` blocks that
/// never received a matching `tool_result` (for example when a run future was
/// dropped mid-batch or the process exited during a tool call). Providers reject
/// orphaned tool calls, so stored history is closed before it is reused.
/// Returns the number of synthetic results appended.
pub fn close_orphaned_tool_calls(messages: &mut Vec<ChatMessage>, reason: &str) -> usize {
    use std::collections::HashSet;
    let mut pending: Vec<String> = Vec::new();
    let mut pending_set: HashSet<String> = HashSet::new();
    for message in messages.iter() {
        for block in &message.content {
            match block {
                ContentBlock::ToolUse { id, .. } => {
                    if pending_set.insert(id.clone()) {
                        pending.push(id.clone());
                    }
                }
                ContentBlock::ToolResult { tool_use_id, .. } if pending_set.remove(tool_use_id) => {
                    pending.retain(|id| id != tool_use_id);
                }
                _ => {}
            }
        }
    }
    let count = pending.len();
    for id in pending {
        messages.push(ChatMessage::tool_error(id, reason));
    }
    count
}

impl ContentBlock {
    /// Create a text content block.
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text { text: text.into() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_message_text_content() {
        let msg = ChatMessage::user("Hello, world!");
        assert_eq!(msg.text_content(), "Hello, world!");
        assert_eq!(msg.role, MessageRole::User);
    }

    #[test]
    fn tool_result_message() {
        let msg = ChatMessage::tool_result("call-123", "File contents here");
        assert_eq!(msg.role, MessageRole::Tool);
        match &msg.content[0] {
            ContentBlock::ToolResult {
                tool_use_id,
                content,
                is_error,
            } => {
                assert_eq!(tool_use_id, "call-123");
                assert_eq!(content, "File contents here");
                assert!(!is_error);
            }
            _ => panic!("Expected ToolResult"),
        }
    }

    #[test]
    fn message_serialization_roundtrip() {
        let msg = ChatMessage::assistant("Hello!");
        let json = serde_json::to_string(&msg).unwrap();
        let parsed: ChatMessage = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.text_content(), "Hello!");
    }

    #[test]
    fn thinking_block_serialization() {
        let block = ContentBlock::Thinking {
            thinking: "I am analyzing the request...".to_string(),
            signature: Some("sig-123".to_string()),
        };
        let json = serde_json::to_string(&block).unwrap();
        assert!(json.contains("\"type\":\"thinking\""));
        assert!(json.contains("sig-123"));
    }

    #[test]
    fn image_block_serialization() {
        let block = ContentBlock::Image {
            url: Some("http://example.com/a.png".to_string()),
            base64: None,
            media_type: None,
        };
        let json = serde_json::to_string(&block).unwrap();
        assert!(json.contains("\"type\":\"image\""));
        assert!(json.contains("http://example.com/a.png"));
    }
}
