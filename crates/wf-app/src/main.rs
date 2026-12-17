//! The webfictionpoller binary.
//!
//! Configuration is read first, because logging depends on it; whatever
//! goes wrong before logging exists is said on standard error. The exit
//! code tells a service manager what happened: `0` it finished as asked,
//! `1` something failed while running, `2` it was started wrong.

use std::process::ExitCode;

use clap::Parser as _;
use wf_app::cli::Cli;
use wf_app::commands;

/// Something failed while running.
const FAILED: u8 = 1;
/// It was started wrong: configuration or command line.
const MISUSED: u8 = 2;

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    let config = match wf_app::config::Config::load() {
        Ok(config) => config,
        Err(err) => {
            eprintln!("webfictionpoller: {err}");
            return ExitCode::from(MISUSED);
        }
    };
    match commands::run(cli, config).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("webfictionpoller: {err}");
            ExitCode::from(FAILED)
        }
    }
}
