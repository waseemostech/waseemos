//! Onboarding wizard for first-time WaseemOS setup.
//!
//! Guides users through:
//! - Gateway configuration (port, bind, auth)
//! - AI provider setup (API keys)
//! - Channel configuration (Telegram, Discord, etc.)
//! - Workspace initialization
//!
//! Based on TypeScript `wizard/onboarding.ts`

use std::io::{self, Write};
use waseemos_config::schema::{
    ChannelsConfig, DiscordConfig, GatewayConfig, SlackConfig, TelegramConfig, WaseemosConfig,
};
use waseemos_types::session::DmPolicy;

/// Result of the onboarding process.
#[derive(Debug)]
pub struct OnboardingResult {
    pub config: WaseemosConfig,
    pub success: bool,
    pub messages: Vec<String>,
}

/// Run the interactive onboarding wizard.
pub async fn run_wizard(
    config_path: &std::path::Path,
) -> Result<OnboardingResult, OnboardingError> {
    let mut messages = Vec::new();
    let mut result = OnboardingResult {
        config: WaseemosConfig::default(),
        success: false,
        messages: Vec::new(),
    };

    print_banner();

    // Step 1: Welcome and workspace
    println!("\n📁 Step 1: Workspace Setup");
    println!("-------------------------");
    let workspace = prompt_workspace()?;
    result.config.agents.defaults.workspace = workspace.clone();
    messages.push(format!("Workspace: {}", workspace));

    // Create workspace directory
    if let Err(e) = tokio::fs::create_dir_all(&workspace).await {
        return Err(OnboardingError::Io(e));
    }

    // Step 2: Gateway Configuration
    println!("\n🌐 Step 2: Gateway Configuration");
    println!("-------------------------------");
    let gateway = configure_gateway()?;
    result.config.gateway = gateway;
    messages.push(format!(
        "Gateway: {}:{}",
        result.config.gateway.bind, result.config.gateway.port
    ));

    // Step 3: AI Provider Setup
    println!("\n🤖 Step 3: AI Provider Setup");
    println!("-----------------------------");
    let model = prompt_model_selection()?;
    result.config.agent.model = model.clone();
    messages.push(format!("Default model: {}", model));

    let provider = model.split_once('/').map(|(p, _)| p).unwrap_or_default();
    let env_key = match provider {
        "anthropic" => Some("ANTHROPIC_API_KEY"),
        "google" | "gemini" => Some("GEMINI_API_KEY"),
        "ollama" | "lmstudio" | "bedrock" => None,
        _ => waseemos_providers::COMPATIBLE_PROVIDERS
            .iter()
            .find(|p| p.name == provider)
            .map(|p| p.api_key_env),
    };
    if let Some(env_key) = env_key {
        let key = prompt_api_key(provider, env_key)?;
        if !key.is_empty() {
            result
                .config
                .providers
                .entry(provider.into())
                .or_default()
                .api_key = Some(key);
            messages.push(format!("{provider} credential saved"));
        }
    } else {
        println!("Service, model and any custom endpoint configuration must already be available. See docs/providers.md.");
    }

    // Step 4: Channel Configuration
    println!("\n📱 Step 4: Channel Configuration (Optional)");
    println!("-------------------------------------------");
    let channels = configure_channels()?;
    result.config.channels = channels;

    // Step 5: Validate before any write, then save configuration atomically.
    println!("\n💾 Step 5: Validating and Saving Configuration");
    println!("---------------------------------------------");

    validate_candidate(&result.config)?;

    waseemos_config::io::save_config(config_path, &result.config)
        .map_err(|e| OnboardingError::Io(io::Error::other(e.to_string())))?;

    messages.push(format!("Config saved to: {}", config_path.display()));

    // Success
    result.success = true;
    result.messages = messages;

    println!("\n✅ Onboarding complete!");
    println!("   Start the gateway: waseemos gateway");
    println!("   Send a message: waseemos agent --message \"Hello\"");

    Ok(result)
}

/// Validate a candidate config before writing anything to disk.
///
/// Mirrors the gateway startup checks (`validate_config` + non-loopback auth
/// requirement + password non-empty). On failure the pre-existing config file
/// is left byte-for-byte untouched because no write happens before this returns.
pub fn validate_candidate(config: &WaseemosConfig) -> Result<(), OnboardingError> {
    waseemos_config::validation::validate_config(config)
        .map_err(|list| OnboardingError::Invalid(format!("{list:?}")))?;
    let bind = config.gateway.bind.as_str();
    let is_loopback = matches!(bind, "loopback" | "localhost" | "127.0.0.1" | "::1")
        || bind
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    let mode = config.gateway.auth.mode.as_deref().unwrap_or("none");
    if !is_loopback && mode == "none" {
        return Err(OnboardingError::Invalid(
            "Non-loopback bind requires token or password authentication".into(),
        ));
    }
    if mode == "password"
        && config
            .gateway
            .auth
            .password
            .as_deref()
            .is_none_or(str::is_empty)
    {
        return Err(OnboardingError::Invalid(
            "Password authentication requires a non-empty password".into(),
        ));
    }
    Ok(())
}

/// Onboarding error types.
#[derive(Debug)]
pub enum OnboardingError {
    Io(io::Error),
    Cancelled,
    Invalid(String),
}

impl std::fmt::Display for OnboardingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "IO error: {}", e),
            Self::Cancelled => write!(f, "Onboarding cancelled by user"),
            Self::Invalid(msg) => write!(f, "Invalid configuration: {}", msg),
        }
    }
}

impl std::error::Error for OnboardingError {}

fn print_banner() {
    println!(
        r#"
⚡ WaseemOS Onboarding Wizard
============================

Welcome! This wizard will help you configure WaseemOS for first use.
"#
    );
}

fn prompt_workspace() -> Result<String, OnboardingError> {
    let default_workspace = dirs::home_dir()
        .map(|h| h.join("waseem").to_string_lossy().to_string())
        .unwrap_or_else(|| "~/waseem".to_string());

    print!("Workspace directory [{}]: ", default_workspace);
    io::stdout().flush().map_err(OnboardingError::Io)?;

    let mut input = String::new();
    read_input(&mut input)?;

    let workspace = input.trim();
    if workspace.is_empty() {
        Ok(default_workspace)
    } else {
        Ok(workspace.to_string())
    }
}

fn configure_gateway() -> Result<GatewayConfig, OnboardingError> {
    let mut gateway = GatewayConfig::default();

    // Port
    print!("Gateway port [18789]: ");
    io::stdout().flush().map_err(OnboardingError::Io)?;
    let mut input = String::new();
    read_input(&mut input)?;
    if let Ok(port) = input.trim().parse::<u16>() {
        gateway.port = port;
    }

    // Bind mode (Tailscale "tailnet" is not implemented in this build; never write it).
    println!("\nGateway bind mode:");
    println!("  1. Loopback (127.0.0.1) - Local access only");
    println!("  2. LAN (0.0.0.0) - Allow local network access (requires token or password auth)");
    print!("Select [1]: ");
    io::stdout().flush().map_err(OnboardingError::Io)?;

    input.clear();
    read_input(&mut input)?;

    match input.trim() {
        "2" => gateway.bind = "0.0.0.0".to_string(),
        _ => gateway.bind = "loopback".to_string(),
    }

    // Auth
    println!("\nAuthentication mode:");
    println!("  1. Token (recommended)");
    println!("  2. Password");
    println!("  3. None (loopback only)");
    print!("Select [1]: ");
    io::stdout().flush().map_err(OnboardingError::Io)?;

    input.clear();
    read_input(&mut input)?;

    match input.trim() {
        "2" => {
            gateway.auth.mode = Some("password".to_string());
            let password = prompt_password()?;
            gateway.auth.password = Some(password);
        }
        "3" => {
            gateway.auth.mode = Some("none".to_string());
        }
        _ => {
            gateway.auth.mode = Some("token".to_string());
            let token = generate_token();
            gateway.auth.token = Some(token.clone());
            println!("   Generated token: {}", token);
            println!("   (Save this - it won't be shown again)");
        }
    }

    Ok(gateway)
}

fn read_input(input: &mut String) -> Result<(), OnboardingError> {
    if io::stdin().read_line(input).map_err(OnboardingError::Io)? == 0 {
        return Err(OnboardingError::Cancelled);
    }
    Ok(())
}
fn prompt_model_selection() -> Result<String, OnboardingError> {
    println!("Native providers: anthropic, openai, google/gemini, ollama, bedrock");
    for provider in waseemos_providers::COMPATIBLE_PROVIDERS {
        println!("  {} ({})", provider.name, provider.base_url);
    }
    println!("Enter a provider/model ID available in your account or local server.");
    loop {
        print!("Model [ollama/qwen3:0.6b]: ");
        io::stdout().flush().map_err(OnboardingError::Io)?;
        let mut input = String::new();
        read_input(&mut input)?;
        let model = if input.trim().is_empty() {
            "ollama/qwen3:0.6b"
        } else {
            input.trim()
        };
        if waseemos_types::model::ModelId::parse(model).is_some() {
            return Ok(model.into());
        }
        println!("Use provider/model format.");
    }
}

fn prompt_api_key(provider: &str, env_var: &str) -> Result<String, OnboardingError> {
    println!("\n{} API key setup:", provider);
    println!("  Option 1: Enter API key now (stored in config, input hidden)");
    println!(
        "  Option 2: Set {} environment variable later (recommended)",
        env_var
    );
    crate::secret_input::read_secret_line("Enter API key (or press Enter to skip): ")
        .map_err(OnboardingError::Io)
}

fn prompt_password() -> Result<String, OnboardingError> {
    crate::secret_input::read_secret_line("Enter password: ").map_err(OnboardingError::Io)
}

fn configure_channels() -> Result<ChannelsConfig, OnboardingError> {
    let mut channels = ChannelsConfig::default();

    // Telegram
    print!("\nEnable Telegram? [y/N]: ");
    io::stdout().flush().map_err(OnboardingError::Io)?;
    let mut input = String::new();
    read_input(&mut input)?;

    if input.trim().to_lowercase() == "y" {
        println!("   Get a bot token from @BotFather on Telegram");
        print!("   Enter bot token: ");
        io::stdout().flush().map_err(OnboardingError::Io)?;

        input.clear();
        read_input(&mut input)?;

        let token = input.trim().to_string();
        if !token.is_empty() {
            channels.telegram = TelegramConfig {
                enabled: true,
                bot_token: Some(token),
                allow_from: vec![],
                dm_policy: DmPolicy::default(),
            };
            println!("   ✓ Telegram configured");
        }
    }

    // Discord
    print!("\nEnable Discord? [y/N]: ");
    io::stdout().flush().map_err(OnboardingError::Io)?;
    input.clear();
    read_input(&mut input)?;

    if input.trim().to_lowercase() == "y" {
        println!("   Create a bot at https://discord.com/developers/applications");
        print!("   Enter bot token: ");
        io::stdout().flush().map_err(OnboardingError::Io)?;

        input.clear();
        read_input(&mut input)?;

        let token = input.trim().to_string();
        if !token.is_empty() {
            channels.discord = DiscordConfig {
                enabled: true,
                token: Some(token),
                dm: Default::default(),
                media_max_mb: Some(25),
            };
            println!("   ✓ Discord configured");
        }
    }

    // Slack
    print!("\nEnable Slack? [y/N]: ");
    io::stdout().flush().map_err(OnboardingError::Io)?;
    input.clear();
    read_input(&mut input)?;

    if input.trim().to_lowercase() == "y" {
        println!("   Create an app at https://api.slack.com/apps");
        print!("   Enter bot token (starts with xoxb-): ");
        io::stdout().flush().map_err(OnboardingError::Io)?;

        input.clear();
        read_input(&mut input)?;

        let token = input.trim().to_string();
        if !token.is_empty() {
            channels.slack = SlackConfig {
                enabled: true,
                bot_token: Some(token),
                app_token: {
                    print!("   Enter app token for Socket Mode (xapp-): ");
                    io::stdout().flush().map_err(OnboardingError::Io)?;
                    input.clear();
                    read_input(&mut input)?;
                    let app = input.trim().to_owned();
                    if app.is_empty() {
                        return Err(OnboardingError::Io(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            "Slack Socket Mode requires an app token",
                        )));
                    }
                    Some(app)
                },
                dm: Default::default(),
            };
            println!("   ✓ Slack configured");
        }
    }

    Ok(channels)
}

fn generate_token() -> String {
    use rand::Rng;
    const CHARSET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut rng = rand::thread_rng();

    (0..32)
        .map(|_| {
            let idx = rng.gen_range(0..CHARSET.len());
            CHARSET[idx] as char
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_generate_token() {
        let token = generate_token();
        assert_eq!(token.len(), 32);
        assert!(token.chars().all(|c| c.is_alphanumeric()));
    }

    #[test]
    fn test_onboarding_error_display() {
        let err = OnboardingError::Cancelled;
        assert_eq!(err.to_string(), "Onboarding cancelled by user");
    }

    #[test]
    fn validate_candidate_rejects_invalid_bind_and_unauthenticated_lan() {
        let mut config = WaseemosConfig::default();
        config.agent.model = "ollama/qwen3:0.6b".into();
        assert!(validate_candidate(&config).is_ok());

        config.gateway.bind = "tailnet".into();
        assert!(matches!(
            validate_candidate(&config),
            Err(OnboardingError::Invalid(_))
        ));

        config.gateway.bind = "0.0.0.0".into();
        config.gateway.auth.mode = Some("none".into());
        assert!(matches!(
            validate_candidate(&config),
            Err(OnboardingError::Invalid(_))
        ));

        config.gateway.auth.mode = Some("token".into());
        config.gateway.auth.token = Some("test-token".into());
        assert!(validate_candidate(&config).is_ok());

        config.gateway.auth.mode = Some("password".into());
        config.gateway.auth.password = Some(String::new());
        assert!(matches!(
            validate_candidate(&config),
            Err(OnboardingError::Invalid(_))
        ));
        config.gateway.auth.password = Some("secret".into());
        assert!(validate_candidate(&config).is_ok());
    }
}
