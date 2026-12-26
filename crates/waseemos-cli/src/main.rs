//! # WaseemOS CLI
//!
//! The main binary entry point for WaseemOS.

mod client;
mod healthcheck;
mod launch;
mod onboarding;
mod secret_input;

use clap::{Parser, Subcommand};
use client::GatewayClient;
use waseemos_gateway::GatewayServer;

#[derive(Parser)]
#[command(
    name = "waseemos",
    version,
    about = "⚡ WaseemOS — Personal AI Assistant (Rust Edition)",
    long_about = "WaseemOS is a personal AI assistant you run on your own devices.\n\
                  It answers you on WhatsApp, Telegram, Slack, Discord, Signal, iMessage, and more.\n\n\
                  by Muhammad Waseem Akram (Waseem Jutt) - Pakistan | Contact: 03164290739"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,

    /// Enable verbose output
    #[arg(long, global = true)]
    verbose: bool,

    /// Config profile name
    #[arg(long, global = true)]
    profile: Option<String>,

    /// Explicit JSON/JSON5 configuration file.
    #[arg(long, global = true, conflicts_with = "profile")]
    config: Option<std::path::PathBuf>,

    /// Disable color output
    #[arg(long, global = true)]
    no_color: bool,
}

#[derive(Subcommand)]
enum Commands {
    /// Start the gateway server
    Gateway {
        /// Port to listen on
        #[arg(long)]
        port: Option<u16>,
        /// Listen address
        #[arg(long)]
        bind: Option<String>,
        /// Enable verbose gateway logging
        #[arg(long)]
        verbose: bool,
        /// Deprecated no-op: the data-dir lock is always enforced to prevent corruption
        #[arg(long)]
        force: bool,
    },

    /// Send a message to the agent
    Agent {
        /// Message to send
        #[arg(long)]
        message: String,
        /// Thinking level: off|minimal|low|medium|high|xhigh
        #[arg(long, value_parser = ["off", "minimal", "low", "medium", "high", "xhigh"])]
        thinking: Option<String>,
        /// Model to use
        #[arg(long)]
        model: Option<String>,
        #[arg(long, default_value = "main")]
        session: String,
    },

    /// Send a message via a channel
    Send {
        /// Messaging channel identifier.
        #[arg(long, default_value = "whatsapp")]
        channel: String,
        /// Recipient (phone number, username, etc.)
        #[arg(long)]
        to: String,
        /// Message text
        #[arg(long)]
        message: String,
    },

    /// Run the onboarding wizard
    Onboard {
        /// Install as daemon (systemd/launchd)
        #[arg(long)]
        install_daemon: bool,
    },

    /// Show supported provider presets and configured custom endpoints.
    Providers,

    /// Run diagnostics (validates config, auth and the configured gateway bind/port; exits non-zero on failure)
    Doctor,

    /// Manage channel logins
    Channels {
        #[command(subcommand)]
        action: ChannelAction,
    },

    /// Interactive TUI mode
    Tui,

    /// Manage pairing codes
    Pairing {
        #[command(subcommand)]
        action: PairingAction,
    },

    /// Update WaseemOS
    Update {
        /// Release channel: stable|beta|dev
        #[arg(long)]
        channel: Option<String>,
    },

    /// Show version and build info
    Version,

    /// Check the local gateway health (used by container health checks).
    #[command(hide = true)]
    Healthcheck {
        /// Gateway HTTP port.
        #[arg(long, default_value_t = 18789)]
        port: u16,
    },
}

#[derive(Subcommand)]
enum ChannelAction {
    /// List channel connection status, pending QR codes, and linking guidance
    Login,
    /// Show channel status
    Status,
    /// Start a configured channel adapter
    Start {
        /// Channel name (lowercase: whatsapp, telegram, discord, slack, signal, imessage, bluebubbles)
        channel: String,
    },
    /// Stop (disconnect) a running channel adapter without logging out
    Stop {
        /// Channel name (lowercase)
        channel: String,
    },
    /// Log out and unlink a channel session (only for channels that support logout)
    Logout {
        /// Channel name (lowercase)
        channel: String,
        /// Confirm unlinking/logging out the remote session
        #[arg(long)]
        confirm: bool,
    },
}

#[derive(Subcommand)]
enum PairingAction {
    /// Approve a pairing code
    Approve {
        /// Channel name
        channel: String,
        /// Pairing code
        code: String,
    },
    /// List pending pairing requests
    List,
}

#[tokio::main]
async fn main() {
    if let Err(error) = run().await {
        tracing::error!(
            error_type = "application",
            "Application command failed; see terminal error for details"
        );
        eprintln!("WaseemOS could not continue: {error:#}");
        use std::io::IsTerminal;
        if std::env::args_os().len() == 1 && std::io::stdin().is_terminal() {
            eprintln!("Press Enter to close. You can also run waseemos --help from a terminal.");
            let mut line = String::new();
            let _ = std::io::stdin().read_line(&mut line);
        }
        std::process::exit(1);
    }
}
async fn run() -> anyhow::Result<()> {
    let cli = Cli::parse();
    if let Some(Commands::Healthcheck { port }) = &cli.command {
        return healthcheck::check(*port).await;
    }
    let terminal_mode = matches!(&cli.command, None | Some(Commands::Tui));
    {
        let log_directory = waseemos_config::env_compat::var_os("WASEEMOS_LOG_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| waseemos_config::paths::waseemos_home().join("logs"));
        let json =
            waseemos_config::env_compat::var("WASEEMOS_LOG_FORMAT").is_ok_and(|v| v == "json");
        waseemos_logging::init_with_directory(
            cli.verbose || matches!(&cli.command, Some(Commands::Gateway { verbose: true, .. })),
            if json {
                waseemos_logging::LogFormat::Json
            } else if cli.no_color {
                waseemos_logging::LogFormat::Compact
            } else {
                waseemos_logging::LogFormat::Pretty
            },
            &log_directory,
            !terminal_mode,
        )
        .map_err(|e| anyhow::anyhow!("Unable to initialize diagnostics: {e}"))?;
        tracing::info!(
            version = env!("CARGO_PKG_VERSION"),
            terminal_mode,
            "Application started"
        );
    }

    let config_path = if let Some(path) = &cli.config {
        path.clone()
    } else if let Some(profile) = &cli.profile {
        anyhow::ensure!(
            !profile.is_empty()
                && profile
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
            "Profile names may contain letters, digits, hyphens and underscores"
        );
        waseemos_config::paths::waseemos_home()
            .join("profiles")
            .join(format!("{profile}.json"))
    } else {
        waseemos_config::paths::config_path()
    };
    let mut config = waseemos_config::io::load_config(&config_path)?;
    waseemos_config::io::apply_env_overrides(&mut config);
    if let Some(secret_path) = waseemos_config::env_compat::var_os("WASEEMOS_GATEWAY_TOKEN_FILE") {
        anyhow::ensure!(
            waseemos_config::env_compat::var_os("WASEEMOS_GATEWAY_TOKEN").is_none(),
            "Set either WASEEMOS_GATEWAY_TOKEN or WASEEMOS_GATEWAY_TOKEN_FILE, not both"
        );
        config.gateway.auth.token = Some(waseemos_config::secrets::read_gateway_token(
            std::path::Path::new(&secret_path),
        )?);
        config.gateway.auth.mode = Some("token".into());
    }
    let client = GatewayClient::from_config(&config);
    match cli.command.unwrap_or(Commands::Tui) {
        Commands::Gateway {
            port,
            bind,
            verbose: _,
            force,
        } => {
            if let Some(port) = port {
                config.gateway.port = port;
            }
            if let Some(bind) = bind {
                config.gateway.bind = bind;
            }
            if force {
                eprintln!("Warning: --force is a no-op; the data-dir lock is always enforced to prevent session and cron corruption.");
            }
            eprintln!("Starting gateway. This server command stays running; press Ctrl+C to stop.");
            GatewayServer::start_with_config_path(config, Some(config_path.clone())).await?;
        }
        Commands::Agent {
            message,
            thinking,
            model,
            session,
        } => {
            client
                .send_agent_message(&message, model, thinking.as_deref(), &session)
                .await?;
        }
        Commands::Send {
            channel,
            to,
            message,
        } => {
            let result = client
                .request(
                    "gateway.send",
                    serde_json::json!({"channel":channel,"to":to,"message":message}),
                )
                .await?;
            println!("{}", serde_json::to_string_pretty(&result)?);
        }
        Commands::Onboard { install_daemon } => {
            anyhow::ensure!(!install_daemon,"Automatic service installation is unavailable; run the gateway directly or configure your operating system's service manager.");
            match onboarding::run_wizard(&config_path).await {
                Ok(result) => {
                    if result.success {
                        println!("\n✅ Configuration saved successfully!");
                        for msg in result.messages {
                            println!("   • {}", msg);
                        }
                    } else {
                        eprintln!("❌ Onboarding did not save a configuration.");
                        std::process::exit(1);
                    }
                }
                Err(e) => {
                    eprintln!("❌ Onboarding failed: {}", e);
                    std::process::exit(1);
                }
            }
        }
        Commands::Providers => {
            println!("Native protocols: openai-responses, openai (Chat Completions), anthropic, google/gemini, ollama, bedrock (AWS CLI v2)");
            for provider in waseemos_providers::COMPATIBLE_PROVIDERS {
                println!(
                    "{}  {}  {}",
                    provider.name, provider.base_url, provider.api_key_env
                );
            }
            for (name, provider) in &config.providers {
                println!(
                    "configured: {}  {}",
                    name,
                    provider.base_url.as_deref().unwrap_or("provider default")
                );
            }
        }
        Commands::Doctor => {
            println!("⚡ WaseemOS Doctor — Running Diagnostics");
            println!("---------------------------------------");
            println!(
                "JSON diagnostics: {}",
                waseemos_config::env_compat::var_os("WASEEMOS_LOG_DIR")
                    .map(std::path::PathBuf::from)
                    .unwrap_or_else(|| waseemos_config::paths::waseemos_home().join("logs"))
                    .display()
            );
            println!(
                "Docker daemon: {}",
                if waseemos_agent::Sandbox::is_available().await {
                    "reachable"
                } else {
                    "unavailable (not required for native execution)"
                }
            );
            println!("✅ Version: v{}", env!("CARGO_PKG_VERSION"));
            println!(
                "Config: {} ({})",
                config_path.display(),
                if config_path.exists() {
                    "loaded"
                } else {
                    "absent; defaults active"
                }
            );
            waseemos_config::validation::validate_config(&config).map_err(|errors| {
                anyhow::anyhow!(errors
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("; "))
            })?;
            let host = match config.gateway.bind.as_str() {
                "loopback" | "localhost" => "127.0.0.1",
                other => other,
            };
            let bind_addr: std::net::IpAddr = host.parse().map_err(|_| {
                anyhow::anyhow!(
                    "Configured gateway.bind '{}' is not a valid IP address",
                    config.gateway.bind
                )
            })?;
            let auth = waseemos_gateway::auth::resolve_gateway_auth(
                config.gateway.auth.mode.clone(),
                config.gateway.auth.token.clone(),
                config.gateway.auth.password.clone(),
                Some(false),
                None,
            );
            waseemos_gateway::auth::assert_gateway_auth_configured(&auth)
                .map_err(|error| anyhow::anyhow!(error))?;
            if !bind_addr.is_loopback()
                && auth.mode == waseemos_gateway::auth::ResolvedGatewayAuthMode::None
            {
                anyhow::bail!(
                    "Non-loopback bind '{}' requires gateway.auth.mode = token or password",
                    config.gateway.bind
                );
            }
            let port = config.gateway.port;
            match std::net::TcpListener::bind((bind_addr, port)) {
                Ok(_) => println!("✅ Port {port} on {bind_addr}: Available"),
                Err(error) => {
                    println!("❌ Port {port} on {bind_addr}: In Use (Gateway might be running)");
                    anyhow::bail!(
                        "Configured gateway port {port} on {bind_addr} is unavailable: {error}"
                    );
                }
            }

            if cfg!(windows) {
                println!("✅ OS: Windows (Supported)");
            } else {
                println!("✅ OS: Unix (Supported)");
            }
            let workspace = std::path::PathBuf::from(&config.agents.defaults.workspace);
            if workspace.is_dir() {
                match waseemos_agent::system_prompt::load_project_instructions(&workspace).await {
                    Ok(files) => println!(
                        "✅ Workspace instructions: {} AGENTS.md file(s)",
                        files.len()
                    ),
                    Err(error) => {
                        anyhow::bail!("Workspace AGENTS.md validation failed: {error}");
                    }
                }
                let skills_dir = workspace.join("skills");
                match tokio::task::spawn_blocking(move || {
                    let loaded = waseemos_agent::skills::load_skills_from_dir(&skills_dir)?;
                    let prompt = waseemos_agent::skills::build_skills_prompt(&loaded)?;
                    Ok::<_, waseemos_types::WaseemError>((
                        loaded.len(),
                        prompt.map(|s| s.len()).unwrap_or(0),
                    ))
                })
                .await
                .map_err(|e| anyhow::anyhow!(e.to_string()))?
                {
                    Ok((count, bytes)) => {
                        println!("✅ Workspace skills: {count} loaded ({bytes} bytes)");
                    }
                    Err(error) => {
                        anyhow::bail!("Workspace skills validation failed: {error}");
                    }
                }
            }
        }
        Commands::Channels { action } => {
            let (method, params) = match action {
                ChannelAction::Login => ("channels.login", serde_json::json!({})),
                ChannelAction::Status => ("channels.status", serde_json::json!({})),
                ChannelAction::Start { channel } => {
                    ("channels.start", serde_json::json!({"channel":channel}))
                }
                ChannelAction::Stop { channel } => {
                    ("channels.stop", serde_json::json!({"channel":channel}))
                }
                ChannelAction::Logout { channel, confirm } => {
                    if channel != "whatsapp" {
                        anyhow::bail!(
                            "Channel '{channel}' does not support logout. Use 'waseemos channels stop {channel}' to disconnect it, or remove its credentials from config."
                        );
                    }
                    if !confirm {
                        anyhow::bail!(
                            "Logging out '{channel}' unlinks the paired device session. Re-run with --confirm to proceed, or use 'waseemos channels stop {channel}' to disconnect without logging out."
                        );
                    }
                    ("channels.logout", serde_json::json!({"channel":channel}))
                }
            };
            println!(
                "{}",
                serde_json::to_string_pretty(&client.request(method, params).await?)?
            );
        }
        Commands::Tui => {
            let config = launch::prepare_terminal(config, &config_path)?;
            waseemos_tui::run_with_config(config, config_path).await?;
        }
        Commands::Pairing { action } => {
            let (method, params) = match action {
                PairingAction::Approve { channel, code } => (
                    "pairing.approve",
                    serde_json::json!({"channel":channel,"code":code}),
                ),
                PairingAction::List => ("pairing.list", serde_json::json!({})),
            };
            println!(
                "{}",
                serde_json::to_string_pretty(&client.request(method, params).await?)?
            );
        }
        Commands::Update { channel: _ } => {
            anyhow::bail!("No signed release source is configured. Build and install from the verified source checkout.");
        }
        Commands::Version => {
            println!("⚡ WaseemOS v{}", env!("CARGO_PKG_VERSION"));
            println!("  by Muhammad Waseem Akram (Waseem Jutt) - Pakistan");
        }
        Commands::Healthcheck { port } => healthcheck::check(port).await?,
    }

    Ok(())
}
