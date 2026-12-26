use super::AgentTool;
use async_trait::async_trait;
use serde_json::json;
use tokio::{fs, io::AsyncReadExt};
use waseemos_types::session::SessionState;
use waseemos_types::tool::{ToolCall, ToolDefinition, ToolResult};
use waseemos_types::WaseemError;

pub struct ReadTool;

#[async_trait]
impl AgentTool for ReadTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "read".to_string(),
            description: "Read the contents of a file.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "start_line":{"type":"integer","minimum":1},
                    "line_count":{"type":"integer","minimum":1,"maximum":2000},
                    "path": {
                        "type": "string",
                        "description": "The path to the file to read."
                    }
                },
                "required": ["path"]
            }),
        }
    }

    async fn execute(
        &self,
        call: &ToolCall,
        _session: &mut SessionState,
    ) -> Result<ToolResult, WaseemError> {
        let path = match call.input.get("path").and_then(|v| v.as_str()) {
            Some(p) => p,
            None => return Ok(ToolResult::error(&call.id, "Missing 'path' parameter")),
        };

        const LIMIT: u64 = 1024 * 1024;
        let read = async {
            let file = fs::File::open(path).await?;
            if !file.metadata().await?.is_file() {
                return Err(std::io::Error::other("Only regular files can be read"));
            }
            let mut data = Vec::new();
            file.take(LIMIT + 1).read_to_end(&mut data).await?;
            if data.len() as u64 > LIMIT {
                return Err(std::io::Error::other("File exceeds 1 MiB limit"));
            }
            String::from_utf8(data)
                .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))
        };
        match tokio::time::timeout(std::time::Duration::from_secs(30), read).await {
            Ok(Ok(content)) => {
                if call.input.get("start_line").is_some() || call.input.get("line_count").is_some()
                {
                    let start = call
                        .input
                        .get("start_line")
                        .map_or(Some(1), serde_json::Value::as_u64)
                        .filter(|n| *n > 0);
                    let count = call
                        .input
                        .get("line_count")
                        .map_or(Some(200), serde_json::Value::as_u64)
                        .filter(|n| (1..=2000).contains(n));
                    let (Some(start), Some(count)) = (start, count) else {
                        return Ok(ToolResult::error(
                            &call.id,
                            "Use start_line >= 1 and line_count 1..2000",
                        ));
                    };
                    let lines: Vec<_> = content.lines().collect();
                    let selected: Vec<_> = lines
                        .iter()
                        .enumerate()
                        .skip(usize::try_from(start - 1).unwrap_or(usize::MAX))
                        .take(count as usize)
                        .map(|(i, line)| format!("{}: {}", i + 1, line))
                        .collect();
                    Ok(ToolResult::success(&call.id,serde_json::json!({"total_lines":lines.len(),"start_line":start,"lines":selected}).to_string()))
                } else {
                    Ok(ToolResult::success(&call.id, content))
                }
            }
            Ok(Err(error)) => Ok(ToolResult::error(
                &call.id,
                format!("Failed to read file: {error}"),
            )),
            Err(_) => Ok(ToolResult::error(&call.id, "File read timed out")),
        }
    }
}
