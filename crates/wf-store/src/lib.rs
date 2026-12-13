//! Storage for webfictionpoller: SQLite and Postgres 16 behind one portable
//! SQL core (ARCHITECTURE.md §6).
//!
//! Every query is written once in a repository module and instantiated for
//! both backends by the [`repo`] macro; the [`Store`] facade dispatches to the
//! instantiated module for whichever backend is open. SQL never appears twice.
//!
//! Conventions: timestamps are `i64` epoch microseconds ([`wf_core::time`]),
//! JSON columns are TEXT, booleans bind as Rust `bool` (INTEGER 0/1 on
//! SQLite, BOOLEAN on Postgres), and ids are [`wf_core::ids`] newtypes.

// Tests may assert freely and print benchmark results.
#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::print_stdout,
        // Tests assert against exact values that were written verbatim (no
        // arithmetic), so strict float equality is intentional there.
        clippy::float_cmp,
        clippy::too_many_lines
    )
)]
// The dual-backend macro relies on glob re-imports to give both generated
// modules the same backend-agnostic body text.
#![allow(clippy::wildcard_imports)]

use std::path::Path;
use std::time::Duration;

use wf_core::{Error, Result};

#[macro_use]
mod row;
mod support;

mod blobs;
mod chapters;
mod covers;
mod events;
mod inbox;
mod jobs;
mod library;
mod pages;
mod progress;
mod providers;
mod sessions;
mod settings;
mod sources;
mod sync;
mod tokens;
mod users;
mod versions;
mod works;

#[cfg(test)]
mod tests;

pub use crate::row::LIST_STATE_LISTED;
pub use crate::row::{
    ApiToken, Blob, Chapter, ChapterUpdate, Cover, EventRecord, ImportSourceState, InboxArrival,
    InboxItem, InboxQuery, Job, JobState, KeyVal, KeysetCursor, KnownChapter, LibraryItem,
    LibraryQuery, LibraryRow, LibrarySort, LibraryTotals, NewApiToken, NewBlob, NewChapter,
    NewCover, NewJob, NewPage, NewProviderConfig, NewSession, NewSource, NewSyncAccount,
    NewSyncLink, NewUser, NewWork, Page, PageState, PollOutcome, ProgressOrigin, ProviderConfig,
    RemoteProgress, Session, Source, SyncAccount, SyncLink, User, Work, WorkUpdate,
};
pub use crate::versions::{INBOX, LIBRARY, work as work_scope};
pub use wf_core::kinds::{ArchivePolicy, Kind, LibraryStatus, PublishStatus, SourceHealth};

/// Defines one repository's query functions once and instantiates them for
/// both backends.
///
/// `pool: &Pool` in the signatures is rewritten to the concrete pool type per
/// backend; the body text is shared verbatim and only ever sees the
/// backend-agnostic helpers imported from [`crate::support`]. Alongside the
/// two backend modules the macro emits the facade methods, which forward to
/// whichever backend the [`Store`] holds.
macro_rules! repo {
    (
        group $group:ident;
        $(
            $(#[$meta:meta])*
            async fn $name:ident ($poolid:ident : &Pool $(, $arg:ident : $ty:ty)* $(,)?) $(-> $ret:ty)? $body:block
        )*
    ) => {
        macro_rules! repo_backend {
            ($poolty:ty, $modname:ident, $suppath:path) => {
                pub(crate) mod $modname {
                    #[allow(unused_imports)]
                    pub(crate) use $suppath::*;
                    #[allow(unused_imports)]
                    use super::*;

                    $(
                        $(#[$meta])*
                        pub(crate) async fn $name(
                            $poolid: &$poolty $(, $arg: $ty)*
                        ) $(-> $ret)? $body
                    )*
                }
            };
        }
        repo_backend!(crate::support::sqlite::Pool, sqlite, crate::support::sqlite);
        repo_backend!(crate::support::pg::Pool, pg, crate::support::pg);

        impl crate::$group<'_> {
            $(
                $(#[$meta])*
                pub async fn $name(&self $(, $arg: $ty)*) $(-> $ret)? {
                    match self.0 {
                        $crate::Store::Sqlite(pool) => sqlite::$name(pool, $($arg),*).await,
                        $crate::Store::Postgres(pool) => pg::$name(pool, $($arg),*).await,
                    }
                }
            )*
        }
    };
}
pub(crate) use repo;

/// Defines the facade group handles: one struct per repository plus a
/// lowercase accessor on [`Store`].
macro_rules! groups {
    ($($(#[$meta:meta])* $accessor:ident => $ty:ident),* $(,)?) => {
        $(
            $(#[$meta])*
            pub struct $ty<'a>(pub(crate) &'a Store);

            impl Store {
                $(#[$meta])*
                pub fn $accessor(&self) -> $ty<'_> {
                    $ty(self)
                }
            }
        )*
    };
}

groups! {
    /// Metadata of tracked works.
    works => Works,
    /// Hosting locations and poll bookkeeping.
    sources => Sources,
    /// Chapter rows and content bookkeeping.
    chapters => Chapters,
    /// Reading progress and read state.
    progress => Progress,
    /// The user's library: tracking, status, counters, listings.
    library => Library,
    /// Newly discovered chapters.
    inbox => Inbox,
    /// Comic/text page manifests.
    pages => Pages,
    /// Cover images.
    covers => Covers,
    /// Blob catalogue.
    blobs => Blobs,
    /// Durable job queue.
    jobs => Jobs,
    /// Domain events with SSE-replayable ids.
    events => Events,
    /// Key/value settings.
    settings => Settings,
    /// Per-scope data versions (`ETag`s).
    versions => DataVersions,
    /// Accounts.
    users => Users,
    /// Browser sessions.
    sessions => Sessions,
    /// API bearer tokens.
    tokens => Tokens,
    /// Provider credentials.
    providers => Providers,
    /// External account sync.
    sync => Sync,
}

/// A storage handle over SQLite or Postgres.
///
/// Open one with [`Store::open_sqlite`] (a file path) or
/// [`Store::open_postgres`] (a URL), then call [`Store::migrate`] once.
/// Cloneable; pools are cheap to clone and share.
#[derive(Clone)]
pub enum Store {
    /// SQLite (WAL) over a file path.
    Sqlite(sqlx::SqlitePool),
    /// Postgres 16 over a URL.
    Postgres(sqlx::PgPool),
}

impl Store {
    /// Opens (creating if needed) a SQLite database file. Pragmas set at
    /// connect time: `journal_mode=WAL`, `synchronous=NORMAL`,
    /// `foreign_keys=ON`, `busy_timeout=10s`.
    pub async fn open_sqlite(path: impl AsRef<Path>) -> Result<Store> {
        let opts = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal)
            .synchronous(sqlx::sqlite::SqliteSynchronous::Normal)
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(10));
        // One connection: WAL allows one writer anyway; the pool serialises
        // access, which keeps concurrent writers free of lock errors.
        let pool = sqlx::pool::PoolOptions::<sqlx::Sqlite>::new()
            .max_connections(1)
            .acquire_timeout(Duration::from_secs(30))
            .connect_with(opts)
            .await
            .map_err(support::sql_err)?;
        Ok(Store::Sqlite(pool))
    }

    /// Opens a Postgres database from a URL
    /// (`postgres://user:pass@host:port/db`).
    pub async fn open_postgres(url: &str) -> Result<Store> {
        let opts: sqlx::postgres::PgConnectOptions = url
            .parse()
            .map_err(|e| Error::InvalidInput(format!("bad postgres URL: {e}")))?;
        let pool = sqlx::pool::PoolOptions::<sqlx::Postgres>::new()
            .max_connections(8)
            .acquire_timeout(Duration::from_secs(15))
            .connect_with(opts)
            .await
            .map_err(support::sql_err)?;
        Ok(Store::Postgres(pool))
    }

    /// Applies this crate's migrations for the open backend. Idempotent.
    pub async fn migrate(&self) -> Result<()> {
        let applied = match self {
            Store::Sqlite(pool) => sqlx::migrate!("../../migrations/sqlite").run(pool).await,
            Store::Postgres(pool) => sqlx::migrate!("../../migrations/postgres").run(pool).await,
        };
        applied.map_err(|e| Error::Storage(format!("migration failed: {e}")))?;
        Ok(())
    }

    /// Which backend this handle wraps.
    #[must_use]
    pub fn backend_name(&self) -> &'static str {
        match self {
            Store::Sqlite(_) => "sqlite",
            Store::Postgres(_) => "postgres",
        }
    }

    /// Closes the underlying pool.
    pub async fn close(&self) {
        match self {
            Store::Sqlite(pool) => pool.close().await,
            Store::Postgres(pool) => pool.close().await,
        }
    }
}
