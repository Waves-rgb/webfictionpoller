//! Logging: the console, and a daily file beside it when a directory is
//! configured (`LOG_DIR`, as the legacy deployment sets it).
//!
//! Nothing here adds fields of its own, so a secret reaches a log line only
//! if some other type puts it in `Debug` — which the vault, the atsu.moe
//! configuration and the database URL are written not to do.

use std::io::IsTerminal as _;
use std::path::Path;

use tracing_appender::rolling::RollingFileAppender;
use tracing_subscriber::Registry;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;
use tracing_subscriber::{EnvFilter, Layer, fmt};

use crate::config::{Config, LogFormat};
use wf_core::{Error, Result};

/// The log file's name, under the log directory.
pub const LOG_FILE: &str = "webfictionpoller.log";

/// Installs the subscriber: once, before anything is logged.
///
/// # Errors
/// When the log directory cannot be created, or a subscriber is already
/// installed.
pub fn init(config: &Config) -> Result<()> {
    // A filter that does not parse must not silence the process.
    let filter = match EnvFilter::try_new(&config.log.filter) {
        Ok(filter) => filter,
        Err(err) => {
            eprintln!(
                "webfictionpoller: log filter {:?} does not parse ({err}); using info",
                config.log.filter
            );
            EnvFilter::new("info")
        }
    };
    let tty = std::io::stdout().is_terminal();
    let file = match config.paths.log_dir.as_deref() {
        Some(dir) => Some(file_appender(dir)?),
        None => None,
    };
    let installed = match (config.log.format, file) {
        (LogFormat::Pretty, None) => registry()
            .with(filter)
            .with(pretty(std::io::stdout, tty))
            .try_init(),
        (LogFormat::Json, None) => registry()
            .with(filter)
            .with(json(std::io::stdout))
            .try_init(),
        (LogFormat::Pretty, Some(file)) => registry()
            .with(filter)
            .with(pretty(std::io::stdout, tty))
            .with(pretty(file, false))
            .try_init(),
        (LogFormat::Json, Some(file)) => registry()
            .with(filter)
            .with(json(std::io::stdout))
            .with(json(file))
            .try_init(),
    };
    installed.map_err(|err| Error::invalid(format!("installing the logger: {err}")))
}

fn registry() -> Registry {
    tracing_subscriber::registry()
}

fn file_appender(dir: &Path) -> Result<RollingFileAppender> {
    std::fs::create_dir_all(dir)
        .map_err(|err| Error::Io(format!("the log directory {}: {err}", dir.display())))?;
    Ok(tracing_appender::rolling::daily(dir, LOG_FILE))
}

/// The human-readable format, no target prefix.
fn pretty<S, W>(writer: W, ansi: bool) -> impl Layer<S> + Send + Sync + 'static
where
    S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>,
    W: for<'a> fmt::MakeWriter<'a> + Send + Sync + 'static,
{
    fmt::layer()
        .with_writer(writer)
        .with_ansi(ansi)
        .with_target(false)
}

/// One JSON object per line, for a log collector.
fn json<S, W>(writer: W) -> impl Layer<S> + Send + Sync + 'static
where
    S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>,
    W: for<'a> fmt::MakeWriter<'a> + Send + Sync + 'static,
{
    fmt::layer()
        .json()
        .with_writer(writer)
        .with_ansi(false)
        .with_target(false)
}
