//! Inspect an actual full-text index; an optional third argument indexes new text.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let path = args
        .next()
        .ok_or("usage: index_probe <index-directory> <query> [text-to-index]")?;
    let query = args.next().ok_or("query is required")?;
    let engine = waseemos_memory::SearchEngine::new(path.into())?;
    if let Some(text) = args.next() {
        engine.index_message(&text, "diagnostic")?;
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&engine.search(&query, 10)?)?
    );
    Ok(())
}
