//! OpenAI API provider.
//! Implements streaming chat completions with support for tools and multiple models.

use async_trait::async_trait;
use futures_util::{Stream, StreamExt};
use serde_json::{json, Value};
use std::pin::Pin;
use waseemos_types::message::{ChatMessage, ContentBlock, MessageRole};
use waseemos_types::tool::{StreamChunk, ToolDefinition};
use waseemos_types::WaseemError;

use crate::provider::AiProvider;
use crate::sse::parse_sse;

/// OpenAI provider.
pub struct OpenAiProvider {
    api_key: String,
    name: String,
    api_key_header: Option<String>,
    request_options: std::collections::BTreeMap<String, Value>,
    model: String,
    client: reqwest::Client,
    base_url: String,
}

impl OpenAiProvider {
    /// Create a new OpenAI provider.
    pub fn new(api_key: String, model: String) -> Self {
        Self {
            api_key,
            name: "openai".into(),
            api_key_header: None,
            request_options: Default::default(),
            model,
            client: reqwest::Client::new(),
            base_url: "https://api.openai.com/v1".to_string(),
        }
    }

    pub fn with_name(mut self, name: String) -> Self {
        self.name = name;
        self
    }

    pub fn with_key_header(mut self, header: Option<String>) -> Self {
        self.api_key_header = header;
        self
    }

    pub fn with_request_options(
        mut self,
        options: std::collections::BTreeMap<String, Value>,
    ) -> Result<Self, WaseemError> {
        if options
            .keys()
            .any(|key| matches!(key.as_str(), "model" | "messages" | "tools" | "stream"))
        {
            return Err(WaseemError::Config(
                "request_options cannot replace model, messages, tools or stream".into(),
            ));
        }
        self.request_options = options;
        Ok(self)
    }

    /// Set a custom base URL (for proxy/testing).
    pub fn with_base_url(mut self, url: String) -> Self {
        self.base_url = url;
        self
    }
}

#[async_trait]
impl AiProvider for OpenAiProvider {
    async fn chat_stream(
        &self,
        system_prompt: &str,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
    ) -> Result<Pin<Box<dyn Stream<Item = Result<StreamChunk, WaseemError>> + Send>>, WaseemError>
    {
        let openai_messages =
            map_to_openai_messages(system_prompt, messages, self.name == "deepseek")?;

        let mut body = json!({
            "model": self.model,
            "messages": openai_messages,
            "stream": true,
            "stream_options": {"include_usage": true},
        });

        if !tools.is_empty() {
            body["tools"] = json!(tools
                .iter()
                .map(|t| {
                    json!({
                        "type": "function",
                        "function": {
                            "name": t.name,
                            "description": t.description,
                            "parameters": t.input_schema,
                        }
                    })
                })
                .collect::<Vec<_>>());
        }

        for (key, value) in &self.request_options {
            body[key] = value.clone();
        }
        let request = self
            .client
            .post(format!(
                "{}/chat/completions",
                self.base_url.trim_end_matches('/')
            ))
            .timeout(std::time::Duration::from_secs(300))
            .header("Content-Type", "application/json")
            .json(&body);
        let request = if self.api_key.is_empty() {
            request
        } else if let Some(header) = &self.api_key_header {
            request.header(header, &self.api_key)
        } else {
            request.bearer_auth(&self.api_key)
        };
        let response = request.send().await.map_err(|e| WaseemError::Provider {
            provider: self.name.clone(),
            message: format!("Request failed: {}", e),
        })?;

        let status = response.status();
        if !status.is_success() {
            let error_text = response.text().await.unwrap_or_default();
            return Err(WaseemError::Provider {
                provider: self.name.clone(),
                message: format!("API error ({}): {}", status, error_text),
            });
        }

        let mut events = parse_sse(response.bytes_stream());
        let provider_name = self.name.clone();
        let chunk_stream = async_stream::try_stream! {
            let mut calls = std::collections::BTreeMap::<u64, crate::aggregator::ToolCallAggregator>::new();
            let mut done = false;
            while let Some(event) = events.next().await {
                let event = event?;
                if event.data == "[DONE]" {
                    for (_, call) in std::mem::take(&mut calls) { yield StreamChunk::ToolCall(call.finalize()?); }
                    yield StreamChunk::Done;
                    done = true;
                    break;
                }
                let data:Value = serde_json::from_str(&event.data)?;
                if let Some(error)=data.get("error") { Err(WaseemError::Provider{provider:provider_name.clone(),message:error.to_string()})?; }
                if let Some(choice)=data["choices"].as_array().and_then(|choices|choices.first()) {
                    let delta=&choice["delta"];
                    if let Some(text)=delta["content"].as_str().filter(|s|!s.is_empty()) { yield StreamChunk::TextDelta(text.into()); }
                    if let Some(text)=delta["refusal"].as_str().filter(|s|!s.is_empty()) { yield StreamChunk::TextDelta(text.into()); }
                    if let Some(text)=delta["reasoning_content"].as_str().or_else(||delta["reasoning"].as_str()).filter(|s|!s.is_empty()) { yield StreamChunk::ThinkingDelta(text.into()); }
                    if let Some(deltas)=delta["tool_calls"].as_array() {
                        for delta in deltas {
                            let index=delta["index"].as_u64().ok_or_else(||WaseemError::Provider{provider:provider_name.clone(),message:"Tool delta missing index".into()})?;
                            let call=calls.entry(index).or_default();
                            if let Some(id)=delta["id"].as_str(){call.id.push_str(id);}
                            if let Some(name)=delta["function"]["name"].as_str(){call.name.push_str(name);}
                            if let Some(args)=delta["function"]["arguments"].as_str(){call.arguments.push_str(args);}
                            if call.arguments.len()>8*1024*1024{Err(WaseemError::Provider{provider:provider_name.clone(),message:"Tool arguments exceed size limit".into()})?;}
                        }
                    }
                    if matches!(choice["finish_reason"].as_str(),Some("length"|"content_filter")) {
                        Err(WaseemError::Provider{provider:provider_name.clone(),message:format!("Completion interrupted: {}",choice["finish_reason"])})?;
                    }
                }
                if let Some(usage)=data.get("usage").filter(|v|v.is_object()) {
                    yield StreamChunk::Usage{input_tokens:usage["prompt_tokens"].as_u64().unwrap_or(0),output_tokens:usage["completion_tokens"].as_u64().unwrap_or(0)};
                }
            }
            if !done { Err(WaseemError::Provider{provider:provider_name.clone(),message:"Stream ended before [DONE]".into()})?; }
        };

        Ok(Box::pin(chunk_stream))
    }

    fn provider_name(&self) -> &str {
        &self.name
    }

    fn model_id(&self) -> &str {
        &self.model
    }
}

fn map_to_openai_messages(
    system_prompt: &str,
    messages: &[ChatMessage],
    replay_reasoning: bool,
) -> Result<Vec<Value>, WaseemError> {
    let mut mapped = Vec::new();

    // Add system prompt first
    if !system_prompt.is_empty() {
        mapped.push(json!({ "role": "system", "content": system_prompt }));
    }

    for m in messages {
        match m.role {
            MessageRole::System => {
                mapped.push(json!({ "role": "system", "content": m.text_content() }));
            }
            MessageRole::User => {
                let mut parts = Vec::new();
                for block in &m.content {
                    match block {
                        ContentBlock::Text { text } => {
                            parts.push(json!({"type":"text","text":text}))
                        }
                        ContentBlock::Image {
                            url,
                            base64,
                            media_type,
                        } => {
                            let image_url = match (url, base64, media_type) {
                                (Some(url), _, _) => url.clone(),
                                (_, Some(data), Some(mime)) => format!("data:{mime};base64,{data}"),
                                _ => {
                                    return Err(WaseemError::Config(
                                        "Image requires a URL or base64 with a media type".into(),
                                    ))
                                }
                            };
                            parts.push(json!({"type":"image_url","image_url":{"url":image_url}}));
                        }
                        _ => {
                            return Err(WaseemError::Config(
                                "Unsupported content in user message".into(),
                            ))
                        }
                    }
                }
                // Text-only endpoints commonly require a string rather than a content array.
                let content = if parts.iter().all(|p| p["type"] == "text") {
                    json!(m.text_content())
                } else {
                    json!(parts)
                };
                mapped.push(json!({ "role": "user", "content": content }));
            }
            MessageRole::Assistant => {
                let mut text_parts = Vec::new();
                let mut tool_calls = Vec::new();
                let mut reasoning = String::new();

                for block in &m.content {
                    match block {
                        ContentBlock::Text { text } => text_parts.push(text.as_str()),
                        ContentBlock::ToolUse {
                            id, name, input, ..
                        } => {
                            tool_calls.push(json!({
                                "id": id,
                                "type": "function",
                                "function": {
                                    "name": name,
                                    "arguments": input.to_string()
                                }
                            }));
                        }
                        ContentBlock::Thinking { thinking, .. } => reasoning.push_str(thinking),
                        _ => {}
                    }
                }

                let mut msg = json!({ "role": "assistant", "content": null });
                if replay_reasoning && !reasoning.is_empty() {
                    msg["reasoning_content"] = json!(reasoning);
                }
                if !text_parts.is_empty() {
                    msg["content"] = json!(text_parts.join(""));
                }
                if !tool_calls.is_empty() {
                    msg["tool_calls"] = json!(tool_calls);
                }
                mapped.push(msg);
            }
            MessageRole::Tool => {
                for block in &m.content {
                    if let ContentBlock::ToolResult {
                        tool_use_id,
                        content,
                        ..
                    } = block
                    {
                        mapped.push(json!({
                            "role": "tool",
                                "tool_call_id": tool_use_id,
                                "content": content
                        }));
                    }
                }
            }
        }
    }

    Ok(mapped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vendor_reasoning_history_is_only_replayed_when_supported() {
        let mut message = ChatMessage::user("unused");
        message.role = MessageRole::Assistant;
        message.content = vec![
            ContentBlock::Thinking {
                thinking: "provider reasoning".into(),
                signature: None,
            },
            ContentBlock::Text {
                text: "answer".into(),
            },
        ];
        let standard = map_to_openai_messages("", &[message.clone()], false).unwrap();
        assert!(standard[0].get("reasoning_content").is_none());
        let deepseek = map_to_openai_messages("", &[message], true).unwrap();
        assert_eq!(deepseek[0]["reasoning_content"], "provider reasoning");
    }
}
