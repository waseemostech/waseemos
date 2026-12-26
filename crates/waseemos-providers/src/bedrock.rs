//! AWS Bedrock Converse and model discovery through the installed AWS CLI.
//! The CLI supplies the AWS credential chain and request signing. Converse results
//! are returned after the service response; this adapter does not claim token-level streaming.
use crate::AiProvider;
use async_trait::async_trait;
use futures_util::Stream;
use serde_json::{json, Value};
use std::{pin::Pin, time::Duration};
use tokio::process::Command;
use waseemos_types::{
    message::{ChatMessage, ContentBlock, MessageRole},
    tool::{StreamChunk, ToolCall, ToolDefinition},
    WaseemError,
};
pub struct BedrockProvider {
    model_id: String,
    region: String,
    max_tokens: u32,
}
impl BedrockProvider {
    pub fn new(model_id: String, region: String) -> Self {
        Self {
            model_id,
            region,
            max_tokens: 8192,
        }
    }
    pub fn with_max_tokens(mut self, max_tokens: u32) -> Self {
        self.max_tokens = max_tokens;
        self
    }
    fn command(&self, service: &str, operation: &str) -> Command {
        let executable = std::env::var_os("AWS_CLI_PATH").unwrap_or_else(|| "aws".into());
        let mut command = Command::new(executable);
        command.args([service, operation, "--output", "json", "--no-cli-pager"]);
        if !self.region.is_empty() {
            command.args(["--region", &self.region]);
        }
        command
    }
    async fn invoke(
        &self,
        service: &str,
        operation: &str,
        input: Option<&Value>,
    ) -> Result<Value, WaseemError> {
        let mut command = self.command(service, operation);
        let file = if let Some(input) = input {
            use std::io::Write;
            let mut file = tempfile::NamedTempFile::new()?;
            file.write_all(&serde_json::to_vec(input)?)?;
            file.flush()?;
            command
                .arg("--cli-input-json")
                .arg(format!("file://{}", file.path().display()));
            Some(file)
        } else {
            None
        };
        let output = tokio::time::timeout(
            Duration::from_secs(300),
            command.kill_on_drop(true).output(),
        )
        .await
        .map_err(|_| bedrock_error("AWS CLI request timed out".into()))?
        .map_err(|e| {
            bedrock_error(format!(
                "AWS CLI failed; install and configure AWS CLI v2: {e}"
            ))
        })?;
        drop(file);
        if !output.status.success() {
            return Err(bedrock_error(
                String::from_utf8_lossy(&output.stderr).trim().into(),
            ));
        }
        Ok(serde_json::from_slice(&output.stdout)?)
    }
    pub async fn list_models(&self) -> Result<Vec<String>, WaseemError> {
        let response = self
            .invoke("bedrock", "list-foundation-models", None)
            .await?;
        let models = response["modelSummaries"]
            .as_array()
            .ok_or_else(|| bedrock_error("Missing modelSummaries in AWS response".into()))?;
        models
            .iter()
            .map(|m| {
                m["modelId"]
                    .as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| bedrock_error("Missing modelId in AWS response".into()))
            })
            .collect()
    }
}
fn bedrock_error(message: String) -> WaseemError {
    WaseemError::Provider {
        provider: "bedrock".into(),
        message,
    }
}
#[async_trait]
impl AiProvider for BedrockProvider {
    async fn chat_stream(
        &self,
        system: &str,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
    ) -> Result<Pin<Box<dyn Stream<Item = Result<StreamChunk, WaseemError>> + Send>>, WaseemError>
    {
        let mut input = json!({"modelId":self.model_id,"messages":map_messages(messages)?,"inferenceConfig":{"maxTokens":self.max_tokens}});
        if !system.is_empty() {
            input["system"] = json!([{"text":system}]);
        }
        if !tools.is_empty() {
            input["toolConfig"] = json!({"tools":tools.iter().map(|t|json!({"toolSpec":{"name":t.name,"description":t.description,"inputSchema":{"json":t.input_schema}}})).collect::<Vec<_>>()});
        }
        let response = self
            .invoke("bedrock-runtime", "converse", Some(&input))
            .await?;
        let blocks = response["output"]["message"]["content"]
            .as_array()
            .ok_or_else(|| bedrock_error("Missing output message in Bedrock response".into()))?;
        let mut chunks = Vec::new();
        for block in blocks {
            if let Some(text) = block["text"].as_str() {
                chunks.push(Ok(StreamChunk::TextDelta(text.into())));
            }
            if let Some(call) = block.get("toolUse") {
                let id = call["toolUseId"]
                    .as_str()
                    .ok_or_else(|| bedrock_error("Missing toolUseId".into()))?;
                let name = call["name"]
                    .as_str()
                    .ok_or_else(|| bedrock_error("Missing tool name".into()))?;
                chunks.push(Ok(StreamChunk::ToolCall(ToolCall {
                    thought_signature: None,
                    id: id.into(),
                    name: name.into(),
                    input: call["input"].clone(),
                })));
            }
        }
        if response["stopReason"] == "max_tokens" {
            return Err(bedrock_error(
                "Bedrock completion exceeded maxTokens".into(),
            ));
        }
        chunks.push(Ok(StreamChunk::Usage {
            input_tokens: response["usage"]["inputTokens"].as_u64().unwrap_or(0),
            output_tokens: response["usage"]["outputTokens"].as_u64().unwrap_or(0),
        }));
        chunks.push(Ok(StreamChunk::Done));
        Ok(Box::pin(futures_util::stream::iter(chunks)))
    }
    fn provider_name(&self) -> &str {
        "bedrock"
    }
    fn model_id(&self) -> &str {
        &self.model_id
    }
}
fn map_messages(messages: &[ChatMessage]) -> Result<Vec<Value>, WaseemError> {
    let mut output: Vec<Value> = Vec::new();
    for message in messages {
        if message.role == MessageRole::System {
            continue;
        }
        let role = if message.role == MessageRole::Assistant {
            "assistant"
        } else {
            "user"
        };
        let mut blocks = Vec::new();
        for block in &message.content {
            match block{
            ContentBlock::Text{text}=>blocks.push(json!({"text":text})),
            ContentBlock::ToolUse{id,name,input,..}=>blocks.push(json!({"toolUse":{"toolUseId":id,"name":name,"input":input}})),
            ContentBlock::ToolResult{tool_use_id,content,is_error}=>blocks.push(json!({"toolResult":{"toolUseId":tool_use_id,"content":[{"text":content}],"status":if *is_error{"error"}else{"success"}}})),
            ContentBlock::Image{base64:Some(data),media_type,..}=>blocks.push(json!({"image":{"format":media_type.as_deref().unwrap_or("image/png").trim_start_matches("image/"),"source":{"bytes":data}}})),
            ContentBlock::Image{..}=>return Err(bedrock_error("Bedrock images require base64 bytes".into())),
            ContentBlock::Thinking{..} | ContentBlock::OpenAiReasoning {..} | ContentBlock::RedactedThinking {..}=>{}
        }
        }
        if let Some(last) = output.last_mut().filter(|v| v["role"] == role) {
            last["content"]
                .as_array_mut()
                .ok_or_else(|| bedrock_error("Invalid message content".into()))?
                .extend(blocks);
        } else {
            output.push(json!({"role":role,"content":blocks}));
        }
    }
    Ok(output)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tool_result_uses_bedrock_user_role() {
        let messages = map_messages(&[ChatMessage::tool_result("t1", "actual output")]).unwrap();
        assert_eq!(messages[0]["role"], "user");
        assert_eq!(messages[0]["content"][0]["toolResult"]["toolUseId"], "t1");
    }
}

#[cfg(test)]
mod region_tests {
    use super::*;
    #[test]
    fn cli_profile_region_is_preserved_without_an_explicit_override() {
        let provider = BedrockProvider::new("model".into(), String::new());
        let command = provider.command("bedrock-runtime", "converse");
        assert!(!command
            .as_std()
            .get_args()
            .any(|argument| argument == "--region"));
        let provider = BedrockProvider::new("model".into(), "ap-south-1".into());
        let command = provider.command("bedrock-runtime", "converse");
        let args: Vec<_> = command
            .as_std()
            .get_args()
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect();
        assert!(args
            .windows(2)
            .any(|pair| pair == ["--region", "ap-south-1"]));
    }
}
