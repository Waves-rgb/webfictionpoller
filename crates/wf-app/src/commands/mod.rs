//! The commands behind the command line.
//!
//! Logging is installed by the commands that run for long enough to want it
//! (`serve`, `check`); the ones that print a report keep the console to
//! themselves.

mod account;
mod import;

use std::time::Duration;

use tokio_util::sync::CancellationToken;
use wf_core::Result;

use crate::app::App;
use crate::cli::{Cli, Command};
use crate::config::Config;

/// Runs the command. `config` is already loaded.
///
/// # Errors
/// Whatever the command fails at.
pub async fn run(cli: Cli, config: Config) -> Result<()> {
    match cli.command.unwrap_or(Command::Serve) {
        Command::Serve => serve(config).await,
        Command::Import {
            dry_run,
            verify_only,
            json,
            legacy_blobs,
        } => {
            import::run(
                &config,
                import::Args {
                    dry_run,
                    verify_only,
                    json,
                    legacy_blobs,
                },
            )
            .await
        }
        Command::Check { wait } => check(config, wait).await,
        Command::User { action } => account::user(&config, action).await,
        Command::Provider { action } => account::provider(&config, action).await,
    }
}

async fn serve(config: Config) -> Result<()> {
    crate::logging::init(&config)?;
    let app = App::open(config).await?;
    app.run(shutdown_signal()).await
}

/// Polls every source once and waits for the queue to empty: the first poll
/// after an import, or one taken by hand.
async fn check(config: Config, wait: u64) -> Result<()> {
    crate::logging::init(&config)?;
    let app = App::open(config).await?;
    let sync = app.sync.clone();
    let token = CancellationToken::new();
    let workers = tokio::spawn({
        let run = app.sync.clone();
        let token = token.clone();
        async move { run.run(token).await }
    });
    sync.schedule_poll_sweep().await?;
    let waited = sync.wait_idle(Duration::from_secs(wait * 60)).await;
    token.cancel();
    workers
        .await
        .map_err(|join| wf_core::Error::Storage(format!("the sync workers panicked: {join}")))??;
    app.store.close().await;
    waited
}

/// Resolves on Ctrl-C, and on `SIGTERM` where signals exist: what a service
/// manager sends to say the process should finish.
async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(err) = tokio::signal::ctrl_c().await {
            tracing::error!(error = %err, "listening for Ctrl-C");
            std::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    {
        let terminate = async {
            match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
                Ok(mut signal) => {
                    signal.recv().await;
                }
                Err(err) => {
                    tracing::error!(error = %err, "listening for SIGTERM");
                    std::future::pending::<()>().await;
                }
            }
        };
        tokio::select! {
            () = ctrl_c => {}
            () = terminate => {}
        }
    }
    #[cfg(not(unix))]
    {
        ctrl_c.await;
    }
    tracing::info!("stopping");
}
