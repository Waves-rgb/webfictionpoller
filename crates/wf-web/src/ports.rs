//! Ports: the object-safe seams between the HTTP layer and the crates that
//! are wired in by the app (`wf-sync`, `wf-search`, the fetch pipeline).
//!
//! This crate never depends on those crates; handlers code against these
//! traits and tests use fakes. Every port is optional in [`Ports`]; a route
//! whose port is missing answers `503 {"code": "port_unavailable"}`.
//!
//! Contracts the app crate must honour:
//!
//! - [`EventStream`] — replays persisted events after a sequence number and
//!   then follows live events until shutdown. The app's implementation reads
//!   `wf_store::Store::events().after(...)` for replay and taps the in-process
//!   broadcast bus (which persists through `events().append`) for the live
//!   tail.
//! - [`JobControl`] — enqueue/list jobs in the durable queue. `run_now` means
//!   "run at the front of the queue" (`run_at = now`, high priority), not
//!   "execute inline in the request".
//! - [`Search`] — run a metasearch query; the returned stream first yields
//!   one [`SearchUpdate::Hits`] per participating engine as its results
//!   arrive, then a final [`SearchUpdate::Cards`] with the merged cards.
//! - [`ContentOnDemand`] — fetch one chapter's content (text HTML or comic
//!   pages) under a deadline, single-flighted per chapter, storing through
//!   `wf-store`/`wf-content` like a background job would. Emitting the
//!   `chapter_content_ready` event is the adapter's job.

use std::time::Duration;

use async_trait::async_trait;
use futures::stream::BoxStream;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use wf_core::ids::{ChapterId, JobId};
use wf_core::time::Timestamp;
use wf_core::{Error, Result};

use wf_store::JobState;

/// The names of the jobs this crate enqueues. The worker (`wf-sync`)
/// registers a handler for each; its own constants must agree, and the
/// app's adapter tests say so.
pub mod job_kinds {
    /// Poll one source (`{"source_id": n}`).
    pub const POLL_SOURCE: &str = "poll_source";
    /// Poll every enabled source (`{}`).
    pub const POLL_SWEEP: &str = "poll_sweep";
    /// Start tracking a work known by its location
    /// (`{"url", "provider"?, "ext_id"?, "title"?}`).
    pub const TRACK_SOURCE: &str = "track_source";
    /// The name OPML outlines are enqueued under; same handler as
    /// [`TRACK_SOURCE`].
    pub const IMPORT_OPML: &str = "import_opml";
    /// Fetch one chapter's text (`{"chapter_id": n}`).
    pub const FETCH_CONTENT: &str = "fetch_content";
    /// Materialise one comic chapter's pages (`{"chapter_id": n}`).
    pub const FETCH_PAGES: &str = "fetch_pages";
    /// Download what a work still lacks under its policy
    /// (`{"work_id": n}`).
    pub const APPLY_ARCHIVE_POLICY: &str = "apply_archive_policy";
}

/// Dedupe keys, in the format the worker uses for the same job: a request
/// and a scheduled poll of one source must recognise each other.
pub mod job_keys {
    use crate::ports::job_kinds;

    /// The regular poll of a source.
    #[must_use]
    pub fn poll(source_id: i64) -> String {
        format!("poll:{source_id}")
    }

    /// The one-off complete listing of a source (after a gap in its feed).
    #[must_use]
    pub fn poll_full(source_id: i64) -> String {
        format!("poll:{source_id}:full")
    }

    /// Refreshing a source's cover.
    #[must_use]
    pub fn cover(source_id: i64) -> String {
        format!("cover:{source_id}")
    }

    /// Fetching a chapter's text.
    #[must_use]
    pub fn content(chapter_id: i64) -> String {
        format!("content:{chapter_id}")
    }

    /// Materialising a comic chapter's pages.
    #[must_use]
    pub fn pages(chapter_id: i64) -> String {
        format!("pages:{chapter_id}")
    }

    /// Tracking one location (two adds of it are one job).
    #[must_use]
    pub fn track(provider: &str, ext_id: &str) -> String {
        format!("track:{provider}:{ext_id}")
    }

    /// Bringing one work's offline copies up to date.
    #[must_use]
    pub fn policy(work_id: i64) -> String {
        format!("policy:{work_id}")
    }

    /// Checking everything.
    pub const SWEEP: &str = job_kinds::POLL_SWEEP;
}

/// Live event subscription (SSE `/api/v2/events`).
#[async_trait]
pub trait EventStream: Send + Sync + 'static {
    /// A stream of events — first the persisted replay after `after`
    /// (ascending), then live events as they happen — ending only on
    /// shutdown or disconnect. The stream never errors; failures to read
    /// the store simply end it.
    ///
    /// An event with `seq == 0` is a signal: routine news the source sends
    /// live and never records. It has no position, so it must be forwarded
    /// whatever `after` is, exactly once.
    fn subscribe(&self, after: i64) -> BoxStream<'static, wf_core::events::Event>;

    /// The latest recorded sequence number (what a fresh client should
    /// subscribe after to see only future events).
    async fn latest_seq(&self) -> Result<i64>;
}

/// Recording what happened, so every event stream hears it (`wf-app`
/// implements this over the event bus; tests leave it out).
#[async_trait]
pub trait EventSink: Send + Sync + 'static {
    /// Records the event and broadcasts it. The change it reports has
    /// already been made by the time this runs.
    async fn publish(&self, event: wf_core::events::Event) -> Result<()>;
}

/// A job to enqueue through [`JobControl`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobRequest {
    /// Job kind. Kinds this crate enqueues (the `wf-sync` worker must handle
    /// them): `poll_source` (payload `{"source_id": n}`), `poll_sweep`
    /// (payload `{}`), `import_opml` (payload `{"url": ..., "title": ...}`),
    /// `fetch_content` (payload `{"chapter_id": n}`).
    pub kind: String,
    /// Deduplication key; a queued or running job with the same
    /// `(kind, dedupe_key)` makes the enqueue a no-op.
    pub dedupe_key: Option<String>,
    /// Kind-specific payload.
    pub payload: Value,
}

impl JobRequest {
    /// A job with no dedupe key and an empty payload.
    #[must_use]
    pub fn new(kind: impl Into<String>) -> Self {
        Self {
            kind: kind.into(),
            dedupe_key: None,
            payload: Value::Null,
        }
    }

    /// Sets the dedupe key.
    #[must_use]
    pub fn dedupe(mut self, key: impl Into<String>) -> Self {
        self.dedupe_key = Some(key.into());
        self
    }

    /// Sets the payload.
    #[must_use]
    pub fn with_payload(mut self, payload: Value) -> Self {
        self.payload = payload;
        self
    }
}

/// A job as seen by the admin API.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobView {
    /// Job id.
    pub id: JobId,
    /// Job kind.
    pub kind: String,
    /// Dedupe key, when set.
    pub dedupe_key: Option<String>,
    /// Payload.
    pub payload: Value,
    /// Lifecycle state.
    pub state: JobState,
    /// Earliest run time.
    pub run_at: Timestamp,
    /// Attempts used.
    pub attempts: i64,
    /// Attempts allowed.
    pub max_attempts: i64,
    /// Last failure message, when any.
    pub last_error: Option<String>,
    /// When the job was created.
    pub created_at: Timestamp,
    /// When the job row last changed.
    pub updated_at: Timestamp,
}

/// Enqueue and inspect the durable job queue (`wf-sync` implements this over
/// `Store::jobs()`; tests use an in-memory fake).
#[async_trait]
pub trait JobControl: Send + Sync + 'static {
    /// Enqueues a job at its natural schedule.
    async fn enqueue(&self, job: JobRequest) -> Result<JobId>;

    /// Enqueues a job to run immediately (`run_at = now`, front priority).
    /// An equivalent job (same kind and dedupe key) that is already queued
    /// is brought forward rather than duplicated — one waiting out a
    /// rate-limit pause or a retry backoff runs now — and one that is
    /// running is answered as it is.
    async fn run_now(&self, job: JobRequest) -> Result<JobId>;

    /// The most recent jobs, newest first.
    async fn list(&self, limit: usize) -> Result<Vec<JobView>>;

    /// One job by id, for a client following work it asked for.
    async fn get(&self, id: JobId) -> Result<Option<JobView>>;

    /// Puts a job that gave up back in the queue as a fresh attempt, because
    /// the owner asked. `false` when the job is not in that state. A queue
    /// that cannot says so with an error.
    async fn retry(&self, _id: JobId) -> Result<bool> {
        Err(Error::InvalidInput(
            "this queue cannot put a job back".into(),
        ))
    }

    /// Withdraws a job that is waiting, because the owner asked. `false`
    /// when it is not waiting. A queue that cannot says so with an error.
    async fn cancel(&self, _id: JobId) -> Result<bool> {
        Err(Error::InvalidInput(
            "this queue cannot withdraw a job".into(),
        ))
    }
}

/// One result found by one engine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchHit {
    /// Engine id (equals the legacy provider name).
    pub provider: String,
    /// The site's own identifier.
    pub ext_id: String,
    /// Work URL at the site.
    pub url: String,
    /// Title as reported.
    pub title: String,
    /// Author as reported.
    pub author: String,
    /// Cover URL as reported.
    pub cover_url: String,
    /// Prose or comic.
    pub kind: String,
    /// Short description.
    pub description: String,
}

/// The work in this library that a search card is, when it is one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackedCard {
    /// The work's id.
    pub work_id: i64,
    /// How it was matched: `source_id` or `title`.
    pub by: String,
}

/// One merged result card: duplicates from several engines combined.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchCard {
    /// Merged display title.
    pub title: String,
    /// Merged author.
    pub author: String,
    /// Cover of the best-known source.
    pub cover_url: String,
    /// Prose or comic.
    pub kind: String,
    /// The contributing sources.
    pub sources: Vec<CardSource>,
    /// External ids shared by the merged hits (`anilist`, `mal`, ...).
    pub ext_ids: Value,
    /// What the work is about, when an engine says.
    #[serde(default)]
    pub summary: Option<String>,
    /// How many chapters the site lists, when it says.
    #[serde(default)]
    pub chapter_count: Option<u32>,
    /// When the work last changed, as the site reports it.
    #[serde(default)]
    pub updated_at: Option<String>,
    /// The work in this library that the card is, when it is one.
    #[serde(default)]
    pub tracked: Option<TrackedCard>,
}

/// One engine's contribution to a [`SearchCard`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CardSource {
    /// Engine id.
    pub provider: String,
    /// Site id.
    pub ext_id: String,
    /// Work URL.
    pub url: String,
}

/// Progress updates of a metasearch (streamed to the client as SSE).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SearchUpdate {
    /// One engine reported.
    Hits {
        /// Engine id.
        provider: String,
        /// Its hits (possibly empty).
        hits: Vec<SearchHit>,
        /// Why it answered nothing, when it failed or ran out of time;
        /// `None` when it answered.
        #[serde(default)]
        error: Option<String>,
    },
    /// Final merged cards.
    Cards {
        /// The merged cards.
        cards: Vec<SearchCard>,
    },
}

/// One engine a search can fan out to, as a page lists them before anyone
/// searches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchEngine {
    /// Engine id.
    pub provider: String,
    /// Its display name.
    pub name: String,
    /// Switched off in the configuration.
    pub disabled: bool,
    /// Left out of a search unless asked for, being slow.
    pub on_request: bool,
}

/// Metasearch fan-out (`wf-search` implements this; tests use a fake).
#[async_trait]
pub trait Search: Send + Sync + 'static {
    /// The engines a search can fan out to, in registry order. A port
    /// without a list answers with none.
    fn engines(&self) -> Vec<SearchEngine> {
        Vec::new()
    }

    /// Runs a query. `provider` restricts the fan-out to one engine
    /// (used by the v1 `discover/search` shim); `None` fans out to all
    /// enabled engines. The stream yields [`SearchUpdate::Hits`] per engine
    /// then one final [`SearchUpdate::Cards`].
    async fn search(
        &self,
        query: &str,
        provider: Option<&str>,
    ) -> Result<BoxStream<'static, Result<SearchUpdate>>>;

    /// As [`Search::search`], with AO3 taking part in the fan-out: it is
    /// slow and rate-limited, so it is left out unless asked for. A port
    /// that makes no difference answers as [`Search::search`].
    async fn search_including_ao3(
        &self,
        query: &str,
        provider: Option<&str>,
    ) -> Result<BoxStream<'static, Result<SearchUpdate>>> {
        self.search(query, provider).await
    }
}

/// Fetch a chapter's content on demand, under a deadline (`wf-sync`
/// implements this as a single-flighted job; tests use a fake).
#[async_trait]
pub trait ContentOnDemand: Send + Sync + 'static {
    /// Fetches and stores the content of one chapter (sanitised HTML for
    /// text, page blobs for comics) within `deadline`. Returns
    /// [`Error::Timeout`] when the deadline passes, the fetch error
    /// otherwise. On success the chapter row carries the content and the
    /// adapter should have emitted `chapter_content_ready`.
    async fn fetch_content(&self, chapter_id: ChapterId, deadline: Duration) -> Result<()>;
}

/// All ports at once. Anything left `None` is answered by `503
/// port_unavailable` by the routes that need it.
#[derive(Default, Clone)]
pub struct Ports {
    /// Event subscription for `/api/v2/events`.
    pub events: Option<std::sync::Arc<dyn EventStream>>,
    /// Job queue control for source checks, poll-now, imports and downloads.
    pub jobs: Option<std::sync::Arc<dyn JobControl>>,
    /// Metasearch for `/api/v2/search` and the v1 discover shim.
    pub search: Option<std::sync::Arc<dyn Search>>,
    /// On-demand chapter content for uncached reads and downloads.
    pub content: Option<std::sync::Arc<dyn ContentOnDemand>>,
    /// Where a route says what it changed, for the streams to hear.
    pub sink: Option<std::sync::Arc<dyn EventSink>>,
}

impl std::fmt::Debug for Ports {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ports")
            .field("events", &self.events.is_some())
            .field("jobs", &self.jobs.is_some())
            .field("search", &self.search.is_some())
            .field("content", &self.content.is_some())
            .field("sink", &self.sink.is_some())
            .finish()
    }
}

/// Convenience: `Err(port_unavailable)` when a port is missing.
pub fn require<T>(
    port: &Option<std::sync::Arc<T>>,
    name: &str,
) -> std::result::Result<std::sync::Arc<T>, Error> {
    port.clone()
        .ok_or_else(|| Error::Other(format!("port `{name}` unavailable")))
}
