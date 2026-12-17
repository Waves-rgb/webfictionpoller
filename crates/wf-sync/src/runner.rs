//! The job runner: a bounded pool of workers that claim jobs through
//! [`wf_store::Jobs::claim`], run their handler and settle the outcome.
//!
//! Guarantees (DESIGN §7):
//!
//! - Claiming is atomic in the store (single `UPDATE … WHERE id = (SELECT
//!   …)` on SQLite, `FOR UPDATE SKIP LOCKED` on Postgres): two workers never
//!   receive the same job.
//! - A worker never sleeps while holding work. A job that fails with
//!   [`Error::RateLimited`] is rescheduled at the server's `Retry-After`
//!   (complete + re-enqueue under the same dedupe key) and the worker moves
//!   on immediately.
//! - Shutdown through a [`CancellationToken`] interrupts in-flight work;
//!   interrupted jobs are left in `running` and returned to the queue by the
//!   stale sweeper once their claim has expired.
//! - A failure another attempt cannot fix (gone, refused, malformed) goes
//!   to the dead letter at once; every other failure goes through
//!   [`wf_store::Jobs::fail`]: exponential backoff, dead-lettering after the
//!   attempt budget.
//! - A run never outlives the deadline of its job kind. That is what makes
//!   the stale sweeper safe: it only returns jobs whose claim is older than
//!   `stale_after`, which is longer than any deadline, so it can never hand
//!   a live job to a second worker.
//! - Routine traffic (a job queued, a job finished) is a live signal, not a
//!   row in the activity log; only failures that stick are recorded.
//! - A worker that dies (a handler panicked) is replaced at once. One bad
//!   job costs one attempt, never a share of the pool: polling cannot stop
//!   by attrition. The orphaned job is returned by the stale sweeper.

use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use wf_core::error::ErrorClass;
use wf_core::time::Timestamp;
use wf_core::{Error, Result};
use wf_store::Job;

use crate::handler::JobContext;
use crate::sync::Shared;

/// How long a reschedule waits when a `RateLimited` error carries no usable
/// `Retry-After`.
const FALLBACK_RESCHEDULE: Duration = Duration::from_secs(30);

/// A wait at least this long is logged even when it is our own pacing that
/// asked for it (a host paused, a busy solver); shorter ones are debug.
const LOUD_RESCHEDULE: Duration = Duration::from_secs(30);

/// The longest a worker waits before retrying a failing claim.
const CLAIM_BACKOFF_MAX: Duration = Duration::from_secs(30);

/// What a task of the runner pool is, as reported when it ends.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Task {
    Worker,
    Sweeper,
}

/// Runs `workers` worker tasks plus the stale sweeper until `token` fires.
pub(crate) async fn run(shared: Arc<Shared>, token: CancellationToken) {
    let mut set = JoinSet::new();
    let mut spawned = 0_usize;
    for _ in 0..shared.config.workers {
        spawn_worker(&mut set, &shared, &token, spawned);
        spawned += 1;
    }
    let sweeper_id = set
        .spawn({
            let sweeper_shared = Arc::clone(&shared);
            let sweeper_token = token.child_token();
            async move {
                stale_sweeper(sweeper_shared, sweeper_token).await;
                Task::Sweeper
            }
        })
        .id();
    while let Some(joined) = set.join_next().await {
        if token.is_cancelled() {
            // Shutdown: the rest are aborted when the set is dropped.
            break;
        }
        // Nothing here ends while the token is live unless it died.
        let is_sweeper = match &joined {
            Ok(task) => *task == Task::Sweeper,
            Err(e) => e.id() == sweeper_id,
        };
        if let Err(e) = joined {
            tracing::error!(error = %e, "a sync task panicked; replacing it");
        } else {
            tracing::error!("a sync task ended on its own; replacing it");
        }
        if is_sweeper {
            spawn_sweeper(&mut set, &shared, &token);
        } else {
            spawn_worker(&mut set, &shared, &token, spawned);
            spawned += 1;
        }
    }
}

/// Adds one worker to the pool.
fn spawn_worker(
    set: &mut JoinSet<Task>,
    shared: &Arc<Shared>,
    token: &CancellationToken,
    index: usize,
) {
    let shared = Arc::clone(shared);
    let worker_token = token.child_token();
    set.spawn(async move {
        worker(shared, index, worker_token).await;
        Task::Worker
    });
}

/// Adds the stale sweeper to the pool.
fn spawn_sweeper(set: &mut JoinSet<Task>, shared: &Arc<Shared>, token: &CancellationToken) {
    let sweeper_shared = Arc::clone(shared);
    let sweeper_token = token.child_token();
    set.spawn(async move {
        stale_sweeper(sweeper_shared, sweeper_token).await;
        Task::Sweeper
    });
}

/// One worker: claim, run, settle, repeat.
async fn worker(shared: Arc<Shared>, index: usize, token: CancellationToken) {
    let worker_name = format!("sync-worker-{index}");
    let mut claim_failures = 0_u32;
    loop {
        if token.is_cancelled() {
            return;
        }
        let now = Timestamp::now();
        match shared.store.jobs().claim(&worker_name, now).await {
            Ok(Some(job)) => {
                claim_failures = 0;
                run_one(&shared, &job, &token).await;
            }
            Ok(None) => {
                tokio::select! {
                    () = token.cancelled() => return,
                    () = shared.wake.notified() => {},
                    () = tokio::time::sleep(shared.config.idle_poll) => {},
                }
            }
            Err(e) => {
                // Storage is failing: back off exponentially instead of
                // logging a line per worker every idle poll.
                let wait = claim_backoff(shared.config.idle_poll, claim_failures);
                claim_failures = claim_failures.saturating_add(1);
                tracing::warn!(
                    worker = %worker_name,
                    error = %e,
                    retry_in_ms = u64::try_from(wait.as_millis()).unwrap_or(u64::MAX),
                    "job claim failed"
                );
                tokio::select! {
                    () = token.cancelled() => return,
                    () = tokio::time::sleep(wait) => {},
                }
            }
        }
    }
}

/// The wait before the next claim attempt after `failures` failures in a
/// row: the idle poll, doubling, capped.
fn claim_backoff(idle_poll: Duration, failures: u32) -> Duration {
    idle_poll
        .saturating_mul(1_u32 << failures.min(6))
        .min(CLAIM_BACKOFF_MAX)
}

/// Runs one claimed job and settles its state.
async fn run_one(shared: &Shared, job: &Job, shutdown: &CancellationToken) {
    let token = shutdown.child_token();
    let deadline = std::time::Instant::now() + shared.config.deadline_for(&job.kind);
    let handler = {
        let handlers = shared
            .handlers
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        handlers.get(&job.kind).map(Arc::clone)
    };
    let Some(handler) = handler else {
        let error = Error::InvalidInput(format!("no handler registered for kind '{}'", job.kind));
        tracing::warn!(job = job.id.0, kind = %job.kind, "no handler; failing job");
        let _ = shared
            .store
            .jobs()
            .fail(job.id, &error.to_string(), Timestamp::now())
            .await;
        return;
    };

    let context = JobContext {
        store: &shared.store,
        bus: &shared.bus,
        fetcher: &shared.fetcher,
        registry: &shared.registry,
        creds: &*shared.creds,
        blobs: &shared.blobs,
        images: &shared.images,
        pages: &shared.pages,
        config: &shared.config,
        wake: &shared.wake,
        job,
        now: Timestamp::now(),
        deadline,
        token: token.clone(),
        content_gate: &shared.content_gate,
    };
    let payload = job.payload.clone();
    let started = std::time::Instant::now();
    // Held through `settle`, and released on unwinding too: a handler that
    // panics must not leave a job counted as in flight for ever.
    let _in_flight = InFlight::acquire(&shared.in_flight);
    tracing::debug!(job = job.id.0, kind = %job.kind, "job started");
    let result = tokio::select! {
        r = handler.run(&context, &payload) => r,
        () = token.cancelled() => Err(Error::Cancelled),
        // Enforced here, not only inside handlers: no job outlives its
        // deadline, which the stale sweeper's safety relies on.
        () = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)) => {
            Err(Error::Timeout(format!(
                "{} job {} ran past its deadline",
                job.kind, job.id.0
            )))
        }
    };
    tracing::debug!(
        job = job.id.0,
        kind = %job.kind,
        elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        outcome = if result.is_ok() { "ok" } else { "error" },
        "job finished"
    );
    // "Nothing in flight" means every finished job is also recorded as
    // finished: the count is released after settling.
    settle(shared, job, result).await;
}

/// Counts one job as in flight from construction to drop.
struct InFlight<'a>(&'a std::sync::atomic::AtomicUsize);

impl<'a> InFlight<'a> {
    fn acquire(count: &'a std::sync::atomic::AtomicUsize) -> Self {
        count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Self(count)
    }
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Records the outcome of a job run.
async fn settle(shared: &Shared, job: &Job, result: Result<()>) {
    let now = Timestamp::now();
    match result {
        Ok(()) => {
            if let Err(e) = shared.store.jobs().complete(job.id, now).await {
                tracing::warn!(job = job.id.0, error = %e, "job completion failed");
            } else {
                emit_job_state(shared, job, "done", None, false).await;
            }
        }
        // Shutdown or superseded: leave the job running; the stale sweeper
        // returns it to the queue after the claim expires.
        Err(Error::Cancelled) => {}
        Err(err) => {
            let error_text = err.to_string();
            match err.class() {
                // The server asked for a pause: come back when it says.
                ErrorClass::Throttled => reschedule(shared, job, err, now).await,
                // Another attempt would answer the same (the chapter is
                // gone, the site refuses, the payload is wrong): one
                // request, then the dead letter. The failure is also
                // recorded where the owner sees it and can retry by hand.
                ErrorClass::Permanent | ErrorClass::Blocked => {
                    give_up(shared, job, &error_text, now).await;
                }
                _ => {
                    if let Err(e) = shared.store.jobs().fail(job.id, &error_text, now).await {
                        tracing::warn!(job = job.id.0, error = %e, "job failure could not be recorded");
                        return;
                    }
                    let attempts = job.attempts + 1;
                    let dead = attempts >= job.max_attempts.max(1);
                    let state = if dead { "dead" } else { "queued" };
                    // A retry is routine; a job that gave up needs a record.
                    emit_job_state(shared, job, state, Some(&error_text), dead).await;
                }
            }
        }
    }
}

/// Dead-letters a job whose failure no retry can fix.
async fn give_up(shared: &Shared, job: &Job, error: &str, now: Timestamp) {
    match shared.store.jobs().give_up(job.id, error, now).await {
        Ok(true) => {
            tracing::info!(job = job.id.0, kind = %job.kind, error, "job gave up: not retryable");
            emit_job_state(shared, job, "dead", Some(error), true).await;
        }
        Ok(false) => tracing::debug!(job = job.id.0, "give up skipped: not running"),
        Err(e) => tracing::warn!(job = job.id.0, error = %e, "job could not be dead-lettered"),
    }
}

/// Reschedules a rate-limited job at the server's `Retry-After` without
/// blocking its worker. With a dedupe key the job goes straight back into
/// the queue for later, in one statement (nothing is completed and nothing
/// is re-enqueued, so a crash cannot lose it, and the attempt is not counted
/// as a failure). Jobs without a dedupe key fall back to the retry ladder.
async fn reschedule(shared: &Shared, job: &Job, err: Error, now: Timestamp) {
    let wait = err
        .retry_after()
        .filter(|d| !d.is_zero())
        .unwrap_or(FALLBACK_RESCHEDULE)
        .clamp(shared.config.min_reschedule, shared.config.max_reschedule);
    let run_at = now.plus(wait);
    if job.dedupe_key.is_some() {
        return match shared.store.jobs().reschedule(job.id, run_at, now).await {
            Ok(true) => {
                // A site that asked for patience is news; our own bucket
                // handing a job back is the queue pacing itself, and when
                // many sources are due at once it is dozens of lines a second.
                if matches!(err, Error::RateLimited { .. }) || wait >= LOUD_RESCHEDULE {
                    tracing::info!(
                        job = job.id.0,
                        retry_after_ms = crate::health::duration_ms(wait),
                        "rate limited; rescheduled"
                    );
                } else {
                    tracing::debug!(
                        job = job.id.0,
                        retry_after_ms = crate::health::duration_ms(wait),
                        "rate limited; rescheduled"
                    );
                }
                shared.bus.signal(wf_core::events::Event::new(
                    wf_core::events::EventKind::JobChanged,
                    json!({
                        "job_id": job.id.0,
                        "kind": job.kind,
                        "state": "queued",
                        "rescheduled": true,
                        "run_at": run_at.as_micros(),
                    }),
                ));
            }
            // No longer running: a stale release or a completion got there
            // first. Nothing to reschedule, and nothing lost: the next poll
            // of the source reschedules itself.
            Ok(false) => tracing::debug!(job = job.id.0, "reschedule skipped: not running"),
            Err(e) => {
                tracing::warn!(job = job.id.0, error = %e, "reschedule failed");
            }
        };
    }
    if let Err(e) = shared
        .store
        .jobs()
        .fail(job.id, &err.to_string(), now)
        .await
    {
        tracing::warn!(job = job.id.0, error = %e, "reschedule fallback failed");
    }
}

/// Announces a job state transition: a live signal, and also a recorded
/// event when the job gave up (`record`).
async fn emit_job_state(
    shared: &Shared,
    job: &Job,
    state: &str,
    error: Option<&str>,
    record: bool,
) {
    let event = wf_core::events::Event::new(
        wf_core::events::EventKind::JobChanged,
        json!({
            "job_id": job.id.0,
            "kind": job.kind,
            "state": state,
            "error": error,
        }),
    );
    if record {
        if let Err(e) = shared.bus.publish(event).await {
            tracing::warn!(job = job.id.0, error = %e, "job event could not be recorded");
        }
    } else {
        shared.bus.signal(event);
    }
}

/// Returns jobs whose claim expired (their worker died) to the queue.
pub(crate) async fn stale_sweeper(shared: Arc<Shared>, token: CancellationToken) {
    loop {
        tokio::select! {
            () = token.cancelled() => return,
            () = tokio::time::sleep(shared.config.stale_sweep) => {}
        }
        let now = Timestamp::now();
        let cutoff = now.minus(shared.config.stale_after);
        match shared.store.jobs().release_stale(cutoff, now).await {
            Ok(0) => {}
            Ok(n) => tracing::info!(released = n, "released stale jobs"),
            Err(e) => tracing::warn!(error = %e, "stale sweep failed"),
        }
    }
}
