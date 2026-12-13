//! The `Sync` facade: what the app crate wires and what the web layer calls.
//!
//! ```no_run
//! # async fn demo() -> wf_core::Result<()> {
//! use std::sync::Arc;
//! use tokio_util::sync::CancellationToken;
//! use wf_content::BlobStore;
//! use wf_core::fetch::Fetcher;
//! use wf_engine::Registry;
//! use wf_store::Store;
//! use wf_sync::{CredentialsSource, Sync, SyncConfig};
//!
//! # let store: Store = unimplemented!();
//! # let registry: Registry = unimplemented!();
//! # let fetcher: Arc<dyn Fetcher> = unimplemented!();
//! # let blobs: Arc<BlobStore> = unimplemented!();
//! # let creds: Arc<dyn CredentialsSource> = unimplemented!();
//! let sync = Sync::builder(store, registry, fetcher, blobs)
//!     .credentials_source(creds)
//!     .config(SyncConfig::new().workers(6))
//!     .build();
//! let token = CancellationToken::new();
//! // In the app's shutdown future:
//! let handle = tokio::spawn({ let sync = sync.clone(); async move { sync.run(token).await } });
//! // sync.bus() streams events as SSE; sync.check_now(source) polls on demand;
//! // sync.ensure_content(chapter, timeout) is the reader's content path.
//! # let _ = handle;
//! # Ok(())
//! # }
//! ```

use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use serde_json::json;
use tokio_util::sync::CancellationToken;
use wf_content::{BlobStore, ImageFetcher, PageStore};
use wf_core::fetch::Fetcher;
use wf_core::ids::{JobId, SourceId, WorkId};
use wf_core::time::Timestamp;
use wf_core::{Error, Result};
use wf_engine::Registry;
use wf_store::{NewJob, Store};

use crate::bus::EventBus;
use crate::config::SyncConfig;
use crate::content::ContentGate;
use crate::content::ContentRef;
use crate::handler::{
    CredentialsSource, JobHandler, PollJob, ProviderAuth, job_kinds, payload_to_value,
};
use crate::runner;

/// Everything the runner, handlers and scheduler share.
pub(crate) struct Shared {
    /// Storage.
    pub store: Store,
    /// Engines.
    pub registry: Registry,
    /// The outbound-fetch port.
    pub fetcher: Arc<dyn Fetcher>,
    /// The blob store.
    pub blobs: Arc<BlobStore>,
    /// Image downloader.
    pub images: ImageFetcher,
    /// Page materialiser.
    pub pages: PageStore,
    /// Event bus.
    pub bus: EventBus,
    /// Per-provider credential lookup.
    pub creds: Arc<dyn CredentialsSource>,
    /// Registered handlers by job kind.
    pub handlers: RwLock<HashMap<String, Arc<dyn JobHandler>>>,
    /// Runtime configuration.
    pub config: SyncConfig,
    /// Wakes idle workers.
    pub wake: tokio::sync::Notify,
    /// On-demand single-flight gate.
    pub content_gate: ContentGate,
    /// Jobs currently running (for [`Sync::wait_idle`]).
    pub in_flight: std::sync::atomic::AtomicUsize,
}

/// Enqueues a job and wakes an idle worker. An equivalent job (same kind
/// and dedupe key, queued or running) makes this a no-op; only a job that
/// was really queued is announced, as a live signal: routine queue traffic
/// is worth hearing and not worth a row in the activity log.
pub(crate) async fn enqueue_and_notify(
    store: &Store,
    bus: &EventBus,
    wake: &tokio::sync::Notify,
    job: NewJob,
) -> Result<Option<JobId>> {
    let now = Timestamp::now();
    let Some(id) = store.jobs().enqueue_new(&job, now).await? else {
        return Ok(None);
    };
    wake.notify_one();
    bus.signal(queued_event(
        id,
        &job.kind,
        job.dedupe_key.as_deref(),
        job.run_at,
    ));
    Ok(Some(id))
}

/// Tells the live stream that `job` is queued for its due time.
pub(crate) fn signal_queued(bus: &EventBus, job: &wf_store::Job) {
    bus.signal(queued_event(
        job.id,
        &job.kind,
        job.dedupe_key.as_deref(),
        job.run_at,
    ));
}

fn queued_event(
    id: JobId,
    kind: &str,
    dedupe: Option<&str>,
    run_at: Timestamp,
) -> wf_core::events::Event {
    wf_core::events::Event::new(
        wf_core::events::EventKind::JobChanged,
        json!({
            "job_id": id.0,
            "kind": kind,
            "state": "queued",
            "dedupe": dedupe,
            "run_at": run_at.as_micros(),
        }),
    )
}

/// Enqueues like [`enqueue_and_notify`] and answers the id of the job that
/// will run: the new one, or the equivalent one that was already pending.
pub(crate) async fn enqueue_job_id(
    store: &Store,
    bus: &EventBus,
    wake: &tokio::sync::Notify,
    job: NewJob,
) -> Result<JobId> {
    if let Some(id) = enqueue_and_notify(store, bus, wake, job.clone()).await? {
        return Ok(id);
    }
    store.jobs().enqueue(&job, Timestamp::now()).await
}

/// The polling/ingestion engine. Cloneable; the app holds one.
#[derive(Clone)]
pub struct Sync {
    shared: Arc<Shared>,
}

impl std::fmt::Debug for Sync {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sync").finish_non_exhaustive()
    }
}

/// Builds a [`Sync`].
pub struct SyncBuilder {
    store: Store,
    registry: Registry,
    fetcher: Arc<dyn Fetcher>,
    blobs: Arc<BlobStore>,
    creds: Arc<dyn CredentialsSource>,
    config: SyncConfig,
    handlers: HashMap<String, Arc<dyn JobHandler>>,
    default_handlers: bool,
}

impl SyncBuilder {
    /// Starts a builder over the storage, engines, fetch port and blob store.
    #[must_use]
    pub fn new(
        store: Store,
        registry: Registry,
        fetcher: Arc<dyn Fetcher>,
        blobs: Arc<BlobStore>,
    ) -> Self {
        let default_creds = StoreCredentialsSource {
            store: store.clone(),
        };
        Self {
            store,
            registry,
            fetcher,
            blobs,
            creds: Arc::new(default_creds),
            config: SyncConfig::new(),
            handlers: HashMap::new(),
            default_handlers: true,
        }
    }

    /// Replaces the default configuration.
    #[must_use]
    pub fn config(mut self, config: SyncConfig) -> Self {
        self.config = config;
        self
    }

    /// Replaces the credential source (default: the `provider_configs`
    /// table, verbatim).
    #[must_use]
    pub fn credentials_source(mut self, creds: Arc<dyn CredentialsSource>) -> Self {
        self.creds = creds;
        self
    }

    /// Registers a handler for `kind` (replacing any existing one).
    #[must_use]
    pub fn handler(mut self, kind: impl Into<String>, handler: Arc<dyn JobHandler>) -> Self {
        self.handlers.insert(kind.into(), handler);
        self
    }

    /// Whether the built-in handlers (`poll_source`, `fetch_content`,
    /// `fetch_pages`, `refresh_cover`, `gc`) are registered. Default on.
    #[must_use]
    pub fn default_handlers(mut self, on: bool) -> Self {
        self.default_handlers = on;
        self
    }

    /// Builds the `Sync`. Does not start anything; call [`Sync::run`].
    #[must_use]
    pub fn build(self) -> Sync {
        let images = ImageFetcher::new(Arc::clone(&self.fetcher), Arc::clone(&self.blobs));
        let pages = PageStore::new(images.clone());
        let bus = EventBus::new(self.store.clone(), self.config.bus_capacity);
        let mut handlers = HashMap::new();
        if self.default_handlers {
            handlers.insert(
                job_kinds::POLL_SOURCE.to_owned(),
                Arc::new(crate::poll::PollHandler) as Arc<dyn JobHandler>,
            );
            handlers.insert(
                job_kinds::FETCH_CONTENT.to_owned(),
                Arc::new(crate::content::ContentHandler) as Arc<dyn JobHandler>,
            );
            handlers.insert(
                job_kinds::FETCH_PAGES.to_owned(),
                Arc::new(crate::content::PagesHandler) as Arc<dyn JobHandler>,
            );
            handlers.insert(
                job_kinds::REFRESH_COVER.to_owned(),
                Arc::new(crate::cover::CoverHandler) as Arc<dyn JobHandler>,
            );
            handlers.insert(
                job_kinds::GC.to_owned(),
                Arc::new(crate::gc::GcHandler) as Arc<dyn JobHandler>,
            );
            handlers.insert(
                job_kinds::POLL_SWEEP.to_owned(),
                Arc::new(crate::scheduler::PollSweepHandler) as Arc<dyn JobHandler>,
            );
            handlers.insert(
                job_kinds::TRACK_SOURCE.to_owned(),
                Arc::new(crate::track::TrackSourceHandler) as Arc<dyn JobHandler>,
            );
            handlers.insert(
                job_kinds::IMPORT_OPML.to_owned(),
                Arc::new(crate::track::TrackSourceHandler) as Arc<dyn JobHandler>,
            );
            handlers.insert(
                job_kinds::APPLY_POLICY.to_owned(),
                Arc::new(crate::content::ApplyPolicyHandler) as Arc<dyn JobHandler>,
            );
        }
        for (kind, handler) in self.handlers {
            handlers.insert(kind, handler);
        }
        let shared = Arc::new(Shared {
            store: self.store,
            registry: self.registry,
            fetcher: self.fetcher,
            blobs: self.blobs,
            images,
            pages,
            bus,
            creds: self.creds,
            handlers: RwLock::new(handlers),
            config: self.config,
            wake: tokio::sync::Notify::new(),
            content_gate: ContentGate::default(),
            in_flight: std::sync::atomic::AtomicUsize::new(0),
        });
        Sync { shared }
    }
}

impl Sync {
    /// Starts a builder (see [`SyncBuilder`]).
    #[must_use]
    pub fn builder(
        store: Store,
        registry: Registry,
        fetcher: Arc<dyn Fetcher>,
        blobs: Arc<BlobStore>,
    ) -> SyncBuilder {
        SyncBuilder::new(store, registry, fetcher, blobs)
    }

    /// The storage handle (for app-level queries this crate does not expose).
    #[must_use]
    pub fn store(&self) -> &Store {
        &self.shared.store
    }

    /// The event bus.
    #[must_use]
    pub fn bus(&self) -> &EventBus {
        &self.shared.bus
    }

    /// The runtime configuration.
    #[must_use]
    pub fn config(&self) -> &SyncConfig {
        &self.shared.config
    }

    /// Registers a handler for `kind`, replacing any existing one. Safe to
    /// call at any time; workers see it on their next job.
    pub fn register_handler(&self, kind: impl Into<String>, handler: Arc<dyn JobHandler>) {
        let mut handlers = self
            .shared
            .handlers
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        handlers.insert(kind.into(), handler);
    }

    /// Whether a handler is registered for `kind`. The runner fails a job
    /// that has none, so the application checks, as it starts, that every
    /// kind it or the web layer enqueues is covered.
    #[must_use]
    pub fn handles(&self, kind: &str) -> bool {
        self.shared
            .handlers
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(kind)
    }

    /// The engines in use.
    #[must_use]
    pub fn registry(&self) -> &Registry {
        &self.shared.registry
    }

    /// Runs the scheduler, the stale sweeper and the worker pool until
    /// `token` is cancelled. In-flight handlers are interrupted; unfinished
    /// jobs stay `running` and are returned to the queue by the stale
    /// sweeper (of this run or the next).
    ///
    /// A task that dies is logged and ends the run with an error: polling
    /// must never stop quietly.
    pub async fn run(&self, token: CancellationToken) -> Result<()> {
        // Scheduler first: it spreads the first polls so a restart never
        // storms the sites. (The runner brings the stale sweeper.)
        let scheduler_shared = Arc::clone(&self.shared);
        let scheduler_token = token.child_token();
        let scheduler = tokio::spawn(async move {
            run_scheduler(scheduler_shared, scheduler_token).await;
        });
        let workers_shared = Arc::clone(&self.shared);
        let workers_token = token.child_token();
        let workers = tokio::spawn(async move {
            runner::run(workers_shared, workers_token).await;
        });
        for (task, name) in [(scheduler, "scheduler"), (workers, "workers")] {
            if let Err(err) = task.await {
                tracing::error!(task = name, error = %err, "sync task died");
                token.cancel();
                return Err(Error::Storage(format!("the sync {name} task died: {err}")));
            }
        }
        Ok(())
    }

    /// Enqueues `job` to run at once, ahead of the queue, and answers the
    /// id of the job that will run. An equivalent job already queued is
    /// brought forward (one waiting out a rate-limit pause or a retry
    /// backoff runs now; the host limits still decide when the request may
    /// go out); one that is running is answered as it is.
    pub async fn run_job_now(&self, job: NewJob) -> Result<JobId> {
        let shared = &self.shared;
        let id = crate::sync::enqueue_job_id(&shared.store, &shared.bus, &shared.wake, job).await?;
        crate::scheduler::bring_forward(&shared.store, &shared.bus, &shared.wake, id).await?;
        Ok(id)
    }

    /// Enqueues `job` and answers the id of the job that will run (a new
    /// one, or an equivalent job that was already pending).
    pub async fn enqueue_job(&self, job: NewJob) -> Result<JobId> {
        let shared = &self.shared;
        crate::sync::enqueue_job_id(&shared.store, &shared.bus, &shared.wake, job).await
    }

    /// Waits until no job is running and none becomes runnable for a full
    /// quiet window afterwards (a worker's turnaround between two jobs also
    /// shows zero in-flight work, so the queue must stay quiet). Used by
    /// tests to await a drained queue; returns [`Error::Timeout`] when the
    /// queue stays busy.
    pub async fn wait_idle(&self, timeout: Duration) -> Result<()> {
        use std::sync::atomic::Ordering;
        const SAMPLE: Duration = Duration::from_millis(50);
        const QUIET_SAMPLES: usize = 3;
        let deadline = tokio::time::Instant::now() + timeout;
        let mut quiet = 0_usize;
        loop {
            if self.shared.in_flight.load(Ordering::SeqCst) == 0 {
                quiet += 1;
                if quiet >= QUIET_SAMPLES {
                    return Ok(());
                }
            } else {
                quiet = 0;
            }
            if tokio::time::Instant::now() + SAMPLE >= deadline {
                return Err(wf_core::Error::Timeout(": queue never drained".into()));
            }
            tokio::time::sleep(SAMPLE).await;
        }
    }

    /// Enqueues the due sources' polls (the scheduler's tick body). Exposed
    /// for tests and for an admin "schedule everything due now" endpoint.
    pub async fn schedule_due(&self, now: Timestamp) -> Result<usize> {
        crate::scheduler::schedule_due(&self.shared, now).await
    }

    /// "Check now": polls `source_id` immediately, ahead of the queue.
    /// Always available.
    pub async fn check_now(&self, source_id: SourceId) -> Result<JobId> {
        crate::scheduler::check_now(&self.shared, source_id).await
    }

    /// Returns jobs whose claim has expired to the queue. The runner does
    /// this periodically; exposed for tests.
    pub async fn release_stale(&self, now: Timestamp) -> Result<u64> {
        let cutoff = now.minus(self.shared.config.stale_after);
        self.shared.store.jobs().release_stale(cutoff, now).await
    }

    /// Enqueues the offline-policy jobs of one work (called by the app when
    /// the user changes `archive_policy`). Returns the number of jobs
    /// enqueued.
    pub async fn apply_archive_policy(&self, work_id: WorkId) -> Result<usize> {
        crate::content::apply_archive_policy(&self.shared, work_id).await
    }

    /// Reads a blob's bytes (tests and the export paths).
    pub fn blob_bytes(&self, key: &str) -> Result<Vec<u8>> {
        self.shared
            .blobs
            .get(key)?
            .ok_or_else(|| wf_core::Error::NotFound(format!("blob {key}")))
    }

    /// Content on demand: serves stored content or single-flight fetches it,
    /// bounded by `timeout`. Emits `ChapterContentReady`/`PagesReady` when a
    /// fetch happened.
    pub async fn ensure_content(
        &self,
        chapter_id: wf_core::ids::ChapterId,
        timeout: Duration,
    ) -> Result<ContentRef> {
        crate::content::ensure_content(&self.shared, chapter_id, timeout).await
    }

    /// Sets the user's per-engine poll target override (DESIGN §7). `None`
    /// clears it, falling back to the engine's default.
    pub async fn set_engine_poll_target(
        &self,
        provider: &str,
        target: Option<Duration>,
    ) -> Result<()> {
        let key = format!("poll_target_ms:{provider}");
        if let Some(d) = target {
            return self
                .shared
                .store
                .settings()
                .set(&key, &d.as_millis().to_string())
                .await;
        }
        self.shared.store.settings().delete(&key).await?;
        Ok(())
    }

    /// The user's per-engine poll target override, when set.
    pub async fn engine_poll_target(&self, provider: &str) -> Result<Option<Duration>> {
        let key = format!("poll_target_ms:{provider}");
        Ok(self
            .shared
            .store
            .settings()
            .get(&key)
            .await?
            .and_then(|raw| raw.trim().parse::<u64>().ok())
            .map(Duration::from_millis))
    }

    /// Enqueues a `gc` job (prune old events, delete orphaned text/cover
    /// blobs). The app calls this on its own cadence (e.g. nightly).
    pub async fn schedule_gc(&self) -> Result<JobId> {
        let job = NewJob {
            kind: job_kinds::GC.to_owned(),
            dedupe_key: Some("gc".to_owned()),
            payload: payload_to_value(&crate::handler::GcJob {})?,
            run_at: Timestamp::now(),
            priority: 200,
            max_attempts: 3,
        };
        self.enqueue_job(job).await
    }

    /// Enqueues a poll of every enabled source ("check everything now").
    /// Each source is its own job; the queue and the per-host limits do the
    /// pacing. A sweep already queued makes this a no-op that returns its id.
    pub async fn schedule_poll_sweep(&self) -> Result<JobId> {
        let job = NewJob {
            kind: job_kinds::POLL_SWEEP.to_owned(),
            dedupe_key: Some("poll_sweep".to_owned()),
            payload: payload_to_value(&crate::handler::PollSweepJob {})?,
            run_at: Timestamp::now(),
            priority: 0,
            max_attempts: 3,
        };
        self.enqueue_job(job).await
    }

    /// Puts a dead job back in the queue as a fresh attempt, because the
    /// owner asked. Returns whether the job was dead; a job in any other
    /// state, or one that is gone, is left alone.
    pub async fn retry_job(&self, id: JobId) -> Result<bool> {
        let retried = self.store().jobs().retry(id, Timestamp::now()).await?;
        if retried {
            self.job_changed(id, "queued");
        }
        Ok(retried)
    }

    /// Withdraws a job that is waiting, because the owner asked. Returns
    /// whether it was waiting; a running job is left to finish, and a
    /// finished one is history and stays.
    pub async fn cancel_job(&self, id: JobId) -> Result<bool> {
        let cancelled = self.store().jobs().cancel(id).await?;
        if cancelled {
            self.job_changed(id, "cancelled");
        }
        Ok(cancelled)
    }

    fn job_changed(&self, id: JobId, state: &str) {
        self.bus().signal(wf_core::events::Event::new(
            wf_core::events::EventKind::JobChanged,
            serde_json::json!({ "job_id": id.0, "state": state }),
        ));
        self.shared.wake.notify_one();
    }

    /// Enqueues a poll job for `source_id` with a full listing (backfill).
    pub async fn schedule_full_poll(&self, source_id: SourceId) -> Result<JobId> {
        let job = NewJob {
            kind: job_kinds::POLL_SOURCE.to_owned(),
            dedupe_key: Some(crate::scheduler::poll_full_key(source_id)),
            payload: payload_to_value(&PollJob::full(source_id))?,
            run_at: Timestamp::now(),
            priority: 90,
            max_attempts: 5,
        };
        self.enqueue_job(job).await
    }
}

/// The scheduler loop: `schedule_due` every tick.
async fn run_scheduler(shared: Arc<Shared>, token: CancellationToken) {
    loop {
        if token.is_cancelled() {
            return;
        }
        let now = Timestamp::now();
        if let Err(e) = crate::scheduler::schedule_due(&shared, now).await {
            tracing::warn!(error = %e, "schedule_due failed");
        }
        tokio::select! {
            () = token.cancelled() => return,
            () = tokio::time::sleep(shared.config.scheduler_tick) => {}
        }
    }
}

/// The default [`CredentialsSource`]: reads `provider_configs` verbatim.
///
/// In a deployment that encrypts cookies and secrets at rest, the app wraps
/// this with decryption; the engine contract takes plaintext
/// [`wf_engine::Credentials`].
pub struct StoreCredentialsSource {
    /// Storage.
    pub store: Store,
}

#[async_trait::async_trait]
impl CredentialsSource for StoreCredentialsSource {
    async fn for_provider(&self, provider: &str) -> Result<Option<ProviderAuth>> {
        let Some(config) = self.store.providers().get(provider).await? else {
            return Ok(None);
        };
        let creds = wf_engine::Credentials {
            cookies: (!config.cookies.is_empty()).then(|| config.cookies.clone()),
            username: (!config.username.is_empty()).then(|| config.username.clone()),
            password: None,
            secrets: std::collections::BTreeMap::new(),
        };
        let options = wf_engine::EngineOptions::new(config.options.clone());
        Ok(Some(ProviderAuth { creds, options }))
    }
}
