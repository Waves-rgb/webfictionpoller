//! Cross-source metasearch, merging and work linking (ARCHITECTURE.md §9).
//!
//! The library doubles as a metasearch across `NovelDex`, atsu.moe,
//! SpaceBattles/Sufficient Velocity, Royal Road and the rest: one query fans
//! out to every enabled engine through [`wf_engine::Engine`], each provider's
//! hits stream back as they arrive, and duplicates merge into one
//! [`SearchCard`] with one source badge per provider and an
//! "already in your library" mark.
//!
//! Modules:
//! - [`normalise`] — the one title-normalisation rule every crate shares.
//! - [`service`] — [`SearchService`]: fan-out with per-provider timeouts,
//!   bounded concurrency, per-provider error reporting, disabled-provider
//!   skipping and AO3 opt-in; "already in your library" resolution.
//! - [`merge`] — how hits group into cards (external ids → normalised title
//!   → fuzzy title gated on the author surname).
//! - [`link`] — [`SearchService::find_alternates`]: alternate-source
//!   candidates with confidence and evidence, including `NovelDex`'s v1
//!   cross-source mapping.
//! - [`cards`] — the merged card values the UI renders.
//!
//! Library full-text search stays in `wf-store`; this crate only reads the
//! library to mark tracked results and to link works.

pub mod cards;
pub mod link;
mod merge;
pub mod normalise;
pub mod service;

pub use cards::{SearchCard, SourceBadge, TrackBy, TrackedInfo};
pub use link::{AlternateCandidate, LinkEvidence};
pub use normalise::{author_surname, normalise_title};
pub use service::{
    ProviderReport, ProviderStatus, SearchBatch, SearchConfig, SearchEvent, SearchRequest,
    SearchResults, SearchService, SearchStream,
};
