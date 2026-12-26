//! Structured console and persistent diagnostics.
mod files;

use std::path::Path;
use tracing_subscriber::{fmt, layer::SubscriberExt, util::SubscriberInitExt, EnvFilter, Layer};

pub use files::daily_writer;

/// Console format; persistent logs always use JSON.
pub enum LogFormat {
    Pretty,
    Compact,
    Json,
}

fn filter(verbose: bool) -> EnvFilter {
    EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new(if verbose { "debug" } else { "info" }))
}

/// Install application tracing, including in TUI mode without console output.
/// Seven daily files are retained. Writes are synchronous so fatal exits do not
/// discard buffered events. Returns initialization errors to the caller.
pub fn init_with_directory(
    verbose: bool,
    format: LogFormat,
    directory: &Path,
    console: bool,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let writer = daily_writer(directory)?;
    let file_layer = fmt::layer()
        .with_writer(writer)
        .with_ansi(false)
        .json()
        .with_target(true);
    let console_layer = console.then(|| match format {
        LogFormat::Json => fmt::layer().with_writer(std::io::stderr).json().boxed(),
        LogFormat::Pretty => fmt::layer()
            .with_writer(std::io::stderr)
            .with_ansi(true)
            .boxed(),
        LogFormat::Compact => fmt::layer()
            .with_writer(std::io::stderr)
            .with_ansi(false)
            .compact()
            .boxed(),
    });
    tracing_subscriber::registry()
        .with(filter(verbose))
        .with(file_layer)
        .with(console_layer)
        .try_init()?;
    install_panic_hook();
    Ok(())
}

fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // Payloads can contain private data. Record location and the real stack.
        let location = info.location().map(ToString::to_string).unwrap_or_default();
        tracing::error!(%location, backtrace = %std::backtrace::Backtrace::force_capture(), "Application panic");
        previous(info);
    }));
}

/// Console-only initialization for embedding applications. Repeated calls are no-ops.
pub fn init(verbose: bool, format: LogFormat) {
    if matches!(format, LogFormat::Json) {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(filter(verbose))
            .with_writer(std::io::stderr)
            .json()
            .try_init();
    } else {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(filter(verbose))
            .with_writer(std::io::stderr)
            .with_ansi(matches!(format, LogFormat::Pretty))
            .compact()
            .try_init();
    }
}

pub fn init_default() {
    init(false, LogFormat::Pretty);
}

pub fn init_verbose() {
    init(true, LogFormat::Pretty);
}
