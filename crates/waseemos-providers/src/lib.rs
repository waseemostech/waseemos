//! # waseemos-providers
//!
//! AI provider clients: Anthropic, OpenAI, Google Gemini, Ollama.
//! Each provider implements the `AiProvider` trait for unified streaming chat.

mod aggregator;
pub mod anthropic;
pub mod auth_store;
pub mod bedrock;
pub mod codex;
pub mod discovery;
pub mod factory;
pub mod gemini;
pub mod login;
pub mod ollama;
pub mod openai;
pub mod responses;
mod thinking;
pub use responses::ResponsesProvider;
pub mod provider;
pub mod quota;
pub use factory::{
    create_provider, create_routed_provider, is_model_failover_error, ActiveModel,
    CompatibleProvider, ProviderRoute, COMPATIBLE_PROVIDERS,
};
pub mod sse;

pub use anthropic::AnthropicProvider;
pub use auth_store::{AuthProfile, AuthStore};
pub use bedrock::BedrockProvider;
pub use codex::CodexProvider;
pub use gemini::GeminiProvider;
pub use ollama::OllamaProvider;
pub use openai::OpenAiProvider;
pub use provider::AiProvider;

fn validate_request_options(
    options: &std::collections::BTreeMap<String, serde_json::Value>,
) -> Result<(), waseemos_types::WaseemError> {
    if options.keys().any(|key| {
        matches!(
            key.as_str(),
            "model" | "messages" | "contents" | "system" | "systemInstruction" | "tools" | "stream"
        )
    }) {
        return Err(waseemos_types::WaseemError::Config(
            "request_options cannot replace model, messages, system, tools or stream".into(),
        ));
    }
    Ok(())
}
fn apply_request_options(
    body: &mut serde_json::Value,
    options: &std::collections::BTreeMap<String, serde_json::Value>,
) {
    for (key, value) in options {
        body[key] = value.clone();
    }
}
