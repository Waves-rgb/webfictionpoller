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
//! - Every other failure goes through [`wf_store::Jobs::fail`]: exponential
//!   backoff, dead-lettering after the attempt budget.

use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use wf_core::time::Timestamp;
use wf_core::{Error, Result};
use wf_store::{Job, NewJob};

use crate::handler::JobContext;
use crate::sync::Shared;

/// How long a reschedule waits when a `RateLimited` error carries no usable
/// `Retry-After`.
const FALLBACK_RESCHEDULE: Duration = Duration::from_secs(30);

/// Runs `workers` worker tasks plus the stale sweeper until `token` fires.
pub(crate) async fn run(shared: Arc<Shared>, token: CancellationToken) {
    let mut set = JoinSet::new();
    for index in 0..shared.config.workers {
        let shared = Arc::clone(&shared);
        let worker_token = token.child_token();
        set.spawn(worker(shared, index, worker_token));
    }
    let sweeper_token = token.child_token();
    let sweeper_shared = Arc::clone(&shared);
    set.spawn(async move {
        stale_sweeper(sweeper_shared, sweeper_token).await;
    });
    while let Some(result) = set.join_next().await {
        if let Err(e) = result {
            tracing::warn!(error = %e, "sync worker task panicked");
        }
    }
}

/// One worker: claim, run, settle, repeat.
async fn worker(shared: Arc<Shared>, index: usize, token: CancellationToken) {
    let worker_name = format!("sync-worker-{index}");
    loop {
        if token.is_cancelled() {
            return;
        }
        let now = Timestamp::now();
        match shared.store.jobs().claim(&worker_name, now).await {
            Ok(Some(job)) => run_one(&shared, &job, &token).await,
            Ok(None) => {
                tokio::select! {
                    () = token.cancelled() => return,
                    () = shared.wake.notified() => {},
                    () = tokio::time::sleep(shared.config.idle_poll) => {},
                }
            }
            Err(e) => {
                tracing::warn!(worker = %worker_name, error = %e, "job claim failed");
                tokio::select! {
                    () = token.cancelled() => return,
                    () = tokio::time::sleep(shared.config.idle_poll) => {},
                }
            }
        }
    }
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
    };
    let payload = job.payload.clone();
    let started = std::time::Instant::now();
    shared
        .in_flight
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    tracing::debug!(job = job.id.0, kind = %job.kind, "job started");
    let result = tokio::select! {
        r = handler.run(&context, &payload) => r,
        () = token.cancelled() => Err(Error::Cancelled),
    };
    tracing::debug!(
        job = job.id.0,
        kind = %job.kind,
        elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        outcome = if result.is_ok() { "ok" } else { "error" },
        "job finished"
    );
    shared
        .in_flight
        .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    settle(shared, job, result).await;
}

/// Records the outcome of a job run.
async fn settle(shared: &Shared, job: &Job, result: Result<()>) {
    let now = Timestamp::now();
    match result {
        Ok(()) => {
            if let Err(e) = shared.store.jobs().complete(job.id, now).await {
                tracing::warn!(job = job.id.0, error = %e, "job completion failed");
            } else {
                emit_job_state(shared, job, "done", None).await;
            }
        }
        // Shutdown or superseded: leave the job running; the stale sweeper
        // returns it to the queue after the claim expires.
        Err(Error::Cancelled) => {}
        Err(err) => {
            let error_text = err.to_string();
            if let Error::RateLimited { .. } = err {
                reschedule(shared, job, err, now).await;
            } else {
                if let Err(e) = shared.store.jobs().fail(job.id, &error_text, now).await {
                    tracing::warn!(job = job.id.0, error = %e, "job failure could not be recorded");
                    return;
                }
                let attempts = job.attempts + 1;
                let state = if attempts >= job.max_attempts.max(1) {
                    "dead"
                } else {
                    "queued"
                };
                emit_job_state(shared, job, state, Some(&error_text)).await;
            }
        }
    }
}

/// Reschedules a rate-limited job at the server's `Retry-After` without
/// blocking its worker: the job is completed and re-enqueued under the same
/// dedupe key (which also keeps concurrent duplicates out). Jobs without a
/// dedupe key fall back to the regular retry ladder.
async fn reschedule(shared: &Shared, job: &Job, err: Error, now: Timestamp) {
    let wait = err
        .retry_after()
        .filter(|d| !d.is_zero())
        .unwrap_or(FALLBACK_RESCHEDULE)
        .clamp(shared.config.min_reschedule, shared.config.max_reschedule);
    let run_at = now.plus(wait);
    match job.dedupe_key.as_deref() {
        Some(key) => {
            if let Err(e) = shared.store.jobs().complete(job.id, now).await {
                tracing::warn!(job = job.id.0, error = %e, "reschedule: complete failed");
                return;
            }
            let retry = NewJob {
                kind: job.kind.clone(),
                dedupe_key: Some(key.to_owned()),
                payload: job.payload.clone(),
                run_at,
                priority: job.priority,
                max_attempts: job.max_attempts,
            };
            match shared.store.jobs().enqueue(&retry, now).await {
                Ok(id) => {
                    shared.wake.notify_one();
                    tracing::info!(
                        job = job.id.0,
                        retry_job = id.0,
                        retry_after_ms = crate::health::duration_ms(wait),
                        "rate limited; rescheduled"
                    );
                    emit_rescheduled(shared, job, run_at).await;
                }
                Err(e) => {
                    tracing::warn!(job = job.id.0, error = %e, "reschedule: re-enqueue failed");
                }
            }
        }
        None => {
            if let Err(e) = shared
                .store
                .jobs()
                .fail(job.id, &err.to_string(), now)
                .await
            {
                tracing::warn!(job = job.id.0, error = %e, "reschedule fallback failed");
            }
        }
    }
}

/// Emits a `JobChanged` event for a state transition.
async fn emit_job_state(shared: &Shared, job: &Job, state: &str, error: Option<&str>) {
    let event = wf_core::events::Event::new(
        wf_core::events::EventKind::JobChanged,
        json!({
            "job_id": job.id.0,
            "kind": job.kind,
            "state": state,
            "error": error,
        }),
    );
    if let Err(e) = shared.bus.publish(event).await {
        tracing::debug!(error = %e, "job event publish failed");
    }
}

/// Emits a `JobChanged` event for a `Retry-After` reschedule.
async fn emit_rescheduled(shared: &Shared, job: &Job, run_at: Timestamp) {
    let event = wf_core::events::Event::new(
        wf_core::events::EventKind::JobChanged,
        json!({
            "job_id": job.id.0,
            "kind": job.kind,
            "state": "queued",
            "rescheduled": true,
            "run_at": run_at.as_micros(),
        }),
    );
    let _ = shared.bus.publish(event).await;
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
