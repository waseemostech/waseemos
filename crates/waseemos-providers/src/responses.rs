//! OpenAI Responses API with stateless, durable function-call and reasoning history.
use crate::{provider::AiProvider, sse::parse_sse};
use async_trait::async_trait;
use futures_util::{Stream, StreamExt};
use serde_json::{json, Value};
use std::{collections::BTreeSet, pin::Pin};
use waseemos_types::{
    message::{ChatMessage, ContentBlock, MessageRole, OpenAiReasoningItem},
    tool::{StreamChunk, ToolCall, ToolDefinition},
    WaseemError,
};

pub struct ResponsesProvider {
    api_key: String,
    name: String,
    base_url: String,
    model: String,
    key_header: Option<String>,
    options: std::collections::BTreeMap<String, Value>,
    client: reqwest::Client,
}
impl ResponsesProvider {
    pub fn new(api_key: String, model: String) -> Self {
        Self {
            api_key,
            model,
            name: "openai".into(),
            base_url: "https://api.openai.com/v1".into(),
            key_header: None,
            options: Default::default(),
            client: reqwest::Client::new(),
        }
    }
    pub fn with_name(mut self, name: String) -> Self {
        self.name = name;
        self
    }
    pub fn with_base_url(mut self, url: String) -> Self {
        self.base_url = url;
        self
    }
    pub fn with_key_header(mut self, header: Option<String>) -> Self {
        self.key_header = header;
        self
    }
    pub fn with_request_options(
        mut self,
        options: std::collections::BTreeMap<String, Value>,
    ) -> Result<Self, WaseemError> {
        crate::validate_request_options(&options)?;
        if options.keys().any(|key| {
            matches!(
                key.as_str(),
                "input"
                    | "instructions"
                    | "store"
                    | "previous_response_id"
                    | "conversation"
                    | "background"
            )
        }) {
            return Err(WaseemError::Config("Responses request options cannot replace input, instructions or conversation/storage control".into()));
        }
        self.options = options;
        Ok(self)
    }
}
#[async_trait]
impl AiProvider for ResponsesProvider {
    async fn chat_stream(
        &self,
        system: &str,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
    ) -> Result<Pin<Box<dyn Stream<Item = Result<StreamChunk, WaseemError>> + Send>>, WaseemError>
    {
        let mut body = json!({"model":self.model,"input":map_messages(messages)?,"instructions":system,"stream":true,"store":false,"include":["reasoning.encrypted_content"]});
        if !tools.is_empty() {
            // These tool schemas contain optional arguments; strict=false preserves their semantics.
            body["tools"] = json!(tools.iter().map(|tool| json!({"type":"function","name":tool.name,"description":tool.description,"parameters":tool.input_schema,"strict":false})).collect::<Vec<_>>());
        }
        crate::apply_request_options(&mut body, &self.options);
        // Continuations need complete encrypted reasoning even if callers add other include fields.
        let includes = body["include"]
            .as_array_mut()
            .ok_or_else(|| WaseemError::Config("Responses include must be an array".into()))?;
        if !includes
            .iter()
            .any(|value| value == "reasoning.encrypted_content")
        {
            includes.push(json!("reasoning.encrypted_content"));
        }
        let request = self
            .client
            .post(format!("{}/responses", self.base_url.trim_end_matches('/')))
            .timeout(std::time::Duration::from_secs(300))
            .json(&body);
        let request = if self.api_key.is_empty() {
            request
        } else if let Some(header) = &self.key_header {
            request.header(header, &self.api_key)
        } else {
            request.bearer_auth(&self.api_key)
        };
        let response = request
            .send()
            .await
            .map_err(|error| provider_error(&self.name, error.to_string()))?;
        if !response.status().is_success() {
            let status = response.status();
            return Err(provider_error(
                &self.name,
                format!(
                    "API error ({status}): {}",
                    response.text().await.unwrap_or_default()
                ),
            ));
        }
        let mut events = parse_sse(response.bytes_stream());
        let name = self.name.clone();
        let stream = async_stream::try_stream! {
            let mut completed = false;
            let mut emitted = BTreeSet::new();
            let mut text_items = BTreeSet::new();
            while let Some(event) = events.next().await {
                let event = event?;
                let data: Value = serde_json::from_str(&event.data)?;
                let kind = data["type"].as_str().or(event.event.as_deref()).unwrap_or("");
                match kind {
                    "response.output_text.delta" | "response.refusal.delta" => {
                        let delta = data["delta"].as_str().ok_or_else(|| provider_error(&name,"Missing text delta".into()))?;
                        let id = data["item_id"].as_str().ok_or_else(||provider_error(&name,"Missing text item ID".into()))?;
                        text_items.insert(id.to_string());
                        yield StreamChunk::TextDelta(delta.into());
                    }
                    "response.reasoning_summary_text.delta" => {
                        let delta = data["delta"].as_str().ok_or_else(|| provider_error(&name,"Missing reasoning summary delta".into()))?;
                        yield StreamChunk::ThinkingDelta(delta.into());
                    }
                    "response.output_item.done" => {
                        let item = &data["item"];
                        let id = item["id"].as_str().ok_or_else(|| provider_error(&name,"Missing completed item ID".into()))?;
                        if emitted.insert(id.to_string()) {
                            if let Some(chunk) = completed_item(item, &name, !text_items.contains(id))? { yield chunk; }
                        }
                    }
                    "response.completed" => {
                        let response = &data["response"];
                        if response["status"] != "completed" { Err(provider_error(&name,format!("Unexpected completion status: {}",response["status"])))?; }
                        let output = response["output"].as_array().ok_or_else(||provider_error(&name,"Completed response has no output array".into()))?;
                        // Some compatible servers omit output_item.done; final complete items remain authoritative.
                        for item in output {
                            let id = item["id"].as_str().ok_or_else(||provider_error(&name,"Missing output ID".into()))?;
                            if emitted.insert(id.into()) {
                                if let Some(chunk) = completed_item(item, &name, !text_items.contains(id))? { yield chunk; }
                            }
                        }
                        if let Some(usage) = response.get("usage").filter(|usage|usage.is_object()) {
                            yield StreamChunk::Usage { input_tokens: usage["input_tokens"].as_u64().unwrap_or(0), output_tokens: usage["output_tokens"].as_u64().unwrap_or(0) };
                        }
                        yield StreamChunk::Done;
                        completed = true;
                        break;
                    }
                    "error" | "response.failed" | "response.incomplete" => Err(provider_error(&name,data.to_string()))?,
                    _ => {}
                }
            }
            if !completed { Err(provider_error(&name,"Stream ended before response.completed".into()))?; }
        };
        Ok(Box::pin(stream))
    }
    fn provider_name(&self) -> &str {
        &self.name
    }
    fn model_id(&self) -> &str {
        &self.model
    }
}
fn provider_error(name: &str, message: String) -> WaseemError {
    WaseemError::Provider {
        provider: name.into(),
        message,
    }
}
fn completed_item(
    item: &Value,
    name: &str,
    include_text: bool,
) -> Result<Option<StreamChunk>, WaseemError> {
    match item["type"].as_str() {
        Some("function_call") => {
            let arguments = item["arguments"]
                .as_str()
                .ok_or_else(|| provider_error(name, "Missing function arguments".into()))?;
            let input: Value = serde_json::from_str(arguments)?;
            if !input.is_object() {
                return Err(provider_error(
                    name,
                    "Function arguments must be an object".into(),
                ));
            }
            Ok(Some(StreamChunk::ToolCall(ToolCall {
                id: item["call_id"]
                    .as_str()
                    .filter(|id| !id.is_empty())
                    .ok_or_else(|| provider_error(name, "Missing call_id".into()))?
                    .into(),
                name: item["name"]
                    .as_str()
                    .filter(|name| !name.is_empty())
                    .ok_or_else(|| provider_error(name, "Missing function name".into()))?
                    .into(),
                input,
                thought_signature: None,
            })))
        }
        Some("reasoning") => {
            let item: OpenAiReasoningItem = serde_json::from_value(item.clone())?;
            Ok(Some(StreamChunk::ReasoningItem(item)))
        }
        Some("message") => {
            if !include_text {
                return Ok(None);
            }
            let parts = item["content"]
                .as_array()
                .ok_or_else(|| provider_error(name, "Message has no content array".into()))?;
            let mut text = String::new();
            for part in parts {
                match part["type"].as_str() {
                    Some("output_text") => text.push_str(
                        part["text"]
                            .as_str()
                            .ok_or_else(|| provider_error(name, "Missing output text".into()))?,
                    ),
                    Some("refusal") => text.push_str(
                        part["refusal"]
                            .as_str()
                            .ok_or_else(|| provider_error(name, "Missing refusal text".into()))?,
                    ),
                    other => {
                        return Err(provider_error(
                            name,
                            format!("Unsupported message content: {other:?}"),
                        ))
                    }
                }
            }
            Ok((!text.is_empty()).then_some(StreamChunk::TextDelta(text)))
        }
        Some(other) => Err(provider_error(
            name,
            format!("Unsupported Responses output item: {other}"),
        )),
        None => Err(provider_error(name, "Missing output item type".into())),
    }
}
fn map_messages(messages: &[ChatMessage]) -> Result<Vec<Value>, WaseemError> {
    let mut input = Vec::new();
    for message in messages {
        let role = match message.role {
            MessageRole::System => "system",
            MessageRole::Assistant => "assistant",
            _ => "user",
        };
        // Keep each assistant's reasoning, text and tool calls in their persisted order.
        for block in &message.content {
            match block {
                ContentBlock::Text { text } => input.push(json!({"role":role,"content":text})),
                ContentBlock::Image {url,base64,media_type} if message.role == MessageRole::User => {
                    let url = match (url,base64,media_type) { (Some(url),_,_)=>url.clone(), (_,Some(data),Some(mime))=>format!("data:{mime};base64,{data}"), _=>return Err(WaseemError::Config("Responses images require a URL or base64 and media type".into())) };
                    input.push(json!({"role":"user","content":[{"type":"input_image","image_url":url}]}));
                }
                ContentBlock::ToolUse {id,name,input:args,..} => input.push(json!({"type":"function_call","call_id":id,"name":name,"arguments":args.to_string()})),
                ContentBlock::ToolResult {tool_use_id,content,..} => input.push(json!({"type":"function_call_output","call_id":tool_use_id,"output":content})),
                ContentBlock::OpenAiReasoning { item } => {
                    let mut value = serde_json::to_value(item)?;
                    value["type"] = json!("reasoning");
                    input.push(value);
                }
                ContentBlock::Thinking {..} | ContentBlock::RedactedThinking {..} => {},
                _ => return Err(WaseemError::Config("Unsupported content for Responses API".into())),
            }
        }
    }
    Ok(input)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stateless_history_preserves_call_ids_and_encrypted_reasoning() {
        let mut assistant = ChatMessage::user("");
        assistant.role = MessageRole::Assistant;
        assistant.content = vec![ContentBlock::OpenAiReasoning { item: serde_json::from_value(json!({"id":"rs_1","summary":[{"type":"summary_text","text":"summary"}],"encrypted_content":"opaque-encrypted-value"})).unwrap() }, ContentBlock::ToolUse {id:"call_1".into(),name:"read".into(),input:json!({"path":"file.txt"}),thought_signature:None}];
        let history = map_messages(&[
            assistant,
            ChatMessage::tool_result("call_1", "actual file data"),
        ])
        .unwrap();
        assert_eq!(history[0]["type"], "reasoning");
        assert_eq!(history[0]["encrypted_content"], "opaque-encrypted-value");
        assert_eq!(history[1]["call_id"], "call_1");
        assert_eq!(history[2]["type"], "function_call_output");
        assert_eq!(history[2]["output"], "actual file data");
        assert!(completed_item(
            &json!({"type":"function_call","call_id":"call_1","name":"read","arguments":"[]"}),
            "test",
            false
        )
        .is_err());
    }
}
