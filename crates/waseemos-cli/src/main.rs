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

    /// Inspect the source-backed adapter slot catalog.
    Adapters {
        #[command(subcommand)]
        action: AdapterAction,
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

#[derive(Subcommand)]
enum AdapterAction {
    /// Inspect adapter slots.
    Slots {
        #[command(subcommand)]
        action: SlotAction,
    },
    /// Manage local adapter trust roots and signed permission grants.
    Trust {
        #[command(subcommand)]
        action: TrustAction,
    },
    /// Install approved package bytes or inspect installed package integrity.
    Packages {
        #[command(subcommand)]
        action: PackageAction,
    },
}

#[derive(Subcommand)]
enum PackageAction {
    /// Verify an approval, persist its grants and install immutable package bytes.
    Install {
        #[arg(long)]
        package: std::path::PathBuf,
        #[arg(long)]
        approval: std::path::PathBuf,
    },
    /// List installed packages and report digest integrity.
    List,
    /// Execute one approved WASI Preview 1 request in the restricted host.
    Run {
        adapter_id: String,
        version: String,
        #[arg(long)]
        permission: String,
        #[arg(long)]
        input_json: String,
    },
}

#[derive(Subcommand)]
enum SlotAction {
    /// List all catalog entries and their independently sourced state.
    List {
        /// Print the raw versioned JSON response.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum TrustAction {
    /// Show or advance the default-deny policy revision.
    Policy {
        #[command(subcommand)]
        action: PolicyAction,
    },
    /// Manage trusted public signing keys.
    Keys {
        #[command(subcommand)]
        action: TrustKeyAction,
    },
    /// Import a signed approval for a package directory.
    Approvals {
        #[command(subcommand)]
        action: ApprovalAction,
    },
    /// Inspect or revoke exact-version permission grants.
    Grants {
        #[command(subcommand)]
        action: GrantAction,
    },
}

#[derive(Subcommand)]
enum PolicyAction {
    /// Show the current approval policy revision.
    Show,
    /// Advance revision; all approvals bound to older revisions stop authorizing calls.
    Advance { revision: u64 },
}

#[derive(Subcommand)]
enum TrustKeyAction {
    /// Trust a 32-byte Ed25519 public key after verifying its fingerprint out of band.
    Add {
        #[arg(long)]
        public_key_hex: String,
        /// Expected SHA-256 key fingerprint obtained through a separate trusted channel.
        #[arg(long)]
        expected_key_id: String,
        #[arg(long)]
        label: String,
    },
    /// List trusted public keys and revocation state.
    List,
    /// Permanently revoke a signing key and every grant issued by it.
    Revoke {
        key_id: String,
        #[arg(long, default_value = "operator revoked key")]
        reason: String,
    },
}

#[derive(Subcommand)]
enum ApprovalAction {
    /// Verify and persist the signed approval and its exact permissions.
    Import {
        #[arg(long)]
        package: std::path::PathBuf,
        #[arg(long)]
        file: std::path::PathBuf,
    },
}

#[derive(Subcommand)]
enum GrantAction {
    /// List exact-version grants with current expiry/revocation state.
    List,
    /// Revoke one permission grant by its stable ID.
    Revoke { grant_id: String },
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
    if let Some(Commands::Adapters {
        action: AdapterAction::Trust { action },
    }) = &cli.command
    {
        return run_adapter_trust(action);
    }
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
                    waseemos_agent::skills::validate_dependencies(&loaded)?;
                    Ok::<_, waseemos_types::WaseemError>(loaded.len())
                })
                .await
                .map_err(|e| anyhow::anyhow!(e.to_string()))?
                {
                    Ok(count) => {
                        println!(
                            "✅ Workspace skills: {count} available (validated; loaded per task)"
                        );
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
        Commands::Adapters { action } => match action {
            AdapterAction::Slots { action } => match action {
                SlotAction::List { json } => {
                    let result = client
                        .request("adapters.slots.list", serde_json::json!({}))
                        .await?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&result)?);
                    } else {
                        print_adapter_slots(&result)?;
                    }
                }
            },
            AdapterAction::Trust { action } => run_adapter_trust(&action)?,
            AdapterAction::Packages { action } => run_adapter_packages(&action).await?,
        },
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

fn run_adapter_trust(action: &TrustAction) -> anyhow::Result<()> {
    use std::time::{SystemTime, UNIX_EPOCH};

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| anyhow::anyhow!("System clock is before Unix epoch: {error}"))?
        .as_secs();
    let store_path = waseemos_config::paths::waseemos_home()
        .join("adapters")
        .join("trust.db");
    let store = waseemos_adapters::store::TrustStore::open(&store_path)?;
    match action {
        TrustAction::Policy { action } => match action {
            PolicyAction::Show => {
                println!("policy_revision={}", store.policy_revision()?);
            }
            PolicyAction::Advance { revision } => {
                let current = store.policy_revision()?;
                let next = store.advance_policy(*revision, now)?;
                println!("Advanced policy revision {current} -> {next}; older approvals no longer authorize calls.");
            }
        },
        TrustAction::Keys { action } => match action {
            TrustKeyAction::Add {
                public_key_hex,
                expected_key_id,
                label,
            } => {
                let public_key: [u8; 32] = hex::decode(public_key_hex)
                    .map_err(|_| anyhow::anyhow!("public key must be 64 hexadecimal characters"))?
                    .try_into()
                    .map_err(|_| anyhow::anyhow!("public key must be 32 bytes"))?;
                let calculated = waseemos_adapters::trusted_key_id(&public_key);
                anyhow::ensure!(
                    calculated.eq_ignore_ascii_case(expected_key_id),
                    "public-key fingerprint does not match --expected-key-id"
                );
                let key = store.trust_key(public_key_hex, label, now)?;
                println!("Trusted public key {} ({})", key.key_id, key.label);
                println!("Verify this fingerprint against the signer through a trusted channel.");
            }
            TrustKeyAction::List => {
                println!("{}", serde_json::to_string_pretty(&store.list_keys()?)?);
            }
            TrustKeyAction::Revoke { key_id, reason } => {
                store.revoke_key(key_id, reason, now)?;
                println!("Revoked key {key_id}; grants from this key now fail authorization.");
            }
        },
        TrustAction::Approvals { action } => match action {
            ApprovalAction::Import { package, file } => {
                let metadata = std::fs::metadata(file)?;
                anyhow::ensure!(metadata.is_file(), "approval path must be a regular file");
                anyhow::ensure!(
                    metadata.len() <= 256 * 1024,
                    "approval file exceeds 256 KiB"
                );
                let package = waseemos_adapters::load_package_directory(package)?;
                let approval: waseemos_adapters::SignedApproval =
                    serde_json::from_slice(&std::fs::read(file)?)?;
                let count = store.install_approval(&package, &approval, now)?;
                println!(
                    "Verified and stored approval for {}@{} ({} permissions, digest {}).",
                    package.manifest.id,
                    package.manifest.version,
                    count,
                    hex::encode(waseemos_adapters::package_digest(&package)?)
                );
            }
        },
        TrustAction::Grants { action } => match action {
            GrantAction::List => {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&store.list_grants(now)?)?
                );
            }
            GrantAction::Revoke { grant_id } => {
                store.revoke_grant(grant_id, now)?;
                println!("Revoked grant {grant_id}.");
            }
        },
    }
    Ok(())
}

async fn run_adapter_packages(action: &PackageAction) -> anyhow::Result<()> {
    use std::time::{SystemTime, UNIX_EPOCH};

    let home = waseemos_config::paths::waseemos_home();
    let trust = waseemos_adapters::store::TrustStore::open(home.join("adapters").join("trust.db"))?;
    let packages = waseemos_adapters::package_store::PackageStore::open(
        home.join("adapters").join("packages"),
    )?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| anyhow::anyhow!("System clock is before Unix epoch: {error}"))?
        .as_secs();
    match action {
        PackageAction::Install { package, approval } => {
            let metadata = std::fs::metadata(approval)?;
            anyhow::ensure!(metadata.is_file(), "approval path must be a regular file");
            anyhow::ensure!(
                metadata.len() <= 256 * 1024,
                "approval file exceeds 256 KiB"
            );
            let artifact = waseemos_adapters::load_package_directory(package)?;
            let signed: waseemos_adapters::SignedApproval =
                serde_json::from_slice(&std::fs::read(approval)?)?;
            let installed = packages.install(&artifact, &signed, &trust, now)?;
            println!(
                "Installed {}@{} sha256={} integrity_ok={}",
                installed.adapter_id,
                installed.version,
                installed.package_sha256,
                installed.integrity_ok
            );
            println!("path={}", installed.path.display());
        }
        PackageAction::List => {
            println!("{}", serde_json::to_string_pretty(&packages.list()?)?);
        }
        PackageAction::Run {
            adapter_id,
            version,
            permission,
            input_json,
        } => {
            anyhow::ensure!(
                input_json.len() <= waseemos_adapters::wasm_host::MAX_WASM_REQUEST_BYTES,
                "adapter request exceeds 1 MiB"
            );
            let _: serde_json::Value = serde_json::from_str(input_json)
                .map_err(|error| anyhow::anyhow!("input must be valid JSON: {error}"))?;
            let (_, package) = packages.find_exact(adapter_id, version)?;
            let trust = trust.clone();
            let permission = permission.clone();
            let input = input_json.clone().into_bytes();
            let response = tokio::task::spawn_blocking(move || {
                let host = waseemos_adapters::wasm_host::WasmHost::new(Default::default())?;
                host.invoke_loaded(&package, &trust, &permission, &input, now)
            })
            .await??;
            let output: serde_json::Value = serde_json::from_slice(&response)
                .map_err(|error| anyhow::anyhow!("adapter returned invalid JSON: {error}"))?;
            println!("{}", serde_json::to_string_pretty(&output)?);
        }
    }
    Ok(())
}

fn print_adapter_slots(response: &serde_json::Value) -> anyhow::Result<()> {
    print!("{}", format_adapter_slots(response)?);
    Ok(())
}

fn format_adapter_slots(response: &serde_json::Value) -> anyhow::Result<String> {
    anyhow::ensure!(
        response["schema_version"] == 1,
        "Unsupported adapter slot response schema"
    );
    let slots = response["slots"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("Gateway returned no adapter slot list"))?;
    let mut output = format!(
        "{:<12} {:<17} {:<5} {:<9} {:<10} {:<8} {:<10} {:<18} {}\n",
        "ID",
        "SOURCE",
        "CODE",
        "AVAILABLE",
        "CONFIGURED",
        "ENABLED",
        "CONNECTED",
        "PLATFORM",
        "REASON"
    );
    for slot in slots {
        let value = |key: &str| match slot.get(key) {
            Some(serde_json::Value::Bool(true)) => "yes",
            Some(serde_json::Value::Bool(false)) => "no",
            Some(_) => "n/a",
            None => "n/a",
        };
        output.push_str(&format!(
            "{:<12} {:<17} {:<5} {:<9} {:<10} {:<8} {:<10} {:<18} {}\n",
            slot["id"].as_str().unwrap_or("?"),
            slot["source"].as_str().unwrap_or("?"),
            value("implemented"),
            value("available"),
            value("configured"),
            value("enabled"),
            value("connected"),
            match slot["platform_supported"].as_bool() {
                Some(true) => "supported",
                Some(false) => "unsupported",
                None => "n/a",
            },
            slot["reason"].as_str().unwrap_or("unknown"),
        ));
    }
    Ok(output)
}

#[cfg(test)]
mod adapter_slot_cli_tests {
    use super::format_adapter_slots;
    use serde_json::json;

    #[test]
    fn table_preserves_independent_status_and_unknown_values() {
        let output = format_adapter_slots(&json!({
            "schema_version": 1,
            "slots": [{
                "id": "telegram", "source": "channel", "implemented": true,
                "available": true, "configured": false, "enabled": true, "connected": false,
                "platform_supported": true, "reason": "missing_credentials"
            }, {
                "id": "github", "source": "missing", "implemented": false,
                "available": false, "reason": "not_implemented"
            }]
        }))
        .unwrap();
        assert!(output.contains("telegram"));
        assert!(output.contains("missing_credentials"));
        let telegram_row = output
            .lines()
            .find(|line| line.starts_with("telegram"))
            .unwrap();
        assert_eq!(
            telegram_row.split_whitespace().collect::<Vec<_>>(),
            [
                "telegram",
                "channel",
                "yes",
                "yes",
                "no",
                "yes",
                "no",
                "supported",
                "missing_credentials"
            ]
        );
        assert!(output.contains("github"));
        assert!(output.contains("n/a"));
        assert!(output.contains("not_implemented"));
    }
}
