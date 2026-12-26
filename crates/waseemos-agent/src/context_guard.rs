use waseemos_types::message::ChatMessage;
use waseemos_types::WaseemError;

/// Request-only compaction; durable history is never discarded. Whole turns retain
/// paired tool calls/results and provider-owned reasoning continuation data.
pub fn budget_history(
    system: &str,
    tools: &[waseemos_types::tool::ToolDefinition],
    messages: &[ChatMessage],
    max_tokens: usize,
) -> Result<Vec<ChatMessage>, WaseemError> {
    let overhead = ContextWindowGuard::estimate_tokens(system)
        .saturating_add(ContextWindowGuard::estimate_tokens(&serde_json::to_string(
            tools,
        )?))
        .saturating_add(256);
    let available = max_tokens.checked_sub(overhead).filter(|n|*n>0).ok_or_else(||WaseemError::Agent("System prompt and tool schemas exceed the approximate input budget; raise agent.context_tokens or reduce workspace instructions".into()))?;
    let guard = ContextWindowGuard::new(available);
    let mut request = messages.to_vec();
    while guard.check_capacity(&request).is_err() {
        request = crate::compaction::Compaction::compact_history(
            &request,
            request.len().saturating_sub(1),
        )?;
    }
    Ok(request)
}

pub struct ContextWindowGuard {
    max_tokens: usize,
}

impl ContextWindowGuard {
    pub fn new(max_tokens: usize) -> Self {
        Self { max_tokens }
    }

    /// Byte-based heuristic for budgeting only; this is not model-tokenizer usage.
    pub fn estimate_tokens(text: &str) -> usize {
        // Simple heuristic: 1 token ~= 4 chars for English tasks typically
        text.len().div_ceil(4)
    }

    /// Check a configured approximate budget, including tool arguments and results.
    pub fn check_capacity(&self, messages: &[ChatMessage]) -> Result<(), WaseemError> {
        let mut total: usize = 0;
        for msg in messages {
            total = total.saturating_add(Self::estimate_tokens(&serde_json::to_string(msg)?));
        }

        if total > self.max_tokens {
            Err(WaseemError::Agent(format!(
                "Approximate context budget exceeded: {} > {}",
                total, self.max_tokens
            )))
        } else {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tool_payloads_count_toward_the_approximate_budget() {
        let payload = ChatMessage::tool_result("call_1", "x".repeat(1024));
        assert!(ContextWindowGuard::new(64)
            .check_capacity(&[payload])
            .is_err());
        assert_eq!(ContextWindowGuard::estimate_tokens("a"), 1);
        assert_eq!(ContextWindowGuard::estimate_tokens(""), 0);
    }
}
