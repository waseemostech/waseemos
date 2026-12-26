//! Agent fields shared with the terminal's scrollable settings form.
use waseemos_config::WaseemosConfig;
pub const LABELS: [&str; 8] = [
    "AGENT ACCESS / full or workspace (shell still has OS permissions)",
    "REASONING / default, off, minimal, low, medium, high, xhigh",
    "CODING WORKFLOW / true or false",
    "MAXIMUM TOOL ROUNDS / 1..256",
    "APPROXIMATE INPUT TOKENS / 4096..2000000",
    "DEFAULT OUTPUT TOKENS / provider options may override",
    "PROVIDER RESPONSE DEADLINE / 10..3600 seconds",
    "BROWSER AUTOMATION / true or false",
];
pub fn fields(config: &WaseemosConfig) -> Vec<String> {
    let a = &config.agent;
    vec![
        serde_json::to_value(a.access)
            .unwrap_or_default()
            .as_str()
            .unwrap_or("full")
            .into(),
        a.thinking
            .and_then(|t| serde_json::to_value(t).ok())
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_else(|| "default".into()),
        a.coding_mode.to_string(),
        a.max_rounds.to_string(),
        a.context_tokens.to_string(),
        a.max_tokens.to_string(),
        a.response_timeout_secs.to_string(),
        config.browser.enabled.to_string(),
    ]
}
pub fn apply(fields: &[String], config: &mut WaseemosConfig) -> Result<(), String> {
    if fields.len() != LABELS.len() {
        return Err("Agent form is incomplete".into());
    }
    config.agent.access = serde_json::from_value(serde_json::json!(fields[0]))
        .map_err(|_| "Access must be full or workspace")?;
    config.agent.thinking = if fields[1] == "default" {
        None
    } else {
        Some(
            serde_json::from_value(serde_json::json!(fields[1]))
                .map_err(|_| "Unknown reasoning level")?,
        )
    };
    config.agent.coding_mode = fields[2]
        .parse()
        .map_err(|_| "Coding workflow must be true or false")?;
    config.agent.max_rounds = fields[3]
        .parse()
        .map_err(|_| "Rounds must be a positive integer")?;
    config.agent.context_tokens = fields[4]
        .parse()
        .map_err(|_| "Context tokens must be a positive integer")?;
    config.agent.max_tokens = fields[5]
        .parse()
        .map_err(|_| "Output tokens must be a positive integer")?;
    config.agent.response_timeout_secs = fields[6]
        .parse()
        .map_err(|_| "Deadline must be a positive integer")?;
    config.browser.enabled = fields[7]
        .parse()
        .map_err(|_| "Browser automation must be true or false")?;
    Ok(())
}
