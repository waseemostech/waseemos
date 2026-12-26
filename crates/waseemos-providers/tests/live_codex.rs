//! Opt-in live test against the real installed official Codex CLI and the
//! account owner's actual sign-in. Run explicitly:
//! `cargo test -p waseemos-providers --test live_codex -- --ignored`
//! Override the model with `WASEEMOS_LIVE_CODEX_MODEL`.
use futures_util::StreamExt;
use waseemos_config::WaseemosConfig;
use waseemos_providers::create_provider;
use waseemos_types::{model::ModelId, tool::StreamChunk};

#[tokio::test]
#[ignore = "requires the installed official Codex CLI and a real account sign-in"]
async fn live_codex_exec_turn_returns_real_model_text() {
    let model =
        std::env::var("WASEEMOS_LIVE_CODEX_MODEL").unwrap_or_else(|_| "gpt-5.6-terra".into());
    let provider = create_provider(&WaseemosConfig::default(), &ModelId::new("codex", model))
        .await
        .unwrap();
    let stream = provider
        .chat_stream(
            "Answer briefly.",
            &[waseemos_types::message::ChatMessage::user(
                "What is 7 plus 8? Answer with just the number.",
            )],
            &[],
        )
        .await
        .expect("live Codex turn must start (sign in with the official CLI first)");
    let chunks: Vec<_> = stream.collect().await;
    let text: String = chunks
        .iter()
        .filter_map(|chunk| match chunk {
            Ok(StreamChunk::TextDelta(text)) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        chunks.iter().any(|c| matches!(c, Ok(StreamChunk::Done))),
        "live turn must complete: {chunks:?}"
    );
    assert!(!text.trim().is_empty(), "live turn must return real text");
    eprintln!("live codex reply: {text}");
}
