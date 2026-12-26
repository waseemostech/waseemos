//! Anthropic Claude API provider.
//! Implements streaming chat with support for text, tool calls, and thinking.

use async_trait::async_trait;
use futures_util::{Stream, StreamExt};
use serde_json::{json, Value};
use std::pin::Pin;
use waseemos_types::message::{ChatMessage, ContentBlock, MessageRole};
use waseemos_types::tool::{StreamChunk, ToolDefinition};
use waseemos_types::WaseemError;

use crate::provider::AiProvider;
use crate::sse::parse_sse;

/// Anthropic Claude provider.
pub struct AnthropicProvider {
    api_key: String,
    model: String,
    client: reqwest::Client,
    base_url: String,
    request_options: std::collections::BTreeMap<String, Value>,
}

impl AnthropicProvider {
    /// Create a new Anthropic provider.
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
            base_url: "https://api.anthropic.com/v1".to_string(),
        }
    }

    /// Set a custom base URL (for proxy/testing).
    pub fn with_base_url(mut self, url: String) -> Self {
        self.base_url = url;
        self
    }
}

#[async_trait]
impl AiProvider for AnthropicProvider {
    async fn chat_stream(
        &self,
        system_prompt: &str,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
    ) -> Result<Pin<Box<dyn Stream<Item = Result<StreamChunk, WaseemError>> + Send>>, WaseemError>
    {
        let anthropic_messages = map_to_anthropic_messages(messages)?;

        let mut body = json!({
            "model": self.model,
            "system": system_prompt,
            "messages": anthropic_messages,
            "max_tokens": 8192,
            "stream": true,
        });

        if !tools.is_empty() {
            body["tools"] = json!(tools
                .iter()
                .map(|t| {
                    json!({
                        "name": t.name,
                        "description": t.description,
                        "input_schema": t.input_schema,
                    })
                })
                .collect::<Vec<_>>());
        }

        crate::apply_request_options(&mut body, &self.request_options);
        let request = self
            .client
            .post(format!("{}/messages", self.base_url.trim_end_matches('/')))
            .timeout(std::time::Duration::from_secs(300))
            .header("anthropic-version", "2023-06-01")
            .header("content-type", "application/json")
            .json(&body);
        let request = if self.api_key.is_empty() {
            request
        } else {
            request.header("x-api-key", &self.api_key)
        };
        let response = request.send().await.map_err(|e| WaseemError::Provider {
            provider: "anthropic".into(),
            message: format!("Request failed: {}", e),
        })?;

        let status = response.status();
        if !status.is_success() {
            let error_text = response.text().await.unwrap_or_default();
            return Err(WaseemError::Provider {
                provider: "anthropic".into(),
                message: format!("API error ({}): {}", status, error_text),
            });
        }

        let mut events = parse_sse(response.bytes_stream());
        let chunk_stream = async_stream::try_stream! {
                    let mut calls=std::collections::BTreeMap::<u64, crate::aggregator::ToolCallAggregator>::new();
                    let mut input_tokens=0;
                    let mut signature=String::new();
                    let mut done=false;
                    while let Some(event)=events.next().await {
                        let event=event?;
                        if event.event.as_deref()==Some("ping"){continue;}
                        let data:Value=serde_json::from_str(&event.data)?;
                        let kind=event.event.as_deref().or_else(||data["type"].as_str()).unwrap_or("");
                        match kind {
                            "error"=>Err(WaseemError::Provider{provider:"anthropic".into(),message:event.data})?,
                            "message_start"=>{let usage = &data["message"]["usage"]; input_tokens=usage["input_tokens"].as_u64().unwrap_or(0).saturating_add(usage["cache_creation_input_tokens"].as_u64().unwrap_or(0)).saturating_add(usage["cache_read_input_tokens"].as_u64().unwrap_or(0));},
                            "content_block_start"=>{
                                let block=&data["content_block"];
                                if block["type"]=="tool_use" {
                                    let index=data["index"].as_u64().ok_or_else(||WaseemError::Provider{provider:"anthropic".into(),message:"Missing tool block index".into()})?;
                                    let mut call=crate::aggregator::ToolCallAggregator{id:block["id"].as_str().unwrap_or("").into(),name:block["name"].as_str().unwrap_or("").into(),arguments:String::new()};
                                    if block["input"].as_object().is_some_and(|o|!o.is_empty()){call.arguments=block["input"].to_string();}
                                    calls.insert(index,call);
                                }
                                if block["type"] == "redacted_thinking" {
                                    let data = block["data"].as_str().ok_or_else(||WaseemError::Provider {provider:"anthropic".into(),message:"Redacted thinking missing data".into()})?;
                                    yield StreamChunk::RedactedThinking(data.into());
                                }
                                if let Some(text)=block["text"].as_str().filter(|s|!s.is_empty()){yield StreamChunk::TextDelta(text.into());}
                            },
                            "content_block_delta"=>{
                                let delta=&data["delta"];
                                match delta["type"].as_str(){
                                    Some("text_delta")=>{if let Some(text)=delta["text"].as_str(){yield StreamChunk::TextDelta(text.into());}},
                                    Some("thinking_delta")=>{if let Some(text)=delta["thinking"].as_str(){yield StreamChunk::ThinkingDelta(text.into());}},
                                    Some("signature_delta")=>{if let Some(delta)=delta["signature"].as_str(){signature.push_str(delta);}},
                                    Some("input_json_delta")=>{
                                        let call=data["index"].as_u64().and_then(|index|calls.get_mut(&index)).ok_or_else(||WaseemError::Provider{provider:"anthropic".into(),message:"Tool delta without a started block".into()})?;
                                        call.arguments.push_str(delta["partial_json"].as_str().unwrap_or(""));
                                        if call.arguments.len()>8*1024*1024{Err(WaseemError::Provider{provider:"anthropic".into(),message:"Tool arguments exceed size limit".into()})?;}
                                    },
                                    _=>{}
                                }
                            },
                            "content_block_stop"=>{if !signature.is_empty(){yield StreamChunk::ThinkingSignature(std::mem::take(&mut signature));}
        if let Some(call)=data["index"].as_u64().and_then(|i|calls.remove(&i)){yield StreamChunk::ToolCall(call.finalize()?);}},
                            "message_delta"=>{
                                if matches!(data["delta"]["stop_reason"].as_str(), Some("max_tokens" | "model_context_window_exceeded" | "pause_turn")) { Err(WaseemError::Provider { provider: "anthropic".into(), message: format!("Incomplete completion: {}", data["delta"]["stop_reason"]) })?; }
                                yield StreamChunk::Usage{input_tokens,output_tokens:data["usage"]["output_tokens"].as_u64().unwrap_or(0)};
                            },
                            "message_stop"=>{if !calls.is_empty(){Err(WaseemError::Provider{provider:"anthropic".into(),message:"Unterminated tool blocks".into()})?;}done=true;yield StreamChunk::Done;break;},
                            _=>{}
                        }
                    }
                    if !done{Err(WaseemError::Provider{provider:"anthropic".into(),message:"Stream ended before message_stop".into()})?;}
                };

        Ok(Box::pin(chunk_stream))
    }

    fn provider_name(&self) -> &str {
        "anthropic"
    }

    fn model_id(&self) -> &str {
        &self.model
    }
}

fn map_to_anthropic_messages(messages: &[ChatMessage]) -> Result<Vec<Value>, WaseemError> {
    let mut mapped = Vec::new();
    for message in messages
        .iter()
        .filter(|message| message.role != MessageRole::System)
    {
        let role = if message.role == MessageRole::Assistant {
            "assistant"
        } else {
            "user"
        };
        let mut content = Vec::new();
        for block in &message.content {
            let value = match block {
                ContentBlock::Text { text } => json!({"type":"text","text":text}),
                ContentBlock::Image {
                    url,
                    base64,
                    media_type,
                } => {
                    let source = match (base64, media_type, url) {
                        (Some(data), Some(mime), _) => {
                            json!({"type":"base64","media_type":mime,"data":data})
                        }
                        (_, _, Some(url)) => json!({"type":"url","url":url}),
                        _ => {
                            return Err(WaseemError::Config(
                                "Anthropic images require a URL or base64 and media type".into(),
                            ))
                        }
                    };
                    json!({"type":"image","source":source})
                }
                ContentBlock::ToolUse {
                    id, name, input, ..
                } => json!({"type":"tool_use","id":id,"name":name,"input":input}),
                ContentBlock::ToolResult {
                    tool_use_id,
                    content,
                    is_error,
                } => {
                    json!({"type":"tool_result","tool_use_id":tool_use_id,"content":content,"is_error":is_error})
                }
                ContentBlock::Thinking {
                    thinking,
                    signature: Some(signature),
                } => json!({"type":"thinking","thinking":thinking,"signature":signature}),
                ContentBlock::Thinking { thinking, .. } => json!({"type":"text","text":thinking}),
                ContentBlock::RedactedThinking { data } => {
                    json!({"type":"redacted_thinking","data":data})
                }
                ContentBlock::OpenAiReasoning { .. } => continue,
            };
            content.push(value);
        }
        if !content.is_empty() {
            mapped.push(json!({"role":role,"content":content}));
        }
    }
    Ok(mapped)
}
