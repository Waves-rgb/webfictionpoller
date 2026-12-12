//! The import report: per-entity counters, unmapped rows with reasons,
//! warnings and phase timings. This is what the command-line tool prints.
//!
//! No secret ever enters a report: passwords, token hashes, cookies and
//! encrypted provider secrets are counted, never quoted.

use std::collections::BTreeMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// What went wrong with a row that was still carried over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WarningKind {
    /// No engine recognises this URL; identity fell back to a legacy value.
    UnrecognisedUrl,
    /// The same source URL appeared under more than one legacy row; the rows
    /// share one target entity.
    DuplicateSourceUrl,
    /// Stored content failed to decompress; the raw bytes were preserved
    /// lossily instead.
    DecompressFailed,
    /// A page or image has metadata but no bytes anywhere (neither inline nor
    /// in the legacy blob store).
    MissingBytes,
    /// An engine-derived identity disagrees with the legacy id.
    IdentityMismatch,
    /// Something was carried in the legacy-prefixed settings channel because
    /// the new model has no slot for it.
    CarriedInLegacySettings,
}

impl WarningKind {
    /// The short name used in the printed report.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UnrecognisedUrl => "unrecognised_url",
            Self::DuplicateSourceUrl => "duplicate_source_url",
            Self::DecompressFailed => "decompress_failed",
            Self::MissingBytes => "missing_bytes",
            Self::IdentityMismatch => "identity_mismatch",
            Self::CarriedInLegacySettings => "carried_in_legacy_settings",
        }
    }
}

/// One warning: what kind, where, and a safe one-line detail.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Warning {
    /// The warning category.
    pub kind: WarningKind,
    /// The legacy table the row came from (e.g. `series_sources`).
    pub entity: String,
    /// The legacy row id, when the row has one.
    pub legacy_id: i64,
    /// Human-readable detail (never secret material).
    pub detail: String,
}

/// One row that could not be mapped at all, with the reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unmapped {
    /// The legacy row id, when the row has one.
    pub legacy_id: i64,
    /// Why the row could not be carried.
    pub reason: String,
}

/// Counters for one legacy entity (table).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntityReport {
    /// Rows read from the legacy table.
    pub rows_read: u64,
    /// Rows written to the new store.
    pub written: u64,
    /// Rows already present on the target (the idempotent no-op case).
    pub already_present: u64,
    /// Legacy rows that named something an earlier row had already brought:
    /// the legacy app stored one chapter under several addresses (a forum
    /// post as `posts/N/` and again as `threads/…#post-N`). They are the same
    /// chapter on the target, so they were not lost — they were merged.
    pub merged_duplicates: u64,
    /// Rows carried only partially, via the legacy settings channel.
    pub carried_partially: u64,
    /// Rows that could not be carried at all, with reasons.
    pub unmapped_rows: Vec<Unmapped>,
}

impl EntityReport {
    /// The number of unmapped rows.
    #[must_use]
    pub fn unmapped(&self) -> u64 {
        self.unmapped_rows.len() as u64
    }

    /// Records one unmapped row with its reason.
    pub fn unmapped_row(&mut self, legacy_id: i64, reason: impl Into<String>) {
        self.unmapped_rows.push(Unmapped {
            legacy_id,
            reason: reason.into(),
        });
    }
}

/// The complete import report.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ImportReport {
    /// `true` when nothing was written (dry run).
    pub dry_run: bool,
    /// The legacy backend that was read.
    pub legacy_backend: String,
    /// Per-entity counters, keyed by legacy table name.
    pub entities: BTreeMap<String, EntityReport>,
    /// Warnings, in import order.
    pub warnings: Vec<Warning>,
    /// Wall-clock time per phase, in microseconds.
    pub timings: BTreeMap<String, u64>,
}

impl ImportReport {
    /// A report for `legacy_backend` with no counters yet.
    #[must_use]
    pub fn new(legacy_backend: &str, dry_run: bool) -> Self {
        Self {
            dry_run,
            legacy_backend: legacy_backend.to_owned(),
            entities: BTreeMap::new(),
            warnings: Vec::new(),
            timings: BTreeMap::new(),
        }
    }

    /// The counter struct for one entity, created on first use.
    pub fn entity(&mut self, name: &str) -> &mut EntityReport {
        self.entities.entry(name.to_owned()).or_default()
    }

    /// Records one warning.
    pub fn warn(&mut self, warning: Warning) {
        self.warnings.push(warning);
    }

    /// Records one phase's elapsed time.
    pub fn time(&mut self, phase: &str, elapsed: Duration) {
        let micros = u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX);
        self.timings.insert(phase.to_owned(), micros);
    }

    /// Total rows read across every entity.
    #[must_use]
    pub fn total_rows_read(&self) -> u64 {
        self.entities.values().map(|e| e.rows_read).sum()
    }

    /// Total rows written (or that would be written, on a dry run).
    #[must_use]
    pub fn total_written(&self) -> u64 {
        self.entities.values().map(|e| e.written).sum()
    }

    /// Total rows already present.
    #[must_use]
    pub fn total_already_present(&self) -> u64 {
        self.entities.values().map(|e| e.already_present).sum()
    }

    /// Total legacy rows merged into a chapter another row had brought.
    #[must_use]
    pub fn total_merged_duplicates(&self) -> u64 {
        self.entities.values().map(|e| e.merged_duplicates).sum()
    }

    /// Total unmapped rows.
    #[must_use]
    pub fn total_unmapped(&self) -> u64 {
        self.entities.values().map(EntityReport::unmapped).sum()
    }
}
