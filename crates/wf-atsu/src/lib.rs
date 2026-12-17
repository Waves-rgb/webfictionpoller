//! atsu.moe account synchronisation for webfictionpoller.
//!
//! Two data paths, both described in `docs/breakdown/04-atsu-moe.md`:
//!
//! - **Official** (`mode = "official"`): OAuth 2.0 with PKCE against the
//!   documented developer API at `https://atsu.moe/api/v1`. Pull-only: the
//!   documented scope set has no write scopes, so remote progress and library
//!   statuses are pulled and local changes are flagged for the rich path.
//! - **Rich** (`mode = "rich"`, opt-in, **unofficial**): the user pastes a
//!   browser session cookie; the unversioned internal RPC then provides
//!   per-chapter progress and ratings, and (only when explicitly enabled)
//!   accepts progress write-back via `POST /api/read/syncProgress`.
//!
//! Both paths are plain async functions the job queue can call from a job:
//! [`sync::run_account`] runs one sync round, [`oauth::complete_authorization`]
//! finishes an OAuth login and [`churn::start_churn_watch`] keeps watching the
//! deployment's `buildVersion` so RPC churn surfaces instead of failing
//! silently.
//!
//! Secrets (tokens, session cookie, encryption key) live in
//! [`secrecy::SecretString`] / [`secrecy::SecretBox`], are zeroized on drop and
//! are never logged; tokens at rest are AES-256-GCM ciphertext bound to the
//! account id ([`crypto::SecretCipher`]).

// Tests may assert with `unwrap`/`expect`/`panic`; library code may not.
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod churn;
pub mod client;
pub mod config;
pub mod crypto;
pub mod oauth;
pub mod rich;
pub mod sync;

pub use churn::{BuildChange, ChurnWatch, check_build_version_once, start_churn_watch};
pub use client::{
    AtsuApi, BuildInfo, HistoryEntry, LibraryEntry, MeProfile, RemoteChapter, RemoteIdentity,
    RemoteSeries,
};
pub use config::{AtsuConfig, SyncDirection};
pub use crypto::SecretCipher;
pub use oauth::{
    AuthorizationStart, OAuthCallback, PkcePair, StoredTokens, TokenHandle, TokenSet,
    complete_authorization, start_authorization,
};
pub use rich::{ProgressWriteRow, RichChapterRow, RichClient, RichProgress};
pub use sync::{Conflict, ConflictKind, SyncReport, UnlinkedSeries, Winner, run_account};

/// The provider id used in `sync_accounts.provider` and `sources.provider`.
pub const PROVIDER: &str = "atsu";

#[cfg(test)]
mod tests;
