//! Translate explicit thinking overrides into the selected provider's real request fields.
use serde_json::{json, Value};
use std::collections::BTreeMap;
use waseemos_types::{model::ProviderKind, session::ThinkingLevel, WaseemError};

pub(crate) fn apply(
    options: &mut BTreeMap<String, Value>,
    format: ProviderKind,
    provider: &str,
    model: &str,
    level: ThinkingLevel,
    output_limit: u32,
) -> Result<(), WaseemError> {
    let effort = match level {
        ThinkingLevel::Off => "none",
        ThinkingLevel::Minimal => "minimal",
        ThinkingLevel::Low => "low",
        ThinkingLevel::Medium => "medium",
        ThinkingLevel::High => "high",
        ThinkingLevel::ExtraHigh => "xhigh",
    };
    match format {
        ProviderKind::OpenAiResponses => {
            object(options, "reasoning")?.insert("effort".into(), json!(effort));
        }
        ProviderKind::OpenAi => {
            options.insert("reasoning_effort".into(), json!(effort));
        }
        ProviderKind::OpenAiCompatible if provider == "openai" => {
            options.insert("reasoning_effort".into(), json!(effort));
        }
        ProviderKind::Ollama => {
            options.insert("think".into(), json!(level != ThinkingLevel::Off));
        }
        ProviderKind::Anthropic => {
            if level == ThinkingLevel::Off {
                options.insert("thinking".into(), json!({"type":"disabled"}));
            } else if options
                .get("thinking")
                .is_some_and(|thinking| thinking["type"] == "adaptive")
            {
                let adaptive_effort = match level {
                    ThinkingLevel::Minimal | ThinkingLevel::Low => "low",
                    ThinkingLevel::Medium => "medium",
                    ThinkingLevel::High => "high",
                    ThinkingLevel::ExtraHigh => "max",
                    ThinkingLevel::Off => unreachable!(),
                };
                object(options, "output_config")?.insert("effort".into(), json!(adaptive_effort));
            } else {
                let budget = level.budget_tokens().expect("off was handled above");
                if budget >= output_limit {
                    return Err(WaseemError::Config(format!("Anthropic thinking budget {budget} must be below max_tokens {output_limit}; increase the output limit or choose a lower thinking level")));
                }
                options.insert(
                    "thinking".into(),
                    json!({"type":"enabled","budget_tokens":budget}),
                );
            }
        }
        ProviderKind::Google => {
            let thinking = object(options, "generationConfig")?
                .entry("thinkingConfig")
                .or_insert(json!({}))
                .as_object_mut()
                .ok_or_else(|| WaseemError::Config("thinkingConfig must be an object".into()))?;
            if model.starts_with("gemini-2.5") || level == ThinkingLevel::Off {
                thinking.remove("thinkingLevel");
                thinking.insert(
                    "thinkingBudget".into(),
                    json!(level.budget_tokens().unwrap_or(0)),
                );
            } else if model.starts_with("gemini-3") || model.starts_with("gemini-4") {
                if level == ThinkingLevel::ExtraHigh {
                    return Err(WaseemError::Config(
                        "Gemini thinkingLevel does not support xhigh".into(),
                    ));
                }
                thinking.remove("thinkingBudget");
                thinking.insert("thinkingLevel".into(), json!(effort));
            } else {
                return Err(WaseemError::Config("This Gemini model has no configured thinking mapping; use native request_options".into()));
            }
        }
        ProviderKind::Codex => {
            // The official CLI validates the effort against the selected
            // model's supported levels (account model catalog includes
            // low/medium/high/xhigh and beyond) and reports unsupported
            // combinations itself; pass the requested level through.
            options.insert("codex_reasoning_effort".into(), json!(effort));
        }
        ProviderKind::OpenAiCompatible | ProviderKind::Bedrock => {
            // Generic Chat Completions endpoints and the Bedrock adapter have
            // no portable reasoning field. Keep the provider's native default
            // instead of failing every request because a global default such
            // as `agent.thinking = "high"` is set; native fields still go
            // through `request_options`.
        }
    }
    Ok(())
}
fn object<'a>(
    options: &'a mut BTreeMap<String, Value>,
    key: &str,
) -> Result<&'a mut serde_json::Map<String, Value>, WaseemError> {
    options
        .entry(key.into())
        .or_insert(json!({}))
        .as_object_mut()
        .ok_or_else(|| WaseemError::Config(format!("{key} must be an object")))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_thinking_sets_real_protocol_fields_and_preserves_other_options() {
        let mut options = BTreeMap::from([("think".into(), json!(false))]);
        apply(
            &mut options,
            ProviderKind::Ollama,
            "ollama",
            "qwen3:0.6b",
            ThinkingLevel::High,
            8192,
        )
        .unwrap();
        assert_eq!(options["think"], true);
        let mut options = BTreeMap::from([("reasoning".into(), json!({"summary":"auto"}))]);
        apply(
            &mut options,
            ProviderKind::OpenAiResponses,
            "openai",
            "model",
            ThinkingLevel::Low,
            8192,
        )
        .unwrap();
        assert_eq!(options["reasoning"]["effort"], "low");
        assert_eq!(options["reasoning"]["summary"], "auto");
        assert!(apply(
            &mut BTreeMap::new(),
            ProviderKind::Anthropic,
            "anthropic",
            "model",
            ThinkingLevel::High,
            8192
        )
        .is_err());
        // Generic Chat Completions providers have no portable thinking field:
        // the global default is left to the provider instead of failing.
        let mut options = BTreeMap::new();
        apply(
            &mut options,
            ProviderKind::OpenAiCompatible,
            "openrouter",
            "nvidia/nemotron-3.5-lightning:free",
            ThinkingLevel::High,
            8192,
        )
        .unwrap();
        assert!(options.is_empty());
        assert!(apply(
            &mut options,
            ProviderKind::Bedrock,
            "bedrock",
            "anthropic.claude",
            ThinkingLevel::High,
            8192
        )
        .is_ok());
        assert!(options.is_empty());
    }
}
