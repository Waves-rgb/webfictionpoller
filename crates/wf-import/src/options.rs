//! Import options.

use std::path::PathBuf;

use wf_core::time::Timestamp;

/// Knobs for one import run.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Plan and count everything but write nothing (also skips blob writes).
    /// The returned report describes what a real run would do.
    pub dry_run: bool,
    /// The legacy data root (`data/`), used to read comic page files from the
    /// legacy on-disk blob store (`comic-page/{chapter}/page-%06d`) when a
    /// page has no inline bytes. Absent, those pages stay metadata-only.
    pub legacy_blob_root: Option<PathBuf>,
    /// Extra declarative engine directory (TOML providers), so chapter keys
    /// agree with the engines the target deployment actually runs.
    pub providers_dir: Option<PathBuf>,
    /// Overrides the wall clock (test support). Everything "imported now" —
    /// read-state timestamps on flags the legacy schema stored as bare
    /// booleans, content timestamps — uses this instant when set.
    pub now: Option<Timestamp>,
}

impl Options {
    /// The instant this run attributes imported-now values to.
    #[must_use]
    pub fn clock(&self) -> Timestamp {
        self.now.unwrap_or_else(Timestamp::now)
    }
}
