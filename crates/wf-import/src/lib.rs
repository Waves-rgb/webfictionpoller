//! Lossless import of a legacy webfictionpoller database into the new store.
//!
//! The legacy app (the Go program) kept one database — SQLite or Postgres —
//! holding text fiction, comics, users, tokens, provider credentials,
//! settings and failover health, with a schema that grew by additive
//! migrations (docs/breakdown/02 §1). This crate reads such a database
//! read-only and maps it onto the new data model (ARCHITECTURE.md §6) through the
//! [`wf_store`] facade, writing nothing that polling would duplicate: chapter
//! identity is the site engine's `chapter_key` of the chapter URL, exactly
//! what a poll computes afterwards.
//!
//! # Guarantees
//!
//! - **Lossless by construction** — every legacy row is either carried or
//!   reported: the report counts rows read, written, already present, merged
//!   and unmapped (with reasons), and warnings cover unrecognised URLs,
//!   duplicate source URLs, decompress failures and missing page bytes.
//!   Legacy columns with no new-model slot (statuses beyond the documented
//!   mapping, comic artist/genres, chapter previews) are carried verbatim
//!   under `legacy:`-prefixed settings keys.
//! - **Idempotent** — importing twice against the same target changes
//!   nothing the second time; every write is preceded by an equality check.
//! - **Verifiable** — [`verify`] re-reads the legacy database and
//!   reconciles counts, every (work, chapter) pair by the engine's key,
//!   every read flag, per-work unread counters, every progress record and
//!   every token.
//! - **Fast** — legacy reads are keyset-batched, chapters go through the
//!   store's batched upsert, and the heavy content work (decompress,
//!   sanitise, hash) is the only per-chapter cost.
//!
//! # Example
//!
//! ```no_run
//! # use std::path::Path;
//! # async fn example() -> wf_core::Result<()> {
//! let target = wf_store::Store::open_sqlite("/srv/wfp/wfp.db").await?;
//! target.migrate().await?;
//! let blobs = wf_content::BlobStore::open("/srv/wfp/data")?;
//! let legacy = wf_import::LegacyDb::Postgres(
//!     "postgres://wfp:wfp@127.0.0.1/wfp".to_owned(),
//! );
//! let providers = Path::new("/srv/wfp/data/providers");
//! let engines = wf_engines::build_registry(Some(providers))?;
//! let options = wf_import::Options {
//!     providers_dir: Some(providers.to_owned()),
//!     ..Default::default()
//! };
//! let report = wf_import::import(&target, &blobs, &legacy, &options, &engines.registry).await?;
//! let verification =
//!     wf_import::verify(&target, Some(&blobs), &legacy, &options, &engines.registry).await?;
//! assert!(verification.is_clean(), "{:?}", verification.mismatches);
//! # Ok(())
//! # }
//! ```
//!
//! # What is excluded
//!
//! Legacy `sessions` (ephemeral; users re-login) and the `_migrations` /
//! `schema_migrations` ledgers are excluded by design, as the checklist
//! prescribes.
//!
//! # Read state and duplicates
//!
//! A chapter the legacy app stored under several rows (the same post or
//! chapter behind two addresses) is one chapter here, and it counts as read
//! only when every row carrying it was read: a row left unread is the one
//! the owner still has queued. The legacy reading position was a pixel
//! offset, not a fraction; it is kept in the chapter's extras as
//! `legacy_scroll_px`, and the fraction stays `0` until the reader is there.
//!
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod exec;
pub mod legacy;
pub mod options;
pub mod report;
pub mod verify;

use std::time::Instant;

use wf_content::blob::BlobStore;
use wf_core::Result;
use wf_engine::Registry;
use wf_store::Store;

pub use exec::{mapped_setting, mapped_setting_key, parse_go_duration};
pub use legacy::LegacyDb;
pub use options::Options;
pub use report::{EntityReport, ImportReport, Unmapped, Warning, WarningKind};
pub use verify::{Mismatch, Verification};

/// Runs a full import: reads the legacy database, applies every entity to the
/// target store, and returns the printable report.
///
/// With [`Options::dry_run`], every existence check still runs (accurate
/// already-present counts) but nothing is written. The import is idempotent:
/// a second run against an unchanged target writes nothing and reports
/// everything as already present.
pub async fn import(
    target: &Store,
    blobs: &BlobStore,
    legacy: &LegacyDb,
    options: &Options,
    registry: &Registry,
) -> Result<ImportReport> {
    let started = Instant::now();
    let snapshot = legacy::read_snapshot(legacy).await?;
    let mut report = ImportReport::new(legacy.backend(), options.dry_run);
    report.time("read_legacy", started.elapsed());

    let write_started = Instant::now();
    // The dry run reads the target too (accurate already-present counts);
    // every write site checks `Options::dry_run` instead.
    let ctx = exec::Ctx {
        store: Some(target),
        blobs: (!options.dry_run).then_some(blobs),
        registry,
        options,
    };
    let (mut report, _ids) = exec::run(ctx, &snapshot, report).await?;
    report.time("write_all", write_started.elapsed());
    Ok(report)
}

/// Re-reads the legacy database and reconciles it against the target,
/// reporting every mismatch. Run after (or between) imports; on a clean
/// import the result is empty.
///
/// `registry` must be the one the import ran with: chapters are reconciled
/// by the key the engine derives from their URL, so legacy rows that named
/// the same chapter under two addresses are checked against the one target
/// chapter they became.
pub async fn verify(
    target: &Store,
    blobs: Option<&BlobStore>,
    legacy: &LegacyDb,
    options: &Options,
    registry: &Registry,
) -> Result<Verification> {
    verify::verify(target, blobs, legacy, options, registry).await
}
