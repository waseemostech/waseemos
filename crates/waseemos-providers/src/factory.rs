//! Construct native and compatible providers without embedding credentials.
use crate::{
    AiProvider, AnthropicProvider, AuthStore, BedrockProvider, CodexProvider, GeminiProvider,
    OllamaProvider, OpenAiProvider, ResponsesProvider,
};
use waseemos_config::WaseemosConfig;
use waseemos_types::{
    model::{ModelId, ProviderKind},
    WaseemError,
};

#[derive(Debug, Clone, Copy, serde::Serialize)]
pub struct CompatibleProvider {
    pub name: &'static str,
    pub base_url: &'static str,
    pub api_key_env: &'static str,
    pub auth_required: bool,
}

/// Chat Completions presets; model IDs are supplied by the user, never guessed.
pub const COMPATIBLE_PROVIDERS: &[CompatibleProvider] = &[
    CompatibleProvider {
        name: "openai",
        base_url: "https://api.openai.com/v1",
        api_key_env: "OPENAI_API_KEY",
        auth_required: true,
    },
    CompatibleProvider {
        name: "deepseek",
        base_url: "https://api.deepseek.com",
        api_key_env: "DEEPSEEK_API_KEY",
        auth_required: true,
    },
    CompatibleProvider {
        name: "groq",
        base_url: "https://api.groq.com/openai/v1",
        api_key_env: "GROQ_API_KEY",
        auth_required: true,
    },
    CompatibleProvider {
        name: "mistral",
        base_url: "https://api.mistral.ai/v1",
        api_key_env: "MISTRAL_API_KEY",
        auth_required: true,
    },
    CompatibleProvider {
        name: "openrouter",
        base_url: "https://openrouter.ai/api/v1",
        api_key_env: "OPENROUTER_API_KEY",
        auth_required: true,
    },
    CompatibleProvider {
        name: "together",
        base_url: "https://api.together.xyz/v1",
        api_key_env: "TOGETHER_API_KEY",
        auth_required: true,
    },
    CompatibleProvider {
        name: "xai",
        base_url: "https://api.x.ai/v1",
        api_key_env: "XAI_API_KEY",
        auth_required: true,
    },
    CompatibleProvider {
        name: "lmstudio",
        base_url: "http://127.0.0.1:1234/v1",
        api_key_env: "LMSTUDIO_API_KEY",
        auth_required: false,
    },
];

pub async fn create_provider(
    config: &WaseemosConfig,
    model: &ModelId,
) -> Result<Box<dyn AiProvider>, WaseemError> {
    let mut options = config
        .providers
        .get(&model.provider)
        .cloned()
        .unwrap_or_default();
    let preset = COMPATIBLE_PROVIDERS
        .iter()
        .find(|p| p.name == model.provider);
    let format = options
        .api_format
        .or_else(|| match model.provider.as_str() {
            "openai" => Some(ProviderKind::OpenAiResponses),
            "anthropic" => Some(ProviderKind::Anthropic),
            "google" | "gemini" => Some(ProviderKind::Google),
            "ollama" => Some(ProviderKind::Ollama),
            "bedrock" => Some(ProviderKind::Bedrock),
            "codex" => Some(ProviderKind::Codex),
            "openai-compatible" => Some(ProviderKind::OpenAiCompatible),
            _ if preset.is_some() => Some(ProviderKind::OpenAiCompatible),
            _ => None,
        })
        .ok_or_else(|| {
            WaseemError::Config(format!(
                "Unknown provider '{}'; configure providers.{}.api_format and base_url",
                model.provider, model.provider
            ))
        })?;
    if config.agent.max_tokens == 0 {
        return Err(WaseemError::Config(
            "agent.max_tokens must be greater than zero".into(),
        ));
    }
    if options.region.is_some() && format != ProviderKind::Bedrock {
        return Err(WaseemError::Config(format!(
            "provider '{}' sets 'region', but region is only used by Bedrock; remove it from non-Bedrock providers",
            model.provider
        )));
    }
    if let Some(level) = config.agent.thinking {
        let output_limit = options
            .request_options
            .get("max_tokens")
            .and_then(serde_json::Value::as_u64)
            .and_then(|value| u32::try_from(value).ok())
            .unwrap_or(config.agent.max_tokens);
        crate::thinking::apply(
            &mut options.request_options,
            format,
            &model.provider,
            &model.model,
            level,
            output_limit,
        )?;
    }
    match format {
        ProviderKind::OpenAiResponses => {
            options
                .request_options
                .entry("max_output_tokens".into())
                .or_insert(config.agent.max_tokens.into());
        }
        ProviderKind::Anthropic => {
            options
                .request_options
                .entry("max_tokens".into())
                .or_insert(config.agent.max_tokens.into());
        }
        ProviderKind::OpenAi | ProviderKind::OpenAiCompatible => {
            if !options.request_options.contains_key("max_tokens")
                && !options
                    .request_options
                    .contains_key("max_completion_tokens")
            {
                let field = if model.provider == "openai" {
                    "max_completion_tokens"
                } else {
                    "max_tokens"
                };
                options
                    .request_options
                    .insert(field.into(), config.agent.max_tokens.into());
            }
        }
        ProviderKind::Google => {
            let generation = options
                .request_options
                .entry("generationConfig".into())
                .or_insert(serde_json::json!({}));
            generation
                .as_object_mut()
                .ok_or_else(|| WaseemError::Config("generationConfig must be an object".into()))?
                .entry("maxOutputTokens")
                .or_insert(config.agent.max_tokens.into());
        }
        ProviderKind::Ollama => {
            let sampling = options
                .request_options
                .entry("options".into())
                .or_insert(serde_json::json!({}));
            sampling
                .as_object_mut()
                .ok_or_else(|| WaseemError::Config("Ollama options must be an object".into()))?
                .entry("num_predict")
                .or_insert(config.agent.max_tokens.into());
        }
        ProviderKind::Bedrock | ProviderKind::Codex => {}
    }
    let generated_env = format!(
        "{}_API_KEY",
        model.provider.replace('-', "_").to_ascii_uppercase()
    );
    let default_env = match model.provider.as_str() {
        "anthropic" => "ANTHROPIC_API_KEY",
        "google" | "gemini" => "GEMINI_API_KEY",
        "ollama" => "OLLAMA_API_KEY",
        "bedrock" => "",
        _ => preset.map_or(generated_env.as_str(), |p| p.api_key_env),
    };
    let env_key = options.api_key_env.as_deref().unwrap_or(default_env);
    let explicit_key = options
        .api_key
        .clone()
        .or_else(|| {
            (!env_key.is_empty())
                .then(|| std::env::var(env_key).ok())
                .flatten()
        })
        .filter(|k| !k.trim().is_empty());
    let auth_required = options.auth_required.unwrap_or_else(|| match format {
        ProviderKind::Ollama | ProviderKind::Bedrock | ProviderKind::Codex => false,
        _ => preset.is_none_or(|p| p.auth_required),
    });
    let store = if explicit_key.is_some() || !auth_required {
        None
    } else {
        Some(AuthStore::load().await?)
    };
    let profile = store.as_ref().and_then(|s| {
        s.get_profile(&model.provider)
            .or_else(|| s.default_profile().filter(|p| p.provider == model.provider))
    });
    let key = explicit_key
        .or_else(|| profile.map(|p| p.api_key.clone()))
        .filter(|k| !k.trim().is_empty());
    let require_key = || {
        key.clone().ok_or_else(|| WaseemError::AuthError {
            provider: model.provider.clone(),
            message: format!("Set {env_key} in the environment or configure an auth profile"),
        })
    };
    let base_url = options
        .base_url
        .clone()
        .or_else(|| profile.and_then(|p| p.base_url.clone()))
        .or_else(|| preset.map(|p| p.base_url.to_owned()));
    if let Some(url) = &base_url {
        validate_endpoint(url, key.is_some())?;
    }
    if !matches!(
        format,
        ProviderKind::OpenAi | ProviderKind::OpenAiCompatible | ProviderKind::OpenAiResponses
    ) && options.api_key_header.is_some()
    {
        return Err(WaseemError::Config(
            "api_key_header is supported only for openai, openai-compatible and openai-responses providers".into(),
        ));
    }
    crate::validate_request_options(&options.request_options)?;
    let provider: Result<Box<dyn AiProvider>, WaseemError> = match format {
        ProviderKind::Anthropic => {
            let api_key = if auth_required {
                require_key()?
            } else {
                key.unwrap_or_default()
            };
            let mut p = AnthropicProvider::new(api_key, model.model.clone())
                .with_request_options(options.request_options)?;
            if let Some(url) = base_url {
                p = p.with_base_url(url);
            }
            Ok(Box::new(p))
        }
        ProviderKind::Google => {
            let api_key = if auth_required {
                require_key()?
            } else {
                key.unwrap_or_default()
            };
            let mut p = GeminiProvider::new(api_key, model.model.clone())
                .with_request_options(options.request_options)?;
            if let Some(url) = base_url {
                p = p.with_base_url(url);
            }
            Ok(Box::new(p))
        }
        ProviderKind::OpenAiResponses => {
            let url = base_url.ok_or_else(|| {
                WaseemError::Config("Responses provider requires base_url".into())
            })?;
            let api_key = if auth_required {
                require_key()?
            } else {
                key.unwrap_or_default()
            };
            Ok(Box::new(
                ResponsesProvider::new(api_key, model.model.clone())
                    .with_name(model.provider.clone())
                    .with_base_url(url)
                    .with_key_header(options.api_key_header)
                    .with_request_options(options.request_options)?,
            ))
        }
        ProviderKind::OpenAi | ProviderKind::OpenAiCompatible => {
            let url = base_url.ok_or_else(|| {
                WaseemError::Config("Custom Chat Completions provider requires base_url".into())
            })?;
            let api_key = if auth_required {
                require_key()?
            } else {
                key.unwrap_or_default()
            };
            let p = OpenAiProvider::new(api_key, model.model.clone())
                .with_name(model.provider.clone())
                .with_base_url(url)
                .with_key_header(options.api_key_header)
                .with_request_options(options.request_options)?;
            Ok(Box::new(p))
        }
        ProviderKind::Ollama => {
            let url = base_url.or_else(|| std::env::var("OLLAMA_HOST").ok());
            if let Some(url) = &url {
                validate_endpoint(url, key.is_some())?;
            }
            let key = if auth_required {
                Some(require_key()?)
            } else {
                key
            };
            Ok(Box::new(
                OllamaProvider::new(model.model.clone(), url)
                    .with_api_key(key)
                    .with_request_options(options.request_options)?,
            ))
        }
        ProviderKind::Codex => {
            let effort = options
                .request_options
                .remove("codex_reasoning_effort")
                .and_then(|value| value.as_str().map(str::to_owned));
            if options.api_key.is_some()
                || options.api_key_env.is_some()
                || options.base_url.is_some()
                || !options.request_options.is_empty()
            {
                return Err(WaseemError::Config(
                    "Codex authenticates through the official CLI account login; api_key, api_key_env, base_url and request_options are unsupported".into(),
                ));
            }
            Ok(Box::new(
                CodexProvider::new(model.model.clone()).with_reasoning_effort(effort),
            ))
        }
        ProviderKind::Bedrock => {
            if !options.request_options.is_empty() || key.is_some() {
                return Err(WaseemError::Config("Bedrock uses AWS credential configuration; request_options and provider API keys are unsupported".into()));
            }
            if base_url.is_some() {
                return Err(WaseemError::Config(
                    "Bedrock custom base_url is not supported by the AWS CLI adapter".into(),
                ));
            }
            Ok(Box::new(
                BedrockProvider::new(
                    model.model.clone(),
                    options
                        .region
                        .or_else(|| std::env::var("AWS_REGION").ok())
                        .or_else(|| std::env::var("AWS_DEFAULT_REGION").ok())
                        .unwrap_or_default(),
                )
                .with_max_tokens(config.agent.max_tokens),
            ))
        }
    };
    let provider = provider?;
    if provider.provider_name() == model.provider {
        Ok(provider)
    } else {
        Ok(Box::new(NamedProvider {
            name: model.provider.clone(),
            inner: provider,
        }))
    }
}

/// A primary provider plus transparent same-provider model failover.
///
/// `ProviderRoute::provider` can be handed to the agent runner. When the
/// primary model call fails before any stream is produced (rate limit, model
/// removed, payment required, provider 5xx or transport error), the wrapper
/// retries the next available model of the same provider and remembers which
/// model served the request, so the runtime can persist the automatic switch.
pub struct ProviderRoute {
    provider: Box<dyn AiProvider>,
    candidates: Vec<ModelId>,
    active: std::sync::Arc<std::sync::Mutex<usize>>,
}

/// Handle to the model that most recently served a route; cloneable so the
/// runtime can read it after the provider was moved into the agent runner.
#[derive(Clone)]
pub struct ActiveModel {
    candidates: Vec<ModelId>,
    active: std::sync::Arc<std::sync::Mutex<usize>>,
}

impl ActiveModel {
    pub fn current(&self) -> ModelId {
        let index = *self
            .active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.candidates
            .get(index)
            .cloned()
            .unwrap_or_else(|| self.candidates[0].clone())
    }
}

impl ProviderRoute {
    /// Model that served the latest successful call (primary until a failover).
    pub fn active_model(&self) -> ModelId {
        let index = *self
            .active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.candidates
            .get(index)
            .cloned()
            .unwrap_or_else(|| self.candidates[0].clone())
    }

    /// Cloneable handle for reading the active model after moving the provider.
    pub fn active_handle(&self) -> ActiveModel {
        ActiveModel {
            candidates: self.candidates.clone(),
            active: self.active.clone(),
        }
    }

    /// Number of models this route can try (primary plus fallbacks).
    pub fn candidate_count(&self) -> usize {
        self.candidates.len()
    }

    pub fn into_provider(self) -> Box<dyn AiProvider> {
        self.provider
    }
}

/// Build a provider route for `primary` with up to three fallback models of
/// the same provider. The primary provider must construct successfully;
/// unusable fallbacks are skipped.
pub async fn create_routed_provider(
    config: &WaseemosConfig,
    primary: &ModelId,
    fallbacks: &[ModelId],
) -> Result<ProviderRoute, WaseemError> {
    let primary_provider = create_provider(config, primary).await?;
    let mut providers: Vec<Box<dyn AiProvider>> = vec![primary_provider];
    let mut candidates: Vec<ModelId> = vec![primary.clone()];
    for candidate in fallbacks {
        if providers.len() >= 4 {
            break;
        }
        if candidate == primary || candidates.contains(candidate) {
            continue;
        }
        if let Ok(provider) = create_provider(config, candidate).await {
            providers.push(provider);
            candidates.push(candidate.clone());
        }
    }
    let active = std::sync::Arc::new(std::sync::Mutex::new(0));
    if providers.len() == 1 {
        let provider = providers.pop().expect("primary provider");
        return Ok(ProviderRoute {
            provider,
            candidates,
            active,
        });
    }
    let provider: Box<dyn AiProvider> = Box::new(FailoverProvider {
        providers,
        active: active.clone(),
    });
    Ok(ProviderRoute {
        provider,
        candidates,
        active,
    })
}

/// True when a provider call failed for a reason another model of the same
/// provider may not share (rate limit, model removal, payment required,
/// upstream outage, transport failure). Authentication failures are excluded.
pub fn is_model_failover_error(error: &WaseemError) -> bool {
    let text = error.to_string().to_ascii_lowercase();
    // Providers format HTTP failures as `API error (<code> <reason phrase>): …`
    // (for example `API error (402 Payment Required): …`), so the code is
    // matched up to the following space or closing parenthesis.
    let status_codes = [
        "400", "402", "404", "429", "500", "502", "503", "504", "529",
    ];
    if status_codes.iter().any(|code| {
        let marker = format!("api error ({code}");
        text.match_indices(&marker).any(|(start, _)| {
            matches!(
                text.as_bytes().get(start + marker.len()),
                None | Some(b' ') | Some(b')')
            )
        })
    }) {
        return true;
    }
    [
        "rate_limit",
        "rate limit",
        "model_not_found",
        "model not found",
        "does not exist",
        "is not supported",
        "overloaded",
        "temporarily unavailable",
        "error sending request",
        "connection refused",
        "connection reset",
        "timed out",
    ]
    .iter()
    .any(|marker| text.contains(marker))
}

struct FailoverProvider {
    providers: Vec<Box<dyn AiProvider>>,
    active: std::sync::Arc<std::sync::Mutex<usize>>,
}

impl FailoverProvider {
    fn active_index(&self) -> usize {
        *self
            .active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[async_trait::async_trait]
impl AiProvider for FailoverProvider {
    async fn chat_stream(
        &self,
        system_prompt: &str,
        messages: &[waseemos_types::message::ChatMessage],
        tools: &[waseemos_types::tool::ToolDefinition],
    ) -> Result<
        std::pin::Pin<
            Box<
                dyn futures_util::Stream<
                        Item = Result<waseemos_types::tool::StreamChunk, WaseemError>,
                    > + Send,
            >,
        >,
        WaseemError,
    > {
        let start = self.active_index().min(self.providers.len() - 1);
        let mut tried = 0usize;
        for index in start..self.providers.len() {
            tried += 1;
            match self.providers[index]
                .chat_stream(system_prompt, messages, tools)
                .await
            {
                Ok(stream) => {
                    if index != start {
                        *self
                            .active
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner()) = index;
                    }
                    return Ok(stream);
                }
                Err(error) => {
                    let can_retry =
                        index + 1 < self.providers.len() && is_model_failover_error(&error);
                    if !can_retry {
                        // Every candidate of a multi-model route was tried and
                        // each failed with a retryable error: report the route
                        // failure instead of the last model's raw error.
                        if tried > 1 && is_model_failover_error(&error) {
                            return Err(WaseemError::Provider {
                                provider: self.providers[start].provider_name().to_owned(),
                                message: "no model candidate could serve the request".into(),
                            });
                        }
                        return Err(error);
                    }
                }
            }
        }
        Err(WaseemError::Provider {
            provider: self.providers[start].provider_name().to_owned(),
            message: "no model candidate could serve the request".into(),
        })
    }

    fn provider_name(&self) -> &str {
        // Every candidate belongs to the same provider prefix.
        self.providers[0].provider_name()
    }

    fn model_id(&self) -> &str {
        self.providers[0].model_id()
    }
}

struct NamedProvider {
    name: String,
    inner: Box<dyn AiProvider>,
}
#[async_trait::async_trait]
impl AiProvider for NamedProvider {
    async fn chat_stream(
        &self,
        system: &str,
        messages: &[waseemos_types::message::ChatMessage],
        tools: &[waseemos_types::tool::ToolDefinition],
    ) -> Result<
        std::pin::Pin<
            Box<
                dyn futures_util::Stream<
                        Item = Result<waseemos_types::tool::StreamChunk, WaseemError>,
                    > + Send,
            >,
        >,
        WaseemError,
    > {
        self.inner.chat_stream(system, messages, tools).await
    }
    fn provider_name(&self) -> &str {
        &self.name
    }
    fn model_id(&self) -> &str {
        self.inner.model_id()
    }
}

pub fn validate_endpoint(value: &str, has_key: bool) -> Result<(), WaseemError> {
    let url = reqwest::Url::parse(value).map_err(|_| {
        WaseemError::Config("Provider base_url must be an absolute HTTP(S) URL".into())
    })?;
    let local = url.host_str().is_some_and(|host| {
        host == "localhost"
            || host
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    });
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || (has_key && url.scheme() == "http" && !local)
    {
        return Err(WaseemError::Config("Provider URL must use HTTP(S), contain no credentials/query/fragment, and use HTTPS when sending a key outside loopback".into()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn endpoint_security() {
        assert!(validate_endpoint("http://127.0.0.1:1234/v1", true).is_ok());
        assert!(validate_endpoint("http://[::1]:1234/v1", true).is_ok());
        assert!(validate_endpoint("http://example.org/v1", true).is_err());
        assert!(validate_endpoint("https://key@example.org/v1", true).is_err());
        assert!(validate_endpoint("https://example.org/v1?key=secret", true).is_err());
    }
    #[tokio::test]
    async fn custom_and_named_providers_preserve_identity() {
        let mut config = WaseemosConfig::default();
        for name in [
            "deepseek",
            "groq",
            "mistral",
            "openrouter",
            "together",
            "xai",
            "private",
        ] {
            config.providers.insert(
                name.into(),
                waseemos_config::schema::ProviderConfig {
                    api_key: Some("test-key".into()),
                    api_format: Some(ProviderKind::OpenAiCompatible),
                    base_url: Some("http://127.0.0.1:1234/v1".into()),
                    ..Default::default()
                },
            );
            let p = create_provider(&config, &ModelId::new(name, "owner/model"))
                .await
                .unwrap();
            assert_eq!(p.provider_name(), name);
            assert_eq!(p.model_id(), "owner/model");
        }
        let p = create_provider(&config, &ModelId::new("lmstudio", "loaded-model"))
            .await
            .unwrap();
        assert_eq!(p.provider_name(), "lmstudio");
        assert!(create_provider(&config, &ModelId::new("unknown", "model"))
            .await
            .is_err());
    }

    #[test]
    fn failover_errors_match_http_status_with_reason_phrase() {
        let provider_error = |message: &str| WaseemError::Provider {
            provider: "openrouter".into(),
            message: message.into(),
        };
        // Real reqwest/hyper status Display form: `API error (402 Payment Required): …`.
        assert!(is_model_failover_error(&provider_error(
            "API error (402 Payment Required): {\"error\":{\"message\":\"This request requires more credits\"}}"
        )));
        assert!(is_model_failover_error(&provider_error(
            "API error (429 Too Many Requests): {\"error\":{\"message\":\"slow down\"}}"
        )));
        assert!(is_model_failover_error(&provider_error(
            "API error (503 Service Unavailable): {}"
        )));
        assert!(!is_model_failover_error(&provider_error(
            "API error (401 Unauthorized): {\"error\":{\"message\":\"bad key\"}}"
        )));
        assert!(!is_model_failover_error(&provider_error(
            "API error (403 Forbidden): {\"error\":{\"message\":\"forbidden\"}}"
        )));
        // A code that merely starts with a failover code must not match.
        assert!(!is_model_failover_error(&provider_error(
            "API error (4001 Something): {}"
        )));
        assert!(!is_model_failover_error(&provider_error(
            "invalid JSON body"
        )));
    }

    #[tokio::test]
    async fn region_is_rejected_for_non_bedrock_providers() {
        let mut config = WaseemosConfig::default();
        config.providers.insert(
            "openai".into(),
            waseemos_config::schema::ProviderConfig {
                api_key: Some("test-key".into()),
                region: Some("us-east-1".into()),
                ..Default::default()
            },
        );
        let error = create_provider(&config, &ModelId::new("openai", "gpt-4.1"))
            .await
            .err()
            .expect("region on non-Bedrock provider must be rejected");
        assert!(
            error.to_string().contains("region") && error.to_string().contains("Bedrock"),
            "{error}"
        );

        // Custom provider explicitly using Bedrock format is allowed.
        config.providers.insert(
            "my-bedrock".into(),
            waseemos_config::schema::ProviderConfig {
                api_format: Some(ProviderKind::Bedrock),
                region: Some("us-east-1".into()),
                ..Default::default()
            },
        );
        assert!(
            create_provider(&config, &ModelId::new("my-bedrock", "anthropic.claude"))
                .await
                .is_ok()
        );
    }
}
