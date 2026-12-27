//! Agent tool for running commands in an isolated Docker container.
use super::AgentTool;
use async_trait::async_trait;
use serde_json::json;
use std::{path::PathBuf, time::Duration};
use waseemos_types::{
    session::SessionState,
    tool::{ToolCall, ToolDefinition, ToolResult},
    WaseemError,
};

pub struct SandboxTool {
    workspace: PathBuf,
}

impl SandboxTool {
    pub fn new(workspace: PathBuf) -> Self {
        Self { workspace }
    }
}

#[async_trait]
impl AgentTool for SandboxTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "sandbox_exec".into(),
            description: "Run a shell command in a hardened, ephemeral Docker container. The requested image must already exist locally and contain /bin/sh; it is never pulled implicitly. The container has no network, a read-only root filesystem, strict CPU/memory/process limits, no Linux capabilities, and read/write access only to the configured workspace mounted at /workspace. Use this when a command should not run directly on the host. Docker must be running.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "image": {"type":"string", "minLength":1, "description":"A locally available Docker image containing /bin/sh, such as a project-specific build image"},
                    "command": {"type":"string", "minLength":1},
                    "timeout_ms": {"type":"integer", "minimum":1, "maximum":120000}
                },
                "required": ["image", "command"],
                "additionalProperties": false
            }),
        }
    }

    async fn execute(
        &self,
        call: &ToolCall,
        _session: &mut SessionState,
    ) -> Result<ToolResult, WaseemError> {
        let Some(image) = call.input["image"].as_str() else {
            return Ok(ToolResult::error(&call.id, "image is required"));
        };
        let Some(command) = call.input["command"]
            .as_str()
            .filter(|command| !command.trim().is_empty())
        else {
            return Ok(ToolResult::error(&call.id, "command is required"));
        };
        let timeout_ms = match call.input.get("timeout_ms") {
            Some(value) => match value.as_u64() {
                Some(value) if (1..=120_000).contains(&value) => value,
                _ => {
                    return Ok(ToolResult::error(
                        &call.id,
                        "timeout_ms must be between 1 and 120000",
                    ))
                }
            },
            None => 30_000,
        };

        match crate::sandbox::Sandbox::execute_with_timeout(
            image,
            command,
            Duration::from_millis(timeout_ms),
            Some(&self.workspace),
        )
        .await
        {
            Ok(output) => {
                let text = output.format_for_tool();
                if output.exit_code == Some(0) {
                    Ok(ToolResult::success(&call.id, text))
                } else {
                    Ok(ToolResult::error(&call.id, text))
                }
            }
            Err(error) => Ok(ToolResult::error(&call.id, error.to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_schema_requires_local_image_and_command() {
        let definition = SandboxTool::new(PathBuf::from("/workspace")).definition();
        assert_eq!(definition.name, "sandbox_exec");
        assert_eq!(
            definition.input_schema["required"],
            json!(["image", "command"])
        );
        assert!(definition.description.contains("never pulled implicitly"));
    }
}
