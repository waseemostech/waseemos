//! Request-only history compaction that retains complete conversation turns.
use waseemos_types::{
    message::{ChatMessage, MessageRole},
    WaseemError,
};

pub struct Compaction;

impl Compaction {
    /// Keep system messages and the newest complete turns within a message-count budget.
    ///
    /// This compatibility helper is also used by the cron session-size guard.
    /// An indivisible newest turn that cannot fit is reported instead of split.
    pub fn compact_history(
        messages: &[ChatMessage],
        max_messages: usize,
    ) -> Result<Vec<ChatMessage>, WaseemError> {
        if messages.len() <= max_messages {
            return Ok(messages.to_vec());
        }

        let systems: Vec<_> = messages
            .iter()
            .filter(|message| message.role == MessageRole::System)
            .cloned()
            .collect();
        let mut remaining = max_messages.checked_sub(systems.len()).ok_or_else(|| {
            WaseemError::Agent("System messages exceed the compaction budget".into())
        })?;
        let turns = Self::turns(messages);
        let mut first_kept = turns.len();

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
            first_kept = index;
        }

        let mut compacted = systems;
        compacted.extend(
            turns[first_kept..]
                .iter()
                .flatten()
                .map(|index| messages[*index].clone()),
        );
        Ok(compacted)
    }

    /// Keep the newest complete turns that fit a byte-based approximate token budget.
    ///
    /// The same bytes/4 estimate as `ContextWindowGuard` is applied to the full
    /// serialized history array, including JSON separators and array delimiters.
    /// The durable session is never modified; this returns the request copy only.
    pub fn compact_history_to_budget(
        messages: &[ChatMessage],
        max_tokens: usize,
    ) -> Result<Vec<ChatMessage>, WaseemError> {
        let serialized_lengths = messages
            .iter()
            .map(|message| serde_json::to_vec(message).map(|json| json.len()))
            .collect::<Result<Vec<_>, _>>()?;
        let total_bytes = history_bytes(&serialized_lengths);
        let max_bytes = max_tokens.saturating_mul(4);
        if total_bytes <= max_bytes {
            return Ok(messages.to_vec());
        }

        let system_indices: Vec<_> = messages
            .iter()
            .enumerate()
            .filter_map(|(index, message)| (message.role == MessageRole::System).then_some(index))
            .collect();
        let system_bytes = selected_bytes(&serialized_lengths, &system_indices);
        let mut selected_count = system_indices.len();
        if history_bytes_from_cost(system_bytes, selected_count) > max_bytes {
            return Err(WaseemError::Agent(
                "System messages exceed the approximate context budget".into(),
            ));
        }
        let mut kept_message_bytes = system_bytes;
        let turns = Self::turns(messages);
        let mut first_kept = turns.len();

        for (index, turn) in turns.iter().enumerate().rev() {
            let candidate_bytes =
                kept_message_bytes.saturating_add(selected_bytes(&serialized_lengths, turn));
            let candidate_count = selected_count.saturating_add(turn.len());
            if history_bytes_from_cost(candidate_bytes, candidate_count) > max_bytes {
                if index + 1 == turns.len() {
                    return Err(WaseemError::Agent(
                        "Newest conversation turn does not fit the approximate context budget"
                            .into(),
                    ));
                }
                break;
            }
            kept_message_bytes = candidate_bytes;
            selected_count = candidate_count;
            first_kept = index;
        }

        let mut compacted: Vec<_> = messages
            .iter()
            .filter(|message| message.role == MessageRole::System)
            .cloned()
            .collect();
        compacted.extend(
            turns[first_kept..]
                .iter()
                .flatten()
                .map(|index| messages[*index].clone()),
        );
        if history_bytes_from_messages(&compacted)? > max_bytes {
            return Err(WaseemError::Agent(
                "Compacted history still exceeds the approximate context budget".into(),
            ));
        }
        Ok(compacted)
    }

    fn turns(messages: &[ChatMessage]) -> Vec<Vec<usize>> {
        let mut turns: Vec<Vec<usize>> = Vec::new();
        for (index, message) in messages.iter().enumerate() {
            if message.role == MessageRole::System {
                continue;
            }
            if message.role == MessageRole::User || turns.is_empty() {
                turns.push(Vec::new());
            }
            turns
                .last_mut()
                .expect("a turn was initialized")
                .push(index);
        }
        turns
    }
}

fn selected_bytes(lengths: &[usize], indices: &[usize]) -> usize {
    indices
        .iter()
        .fold(0usize, |total, index| total.saturating_add(lengths[*index]))
}

fn history_bytes(lengths: &[usize]) -> usize {
    if lengths.is_empty() {
        2
    } else {
        lengths
            .iter()
            .fold(0usize, |total, len| total.saturating_add(*len))
            .saturating_add(lengths.len() - 1)
            .saturating_add(2)
    }
}

fn history_bytes_from_cost(message_bytes: usize, message_count: usize) -> usize {
    if message_count == 0 {
        2
    } else {
        message_bytes
            .saturating_add(message_count - 1)
            .saturating_add(2)
    }
}

fn history_bytes_from_messages(messages: &[ChatMessage]) -> Result<usize, WaseemError> {
    let lengths = messages
        .iter()
        .map(|message| serde_json::to_vec(message).map(|json| json.len()))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(history_bytes(&lengths))
}

#[cfg(test)]
mod tests {
    use super::*;
    use waseemos_types::message::ContentBlock;

    #[test]
    fn count_compaction_keeps_tool_turns_whole_or_rejects() {
        let history = history_with_tool_turn();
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

    #[test]
    fn token_budget_keeps_complete_newest_turn_and_respects_serialized_size() {
        let history = vec![
            ChatMessage::system("system"),
            ChatMessage::user("old".repeat(100)),
            ChatMessage::assistant("old result".repeat(100)),
            ChatMessage::user("current"),
            ChatMessage::assistant("answer"),
        ];
        let mut newest = vec![history[0].clone()];
        newest.extend_from_slice(&history[3..]);
        let newest_bytes = history_bytes_from_messages(&newest).unwrap();
        let budget = newest_bytes.div_ceil(4);
        let compacted = Compaction::compact_history_to_budget(&history, budget).unwrap();
        assert_eq!(compacted.len(), 3);
        assert_eq!(compacted[1].text_content(), "current");
        assert!(history_bytes_from_messages(&compacted).unwrap() <= budget * 4);
        assert_eq!(
            history.len(),
            5,
            "request compaction must not mutate durable history"
        );
    }

    #[test]
    fn token_budget_rejects_an_indivisible_newest_turn_and_preserves_system_messages() {
        let history = vec![
            ChatMessage::system("instructions"),
            ChatMessage::user("old"),
            ChatMessage::assistant("answer"),
            ChatMessage::user("current".repeat(100)),
            ChatMessage::assistant("answer".repeat(100)),
        ];
        assert!(Compaction::compact_history_to_budget(&history, 20).is_err());
        assert!(Compaction::compact_history_to_budget(&history, 1).is_err());
        let within_budget = Compaction::compact_history_to_budget(&history, 1000).unwrap();
        assert_eq!(within_budget.len(), history.len());
    }

    fn history_with_tool_turn() -> Vec<ChatMessage> {
        let mut call = ChatMessage::assistant("");
        call.content = vec![ContentBlock::ToolUse {
            id: "call_1".into(),
            name: "read".into(),
            input: serde_json::json!({"path":"real.txt"}),
            thought_signature: None,
        }];
        vec![
            ChatMessage::system("system"),
            ChatMessage::user("old"),
            ChatMessage::assistant("old answer"),
            ChatMessage::user("read the file"),
            call,
            ChatMessage::tool_result("call_1", "actual tool payload"),
            ChatMessage::assistant("new answer"),
        ]
    }
}
