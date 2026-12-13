//! Durable job queue: dedupe on enqueue, atomic claim, retry with exponential
//! backoff, dead-lettering and stale-claim recovery.
//!
//! `claim` is backend-specific by necessity (ARCHITECTURE.md §6 keeps locking
//! dialects out of the portable core): `FOR UPDATE SKIP LOCKED` on Postgres,
//! a single `UPDATE ... WHERE id = (SELECT ...)` on SQLite.

use sqlx::FromRow as _;
use wf_core::ids::JobId;
use wf_core::time::Timestamp;
use wf_core::{Error, Result};

use crate::row::{Job, JobState, NewJob};
use crate::support::{Scalar, json_text, sql_err};

/// Enqueues a job; a queued or running job with the same
/// `(kind, dedupe_key)` makes this a no-op (partial unique index).
const JOB_INSERT: &str = "INSERT INTO jobs (kind, dedupe_key, payload, state, run_at, \
    priority, attempts, max_attempts, created_at, updated_at) \
    VALUES (?, ?, ?, 'queued', ?, ?, 0, ?, ?, ?) \
    ON CONFLICT (kind, dedupe_key) \
    WHERE dedupe_key IS NOT NULL AND state IN ('queued', 'running') DO NOTHING \
    RETURNING id";

const JOB_EXISTING: &str = "SELECT id FROM jobs \
    WHERE kind = ? AND dedupe_key = ? AND state IN ('queued', 'running') LIMIT 1";

const JOB_COLS: &str = "id, kind, dedupe_key, payload, state, run_at, priority, \
    attempts, max_attempts, locked_by, locked_at, last_error, created_at, updated_at";

const JOB_GET: &str = "SELECT id, kind, dedupe_key, payload, state, run_at, priority, \
    attempts, max_attempts, locked_by, locked_at, last_error, created_at, updated_at \
    FROM jobs WHERE id = ?";

/// Removes queued jobs by dedupe key: work whose subject is gone (a work
/// removed from the library) must not run and fail job by job. Running jobs
/// are left to finish.
const JOB_CANCEL_QUEUED: &str = "DELETE FROM jobs WHERE state = 'queued' AND dedupe_key IN (";

/// How many jobs sit in each state (the admin overview, poll status).
const JOB_COUNTS: &str = "SELECT state, COUNT(*) FROM jobs GROUP BY state";

const JOB_COMPLETE: &str = "UPDATE jobs SET state = 'done', locked_by = NULL, \
    locked_at = NULL, updated_at = ? WHERE id = ? AND state = 'running'";

const JOB_FAIL_FIND: &str = "SELECT attempts, max_attempts, locked_by FROM jobs WHERE id = ?";

const JOB_FAIL_APPLY: &str = "UPDATE jobs SET attempts = ?, state = ?, run_at = ?, \
    last_error = ?, locked_by = NULL, locked_at = NULL, updated_at = ? \
    WHERE id = ? AND locked_by = ?";

const JOB_RELEASE_STALE: &str = "UPDATE jobs SET state = 'queued', locked_by = NULL, \
    locked_at = NULL, updated_at = ? WHERE state = 'running' AND locked_at < ?";

/// Dead-letters a running job without further retries, for failures the
/// runner knows another attempt cannot fix.
const JOB_GIVE_UP: &str = "UPDATE jobs SET state = 'dead', attempts = max_attempts, \
    last_error = ?, locked_by = NULL, locked_at = NULL, updated_at = ? \
    WHERE id = ? AND state = 'running'";

/// Puts a running job straight back into the queue for a later run, in one
/// statement: a rate limit is not a failed attempt, so `attempts` is kept.
const JOB_RESCHEDULE: &str = "UPDATE jobs SET state = 'queued', run_at = ?, \
    locked_by = NULL, locked_at = NULL, updated_at = ? \
    WHERE id = ? AND state = 'running'";

/// Puts a dead job back in the queue for the owner, as a fresh attempt: the
/// count starts over, the old error is dropped, and it is due at once.
const JOB_RETRY: &str = "UPDATE jobs SET state = 'queued', attempts = 0, run_at = ?, \
    last_error = NULL, locked_by = NULL, locked_at = NULL, updated_at = ? \
    WHERE id = ? AND state = 'dead'";

/// Withdraws a job that is waiting. A running job is left to finish; a
/// finished one is history and stays.
const JOB_CANCEL: &str = "DELETE FROM jobs WHERE id = ? AND state = 'queued'";

/// Makes a queued job due at `run_at` and top priority, in one statement: a
/// "check now" over a job that is waiting (a rate-limit pause, the first-run
/// spread, a retry backoff). Jobs in any other state are left alone, and so
/// is a job that is already due no later and no lower in the queue.
const JOB_BRING_FORWARD: &str = "UPDATE jobs SET run_at = ?, \
    priority = CASE WHEN priority > 0 THEN 0 ELSE priority END, updated_at = ? \
    WHERE id = ? AND state = 'queued' AND (run_at > ? OR priority > 0)";

/// Claim statements. The locking dialect is backend-specific (ARCHITECTURE.md §6):
/// `FOR UPDATE SKIP LOCKED` on Postgres, a plain single UPDATE on SQLite
/// where the serialized writer already makes it atomic. The inner SELECT
/// picks the oldest due job (priority first, then id).
const JOB_CLAIM_SQLITE: &str = "UPDATE jobs SET state = 'running', locked_by = ?, \
    locked_at = ?, updated_at = ? WHERE id = (SELECT id FROM jobs \
    WHERE state = 'queued' AND run_at <= ? ORDER BY priority ASC, id ASC LIMIT 1) \
    RETURNING id, kind, dedupe_key, payload, state, run_at, priority, attempts, \
    max_attempts, locked_by, locked_at, last_error, created_at, updated_at";

const JOB_CLAIM_PG: &str = "UPDATE jobs SET state = 'running', locked_by = ?, \
    locked_at = ?, updated_at = ? WHERE id = (SELECT id FROM jobs \
    WHERE state = 'queued' AND run_at <= ? ORDER BY priority ASC, id ASC LIMIT 1 \
    FOR UPDATE SKIP LOCKED) \
    RETURNING id, kind, dedupe_key, payload, state, run_at, priority, attempts, \
    max_attempts, locked_by, locked_at, last_error, created_at, updated_at";

/// Base of the exponential retry backoff (first retry after 1 minute).
const BACKOFF_BASE_MS: i64 = 60_000;
/// Backoff cap (24 hours).
const BACKOFF_CAP_MS: i64 = 24 * 60 * 60_000;

crate::repo! {
    group Jobs;

    /// Enqueues a job unless an equivalent one (same kind and dedupe key,
    /// queued or running) already exists. `None` then, so the caller can
    /// tell "newly queued" from "already pending" without a second read.
    async fn enqueue_new(pool: &Pool, job: &NewJob, now: Timestamp) -> Result<Option<JobId>> {
        let inserted: Option<Scalar<i64>> = qs::<i64>(JOB_INSERT)
            .bind(&job.kind)
            .bind(job.dedupe_key.as_deref())
            .bind(json_text(&job.payload)?)
            .bind(job.run_at.as_micros())
            .bind(job.priority)
            .bind(job.max_attempts)
            .bind(now.as_micros())
            .bind(now.as_micros())
            .fetch_optional(pool)
            .await
            .map_err(sql_err)?;
        Ok(inserted.map(|id| JobId(id.0)))
    }

    /// Enqueues a job, or returns the id of the equivalent queued/running job.
    async fn enqueue(pool: &Pool, job: &NewJob, now: Timestamp) -> Result<JobId> {
        if let Some(id) = enqueue_new(pool, job, now).await? {
            return Ok(id);
        }
        let existing = qs::<i64>(JOB_EXISTING)
            .bind(&job.kind)
            .bind(job.dedupe_key.as_deref())
            .fetch_one(pool)
            .await
            .map_err(sql_err)?;
        Ok(JobId(existing.0))
    }

    /// One job by id.
    async fn get(pool: &Pool, id: JobId) -> Result<Option<Job>> {
        qa::<Job>(JOB_GET).bind(id.0).fetch_optional(pool).await.map_err(sql_err)
    }

    /// Marks a running job done.
    async fn complete(pool: &Pool, id: JobId, now: Timestamp) -> Result<()> {
        let res = q(JOB_COMPLETE)
            .bind(now.as_micros())
            .bind(id.0)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        if res.rows_affected() == 0 {
            return Err(Error::Storage(format!("job {} is not running", id.0)));
        }
        Ok(())
    }

    /// The newest jobs, newest first.
    async fn recent(pool: &Pool, limit: usize) -> Result<Vec<Job>> {
        let mut b = builder();
        b.push("SELECT ");
        b.push(JOB_COLS);
        b.push(" FROM jobs ORDER BY id DESC LIMIT ");
        b.push_bind(i64::try_from(limit).unwrap_or(100));
        let rows = b.build().fetch_all(pool).await.map_err(sql_err)?;
        rows.iter()
            .map(Job::from_row)
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(sql_err)
    }

    /// Removes the queued jobs among `dedupe_keys`; answers how many.
    async fn cancel_queued(pool: &Pool, dedupe_keys: &[String]) -> Result<u64> {
        let mut removed = 0_u64;
        for chunk in dedupe_keys.chunks(500) {
            let mut b = builder();
            b.push(JOB_CANCEL_QUEUED);
            let mut sep = b.separated(", ");
            for key in chunk {
                sep.push_bind(key.clone());
            }
            sep.push_unseparated(")");
            let res = b.build().execute(pool).await.map_err(sql_err)?;
            removed += u64::try_from(res.rows_affected()).unwrap_or(u64::MAX);
        }
        Ok(removed)
    }

    /// Puts a dead job back in the queue as a fresh attempt, due now.
    /// Returns whether the job was dead; anything else is left alone.
    async fn retry(pool: &Pool, id: JobId, now: Timestamp) -> Result<bool> {
        let res = q(JOB_RETRY)
            .bind(now.as_micros())
            .bind(now.as_micros())
            .bind(id.0)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(res.rows_affected() > 0)
    }

    /// Withdraws a job that is waiting (the owner asked). Returns whether
    /// it was; a running job is left to finish, a finished one stays.
    async fn cancel(pool: &Pool, id: JobId) -> Result<bool> {
        let res = q(JOB_CANCEL)
            .bind(id.0)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(res.rows_affected() > 0)
    }

    /// How many jobs are in each state.
    async fn counts(pool: &Pool) -> Result<Vec<(String, i64)>> {
        qa::<(String, i64)>(JOB_COUNTS)
            .fetch_all(pool)
            .await
            .map_err(sql_err)
    }

    /// Fails a running job: increments attempts, reschedules with exponential
    /// backoff (1 min, doubling, capped at 24 h) or marks it dead once
    /// `max_attempts` is exhausted.
    async fn fail(pool: &Pool, id: JobId, error: &str, now: Timestamp) -> Result<()> {
        let mut tx = begin(pool).await?;
        let row: (i64, i64, Option<String>) = qa(JOB_FAIL_FIND)
            .bind(id.0)
            .fetch_one(&mut *tx)
            .await
            .map_err(sql_err)?;
        let (attempts, max_attempts, locked_by) = row;
        let holder = locked_by.ok_or_else(|| {
            Error::Storage(format!("job {} is not claimed", id.0))
        })?;
        let attempts = attempts + 1;
        let dead = attempts >= max_attempts;
        let backoff = BACKOFF_BASE_MS
            .saturating_mul(1 << u32::try_from(attempts - 1).unwrap_or(6).min(6))
            .min(BACKOFF_CAP_MS);
        let run_at = if dead {
            now.as_micros()
        } else {
            now.as_micros().saturating_add(backoff * 1_000)
        };
        q(JOB_FAIL_APPLY)
            .bind(attempts)
            .bind(if dead { JobState::Dead.as_str() } else { JobState::Queued.as_str() })
            .bind(run_at)
            .bind(error)
            .bind(now.as_micros())
            .bind(id.0)
            .bind(&holder)
            .execute(&mut *tx)
            .await
            .map_err(sql_err)?;
        tx.commit().await.map_err(sql_err)?;
        Ok(())
    }

    /// Puts a running job back into the queue for `run_at` in one statement
    /// (the server asked for a pause). Returns whether the job was running;
    /// a job that is gone, finished or no longer held is left alone.
    async fn reschedule(pool: &Pool, id: JobId, run_at: Timestamp, now: Timestamp) -> Result<bool> {
        let res = q(JOB_RESCHEDULE)
            .bind(run_at.as_micros())
            .bind(now.as_micros())
            .bind(id.0)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(res.rows_affected() > 0)
    }

    /// Makes a queued job due at `run_at` and top priority. Returns whether
    /// the job changed: a job in any other state, or one already due no
    /// later and no lower in the queue, is left alone.
    async fn bring_forward(pool: &Pool, id: JobId, run_at: Timestamp, now: Timestamp) -> Result<bool> {
        let res = q(JOB_BRING_FORWARD)
            .bind(run_at.as_micros())
            .bind(now.as_micros())
            .bind(id.0)
            .bind(run_at.as_micros())
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(res.rows_affected() > 0)
    }

    /// Dead-letters a running job at once (no retry ladder). Returns whether
    /// the job was running.
    async fn give_up(pool: &Pool, id: JobId, error: &str, now: Timestamp) -> Result<bool> {
        let res = q(JOB_GIVE_UP)
            .bind(error)
            .bind(now.as_micros())
            .bind(id.0)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(res.rows_affected() > 0)
    }

    /// Returns running jobs whose claim expired (worker died) to the queue.
    async fn release_stale(pool: &Pool, cutoff: Timestamp, now: Timestamp) -> Result<u64> {
        let res = q(JOB_RELEASE_STALE)
            .bind(now.as_micros())
            .bind(cutoff.as_micros())
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(res.rows_affected())
    }
}

// --- backend-specific atomic claim -----------------------------------------

pub(crate) mod sqlite_claim {
    use super::*;
    use crate::support::sqlite::qa;

    pub(crate) async fn claim(
        pool: &sqlx::SqlitePool,
        worker: &str,
        now: Timestamp,
    ) -> Result<Option<Job>> {
        let row = qa::<Job>(JOB_CLAIM_SQLITE)
            .bind(worker)
            .bind(now.as_micros())
            .bind(now.as_micros())
            .bind(now.as_micros())
            .fetch_optional(pool)
            .await
            .map_err(sql_err)?;
        Ok(row)
    }
}

pub(crate) mod pg_claim {
    use super::*;
    use crate::support::pg::qa;

    pub(crate) async fn claim(
        pool: &sqlx::PgPool,
        worker: &str,
        now: Timestamp,
    ) -> Result<Option<Job>> {
        let row = qa::<Job>(JOB_CLAIM_PG)
            .bind(worker)
            .bind(now.as_micros())
            .bind(now.as_micros())
            .bind(now.as_micros())
            .fetch_optional(pool)
            .await
            .map_err(sql_err)?;
        Ok(row)
    }
}

impl crate::Jobs<'_> {
    /// Atomically claims the next due job for `worker` (priority first, then
    /// oldest). Two workers never receive the same job.
    pub async fn claim(&self, worker: &str, now: Timestamp) -> Result<Option<Job>> {
        match self.0 {
            crate::Store::Sqlite(pool) => sqlite_claim::claim(pool, worker, now).await,
            crate::Store::Postgres(pool) => pg_claim::claim(pool, worker, now).await,
        }
    }
}
