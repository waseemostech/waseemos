//! Runtime skill discovery and load/unload tool.
use super::AgentTool;
use crate::skills::SkillRuntime;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::json;
use waseemos_types::{
    session::SessionState,
    tool::{ToolCall, ToolDefinition, ToolResult},
    WaseemError,
};

pub struct SkillsTool {
    runtime: SkillRuntime,
}

impl SkillsTool {
    pub fn new(runtime: SkillRuntime) -> Self {
        Self { runtime }
    }
}

#[derive(Deserialize)]
struct SkillArgs {
    action: String,
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    name: Option<String>,
}

#[async_trait]
impl AgentTool for SkillsTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "skills".into(),
            description: "Search the available local/plugin skill catalog, load a relevant skill into the next model context, unload an active skill, or inspect active skill/context-budget status. Actions: search(query), load(name), unload(name), status. Loading resolves dependencies and is rejected before changing state if it would exceed the task's skill-byte budget. Skill content is guidance only; it cannot grant tools or permissions.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "action": {"type":"string","enum":["search","load","unload","status"]},
                    "query": {"type":"string"},
                    "name": {"type":"string"}
                },
                "required": ["action"]
            }),
        }
    }

    async fn execute(
        &self,
        call: &ToolCall,
        _session: &mut SessionState,
    ) -> Result<ToolResult, WaseemError> {
        let args: SkillArgs = serde_json::from_value(call.input.clone())
            .map_err(|error| WaseemError::Config(format!("Invalid skills arguments: {error}")))?;
        let result = match args.action.as_str() {
            "search" => {
                let query = args.query.as_deref().unwrap_or_default();
                let matches = self
                    .runtime
                    .search(query)
                    .into_iter()
                    .map(|(skill, score)| {
                        json!({"name":skill.name,"description":skill.description,"priority":skill.priority,"score":score,"depends_on":skill.depends_on,"tags":skill.tags})
                    })
                    .collect::<Vec<_>>();
                let count = matches.len();
                json!({"matches":matches,"count":count})
            }
            "load" => {
                let name = args
                    .name
                    .as_deref()
                    .filter(|name| !name.trim().is_empty())
                    .ok_or_else(|| WaseemError::Config("skills.load requires name".into()))?;
                serde_json::to_value(self.runtime.load(name)?)?
            }
            "unload" => {
                let name = args
                    .name
                    .as_deref()
                    .filter(|name| !name.trim().is_empty())
                    .ok_or_else(|| WaseemError::Config("skills.unload requires name".into()))?;
                serde_json::to_value(self.runtime.unload(name)?)?
            }
            "status" => serde_json::to_value(self.runtime.report()?)?,
            other => {
                return Ok(ToolResult::error(
                    &call.id,
                    format!("Unknown skills action '{other}'"),
                ))
            }
        };
        Ok(ToolResult::success(&call.id, result.to_string()))
    }
}
