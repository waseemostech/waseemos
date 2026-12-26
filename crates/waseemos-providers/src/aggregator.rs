//! Stateful assembly of streamed tool arguments.
use waseemos_types::{tool::ToolCall, WaseemError};
#[derive(Debug, Default)]
pub(crate) struct ToolCallAggregator {
    pub id: String,
    pub name: String,
    pub arguments: String,
}
impl ToolCallAggregator {
    pub fn finalize(self) -> Result<ToolCall, WaseemError> {
        if self.id.is_empty() || self.name.is_empty() {
            return Err(WaseemError::Provider {
                provider: "stream".into(),
                message: "Incomplete tool call identity".into(),
            });
        }
        let input = if self.arguments.is_empty() {
            serde_json::json!({})
        } else {
            serde_json::from_str(&self.arguments)?
        };
        if !input.is_object() {
            return Err(WaseemError::Provider {
                provider: "stream".into(),
                message: "Tool arguments must be a JSON object".into(),
            });
        }
        Ok(ToolCall {
            thought_signature: None,
            id: self.id,
            name: self.name,
            input,
        })
    }
}
