//! The command line. Connection strings and passwords never appear on it:
//! they come in through the environment or standard input.

use std::path::PathBuf;

use clap::{Parser, Subcommand};

/// The binary's command line.
#[derive(Debug, Parser)]
#[command(
    name = "webfictionpoller",
    version,
    about = "One inbox for every serial you follow",
    long_about = "One inbox for every serial you follow: polls every source, keeps your place \
                  and your library, reads here or at the source, and syncs with atsu.moe."
)]
pub struct Cli {
    /// Without one, the binary serves.
    #[command(subcommand)]
    pub command: Option<Command>,
}

/// What the binary can be asked to do.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Poll, sync and serve until stopped. The default.
    Serve,
    /// Carry a legacy database into this one. The legacy database is named
    /// by `WFP_LEGACY_URL` (a Postgres URL or a SQLite file).
    Import {
        /// Count what would be carried; write nothing.
        #[arg(long)]
        dry_run: bool,
        /// Check that this store still matches the legacy database.
        #[arg(long)]
        verify_only: bool,
        /// Write the full report to a file.
        #[arg(long, value_name = "FILE")]
        json: Option<PathBuf>,
        /// The legacy data root, for comic page files.
        #[arg(long, value_name = "DIR")]
        legacy_blobs: Option<PathBuf>,
    },
    /// Check every source once, wait for the queue to empty, exit.
    Check {
        /// Give up waiting after this many minutes.
        #[arg(long, default_value_t = 30, value_name = "MINUTES")]
        wait: u64,
    },
    /// The account: create it, set its password.
    User {
        #[command(subcommand)]
        action: UserCommand,
    },
    /// What a provider is given: cookies, a login, a password.
    Provider {
        #[command(subcommand)]
        action: ProviderCommand,
    },
}

/// What to do with the account.
#[derive(Debug, Subcommand)]
pub enum UserCommand {
    /// Create the first account. The password is read from standard input.
    Add {
        /// The account's name.
        #[arg(value_name = "NAME")]
        name: String,
    },
    /// Set an existing account's password (read from standard input).
    SetPassword {
        /// The account's name.
        #[arg(value_name = "NAME")]
        name: String,
    },
    /// List the accounts.
    Ls,
}

/// What to do with a provider's credentials.
#[derive(Debug, Subcommand)]
pub enum ProviderCommand {
    /// List the providers and what each is configured with.
    Ls,
    /// Set a provider's cookies, username or password. What is not given
    /// stays as it was.
    Set {
        /// The provider, by id (`questionablequesting`, `spacebattles`, …).
        #[arg(value_name = "PROVIDER")]
        provider: String,
        /// The browser's cookie header for the site.
        #[arg(long, value_name = "COOKIES")]
        cookies: Option<String>,
        /// The site login.
        #[arg(long, value_name = "LOGIN")]
        username: Option<String>,
        /// Read the password from standard input.
        #[arg(long)]
        password_stdin: bool,
        /// Forget the password.
        #[arg(long)]
        clear_password: bool,
    },
}
