//! Native Windows desktop operations, constrained by Windows foreground/UIPI rules.
mod native;
use super::AgentTool;
use async_trait::async_trait;
use serde_json::json;
use std::path::PathBuf;
use waseemos_types::{
    session::SessionState,
    tool::{ToolCall, ToolDefinition, ToolResult},
    WaseemError,
};
pub struct DesktopTool {
    artifacts: PathBuf,
}
impl DesktopTool {
    pub fn new(artifacts: PathBuf) -> Self {
        Self { artifacts }
    }
}
#[async_trait]
impl AgentTool for DesktopTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition{name:"desktop".into(),description:"Use real Windows windows, mouse, keyboard and visible-window PNG capture under the current user. windows lists visible top-level handles/pids; inspect returns bounds and classic child-control labels (not a UI Automation tree). Other actions require window and pid from inspection. Keyboard and wheel require that exact window in foreground; Windows may reject focus or elevated-app input. A click may activate a visible target window; its absolute screen point must belong to that window, without another window overlapping it. type sends Unicode; key uses e.g. CTRL+A, ENTER, TAB, ALT+F4; scroll uses wheel notches. Screenshots save visible pixels, including any overlapping windows; a path does not give a text-only model vision. Never performs elevation.".into(),input_schema:json!({"type":"object","properties":{"action":{"enum":["windows","inspect","focus","click","type","key","scroll","screenshot"]},"window":{"type":"integer"},"pid":{"type":"integer"},"x":{"type":"integer"},"y":{"type":"integer"},"button":{"enum":["left","right"]},"text":{"type":"string"},"key":{"type":"string"},"notches":{"type":"integer","minimum":-20,"maximum":20}},"required":["action"]})}
    }
    async fn execute(
        &self,
        call: &ToolCall,
        _session: &mut SessionState,
    ) -> Result<ToolResult, WaseemError> {
        let input = call.input.clone();
        let artifacts = self.artifacts.clone();
        let result = tokio::task::spawn_blocking(move || native::execute(&input, &artifacts))
            .await
            .map_err(|e| WaseemError::Agent(e.to_string()))?;
        Ok(match result {
            Ok(value) => ToolResult::success(&call.id, value.to_string()),
            Err(error) => ToolResult::error(&call.id, error.to_string()),
        })
    }
}
