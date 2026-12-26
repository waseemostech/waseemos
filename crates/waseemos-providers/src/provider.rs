//! Core `AiProvider` trait that all providers implement.

use async_trait::async_trait;
use std::pin::Pin;
use tokio_stream::Stream;
use waseemos_types::message::ChatMessage;
use waseemos_types::tool::{StreamChunk, ToolDefinition};
use waseemos_types::WaseemError;

/// Trait for AI model providers (Anthropic, OpenAI, Google, Ollama, etc.).
#[async_trait]
pub trait AiProvider: Send + Sync {
    /// Stream a chat completion response.
    async fn chat_stream(
        &self,
        system_prompt: &str,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
    ) -> Result<Pin<Box<dyn Stream<Item = Result<StreamChunk, WaseemError>> + Send>>, WaseemError>;

    /// Provider name (e.g., "anthropic").
    fn provider_name(&self) -> &str;

    /// Model ID (e.g., "claude-opus-4-5").
    fn model_id(&self) -> &str;

    /// Full model identifier (e.g., "anthropic/claude-opus-4-5").
    fn full_model_id(&self) -> String {
        format!("{}/{}", self.provider_name(), self.model_id())
    }
}
