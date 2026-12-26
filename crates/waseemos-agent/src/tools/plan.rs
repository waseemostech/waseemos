//! Persistent progress claims linked to prior successful tool calls.
use super::AgentTool;
use async_trait::async_trait;
use serde_json::json;
use waseemos_types::{
    message::ContentBlock,
    session::{PlanStatus, PlanStep, SessionState, WorkPlan},
    tool::{ToolCall, ToolDefinition, ToolResult},
    WaseemError,
};
pub struct PlanTool;
#[async_trait]
impl AgentTool for PlanTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition { name:"plan".into(),description:"Read or replace this session's saved work plan. At most one step in_progress. Completed steps require evidence IDs of successful non-plan tool results in this session; progress remains the agent's claim, not independent test certification.".into(),input_schema:json!({"type":"object","properties":{"steps":{"type":"array","minItems":1,"maxItems":20,"items":{"type":"object","properties":{"description":{"type":"string"},"status":{"enum":["pending","in_progress","complete"]},"evidence":{"type":"array","items":{"type":"string"}}},"required":["description","status"]}}}}) }
    }
    async fn execute(
        &self,
        call: &ToolCall,
        session: &mut SessionState,
    ) -> Result<ToolResult, WaseemError> {
        if let Some(value) = call.input.get("steps") {
            let steps: Vec<PlanStep> = serde_json::from_value(value.clone())?;
            if steps.is_empty()
                || steps.len() > 20
                || steps
                    .iter()
                    .filter(|s| s.status == PlanStatus::InProgress)
                    .count()
                    > 1
                || steps.iter().any(|s| {
                    s.description.trim().is_empty()
                        || s.description.len() > 1000
                        || s.evidence.len() > 20
                })
            {
                return Ok(ToolResult::error(&call.id,"Use 1..20 short steps, at most one in_progress, and at most 20 evidence IDs per step"));
            }
            let non_plan: std::collections::HashSet<_> = session
                .messages
                .iter()
                .flat_map(|m| &m.tool_calls)
                .filter(|c| c.name != "plan")
                .map(|c| c.id.as_str())
                .collect();
            let success: std::collections::HashSet<_> = session
                .messages
                .iter()
                .flat_map(|m| &m.content)
                .filter_map(|b| match b {
                    ContentBlock::ToolResult {
                        tool_use_id,
                        is_error: false,
                        ..
                    } if non_plan.contains(tool_use_id.as_str()) => Some(tool_use_id.as_str()),
                    _ => None,
                })
                .collect();
            if steps.iter().any(|s| {
                (s.status == PlanStatus::Complete && s.evidence.is_empty())
                    || s.evidence.iter().any(|id| !success.contains(id.as_str()))
            }) {
                return Ok(ToolResult::error(&call.id,"Every evidence ID must reference a successful non-plan tool call in this session; completed steps need evidence"));
            }
            session.work_plan = Some(WorkPlan {
                steps,
                updated_at: chrono::Utc::now(),
            });
        }
        Ok(ToolResult::success(
            &call.id,
            serde_json::to_string(&session.work_plan)?,
        ))
    }
}
