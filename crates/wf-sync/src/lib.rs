//! `wf-sync` — the polling and ingestion engine (DESIGN §7).
//!
//! This crate turns the engines' site knowledge into a live library:
//!
//! - **[`Sync`]** is the facade the app builds and runs: a durable job
//!   queue over `wf-store`'s `jobs` table, a bounded worker pool, a
//!   scheduler that keeps `next_poll_at` honest, and the on-demand content
//!   path.
//! - **[`EventBus`]** records every mutation in the `events` table (the
//!   SSE-replayable log) and broadcasts it in-process. [`EventBus::subscribe`]
//!   replays a `Last-Event-ID` gap from the table, then follows live; a
//!   subscriber that falls behind catches up from the table.
//! - **Handlers** are registered by kind behind [`JobHandler`], so another
//!   crate can plug in a kind (`sync_account`, `import_legacy`) without a
//!   dependency cycle.
//!
//! The speed rules the crate is built around (DESIGN §1, §7): an unchanged
//! poll costs one conditional GET, one small state update and nothing else;
//! a changed poll costs one batched upsert and one event; a rate-limited
//! request never parks a worker — the job is rescheduled at `Retry-After`
//! and the worker moves on; restarts never cause a poll storm because
//! `next_poll_at` is persisted and first polls are spread across one
//! interval.
//!
//! Modules:
//! - [`config`] — runtime knobs.
//! - [`handler`] — job kinds, payloads, the [`JobHandler`] trait, the
//!   per-provider credential lookup.
//! - [`runner`] — the worker pool and the stale sweeper.
//! - [`scheduler`] — due-source sweeping, first-run spread, "check now".
//! - [`health`] — error classification and the cadence formula.
//! - [`poll`] — poll ingestion (the hot path).
//! - [`content`] — offline policies, content jobs, content on demand.
//! - [`cover`] — cover fetching.
//! - [`gc`] — event/blob housekeeping.
//! - [`bus`] — the event bus.
//!
//! ```no_run
//! # use std::sync::Arc;
//! # use wf_content::BlobStore;
//! # use wf_core::fetch::Fetcher;
//! # use wf_engine::Registry;
//! # use wf_store::Store;
//! # fn demo(store: Store, registry: Registry, fetcher: Arc<dyn Fetcher>,
//! #          blobs: Arc<BlobStore>) {
//! let sync = wf_sync::Sync::builder(store, registry, fetcher, blobs).build();
//! // run(token).await drives everything until shutdown.
//! # }
//! ```

#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::print_stdout,
        // Tests spell durations in the unit the design document uses.
        clippy::duration_suboptimal_units,
        // Jitter seeds are exact bit patterns, not measurements.
        clippy::float_cmp
    )
)]

mod bus;
mod config;
mod content;
mod cover;
mod gc;
mod handler;
mod health;
mod poll;
mod runner;
mod scheduler;
mod sync;
mod track;

pub use bus::{EventBus, EventStream};
pub use config::SyncConfig;
pub use content::ContentRef;
pub use handler::{
    ApplyPolicyJob, ContentJob, CoverJob, CredentialsSource, GcJob, JobContext, JobHandler,
    LinkWorkJob, PagesJob, PollJob, PollMode, PollSweepJob, ProviderAuth, TrackSourceJob,
    job_kinds, parse_payload, payload_to_value,
};
pub use health::{
    BURST_MS, JITTER_SPREAD, PollCadence, apply_jitter, dormant_factor, failure_factor, health_of,
    jitter_fraction, next_poll_after_error, next_poll_after_ok, poll_interval, status_factor,
};
pub use scheduler::{poll_full_key, poll_key, spread_fraction, spread_offset};
pub use sync::{StoreCredentialsSource, Sync, SyncBuilder};

/// The error and result types used across the crate.
pub use wf_core::{Error, Result};
