//! The scheduler: enqueues `poll_source` jobs for due sources without a boot
//! storm, and the "check now" escape hatch (DESIGN §7).
//!
//! `next_poll_at` is written by the poll handler when a poll completes, so
//! the scheduler itself never reschedules: a due source whose job is queued
//! or running hits the enqueue dedupe and is skipped until the poll pushes
//! `next_poll_at` forward. Sources that have never been polled
//! (`next_poll_at = 0`) get their first job spread evenly across one
//! interval, keyed stably by source id, so a restart re-derives the same
//! offsets and an import of 600 series cannot storm the sites.

use std::collections::HashMap;
use std::sync::Mutex as StdMutex;
use std::time::Duration;

use wf_core::Result;
use wf_core::ids::ProviderId;
use wf_core::time::Timestamp;
use wf_store::NewJob;

use crate::handler::{PollJob, job_kinds, payload_to_value};
use crate::sync::Shared;

/// What the scheduler remembered from its previous pass: sources it already
/// enqueued, keyed by the `next_poll_at` they were due at. A source still in
/// that map with an unchanged `next_poll_at` has a queued or running job
/// (the dedupe would reject a new one) — skipping it keeps the event log
/// free of one `JobChanged` echo per tick.
#[derive(Default)]
pub(crate) struct SchedulerMemory {
    last_pass: StdMutex<HashMap<i64, i64>>,
}

impl SchedulerMemory {
    /// `true` when the previous pass already enqueued this source at this
    /// `next_poll_at`.
    fn seen_last_pass(&self, source_id: i64, next_poll_at: i64) -> bool {
        self.last_pass
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&source_id)
            .is_some_and(|seen| *seen == next_poll_at)
    }

    /// Rotates the maps: what this pass saw becomes the reference for the
    /// next one.
    fn rotate(&self, seen_this_pass: HashMap<i64, i64>) {
        let mut last = self
            .last_pass
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *last = seen_this_pass;
    }
}

/// The dedupe key of a source's regular poll job.
#[must_use]
pub fn poll_key(source_id: wf_core::ids::SourceId) -> String {
    format!("poll:{}", source_id.0)
}

/// The dedupe key of a source's full-listing (backfill) poll job.
#[must_use]
pub fn poll_full_key(source_id: wf_core::ids::SourceId) -> String {
    format!("poll:{}:full", source_id.0)
}

/// A stable pseudo-random fraction of `id` in `[0, 1]`, used to spread the
/// first polls of never-polled sources across one interval.
#[must_use]
pub fn spread_fraction(id: i64) -> f64 {
    crate::health::jitter_fraction(id.unsigned_abs())
}

/// Where in the spread window a source's first poll lands.
#[must_use]
pub fn spread_offset(id: i64, window: Duration) -> Duration {
    if window.is_zero() {
        return Duration::ZERO;
    }
    window.mul_f64(spread_fraction(id).min(0.999_999))
}

/// The engine's target interval (its cadence default), used as the spread
/// window for a source whose engine is unknown.
#[must_use]
pub fn engine_target(shared: &Shared, provider: &str) -> Duration {
    shared
        .registry
        .get(&ProviderId::custom(provider.to_owned()))
        .map_or(Duration::from_mins(15), |engine| {
            engine.descriptor().cadence.target
        })
}

/// The interval window the first-run spread uses for `source`.
#[must_use]
pub fn spread_window(shared: &Shared, provider: &str) -> Duration {
    shared
        .config
        .first_run_spread
        .unwrap_or_else(|| engine_target(shared, provider))
}

/// Enqueues poll jobs for every source due at `now`. Returns how many due
/// sources were considered.
pub(crate) async fn schedule_due(shared: &Shared, now: Timestamp) -> Result<usize> {
    let sources = shared
        .store
        .sources()
        .due(now, shared.config.due_batch)
        .await?;
    let mut considered = 0;
    let mut seen_this_pass: HashMap<i64, i64> = HashMap::with_capacity(sources.len());
    for due_source in sources {
        considered += 1;
        // The due list is a snapshot; a poll may have completed since it was
        // taken (which rescheduled the source). Re-check before enqueueing,
        // or a fast source gets a second poll for one tick.
        let source = shared
            .store
            .sources()
            .get(due_source.id)
            .await?
            .unwrap_or(due_source);
        if source.next_poll_at > now {
            continue;
        }
        if shared
            .scheduler_memory
            .seen_last_pass(source.id.0, source.next_poll_at.0)
        {
            // Already enqueued by the previous pass and still pending.
            seen_this_pass.insert(source.id.0, source.next_poll_at.0);
            continue;
        }
        let window = spread_window(shared, &source.provider);
        let run_at = if source.next_poll_at.is_zero() {
            now.plus(spread_offset(source.id.0, window))
        } else {
            now
        };
        let job = NewJob {
            kind: job_kinds::POLL_SOURCE.to_owned(),
            dedupe_key: Some(poll_key(source.id)),
            payload: payload_to_value(&PollJob::new(source.id))?,
            run_at,
            priority: 100,
            max_attempts: 5,
        };
        crate::sync::enqueue_and_notify(&shared.store, &shared.bus, &shared.wake, job).await?;
        seen_this_pass.insert(source.id.0, source.next_poll_at.0);
    }
    shared.scheduler_memory.rotate(seen_this_pass);
    Ok(considered)
}

/// Enqueues a "check now" poll: due immediately, ahead of everything in the
/// queue. Always available (DESIGN §7); if a poll job for the source is
/// already queued or running, its id is returned instead.
pub(crate) async fn check_now(
    shared: &Shared,
    source_id: wf_core::ids::SourceId,
) -> Result<wf_core::ids::JobId> {
    let job = NewJob {
        kind: job_kinds::POLL_SOURCE.to_owned(),
        dedupe_key: Some(poll_key(source_id)),
        payload: payload_to_value(&PollJob::new(source_id))?,
        run_at: Timestamp::now(),
        priority: 0,
        max_attempts: 5,
    };
    crate::sync::enqueue_and_notify(&shared.store, &shared.bus, &shared.wake, job).await
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn spread_offsets_are_stable_and_bounded() {
        let window = Duration::from_mins(15);
        let a = spread_offset(42, window);
        assert_eq!(a, spread_offset(42, window), "stable per source");
        assert!(a < window, "inside one interval");
        assert_ne!(a, Duration::ZERO, "id 42 does not land on the boundary");
        assert_eq!(spread_offset(5, Duration::ZERO), Duration::ZERO);
    }

    #[test]
    fn spread_is_roughly_even_across_a_thousand_sources() {
        let window = Duration::from_secs(900);
        let buckets = 10;
        let mut counts = vec![0_usize; buckets];
        for id in 1..=1000_i64 {
            let offset = spread_offset(id, window).as_secs();
            let bucket = usize::try_from(offset * u64::try_from(buckets).unwrap() / 900).unwrap();
            counts[bucket.min(buckets - 1)] += 1;
        }
        // Even-ish: no bucket holds more than twice the fair share.
        for (i, count) in counts.iter().enumerate() {
            assert!(*count >= 30, "bucket {i} starved: {counts:?}");
            assert!(*count <= 200, "bucket {i} crowded: {counts:?}");
        }
    }

    #[test]
    fn spread_covers_the_whole_window() {
        // Every source in a fresh import gets a distinct-ish slot; the set of
        // offsets for ids 1..64 must span at least 80 % of the window.
        let window = Duration::from_secs(3600);
        let mut min = window;
        let mut max = Duration::ZERO;
        for id in 1..=64_i64 {
            let offset = spread_offset(id, window);
            min = min.min(offset);
            max = max.max(offset);
        }
        assert!(max >= Duration::from_secs(3600 * 8 / 10), "span too small");
    }
}
