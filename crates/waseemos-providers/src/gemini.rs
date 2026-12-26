//! Google Gemini AI provider.
//! Implements streaming chat using the Gemini REST API.

use async_trait::async_trait;
use futures_util::{Stream, StreamExt};
use serde_json::{json, Value};
use std::pin::Pin;
use waseemos_types::message::{ChatMessage, ContentBlock, MessageRole};
use waseemos_types::tool::{StreamChunk, ToolDefinition};
use waseemos_types::WaseemError;

use crate::provider::AiProvider;

/// Google Gemini provider.
pub struct GeminiProvider {
    api_key: String,
    model: String,
    client: reqwest::Client,
    base_url: String,
    request_options: std::collections::BTreeMap<String, Value>,
}

impl GeminiProvider {
    /// Create a new Gemini provider.
    pub fn with_request_options(
        mut self,
        options: std::collections::BTreeMap<String, Value>,
    ) -> Result<Self, WaseemError> {
        crate::validate_request_options(&options)?;
        self.request_options = options;
        Ok(self)
    }

    pub fn new(api_key: String, model: String) -> Self {
        Self {
            api_key,
            model,
            client: reqwest::Client::new(),
            request_options: Default::default(),
            base_url: "https://generativelanguage.googleapis.com/v1beta".to_string(),
        }
    }

    /// Set a custom base URL.
    pub fn with_base_url(mut self, url: String) -> Self {
        self.base_url = url;
        self
    }
}

#[async_trait]
impl AiProvider for GeminiProvider {
    async fn chat_stream(
        &self,
        system_prompt: &str,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
    ) -> Result<Pin<Box<dyn Stream<Item = Result<StreamChunk, WaseemError>> + Send>>, WaseemError>
    {
        let contents = map_to_gemini_contents(messages)?;

        let mut body = json!({
            "contents": contents,
            "systemInstruction": {
                "parts": [{ "text": system_prompt }]
            },
            "generationConfig": {
                "maxOutputTokens": 8192,
            }
        });

        if !tools.is_empty() {
            body["tools"] = json!([{
                "function_declarations": tools.iter().map(|t| {
                    json!({
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.input_schema,
                    })
                }).collect::<Vec<_>>()
            }]);
        }

        let url = format!(
            "{}/models/{}:streamGenerateContent?alt=sse",
            self.base_url.trim_end_matches('/'),
            self.model
        );

        crate::apply_request_options(&mut body, &self.request_options);
        let request = self
            .client
            .post(url)
            .timeout(std::time::Duration::from_secs(300))
            .header("Content-Type", "application/json")
            .json(&body);
        let request = if self.api_key.is_empty() {
            request
        } else {
            request.header("x-goog-api-key", &self.api_key)
        };
        let response = request.send().await.map_err(|e| WaseemError::Provider {
            provider: "gemini".into(),
            message: format!("Request failed: {}", e),
        })?;

        let status = response.status();
        if !status.is_success() {
            let error_text = response.text().await.unwrap_or_default();
            return Err(WaseemError::Provider {
                provider: "gemini".into(),
                message: format!("API error ({}): {}", status, error_text),
            });
        }

        let mut events = crate::sse::parse_sse(response.bytes_stream());
        let chunk_stream = async_stream::try_stream! {
            let mut finished=false;
            while let Some(event)=events.next().await {
                let data:Value=serde_json::from_str(&event?.data)?;
                if let Some(error)=data.get("error"){Err(WaseemError::Provider{provider:"google".into(),message:error.to_string()})?;}
                if let Some(candidate)=data["candidates"].as_array().and_then(|c|c.first()){
                    if let Some(parts)=candidate["content"]["parts"].as_array(){
                        for part in parts{
                            if let Some(text)=part["text"].as_str(){
                                if part["thought"].as_bool()==Some(true){yield StreamChunk::ThinkingDelta(text.into());}else{yield StreamChunk::TextDelta(text.into());}
                            }
                            if let Some(call)=part.get("functionCall"){
                                let name=call["name"].as_str().ok_or_else(||WaseemError::Provider{provider:"google".into(),message:"Function call missing name".into()})?;
                                yield StreamChunk::ToolCall(waseemos_types::tool::ToolCall{thought_signature:part["thoughtSignature"].as_str().map(str::to_owned),id:call["id"].as_str().map(str::to_owned).unwrap_or_else(||format!("call_{}",uuid::Uuid::new_v4())),name:name.into(),input:call.get("args").cloned().unwrap_or_else(||json!({}))});
                            }
                        }
                    }
                    if let Some(reason)=candidate["finishReason"].as_str(){
                        if reason!="STOP"{Err(WaseemError::Provider{provider:"google".into(),message:format!("Completion stopped: {reason}")})?;}
                        finished=true;
                    }
                }
                if let Some(usage)=data.get("usageMetadata"){
                    yield StreamChunk::Usage{input_tokens:usage["promptTokenCount"].as_u64().unwrap_or(0),output_tokens:usage["candidatesTokenCount"].as_u64().unwrap_or(0).saturating_add(usage["thoughtsTokenCount"].as_u64().unwrap_or(0))};
                }
            }
            if !finished{Err(WaseemError::Provider{provider:"google".into(),message:"Stream ended without finishReason".into()})?;}
            yield StreamChunk::Done;
        };

        Ok(Box::pin(chunk_stream))
    }

    fn provider_name(&self) -> &str {
        "gemini"
    }

    fn model_id(&self) -> &str {
        &self.model
    }
}

fn map_to_gemini_contents(messages: &[ChatMessage]) -> Result<Vec<Value>, WaseemError> {
    let mut contents = Vec::new();
    let mut names = std::collections::HashMap::new();
    for message in messages.iter().filter(|m| m.role != MessageRole::System) {
        let role = if message.role == MessageRole::Assistant {
            "model"
        } else {
            "user"
        };
        let mut parts = Vec::new();
        for block in &message.content {
            let part = match block {
                ContentBlock::Text { text } => json!({"text":text}),
                ContentBlock::Image {
                    base64: Some(data),
                    media_type: Some(mime),
                    ..
                } => json!({"inlineData":{"mimeType":mime,"data":data}}),
                ContentBlock::Image { .. } => {
                    return Err(WaseemError::Config(
                        "Gemini images require base64 data and media_type".into(),
                    ))
                }
                ContentBlock::ToolUse {
                    id,
                    name,
                    input,
                    thought_signature,
                } => {
                    names.insert(id.clone(), name.clone());
                    let mut part = json!({"functionCall":{"id":id,"name":name,"args":input}});
                    if let Some(signature) = thought_signature {
                        part["thoughtSignature"] = json!(signature);
                    }
                    part
                }
                ContentBlock::ToolResult {
                    tool_use_id,
                    content,
                    is_error,
                } => {
                    let name = names
                        .get(tool_use_id)
                        .ok_or_else(|| WaseemError::Config("Orphaned Gemini tool result".into()))?;
                    json!({"functionResponse":{"id":tool_use_id,"name":name,"response":if *is_error {json!({"error":content})} else {json!({"result":content})}}})
                }
                ContentBlock::Thinking { .. }
                | ContentBlock::OpenAiReasoning { .. }
                | ContentBlock::RedactedThinking { .. } => continue,
            };
            parts.push(part);
        }
        if !parts.is_empty() {
            if let Some(last) = contents
                .last_mut()
                .filter(|last: &&mut Value| last["role"] == role)
            {
                last["parts"]
                    .as_array_mut()
                    .expect("constructed array")
                    .extend(parts);
            } else {
                contents.push(json!({"role":role,"parts":parts}));
            }
        }
    }
    Ok(contents)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn function_name_and_signature_survive_history() {
        let mut assistant = ChatMessage::assistant("");
        assistant.content = vec![ContentBlock::ToolUse {
            id: "call_42".into(),
            name: "read".into(),
            input: json!({"path":"x"}),
            thought_signature: Some("opaque".into()),
        }];
        let mapped = map_to_gemini_contents(&[
            assistant,
            ChatMessage::tool_result("call_42", "actual bytes"),
        ])
        .unwrap();
        assert_eq!(mapped[0]["parts"][0]["thoughtSignature"], "opaque");
        assert_eq!(mapped[1]["parts"][0]["functionResponse"]["name"], "read");
        assert!(map_to_gemini_contents(&[ChatMessage::tool_result("missing", "x")]).is_err());
    }
}
