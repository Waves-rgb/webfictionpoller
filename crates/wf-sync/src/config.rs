//! Runtime configuration of the sync engine.
//!
//! Defaults are tuned for polite polling of ~700 sources on one machine; every
//! knob can be overridden by the app crate before [`crate::Sync`] is built.

use std::time::Duration;

/// Runtime settings of the sync engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncConfig {
    /// Number of job workers. Each worker runs one job at a time; the sites'
    /// politeness limits are enforced per host by the fetch pipeline, not
    /// here, so the pool can be wider than any single host allows.
    pub workers: usize,
    /// How often an idle worker re-checks the job table when nothing is due.
    pub idle_poll: Duration,
    /// How often the scheduler looks for due sources.
    pub scheduler_tick: Duration,
    /// How often running jobs whose claim expired (a crashed worker) are
    /// returned to the queue.
    pub stale_sweep: Duration,
    /// A job claimed longer ago than this is considered abandoned.
    pub stale_after: Duration,
    /// How far the first poll of never-polled sources is spread. `None`
    /// spreads each source across its engine's target interval (DESIGN §7:
    /// no boot storm); `Some(Duration::ZERO)` disables spreading (used by
    /// benchmarks and tests).
    pub first_run_spread: Option<Duration>,
    /// Broadcast capacity of the event bus, in events. A subscriber that
    /// falls further behind than this catches up from the `events` table.
    pub bus_capacity: usize,
    /// Events older than this are pruned by the `gc` job.
    pub event_retention: Duration,
    /// How many due sources one scheduler tick considers (the rest wait for
    /// the next tick).
    pub due_batch: i64,
    /// Hard deadline of one `poll_source` run.
    pub poll_deadline: Duration,
    /// Hard deadline of one `fetch_content` run.
    pub content_deadline: Duration,
    /// Hard deadline of one `fetch_pages` run (comics download many images).
    pub pages_deadline: Duration,
    /// Hard deadline of one `refresh_cover` run.
    pub cover_deadline: Duration,
    /// Hard deadline of one `gc` run.
    pub gc_deadline: Duration,
    /// Deadline of any job kind without a specific deadline.
    pub default_deadline: Duration,
    /// Spacing of the re-checks that follow a detected change (DESIGN §7:
    /// authors post in bursts).
    pub burst_recheck: Duration,
    /// How many post-change re-checks are made before resuming the regular
    /// cadence.
    pub burst_rechecks: u32,
    /// Upper bound on a `Retry-After`-driven job reschedule. A host that asks
    /// for hours of patience is re-tried from its source cadence instead.
    pub max_reschedule: Duration,
    /// Lower bound on a `Retry-After`-driven job reschedule, so a broken
    /// `Retry-After: 0` cannot spin the queue.
    pub min_reschedule: Duration,
    /// Requests made by a single content fetch are bounded by this deadline
    /// when the caller does not pass one (content on demand, DESIGN §7).
    pub on_demand_timeout: Duration,
}

impl SyncConfig {
    /// The default configuration.
    // `Duration::from_days`, which the style lint suggests here, is not
    // stable on the pinned toolchain (1.98.1).
    #[allow(clippy::duration_suboptimal_units)]
    #[must_use]
    pub fn new() -> Self {
        Self {
            workers: 4,
            idle_poll: Duration::from_millis(500),
            scheduler_tick: Duration::from_secs(5),
            stale_sweep: Duration::from_secs(60),
            stale_after: Duration::from_mins(10),
            first_run_spread: None,
            bus_capacity: 1024,
            // 30 days (`from_days` is not stable on this toolchain).
            event_retention: Duration::from_secs(2_592_000),
            due_batch: 500,
            poll_deadline: Duration::from_secs(90),
            content_deadline: Duration::from_secs(90),
            pages_deadline: Duration::from_mins(5),
            cover_deadline: Duration::from_secs(60),
            gc_deadline: Duration::from_mins(2),
            default_deadline: Duration::from_secs(60),
            burst_recheck: Duration::from_mins(2),
            burst_rechecks: 3,
            max_reschedule: Duration::from_hours(1),
            min_reschedule: Duration::from_secs(5),
            on_demand_timeout: Duration::from_secs(45),
        }
    }

    #[must_use]
    pub fn workers(mut self, n: usize) -> Self {
        self.workers = n.max(1);
        self
    }

    #[must_use]
    pub fn idle_poll(mut self, d: Duration) -> Self {
        self.idle_poll = d;
        self
    }

    #[must_use]
    pub fn scheduler_tick(mut self, d: Duration) -> Self {
        self.scheduler_tick = d;
        self
    }

    #[must_use]
    pub fn stale_after(mut self, d: Duration) -> Self {
        self.stale_after = d;
        self
    }

    #[must_use]
    pub fn stale_sweep(mut self, d: Duration) -> Self {
        self.stale_sweep = d;
        self
    }

    #[must_use]
    pub fn first_run_spread(mut self, d: Option<Duration>) -> Self {
        self.first_run_spread = d;
        self
    }

    #[must_use]
    pub fn bus_capacity(mut self, n: usize) -> Self {
        self.bus_capacity = n.max(1);
        self
    }

    #[must_use]
    pub fn event_retention(mut self, d: Duration) -> Self {
        self.event_retention = d;
        self
    }

    #[must_use]
    pub fn due_batch(mut self, n: i64) -> Self {
        self.due_batch = n.max(1);
        self
    }

    #[must_use]
    pub fn burst_recheck(mut self, d: Duration) -> Self {
        self.burst_recheck = d;
        self
    }

    #[must_use]
    pub fn burst_rechecks(mut self, n: u32) -> Self {
        self.burst_rechecks = n;
        self
    }

    /// The deadline that applies to `kind`.
    #[must_use]
    pub fn deadline_for(&self, kind: &str) -> Duration {
        match kind {
            crate::job_kinds::POLL_SOURCE => self.poll_deadline,
            crate::job_kinds::FETCH_CONTENT => self.content_deadline,
            crate::job_kinds::FETCH_PAGES => self.pages_deadline,
            crate::job_kinds::REFRESH_COVER => self.cover_deadline,
            crate::job_kinds::GC => self.gc_deadline,
            _ => self.default_deadline,
        }
    }
}

impl Default for SyncConfig {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::job_kinds;

    #[test]
    fn deadlines_are_per_kind() {
        let cfg = SyncConfig::new();
        assert_eq!(cfg.deadline_for(job_kinds::POLL_SOURCE), cfg.poll_deadline);
        assert_eq!(cfg.deadline_for(job_kinds::FETCH_PAGES), cfg.pages_deadline);
        assert_eq!(cfg.deadline_for("sync_account"), cfg.default_deadline);
    }

    #[test]
    fn workers_never_zero() {
        assert_eq!(SyncConfig::new().workers(0).workers, 1);
        assert_eq!(SyncConfig::new().bus_capacity(0).bus_capacity, 1);
    }
}
