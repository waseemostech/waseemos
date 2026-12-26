//! Retain whole conversation turns without orphaning tool results or inventing summaries.
use waseemos_types::{
    message::{ChatMessage, MessageRole},
    WaseemError,
};
pub struct Compaction;
impl Compaction {
    /// Keep system messages and the newest whole turns within a message-count budget.
    /// An indivisible newest turn that cannot fit is an error, not a partial tool history.
    pub fn compact_history(
        messages: &[ChatMessage],
        max_messages: usize,
    ) -> Result<Vec<ChatMessage>, WaseemError> {
        if messages.len() <= max_messages {
            return Ok(messages.to_vec());
        }
        let mut compacted: Vec<_> = messages
            .iter()
            .filter(|message| message.role == MessageRole::System)
            .cloned()
            .collect();
        let mut remaining = max_messages.checked_sub(compacted.len()).ok_or_else(|| {
            WaseemError::Agent("System messages exceed the compaction budget".into())
        })?;
        let mut turns: Vec<Vec<&ChatMessage>> = Vec::new();
        for message in messages
            .iter()
            .filter(|message| message.role != MessageRole::System)
        {
            if message.role == MessageRole::User || turns.is_empty() {
                turns.push(Vec::new());
            }
            turns
                .last_mut()
                .expect("a turn was initialized")
                .push(message);
        }
        let mut start = turns.len();
        for (index, turn) in turns.iter().enumerate().rev() {
            if turn.len() > remaining {
                if index + 1 == turns.len() {
                    return Err(WaseemError::Agent(
                        "Newest conversation turn does not fit the compaction budget".into(),
                    ));
                }
                break;
            }
            remaining -= turn.len();
            start = index;
        }
        compacted.extend(
            turns[start..]
                .iter()
                .flat_map(|turn| turn.iter().map(|message| (*message).clone())),
        );
        Ok(compacted)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use waseemos_types::message::ContentBlock;
    #[test]
    fn complete_tool_turns_are_kept_together_or_rejected() {
        let mut call = ChatMessage::assistant("");
        call.content = vec![ContentBlock::ToolUse {
            id: "call_1".into(),
            name: "read".into(),
            input: serde_json::json!({"path":"real.txt"}),
            thought_signature: None,
        }];
        let history = vec![
            ChatMessage::system("system"),
            ChatMessage::user("old"),
            ChatMessage::assistant("old answer"),
            ChatMessage::user("read the file"),
            call,
            ChatMessage::tool_result("call_1", "actual tool payload"),
            ChatMessage::assistant("new answer"),
        ];
        let compacted = Compaction::compact_history(&history, 5).unwrap();
        assert_eq!(compacted.len(), 5);
        assert_eq!(compacted[1].text_content(), "read the file");
        assert!(matches!(&compacted[2].content[0],ContentBlock::ToolUse {id,..} if id=="call_1"));
        assert!(
            matches!(&compacted[3].content[0],ContentBlock::ToolResult {tool_use_id,..} if tool_use_id=="call_1")
        );
        assert!(Compaction::compact_history(&history, 3).is_err());
        assert!(Compaction::compact_history(&[ChatMessage::system("system")], 0).is_err());
    }
}
