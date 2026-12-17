//! The job runner: claim exclusivity, rate-limit rescheduling, stale
//! release, shutdown semantics and the retry ladder.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;
use wf_core::time::Timestamp;
use wf_core::{Error, Result};
mod common;

use wf_store::NewJob;
use wf_sync::{JobContext, JobHandler};

/// Counts its runs.
struct Probe(Arc<AtomicUsize>);

#[async_trait]
impl JobHandler for Probe {
    async fn run(&self, _cx: &JobContext<'_>, _payload: &Value) -> Result<()> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

/// Finishes only when shutdown interrupts it.
struct UntilCancelled;

#[async_trait]
impl JobHandler for UntilCancelled {
    async fn run(&self, cx: &JobContext<'_>, _payload: &Value) -> Result<()> {
        cx.token.cancelled().await;
        Err(Error::Cancelled)
    }
}

/// A handler that records every job id it sees and fails if it sees one
/// twice (which would mean two workers claimed the same job).
struct ExclusiveRecorder {
    seen: Mutex<std::collections::HashSet<i64>>,
    runs: AtomicUsize,
    work_ms: u64,
}

impl ExclusiveRecorder {
    fn new(work_ms: u64) -> Arc<Self> {
        Arc::new(Self {
            seen: Mutex::new(std::collections::HashSet::new()),
            runs: AtomicUsize::new(0),
            work_ms,
        })
    }
}

#[async_trait]
impl JobHandler for ExclusiveRecorder {
    async fn run(&self, _cx: &JobContext<'_>, payload: &Value) -> Result<()> {
        let id = payload["n"].as_i64().unwrap_or(-1);
        {
            let mut seen = self.seen.lock().unwrap();
            if !seen.insert(id) {
                return Err(Error::Other(format!("job {id} claimed twice")));
            }
        }
        self.runs.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(self.work_ms)).await;
        Ok(())
    }
}

/// Two workers never claim the same job: every enqueued job runs exactly
/// once.
#[tokio::test]
async fn two_workers_never_claim_the_same_job() {
    let h = common::harness(common::fast_config()).await;
    let recorder = ExclusiveRecorder::new(2);
    h.sync
        .register_handler("probe", Arc::clone(&recorder) as Arc<dyn JobHandler>);
    let total = 100_i64;
    for n in 0..total {
        h.sync
            .enqueue_job(NewJob {
                kind: "probe".to_owned(),
                dedupe_key: None,
                payload: serde_json::json!({ "n": n }),
                run_at: Timestamp::now(),
                priority: 100,
                max_attempts: 5,
            })
            .await
            .unwrap();
    }
    h.start();
    h.sync
        .wait_idle(Duration::from_secs(20))
        .await
        .expect("queue drained");
    // Every job completed exactly once (a duplicate claim would have made
    // the handler fail the second run).
    assert_eq!(
        recorder.runs.load(Ordering::SeqCst),
        usize::try_from(total).unwrap(),
        "every job ran"
    );
    assert_eq!(
        recorder.seen.lock().unwrap().len(),
        usize::try_from(total).unwrap()
    );
    h.token.cancel();
}

/// A job that gets `Error::RateLimited { retry_after }` is rescheduled at
/// `Retry-After` (complete + re-enqueue under the same dedupe key) without
/// blocking its worker.
#[tokio::test]
async fn rate_limited_job_is_rescheduled_from_retry_after() {
    struct RateLimited;
    #[async_trait]
    impl JobHandler for RateLimited {
        async fn run(&self, _cx: &JobContext<'_>, _payload: &Value) -> Result<()> {
            Err(Error::RateLimited {
                retry_after: Some(Duration::from_secs(120)),
            })
        }
    }

    let h = common::harness(common::fast_config()).await;
    h.sync.register_handler("probe", Arc::new(RateLimited));
    let mut events = h.sync.bus().subscribe(0);
    let job_id = h
        .sync
        .enqueue_job(NewJob {
            kind: "probe".to_owned(),
            dedupe_key: Some("probe:key".to_owned()),
            payload: serde_json::json!({}),
            run_at: Timestamp::now(),
            priority: 100,
            max_attempts: 5,
        })
        .await
        .unwrap();
    h.start();

    let started = std::time::Instant::now();
    // The original job is completed and a fresh one queued for the retry.
    let before = Timestamp::now().minus(Duration::from_secs(2));
    let retry = common::wait_matching(
        &mut events,
        |e| {
            e.kind == wf_core::events::EventKind::JobChanged
                && e.data["job_id"] == job_id.0
                && e.data["rescheduled"] == true
        },
        1,
        Duration::from_secs(5),
    )
    .await
    .remove(0);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "the worker moved on instead of sleeping ({:?})",
        started.elapsed()
    );
    // The retry job is queued for run_at ≈ now + 120 s (the Retry-After).
    let run_at = Timestamp::from_micros(retry.data["run_at"].as_i64().unwrap_or(0));
    let wait = run_at.duration_since(before);
    assert!(
        wait >= Duration::from_secs(100) && wait <= Duration::from_secs(125),
        "rescheduled at Retry-After, got {wait:?}"
    );
    h.token.cancel();
}

/// A job claimed by a worker that then "crashes" (its claim goes stale) is
/// returned to the queue by the stale sweeper and runs afterwards.
#[tokio::test]
async fn stale_claim_is_released_and_runs() {
    let h = common::harness(common::fast_config()).await;
    let ran = Arc::new(AtomicUsize::new(0));
    h.sync
        .register_handler("probe", Arc::new(Probe(Arc::clone(&ran))));

    // Simulate a crash: a ghost worker claims the job, its lock goes stale,
    // and no worker ever finishes it.
    let past = Timestamp::now().minus(Duration::from_secs(600));
    let job_id = h
        .sync
        .enqueue_job(NewJob {
            kind: "probe".to_owned(),
            dedupe_key: Some("stale".to_owned()),
            payload: serde_json::json!({}),
            run_at: past,
            priority: 100,
            max_attempts: 5,
        })
        .await
        .unwrap();
    let ghost = h.store.jobs().claim("ghost-worker", past).await.unwrap();
    assert_eq!(
        ghost.map(|j| j.id),
        Some(job_id),
        "the ghost claimed our job"
    );

    // The stale sweep releases it (cutoff = now − stale_after covers the
    // backdated lock).
    let released = h.sync.release_stale(Timestamp::now()).await.unwrap();
    assert_eq!(released, 1, "the stale claim was released");
    let job = h.store.jobs().get(job_id).await.unwrap().unwrap();
    assert_eq!(job.state, wf_store::JobState::Queued);

    // Start the workers: the released job runs.
    h.start();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while ran.load(Ordering::SeqCst) == 0 && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(ran.load(Ordering::SeqCst), 1, "the job ran after release");
    let job = h.store.jobs().get(job_id).await.unwrap().unwrap();
    assert_eq!(job.state, wf_store::JobState::Done);
    h.token.cancel();
}

/// Shutdown through the cancellation token interrupts in-flight work and
/// leaves the job to be released as stale.
#[tokio::test]
async fn shutdown_leaves_the_running_job_for_stale_release() {
    let h = common::harness(common::fast_config().stale_after(Duration::from_millis(1))).await;
    h.sync.register_handler("probe", Arc::new(UntilCancelled));

    let job_id = h
        .sync
        .enqueue_job(NewJob {
            kind: "probe".to_owned(),
            dedupe_key: Some("shutdown".to_owned()),
            payload: serde_json::json!({}),
            run_at: Timestamp::now(),
            priority: 100,
            max_attempts: 5,
        })
        .await
        .unwrap();
    h.start();
    // Wait until the job is actually running.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let job = h.store.jobs().get(job_id).await.unwrap().unwrap();
        if job.state == wf_store::JobState::Running {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "job never started");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    h.token.cancel();
    // run() finishes and the job stays running, locked.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let job = h.store.jobs().get(job_id).await.unwrap().unwrap();
    assert_eq!(
        job.state,
        wf_store::JobState::Running,
        "unfinished jobs are left for the stale release"
    );
    assert!(job.locked_by.is_some());

    // A fresh stale sweep (cutoff after the lock) returns it to the queue.
    let later = Timestamp::now().plus(Duration::from_millis(50));
    let released = h.sync.release_stale(later).await.unwrap();
    assert_eq!(released, 1);
    let job = h.store.jobs().get(job_id).await.unwrap().unwrap();
    assert_eq!(job.state, wf_store::JobState::Queued);
}

/// A handler that runs out of its deadline lands on the retry ladder:
/// attempts increment and the job is requeued with backoff, not dead.
#[tokio::test]
async fn deadline_exhaustion_fails_the_job_with_backoff() {
    let h = common::harness(common::fast_config()).await;
    h.sync.register_handler("probe", Arc::new(PastDeadline));
    let job_id = h
        .sync
        .enqueue_job(NewJob {
            kind: "probe".to_owned(),
            dedupe_key: Some("deadline".to_owned()),
            payload: serde_json::json!({}),
            run_at: Timestamp::now(),
            priority: 100,
            max_attempts: 5,
        })
        .await
        .unwrap();
    h.start();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let job = h.store.jobs().get(job_id).await.unwrap().unwrap();
        if job.attempts >= 1 {
            assert_eq!(job.state, wf_store::JobState::Queued, "requeued");
            assert_eq!(job.last_error.as_deref(), Some("timed out: deadline"));
            // Backoff: the next run is roughly a minute out (1 min base).
            let wait = job.run_at.duration_since(Timestamp::now());
            assert!(
                wait > Duration::from_secs(30) && wait <= Duration::from_secs(120),
                "first retry after ~1 min, got {wait:?}"
            );
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "job never ran");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    h.token.cancel();
}

/// Reports the deadline as exhausted.
struct PastDeadline;

#[async_trait]
impl JobHandler for PastDeadline {
    async fn run(&self, cx: &JobContext<'_>, _payload: &Value) -> Result<()> {
        // A real engine observes the deadline via its Ctx; here we pretend
        // the deadline expired mid-run.
        let _ = cx.deadline;
        Err(Error::Timeout(": deadline".into()))
    }
}

/// A job kind with no registered handler fails cleanly instead of spinning.
#[tokio::test]
async fn missing_handler_dead_letters_the_job() {
    let h = common::harness(common::fast_config()).await;
    let job_id = h
        .sync
        .enqueue_job(NewJob {
            kind: "nobody_home".to_owned(),
            dedupe_key: None,
            payload: serde_json::json!({}),
            run_at: Timestamp::now(),
            priority: 100,
            max_attempts: 1,
        })
        .await
        .unwrap();
    h.start();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let job = h.store.jobs().get(job_id).await.unwrap().unwrap();
        if job.state == wf_store::JobState::Dead {
            assert!(
                job.last_error
                    .as_deref()
                    .unwrap_or("")
                    .contains("no handler"),
                "the error explains the missing handler"
            );
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "job never settled");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    h.token.cancel();
}

/// Panics on its first run only.
struct PanicOnce(Arc<AtomicUsize>);

#[async_trait]
#[allow(clippy::manual_assert)]
impl JobHandler for PanicOnce {
    async fn run(&self, _cx: &JobContext<'_>, _payload: &Value) -> Result<()> {
        if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
            panic!("a handler that panics once");
        }
        Ok(())
    }
}

/// A worker that dies is replaced. With a single worker, the job queued
/// after the panicking one still runs, the queue still reports idle, and
/// the orphaned job waits for the stale sweeper.
#[tokio::test]
async fn a_panicking_handler_costs_one_attempt_not_the_worker() {
    let h = common::harness(common::fast_config().workers(1)).await;
    let runs = Arc::new(AtomicUsize::new(0));
    h.sync
        .register_handler("panic_once", Arc::new(PanicOnce(Arc::clone(&runs))));
    let first = h
        .sync
        .enqueue_job(NewJob {
            kind: "panic_once".to_owned(),
            dedupe_key: None,
            payload: serde_json::json!({ "n": 1 }),
            run_at: Timestamp::now(),
            priority: 100,
            max_attempts: 1,
        })
        .await
        .unwrap();
    h.start();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while runs.load(Ordering::SeqCst) == 0 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the first job never ran"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // The lone worker is gone at this point; without a replacement nothing
    // would ever claim what follows.
    let second = h
        .sync
        .enqueue_job(NewJob {
            kind: "panic_once".to_owned(),
            dedupe_key: None,
            payload: serde_json::json!({ "n": 2 }),
            run_at: Timestamp::now(),
            priority: 100,
            max_attempts: 1,
        })
        .await
        .unwrap();
    loop {
        let job = h.store.jobs().get(second).await.unwrap().unwrap();
        if job.state == wf_store::JobState::Done {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "no worker left to run the next job ({:?})",
            job.state
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(runs.load(Ordering::SeqCst), 2);
    // The panicking job is orphaned, not lost: it waits for the stale
    // sweeper like any job whose worker died.
    let orphan = h.store.jobs().get(first).await.unwrap().unwrap();
    assert_eq!(orphan.state, wf_store::JobState::Running);
    // The dead worker's job is not still counted as in flight.
    h.idle().await;
    h.token.cancel();
}
