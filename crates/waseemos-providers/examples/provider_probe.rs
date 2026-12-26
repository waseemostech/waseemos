//! Make a real streaming request using the same factory as the gateway.
use futures_util::StreamExt;
use std::io::Write;
use waseemos_types::{message::ChatMessage, model::ModelId, tool::StreamChunk};
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let model = args
        .next()
        .ok_or("usage: provider_probe provider/model [config.json]")?;
    let model = ModelId::parse(&model).ok_or("model must be provider/model")?;
    let config = if let Some(path) = args.next() {
        waseemos_config::io::load_config(std::path::Path::new(&path))?
    } else {
        waseemos_config::io::load_default_config()?
    };
    let provider = waseemos_providers::create_provider(&config, &model).await?;
    let mut stream = provider
        .chat_stream(
            "Answer briefly.",
            &[ChatMessage::user(
                "What is 7 plus 8? Answer with just the number.",
            )],
            &[],
        )
        .await?;
    let mut text = String::new();
    let mut done = false;
    while let Some(chunk) = stream.next().await {
        match chunk? {
            StreamChunk::TextDelta(delta) => {
                print!("{delta}");
                std::io::stdout().flush()?;
                text.push_str(&delta);
            }
            StreamChunk::Usage {
                input_tokens,
                output_tokens,
            } => eprintln!("\nusage: input={input_tokens} output={output_tokens}"),
            StreamChunk::Done => done = true,
            StreamChunk::Error(error) => return Err(error.into()),
            _ => {}
        }
    }
    println!();
    if !done || text.trim().is_empty() {
        return Err("Provider did not return completed text".into());
    }
    Ok(())
}
