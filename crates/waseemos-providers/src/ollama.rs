//! Ollama's native HTTP API with incremental NDJSON framing.
use crate::AiProvider;
use async_trait::async_trait;
use futures_util::{Stream, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use std::pin::Pin;
use waseemos_types::{
    message::{ChatMessage, ContentBlock, MessageRole},
    tool::{StreamChunk, ToolCall, ToolDefinition},
    WaseemError,
};
pub struct OllamaProvider {
    model: String,
    api_key: Option<String>,
    client: reqwest::Client,
    base_url: String,
    request_options: std::collections::BTreeMap<String, Value>,
}

/// Models actually installed on a local Ollama server (`GET /api/tags`).
/// Bounded 500 ms probe covering connect, headers and body; an unreachable or
/// slow server yields an empty list so catalog consumers (and the Web UI
/// provider list) never stall behind a dead local endpoint.
pub async fn installed_models(base_url: &str) -> Vec<String> {
    let url = format!("{}/api/tags", base_url.trim_end_matches('/'));
    let probe = async {
        let response = reqwest::Client::new().get(&url).send().await.ok()?;
        response.json::<Value>().await.ok()
    };
    let Ok(Some(value)) = tokio::time::timeout(std::time::Duration::from_millis(500), probe).await
    else {
        return Vec::new();
    };
    value["models"]
        .as_array()
        .map(|models| {
            models
                .iter()
                .filter_map(|model| model["name"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}
impl OllamaProvider {
    pub fn with_api_key(mut self, key: Option<String>) -> Self {
        self.api_key = key;
        self
    }
    fn authorize(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if let Some(key) = &self.api_key {
            request.bearer_auth(key)
        } else {
            request
        }
    }
    pub fn with_request_options(
        mut self,
        options: std::collections::BTreeMap<String, Value>,
    ) -> Result<Self, WaseemError> {
        crate::validate_request_options(&options)?;
        self.request_options = options;
        Ok(self)
    }

    pub fn new(model: String, base_url: Option<String>) -> Self {
        Self {
            model,
            api_key: None,
            client: reqwest::Client::new(),
            request_options: Default::default(),
            base_url: base_url
                .unwrap_or_else(|| "http://localhost:11434".into())
                .trim_end_matches('/')
                .into(),
        }
    }
    pub async fn list_models(&self) -> Result<Vec<OllamaModel>, WaseemError> {
        let response = self
            .authorize(self.client.get(format!("{}/api/tags", self.base_url)))
            .timeout(std::time::Duration::from_secs(30))
            .send()
            .await
            .map_err(network_error)?;
        let response = response.error_for_status().map_err(network_error)?;
        #[derive(Deserialize)]
        struct Tags {
            models: Vec<OllamaModel>,
        }
        Ok(response.json::<Tags>().await.map_err(network_error)?.models)
    }
    pub async fn check_model(&self) -> Result<bool, WaseemError> {
        Ok(self
            .list_models()
            .await?
            .iter()
            .any(|m| m.name == self.model || m.name == format!("{}:latest", self.model)))
    }
}
fn network_error(e: reqwest::Error) -> WaseemError {
    WaseemError::Provider {
        provider: "ollama".into(),
        message: e.without_url().to_string(),
    }
}
#[async_trait]
impl AiProvider for OllamaProvider {
    async fn chat_stream(
        &self,
        system_prompt: &str,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
    ) -> Result<Pin<Box<dyn Stream<Item = Result<StreamChunk, WaseemError>> + Send>>, WaseemError>
    {
        let mut body = json!({"model":self.model,"messages":map_messages(system_prompt,messages),"stream":true});
        if !tools.is_empty() {
            body["tools"]=json!(tools.iter().map(|t|json!({"type":"function","function":{"name":t.name,"description":t.description,"parameters":t.input_schema}})).collect::<Vec<_>>());
        }
        crate::apply_request_options(&mut body, &self.request_options);
        let response = self
            .authorize(self.client.post(format!("{}/api/chat", self.base_url)))
            .timeout(std::time::Duration::from_secs(300))
            .json(&body)
            .send()
            .await
            .map_err(network_error)?;
        if !response.status().is_success() {
            let status = response.status();
            return Err(WaseemError::Provider {
                provider: "ollama".into(),
                message: format!("{status}: {}", response.text().await.unwrap_or_default()),
            });
        }
        let mut bytes = response.bytes_stream();
        Ok(Box::pin(async_stream::try_stream! {
            let mut buffer=bytes::BytesMut::new();
            let mut done=false;
            while let Some(chunk)=bytes.next().await{
                buffer.extend_from_slice(&chunk.map_err(network_error)?);
                while let Some(end)=buffer.iter().position(|b|*b==b'\n'){
                    let line=buffer.split_to(end+1);
                    if line.iter().all(u8::is_ascii_whitespace){continue;}
                    let chunks=decode_line(&line)?;
                    for chunk in chunks{if matches!(chunk,StreamChunk::Done){done=true;}yield chunk;}
                }
                if buffer.len()>8*1024*1024{Err(WaseemError::Provider{provider:"ollama".into(),message:"NDJSON line exceeds size limit".into()})?;}
                if done{break;}
            }
            if !done&&!buffer.iter().all(u8::is_ascii_whitespace){
                for chunk in decode_line(&buffer)?{if matches!(chunk,StreamChunk::Done){done=true;}yield chunk;}
            }
            if !done{Err(WaseemError::Provider{provider:"ollama".into(),message:"Stream ended before done=true".into()})?;}
        }))
    }
    fn provider_name(&self) -> &str {
        "ollama"
    }
    fn model_id(&self) -> &str {
        &self.model
    }
}
fn decode_line(line: &[u8]) -> Result<Vec<StreamChunk>, WaseemError> {
    let value: Value = serde_json::from_slice(line)?;
    if let Some(error) = value.get("error") {
        return Err(WaseemError::Provider {
            provider: "ollama".into(),
            message: error.to_string(),
        });
    }
    if value["done"].as_bool() == Some(true) && value["done_reason"] == "length" {
        return Err(WaseemError::Provider {
            provider: "ollama".into(),
            message: "Completion exceeded the configured generation limit".into(),
        });
    }
    let mut chunks = Vec::new();
    if let Some(text) = value["message"]["content"]
        .as_str()
        .filter(|s| !s.is_empty())
    {
        chunks.push(StreamChunk::TextDelta(text.into()));
    }
    if let Some(text) = value["message"]["thinking"]
        .as_str()
        .filter(|s| !s.is_empty())
    {
        chunks.push(StreamChunk::ThinkingDelta(text.into()));
    }
    if let Some(calls) = value["message"]["tool_calls"].as_array() {
        for call in calls {
            let name = call["function"]["name"]
                .as_str()
                .ok_or_else(|| WaseemError::Provider {
                    provider: "ollama".into(),
                    message: "Tool call missing name".into(),
                })?;
            let input = call["function"]
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let input = if let Some(text) = input.as_str() {
                serde_json::from_str(text)?
            } else {
                input
            };
            chunks.push(StreamChunk::ToolCall(ToolCall {
                thought_signature: None,
                id: call["id"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("call_{}", uuid::Uuid::new_v4())),
                name: name.into(),
                input,
            }));
        }
    }
    if value["done"].as_bool() == Some(true) {
        chunks.push(StreamChunk::Usage {
            input_tokens: value["prompt_eval_count"].as_u64().unwrap_or(0),
            output_tokens: value["eval_count"].as_u64().unwrap_or(0),
        });
        chunks.push(StreamChunk::Done);
    }
    Ok(chunks)
}
fn map_messages(system: &str, messages: &[ChatMessage]) -> Vec<Value> {
    let mut result = Vec::new();
    let mut names = std::collections::HashMap::new();
    if !system.is_empty() {
        result.push(json!({"role":"system","content":system}));
    }
    for message in messages {
        let role = match message.role {
            MessageRole::System => "system",
            MessageRole::User => "user",
            MessageRole::Assistant => "assistant",
            MessageRole::Tool => "tool",
        };
        let mut mapped = json!({"role":role,"content":message.text_content()});
        let mut calls = Vec::new();
        let mut images = Vec::new();
        for block in &message.content {
            match block {
                ContentBlock::ToolUse {
                    id, name, input, ..
                } => {
                    names.insert(id.clone(), name.clone());
                    calls.push(json!({"function":{"name":name,"arguments":input}}));
                }
                ContentBlock::ToolResult {
                    tool_use_id,
                    content,
                    ..
                } => {
                    mapped["content"] = json!(content);
                    if let Some(name) = names.get(tool_use_id) {
                        mapped["tool_name"] = json!(name);
                    }
                }
                ContentBlock::Image {
                    base64: Some(data), ..
                } => images.push(data.clone()),
                _ => {}
            }
        }
        if !calls.is_empty() {
            mapped["tool_calls"] = json!(calls);
        }
        if !images.is_empty() {
            mapped["images"] = json!(images);
        }
        result.push(mapped);
    }
    result
}
#[derive(Debug, Clone, Deserialize)]
pub struct OllamaModel {
    pub name: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub modified_at: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub digest: String,
    pub details: Option<OllamaModelDetails>,
}
#[derive(Debug, Clone, Deserialize)]
pub struct OllamaModelDetails {
    pub parent_model: Option<String>,
    pub format: Option<String>,
    pub family: Option<String>,
    pub families: Option<Vec<String>>,
    pub parameter_size: Option<String>,
    pub quantization_level: Option<String>,
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn final_record_preserves_text_and_usage() {
        let chunks =
            decode_line(br#"{"message":{"content":"last"},"done":true,"eval_count":7}"#).unwrap();
        assert!(matches!(&chunks[0],StreamChunk::TextDelta(s)if s=="last"));
        assert!(matches!(
            chunks[1],
            StreamChunk::Usage {
                output_tokens: 7,
                ..
            }
        ));
        assert!(matches!(chunks[2], StreamChunk::Done));
    }
    #[test]
    fn api_errors_do_not_become_empty_success() {
        assert!(decode_line(br#"{"error":"model not found"}"#).is_err());
    }
}
