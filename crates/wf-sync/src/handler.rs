//! The job contract: kinds, typed payloads, the [`JobHandler`] trait and the
//! per-provider credential lookup.
//!
//! Handlers are registered by kind on [`crate::Sync`], so another crate can
//! plug in its own kinds (`sync_account`, `import_legacy`) without a
//! dependency cycle: the runner only knows the trait.

use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use wf_content::{BlobStore, ImageFetcher, PageStore};
use wf_core::fetch::Fetcher;
use wf_core::ids::{ChapterId, SourceId, WorkId};
use wf_core::{Error, Result};
use wf_engine::context::{Credentials, EngineOptions};
use wf_engine::registry::Registry;
use wf_store::{Job, Store};

use crate::bus::EventBus;
use crate::config::SyncConfig;

/// The job kinds this crate knows. Kinds are plain strings in the `jobs`
/// table so that other crates can register their own.
pub mod job_kinds {
    /// Poll one source and ingest the result (`PollJob`).
    pub const POLL_SOURCE: &str = "poll_source";
    /// Fetch and store one chapter's text (`ContentJob`).
    pub const FETCH_CONTENT: &str = "fetch_content";
    /// Fetch and store one comic chapter's pages (`PagesJob`).
    pub const FETCH_PAGES: &str = "fetch_pages";
    /// Download and store a work's cover (`CoverJob`).
    pub const REFRESH_COVER: &str = "refresh_cover";
    /// Link a local work to an external account (`LinkWorkJob`). No default
    /// handler: linking needs the metasearch crate, so the app registers it.
    pub const LINK_WORK: &str = "link_work";
    /// Housekeeping: prune events and orphaned blobs (`GcJob`).
    pub const GC: &str = "gc";
    /// Poll every enabled source once ("check everything now").
    pub const POLL_SWEEP: &str = "poll_sweep";
    /// Start tracking a work known only by its location (`TrackSourceJob`):
    /// a pasted URL, an OPML entry.
    pub const TRACK_SOURCE: &str = "track_source";
    /// The name the web layer's OPML import enqueues; it runs the
    /// `track_source` handler.
    pub const IMPORT_OPML: &str = "import_opml";
    /// Start the offline copies a work's policy asks for, for everything
    /// the work still lacks (`ApplyPolicyJob`): the owner's explicit
    /// "download what is missing".
    pub const APPLY_POLICY: &str = "apply_archive_policy";
}

/// Which listing completeness a poll asks the engine for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PollMode {
    /// Engine's choice (tail for known sources, full on first sight).
    #[default]
    Auto,
    /// Every chapter — used to backfill a detected gap.
    Full,
}

/// Payload of a `poll_source` job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PollJob {
    /// The source to poll.
    pub source_id: SourceId,
    /// Overrides the automatic listing mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<PollMode>,
}

impl PollJob {
    /// A poll of `source_id`.
    #[must_use]
    pub fn new(source_id: SourceId) -> Self {
        Self {
            source_id,
            mode: None,
        }
    }

    /// A full-listing poll (backfill).
    #[must_use]
    pub fn full(source_id: SourceId) -> Self {
        Self {
            source_id,
            mode: Some(PollMode::Full),
        }
    }
}

/// Payload of a `fetch_content` job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentJob {
    /// The chapter to fetch.
    pub chapter_id: ChapterId,
}

impl ContentJob {
    /// A content fetch for `chapter_id`.
    #[must_use]
    pub fn new(chapter_id: ChapterId) -> Self {
        Self { chapter_id }
    }
}

/// Payload of a `fetch_pages` job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PagesJob {
    /// The comic chapter to materialise.
    pub chapter_id: ChapterId,
}

impl PagesJob {
    /// A page materialisation for `chapter_id`.
    #[must_use]
    pub fn new(chapter_id: ChapterId) -> Self {
        Self { chapter_id }
    }
}

/// Payload of a `refresh_cover` job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoverJob {
    /// The source whose listing reported the cover.
    pub source_id: SourceId,
    /// The cover URL, as reported by the listing. `None` completes without
    /// work (nothing to fetch).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

impl CoverJob {
    /// A cover fetch for `url` reported by `source_id`.
    #[must_use]
    pub fn new(source_id: SourceId, url: impl Into<String>) -> Self {
        Self {
            source_id,
            url: Some(url.into()),
        }
    }
}

/// Payload of a `link_work` job. No default handler is registered: linking
/// lives in the metasearch crate, which the app wires up.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkWorkJob {
    /// The work to link.
    pub work_id: WorkId,
}

impl LinkWorkJob {
    /// A link attempt for `work_id`.
    #[must_use]
    pub fn new(work_id: WorkId) -> Self {
        Self { work_id }
    }
}

/// Payload of a `gc` job. Nothing to configure: retention comes from
/// [`crate::SyncConfig`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GcJob {}

/// Payload of an `apply_archive_policy` job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyPolicyJob {
    /// The work to bring up to date.
    pub work_id: WorkId,
}

impl ApplyPolicyJob {
    /// Applies the archive policy of `work_id`.
    #[must_use]
    pub const fn new(work_id: WorkId) -> Self {
        Self { work_id }
    }
}

/// Payload of a `poll_sweep` job.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PollSweepJob {}

/// Payload of a `track_source` (or `import_opml`) job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackSourceJob {
    /// Where the work lives.
    pub url: String,
    /// The provider, when the caller already resolved it.
    #[serde(default)]
    pub provider: Option<String>,
    /// The site's own identifier, when the caller already resolved it.
    #[serde(default)]
    pub ext_id: Option<String>,
    /// A title to show until the first poll fills in the real one.
    #[serde(default)]
    pub title: Option<String>,
}

/// Parses a job payload of type `T`.
pub fn parse_payload<T: DeserializeOwned>(payload: &Value) -> Result<T> {
    serde_json::from_value(payload.clone())
        .map_err(|e| Error::InvalidInput(format!("bad job payload: {e}")))
}

/// Decodes one payload field that carries a typed job.
pub fn payload_to_value<T: Serialize>(payload: &T) -> Result<Value> {
    serde_json::to_value(payload).map_err(|e| Error::InvalidInput(format!("payload: {e}")))
}

/// Per-provider credentials and options, resolved by the app (which owns the
/// encryption keys for secrets stored at rest).
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderAuth {
    /// Login credentials for the engine.
    pub creds: Credentials,
    /// Per-provider engine options.
    pub options: Arc<EngineOptions>,
}

impl Default for ProviderAuth {
    fn default() -> Self {
        Self {
            creds: Credentials::default(),
            options: EngineOptions::empty(),
        }
    }
}

/// Resolves what an engine call needs for one provider. The default
/// implementation reads the `provider_configs` table verbatim; a deployment
/// that encrypts cookies/secrets at rest supplies a decrypting wrapper.
#[async_trait]
pub trait CredentialsSource: Send + Sync {
    /// Credentials and options for `provider`; `None` when unconfigured.
    async fn for_provider(&self, provider: &str) -> Result<Option<ProviderAuth>>;
}

/// What a handler gets for one job run.
pub struct JobContext<'a> {
    /// Storage.
    pub store: &'a Store,
    /// The event bus (append + broadcast).
    pub bus: &'a EventBus,
    /// The outbound-fetch port.
    pub fetcher: &'a Arc<dyn Fetcher>,
    /// The registered engines.
    pub registry: &'a Registry,
    /// Per-provider credential lookup.
    pub creds: &'a dyn CredentialsSource,
    /// The blob store (chapter text, images, pages, covers).
    pub blobs: &'a Arc<BlobStore>,
    /// Image downloader (single-flight per URL, bounded concurrency).
    pub images: &'a ImageFetcher,
    /// Comic page materialiser.
    pub pages: &'a PageStore,
    /// Runtime configuration (deadlines, burst window, retention).
    pub config: &'a SyncConfig,
    /// Wakes an idle worker when a job is enqueued.
    pub wake: &'a Notify,
    /// The claimed job row.
    pub job: &'a Job,
    /// When the run started.
    pub now: wf_core::time::Timestamp,
    /// Hard deadline of this run.
    pub deadline: Instant,
    /// Cancels on shutdown.
    pub token: CancellationToken,
    /// Single-flight gate shared with the reader's on-demand fetches.
    pub(crate) content_gate: &'a crate::content::ContentGate,
}

impl JobContext<'_> {
    /// Enqueues a job and wakes an idle worker. `None` when an equivalent
    /// job was already queued or running.
    pub async fn enqueue(&self, job: wf_store::NewJob) -> Result<Option<wf_core::ids::JobId>> {
        crate::sync::enqueue_and_notify(self.store, self.bus, self.wake, job).await
    }
}

/// One registered job kind.
#[async_trait]
pub trait JobHandler: Send + Sync {
    /// Runs the job. Return the error unchanged: the runner maps
    /// [`Error::RateLimited`] onto a `Retry-After` reschedule,
    /// [`Error::Cancelled`] onto a stale release and everything else onto the
    /// retry treadmill.
    async fn run(&self, cx: &JobContext<'_>, payload: &Value) -> Result<()>;
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use wf_core::ids::JobId;

    #[test]
    fn payload_roundtrip() {
        let job = PollJob::full(SourceId(3));
        let value = payload_to_value(&job).unwrap();
        let row = Job {
            id: JobId(1),
            kind: "poll_source".into(),
            dedupe_key: None,
            payload: value,
            state: wf_store::JobState::Queued,
            run_at: wf_core::time::Timestamp::UNIX_EPOCH,
            priority: 100,
            attempts: 0,
            max_attempts: 5,
            locked_by: None,
            locked_at: None,
            last_error: None,
            created_at: wf_core::time::Timestamp::UNIX_EPOCH,
            updated_at: wf_core::time::Timestamp::UNIX_EPOCH,
        };
        assert_eq!(parse_payload::<PollJob>(&row.payload).unwrap(), job);
        assert!(parse_payload::<ContentJob>(&row.payload).is_err());
    }

    #[test]
    fn poll_job_modes() {
        assert_eq!(
            serde_json::to_value(PollJob::new(SourceId(1))).unwrap(),
            serde_json::json!({"source_id": 1})
        );
        assert_eq!(
            serde_json::to_value(PollJob::full(SourceId(1))).unwrap(),
            serde_json::json!({"source_id": 1, "mode": "full"})
        );
    }
}
