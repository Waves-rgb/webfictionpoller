//! Poll health: how one poll outcome maps onto the source's stored health,
//! and when the source is polled again (DESIGN §7).
//!
//! The cadence formula is
//!
//! ```text
//! interval = clamp(target × dormant × status × failure, engine.min, engine.max)
//! ```
//!
//! with ±15 % jitter. `target` is the user's per-engine setting or the
//! engine's default; `dormant` doubles every 30 days without a change (cap
//! 16×); `status` comes from the library row (`reading`/`caught_up` 1×,
//! `plan` 2×, `on_hold`/`dropped` 16×, `completed` 32×); `failure` is
//! `2^min(failures, 6)`.
//!
//! Failures are classified with [`wf_core::Error`]'s classes so that a
//! source needing login is not retried as if it were flaky: auth and
//! permanent failures wait the engine's maximum interval (user action or a
//! change on the site is needed), rate limits wait out the server's
//! `Retry-After`, and only transient failures climb the exponential ladder.

use std::time::Duration;

use wf_core::Error;
use wf_core::kinds::{LibraryStatus, SourceHealth};
use wf_core::time::Timestamp;
use wf_engine::Cadence;

/// Dormancy doubling step (DESIGN §7: every 30 days without a change).
const DORMANT_STEP_DAYS: i64 = 30;
/// Dormancy multiplier cap (16×).
const DORMANT_MAX_SHIFT: u32 = 4;
/// Failure multiplier cap (2^6 = 64×).
const FAILURE_MAX_SHIFT: u32 = 6;
/// The burst re-check window in milliseconds: after a change the source is
/// re-polled every this often, up to the configured number of re-checks.
pub const BURST_MS: i64 = 2 * 60_000;
/// Never poll a source more often than this, whatever the math says.
const MIN_INTERVAL: Duration = Duration::from_secs(10);
/// Hard cap on a `Retry-After`-driven wait.
const MAX_RATE_LIMIT_WAIT: Duration = Duration::from_hours(6);
/// Floor on a `Retry-After`-driven wait, so `Retry-After: 0` cannot spin.
const MIN_RATE_LIMIT_WAIT: Duration = Duration::from_secs(5);

/// The post-change burst behaviour (DESIGN §7: re-check after 2 minutes, up
/// to 3 times).
#[derive(Debug, Clone, Copy)]
pub struct BurstPolicy {
    /// Spacing of the re-checks.
    pub recheck: Duration,
    /// How many re-checks follow one change.
    pub rechecks: u32,
}

/// The source's scheduling state as stored *before* an outcome is recorded.
#[derive(Debug, Clone, Copy)]
pub struct StoredSchedule {
    /// `poll_interval_ms` — marks burst mode when it equals the re-check
    /// spacing.
    pub interval_ms: i64,
    /// `consecutive_empty` — counts empty re-checks since the last change.
    pub consecutive_empty: i64,
}

/// The status multiplier of the cadence formula.
#[must_use]
pub fn status_factor(status: LibraryStatus) -> u32 {
    match status {
        LibraryStatus::Reading | LibraryStatus::CaughtUp => 1,
        LibraryStatus::PlanToRead => 2,
        LibraryStatus::OnHold | LibraryStatus::Dropped => 16,
        LibraryStatus::Completed => 32,
    }
}

/// The dormancy multiplier: 2^min(days / 30, 4).
#[must_use]
pub fn dormant_factor(days: i64) -> u32 {
    let steps = (days / DORMANT_STEP_DAYS).clamp(0, i64::from(DORMANT_MAX_SHIFT));
    1 << u32::try_from(steps).unwrap_or(DORMANT_MAX_SHIFT)
}

/// The failure multiplier: 2^min(failures, 6).
#[must_use]
pub fn failure_factor(failures: u32) -> u32 {
    1_u32 << failures.min(FAILURE_MAX_SHIFT)
}

/// Everything the cadence formula needs for one source.
#[derive(Debug, Clone, Copy)]
pub struct PollCadence {
    /// The engine's cadence (target/min/max).
    pub engine: Cadence,
    /// The user's per-engine target override, when set.
    pub user_target: Option<Duration>,
    /// The work's reading status.
    pub status: LibraryStatus,
    /// The last time the listing changed; falls back to `fallback_since`
    /// when the source never changed.
    pub last_change_at: Option<Timestamp>,
    /// Used for dormancy when the source never changed (usually the source's
    /// creation time).
    pub fallback_since: Timestamp,
    /// Consecutive failed polls.
    pub failures: u32,
}

impl PollCadence {
    /// A cadence input set with the engine's defaults.
    #[must_use]
    pub fn new(engine: Cadence, status: LibraryStatus, fallback_since: Timestamp) -> Self {
        Self {
            engine,
            user_target: None,
            status,
            last_change_at: None,
            fallback_since,
            failures: 0,
        }
    }
}

/// Milliseconds of `d`, saturating into `i64` for the `poll_interval_ms`
/// column.
#[must_use]
pub fn duration_ms(d: Duration) -> i64 {
    i64::try_from(d.as_millis()).unwrap_or(i64::MAX)
}

/// The cadence interval without jitter, clamped to the engine's bounds.
#[must_use]
pub fn poll_interval(c: &PollCadence, now: Timestamp) -> Duration {
    let target = c.user_target.unwrap_or(c.engine.target);
    let days = i64::try_from(
        c.last_change_at
            .filter(|t| t.is_set())
            .map_or_else(
                || now.duration_since(c.fallback_since),
                |change| now.duration_since(change),
            )
            .as_secs()
            / 86_400,
    )
    .unwrap_or(i64::MAX);
    let raw = target
        .saturating_mul(dormant_factor(days))
        .saturating_mul(status_factor(c.status))
        .saturating_mul(failure_factor(c.failures));
    clamped(raw, c)
}

/// Applies the engine's min/max clamp plus the absolute floor.
#[must_use]
pub fn clamped(interval: Duration, c: &PollCadence) -> Duration {
    let mut d = interval.max(MIN_INTERVAL);
    if c.engine.min > Duration::ZERO {
        d = d.max(c.engine.min);
    }
    if c.engine.max > Duration::ZERO {
        d = d.min(c.engine.max);
    }
    d
}

/// Jitter bounds: ±15 % of the interval.
pub const JITTER_SPREAD: f64 = 0.15;

/// Maps a raw random fraction in `[0, 1]` onto the jitter multiplier
/// `0.85..=1.15`. Split out so tests can drive it exactly.
#[must_use]
pub fn apply_jitter(interval: Duration, fraction: f64) -> Duration {
    let fraction = fraction.clamp(0.0, 1.0);
    let factor = 1.0 - JITTER_SPREAD + 2.0 * JITTER_SPREAD * fraction;
    Duration::from_secs_f64(interval.as_secs_f64() * factor)
}

/// Cheap deterministic jitter source: splitmix64 over `seed`, mapped to
/// `[0, 1]` with 32 bits of precision.
#[must_use]
pub fn jitter_fraction(seed: u64) -> f64 {
    let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    f64::from((z >> 32) as u32) / f64::from(u32::MAX)
}

/// The stored health for a poll error.
#[must_use]
pub fn health_of(err: &Error) -> SourceHealth {
    match err {
        Error::RateLimited { .. } => SourceHealth::RateLimited,
        Error::Restricted(_) | Error::Unauthenticated(_) => SourceHealth::Restricted,
        Error::Blocked(_) => SourceHealth::Blocked,
        Error::NotFound(_) => SourceHealth::NotFound,
        Error::Gone(_) => SourceHealth::Gone,
        _ => SourceHealth::Error,
    }
}

/// When to poll again after a failed poll, and what interval to record.
/// The cadence inputs describe the source as stored *before* this outcome is
/// recorded.
#[must_use]
pub fn next_poll_after_error(
    cadence: &PollCadence,
    err: &Error,
    now: Timestamp,
    seed: u64,
) -> (Timestamp, i64) {
    match err {
        // The server told us when to come back. Honour it (bounded), and do
        // not add the failure ladder on top.
        Error::RateLimited { .. } => {
            let suggested = err
                .retry_after()
                .filter(|d| !d.is_zero())
                .unwrap_or_else(|| poll_interval(cadence, now));
            let wait = suggested.min(MAX_RATE_LIMIT_WAIT).max(MIN_RATE_LIMIT_WAIT);
            (now.plus(wait), duration_ms(wait))
        }
        // Needs the user (login) or a change on the site (removed, moved,
        // challenged): wait the longest the engine allows instead of
        // retrying as if the site were flaky.
        Error::Restricted(_)
        | Error::Unauthenticated(_)
        | Error::NotFound(_)
        | Error::Gone(_)
        | Error::Blocked(_) => {
            let max = if cadence.engine.max > Duration::ZERO {
                cadence.engine.max
            } else {
                poll_interval(cadence, now)
            };
            (now.plus(max), duration_ms(max))
        }
        // Transient: climb the failure ladder, jittered like a normal poll.
        _ => {
            let mut c = *cadence;
            c.failures = c.failures.saturating_add(1);
            let base = poll_interval(&c, now);
            let jittered = apply_jitter(base, jitter_fraction(seed));
            (now.plus(jittered), duration_ms(base))
        }
    }
}

/// When to poll again after a successful poll.
///
/// `stored_interval_ms` and `stored_consecutive_empty` are the source's
/// values *before* this poll is recorded: together they say whether the
/// previous poll scheduled a burst re-check and how many empty re-checks
/// have already run.
#[must_use]
pub fn next_poll_after_ok(
    cadence: &PollCadence,
    changed: bool,
    stored: StoredSchedule,
    burst: BurstPolicy,
    now: Timestamp,
    seed: u64,
) -> (Timestamp, i64) {
    let burst_ms = duration_ms(burst.recheck);
    // A change always schedules a re-check; authors post in bursts.
    if changed {
        return (now.plus(burst.recheck), burst_ms);
    }
    // Inside a burst window: this poll was re-check number
    // `stored.consecutive_empty + 1`; keep re-checking while the budget
    // allows.
    let in_burst = stored.interval_ms == burst_ms
        && stored.consecutive_empty.saturating_add(1) < i64::from(burst.rechecks.max(1));
    if in_burst {
        return (now.plus(burst.recheck), burst_ms);
    }
    let base = poll_interval(cadence, now);
    let jittered = apply_jitter(base, jitter_fraction(seed));
    (now.plus(jittered), duration_ms(base))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    const NOW: Timestamp = Timestamp::from_secs(1_800_000_000);
    const MIN_MS: i64 = 60_000;
    const BURST: Duration = Duration::from_mins(2);

    fn cadence(target_min: u64) -> PollCadence {
        PollCadence {
            engine: Cadence::around(Duration::from_mins(target_min)),
            user_target: None,
            status: LibraryStatus::Reading,
            last_change_at: None,
            fallback_since: NOW,
            failures: 0,
        }
    }

    #[test]
    fn status_factors_match_the_design() {
        assert_eq!(status_factor(LibraryStatus::Reading), 1);
        assert_eq!(status_factor(LibraryStatus::CaughtUp), 1);
        assert_eq!(status_factor(LibraryStatus::PlanToRead), 2);
        assert_eq!(status_factor(LibraryStatus::OnHold), 16);
        assert_eq!(status_factor(LibraryStatus::Dropped), 16);
        assert_eq!(status_factor(LibraryStatus::Completed), 32);
    }

    #[test]
    fn dormant_doubles_every_thirty_days_and_caps_at_sixteen() {
        assert_eq!(dormant_factor(0), 1);
        assert_eq!(dormant_factor(29), 1);
        assert_eq!(dormant_factor(30), 2);
        assert_eq!(dormant_factor(59), 2);
        assert_eq!(dormant_factor(60), 4);
        assert_eq!(dormant_factor(90), 8);
        assert_eq!(dormant_factor(120), 16);
        assert_eq!(dormant_factor(10_000), 16, "cap 16x");
        assert_eq!(dormant_factor(-5), 1);
    }

    #[test]
    fn failure_ladder_caps_at_two_to_the_sixth() {
        assert_eq!(failure_factor(0), 1);
        assert_eq!(failure_factor(1), 2);
        assert_eq!(failure_factor(6), 64);
        assert_eq!(failure_factor(20), 64);
    }

    #[test]
    fn base_interval_is_the_engine_target() {
        let c = cadence(15);
        assert_eq!(
            poll_interval(&c, NOW),
            Duration::from_mins(15),
            "fresh source, no factors: target"
        );
    }

    #[test]
    fn user_target_overrides_the_engine_default() {
        let mut c = cadence(15);
        c.user_target = Some(Duration::from_mins(60));
        assert_eq!(poll_interval(&c, NOW), Duration::from_mins(60));
    }

    #[test]
    fn max_clamp_caps_status_and_dormant_growth() {
        let mut c = cadence(15);
        c.status = LibraryStatus::Completed; // 32 × 15 min = 8 h
        assert_eq!(
            poll_interval(&c, NOW),
            Duration::from_hours(4),
            "engine.max caps"
        );
        let mut c = cadence(15);
        c.engine.max = Duration::from_mins(20);
        c.status = LibraryStatus::PlanToRead; // 30 min wanted, 20 allowed
        assert_eq!(poll_interval(&c, NOW), Duration::from_mins(20), "max clamp");
    }

    #[test]
    fn min_clamp_floors_shrink_targets() {
        let mut c = cadence(15);
        c.engine = Cadence {
            target: Duration::from_secs(20),
            min: Duration::from_secs(60),
            max: Duration::from_mins(30),
        };
        assert_eq!(
            poll_interval(&c, NOW),
            Duration::from_secs(60),
            "a 20 s target is clamped up to the engine's min"
        );
    }

    #[test]
    fn dormant_sources_poll_more_slowly() {
        let mut c = cadence(15);
        // 45 days unchanged → 2× (30–59 days is one step).
        c.last_change_at = Some(NOW.minus(Duration::from_secs(45 * 86_400)));
        assert_eq!(poll_interval(&c, NOW), Duration::from_mins(30));
        // 90 days unchanged → 8×.
        c.last_change_at = Some(NOW.minus(Duration::from_secs(90 * 86_400)));
        assert_eq!(poll_interval(&c, NOW), Duration::from_hours(2));
        // 200 days unchanged → 16× (capped): 15 min × 16 = 4 h.
        c.last_change_at = Some(NOW.minus(Duration::from_secs(200 * 86_400)));
        assert_eq!(poll_interval(&c, NOW), Duration::from_hours(4));
    }

    #[test]
    fn failures_slow_the_poll() {
        let mut c = cadence(15);
        c.failures = 3;
        assert_eq!(poll_interval(&c, NOW), Duration::from_mins(15 * 8), "2^3");
        c.failures = 50;
        // 64× would be 16 h; the engine's max (15 min × 16) caps it at 4 h.
        assert_eq!(poll_interval(&c, NOW), Duration::from_hours(4), "capped");
    }

    #[test]
    fn dormant_uses_change_time_not_the_fallback_when_available() {
        let mut c = cadence(15);
        c.fallback_since = NOW.minus(Duration::from_secs(400 * 86_400));
        c.last_change_at = Some(NOW.minus(Duration::from_secs(86_400)));
        assert_eq!(poll_interval(&c, NOW), Duration::from_mins(15));
    }

    #[test]
    fn there_is_always_a_floor() {
        let mut c = PollCadence::new(
            Cadence {
                target: Duration::from_secs(1),
                min: Duration::ZERO,
                max: Duration::from_secs(60),
            },
            LibraryStatus::Reading,
            NOW,
        );
        c.user_target = Some(Duration::from_millis(100));
        assert_eq!(poll_interval(&c, NOW), MIN_INTERVAL);
    }

    #[test]
    fn jitter_stays_within_fifteen_percent() {
        let base = Duration::from_secs(3600);
        let low = 3600.0 * 0.85;
        let high = 3600.0 * 1.15;
        assert!((apply_jitter(base, 0.0).as_secs_f64() - low).abs() < 1e-6);
        assert!((apply_jitter(base, 1.0).as_secs_f64() - high).abs() < 1e-6);
        // Midpoint is the base interval (within float noise).
        assert!((apply_jitter(base, 0.5).as_secs_f64() - 3600.0).abs() < 1e-6);
        for i in 0..=100_u32 {
            let f = f64::from(i) / 100.0;
            let d = apply_jitter(base, f);
            assert!(d.as_secs_f64() >= low - 1e-6);
            assert!(d.as_secs_f64() <= high + 1e-6);
        }
        // Out-of-range fractions are clamped, not extrapolated.
        assert_eq!(apply_jitter(base, -3.0), apply_jitter(base, 0.0));
        assert_eq!(apply_jitter(base, 42.0), apply_jitter(base, 1.0));
    }

    #[test]
    fn jitter_fraction_is_deterministic_and_in_range() {
        let a = jitter_fraction(12345);
        assert_eq!(a, jitter_fraction(12345));
        assert_ne!(a, jitter_fraction(12346));
        for seed in [0_u64, 1, 7, 99_999, u64::MAX] {
            let f = jitter_fraction(seed);
            assert!((0.0..=1.0).contains(&f), "fraction {f} out of range");
        }
    }

    fn burst() -> BurstPolicy {
        BurstPolicy {
            recheck: BURST,
            rechecks: 3,
        }
    }

    fn stored(interval_ms: i64, empty: i64) -> StoredSchedule {
        StoredSchedule {
            interval_ms,
            consecutive_empty: empty,
        }
    }

    #[test]
    fn changed_poll_schedules_the_two_minute_recheck() {
        let c = cadence(15);
        let (at, interval) = next_poll_after_ok(&c, true, stored(15 * MIN_MS, 5), burst(), NOW, 1);
        assert_eq!(at, NOW.plus(BURST));
        assert_eq!(interval, BURST_MS);
    }

    #[test]
    fn burst_rechecks_run_up_to_three_times_then_stop() {
        let c = cadence(15);
        let _ = BURST;
        // A change → re-check 1 is scheduled. Re-checks 1 and 2 returning
        // empty schedule re-checks 2 and 3; the third empty re-check resumes
        // the regular cadence.
        let (at, interval) = next_poll_after_ok(&c, false, stored(BURST_MS, 0), burst(), NOW, 1);
        assert_eq!(interval, BURST_MS, "re-check 1 empty → re-check 2");
        assert_eq!(at, NOW.plus(BURST));
        let (_, interval) = next_poll_after_ok(&c, false, stored(BURST_MS, 1), burst(), NOW, 1);
        assert_eq!(interval, BURST_MS, "re-check 2 empty → re-check 3");
        let (at, interval) = next_poll_after_ok(&c, false, stored(BURST_MS, 2), burst(), NOW, 1);
        assert_eq!(interval, 15 * MIN_MS, "re-check 3 empty → cadence");
        assert!(at > NOW.plus(Duration::from_mins(3)));
        // A source not in burst mode never bursts on unchanged polls.
        let (at, interval) = next_poll_after_ok(&c, false, stored(15 * MIN_MS, 0), burst(), NOW, 1);
        assert_eq!(interval, 15 * MIN_MS);
        assert!(at > NOW.plus(Duration::from_mins(3)));
    }

    #[test]
    fn a_change_during_a_burst_restarts_the_budget() {
        let c = cadence(15);
        let _ = BURST;
        let (at, interval) = next_poll_after_ok(&c, true, stored(BURST_MS, 2), burst(), NOW, 1);
        assert_eq!(interval, BURST_MS);
        assert_eq!(at, NOW.plus(BURST));
    }

    #[test]
    fn rate_limit_waits_out_the_retry_after() {
        let c = cadence(15);
        let err = Error::RateLimited {
            retry_after: Some(Duration::from_mins(2)),
        };
        let (at, interval) = next_poll_after_error(&c, &err, NOW, 1);
        assert_eq!(at, NOW.plus(Duration::from_mins(2)));
        assert_eq!(interval, 120_000);
        // Without a server hint, the stored cadence applies.
        let (at, interval) =
            next_poll_after_error(&c, &Error::RateLimited { retry_after: None }, NOW, 1);
        assert_eq!(interval, 15 * MIN_MS);
        assert_eq!(at, NOW.plus(Duration::from_mins(15)));
        // A broken Retry-After: 0 gets the floor, not a hot loop.
        let (at, _) = next_poll_after_error(
            &c,
            &Error::RateLimited {
                retry_after: Some(Duration::ZERO),
            },
            NOW,
            1,
        );
        assert!(at >= NOW.plus(Duration::from_secs(5)));
    }

    #[test]
    fn auth_failures_wait_the_engine_max_not_the_flaky_ladder() {
        let c = cadence(15);
        for err in [
            Error::Restricted("login required".into()),
            Error::NotFound("gone".into()),
            Error::Blocked("challenge".into()),
            Error::Gone("removed".into()),
        ] {
            let (at, interval) = next_poll_after_error(&c, &err, NOW, 1);
            assert_eq!(interval, 4 * 60 * MIN_MS, "{err:?} waits engine.max");
            assert_eq!(at, NOW.plus(Duration::from_hours(4)));
        }
    }

    #[test]
    fn transient_failures_climb_the_ladder() {
        let c = cadence(15);
        let err = Error::Timeout("deadline".into());
        let (at, interval) = next_poll_after_error(&c, &err, NOW, 1);
        assert_eq!(interval, 30 * MIN_MS, "first failure doubles");
        assert!(at >= NOW.plus(Duration::from_secs(30 * 60 * 85 / 100)));
        assert!(at <= NOW.plus(Duration::from_secs(30 * 60 * 115 / 100)));
    }

    #[test]
    fn health_maps_onto_the_error_variants() {
        assert_eq!(
            health_of(&Error::RateLimited { retry_after: None }),
            SourceHealth::RateLimited
        );
        assert_eq!(
            health_of(&Error::Restricted("403".into())),
            SourceHealth::Restricted
        );
        assert_eq!(
            health_of(&Error::Unauthenticated("x".into())),
            SourceHealth::Restricted
        );
        assert_eq!(
            health_of(&Error::Blocked("cf".into())),
            SourceHealth::Blocked
        );
        assert_eq!(
            health_of(&Error::NotFound("404".into())),
            SourceHealth::NotFound
        );
        assert_eq!(health_of(&Error::Gone("410".into())), SourceHealth::Gone);
        assert_eq!(
            health_of(&Error::Network("reset".into())),
            SourceHealth::Error
        );
        assert_eq!(
            health_of(&Error::Status {
                status: 500,
                url: String::new()
            }),
            SourceHealth::Error
        );
    }

    #[test]
    fn the_full_formula_matches_a_worked_example() {
        // 30 min target engine; plan-to-read; 60 days dormant; 2 failures:
        // 30 min × 4 (dormant) × 2 (plan) × 4 (failure) = 16 h, clamped to
        // the engine's max (30 min × 16 = 8 h).
        let mut c = cadence(30);
        c.status = LibraryStatus::PlanToRead;
        c.last_change_at = Some(NOW.minus(Duration::from_secs(60 * 86_400)));
        c.failures = 2;
        assert_eq!(poll_interval(&c, NOW), Duration::from_hours(8));
    }
}
