//! Logging: the console, and a daily file beside it when a directory is
//! configured (`LOG_DIR`, as the legacy deployment sets it). The newest
//! [`MAX_LOG_FILES`] daily files are kept.
//!
//! Nothing here adds fields of its own, so a secret reaches a log line only
//! if some other type puts it in `Debug` — which the vault, the atsu.moe
//! configuration and the database URL are written not to do.

use std::io::IsTerminal as _;
use std::path::Path;

use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::Registry;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;
use tracing_subscriber::{EnvFilter, Layer, fmt};

use crate::config::{Config, LogFormat};
use wf_core::{Error, Result};

/// The log file's name, under the log directory.
pub const LOG_FILE: &str = "webfictionpoller.log";

/// How many daily files are kept under the log directory. The oldest go as
/// a new one is made: the legacy deployment never threw one away, and had
/// two gigabytes of them.
const MAX_LOG_FILES: usize = 14;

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
    RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix(LOG_FILE)
        .max_log_files(MAX_LOG_FILES)
        .build(dir)
        .map_err(|err| Error::invalid(format!("the log directory {}: {err}", dir.display())))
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

#[cfg(test)]
mod tests {
    use super::{LOG_FILE, MAX_LOG_FILES, file_appender};
    use std::time::Duration;

    fn names(dir: &std::path::Path) -> Vec<String> {
        let mut found: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        found.sort();
        found
    }

    /// A directory with more than a fortnight of daily files in it loses its
    /// oldest when the appender opens, and keeps today's file as well.
    #[test]
    fn old_daily_files_do_not_pile_up() {
        let dir = tempfile::tempdir().unwrap();
        let mut old = Vec::new();
        for index in 0..40 {
            // 2025-01-01 ..= 2025-02-09, staggered so that each is also
            // older than the next by creation time.
            std::thread::sleep(Duration::from_millis(6));
            let (month, day) = if index < 31 {
                (1, index + 1)
            } else {
                (2, index - 30)
            };
            let path = dir
                .path()
                .join(format!("{LOG_FILE}.2025-{month:02}-{day:02}"));
            std::fs::write(&path, b"old").unwrap();
            old.push(path.file_name().unwrap().to_string_lossy().into_owned());
        }

        let appender = file_appender(dir.path()).unwrap();
        let kept = names(dir.path());
        drop(appender);

        // The newest of the old ones, and today's (its name sorts last).
        assert_eq!(kept.len(), MAX_LOG_FILES, "{kept:?}");
        let newest = &old[old.len() - (MAX_LOG_FILES - 1)..];
        let (old_kept, today) = kept.split_at(MAX_LOG_FILES - 1);
        assert_eq!(old_kept, newest);
        assert!(!old.contains(&today[0]));
        assert!(today[0].starts_with(LOG_FILE));
    }
}
