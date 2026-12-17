//! Per-host governance: GCRA rate limit (governor), concurrency semaphore,
//! circuit breaker, `not_before` pause from `Retry-After` and AIMD rate
//! adaptation.
//!
//! Governance **never sleeps**: a request that would violate the rate limit,
//! a host pause or the breaker fails immediately with
//! [`Error::Deferred`] — it was not attempted, so nothing was learned about
//! the site and the caller records no failure against the resource. (An
//! answer of 429 from the site itself is [`Error::RateLimited`], classified
//! by the engine client.) Only the concurrency semaphore awaits (bounded by
//! the request deadline and token) — that is its purpose.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime};

use governor::clock::SystemClock;
use governor::state::{InMemoryState, NotKeyed};
use governor::{Quota, RateLimiter};
use serde::Serialize;
use tokio::sync::Semaphore;
use wf_core::{Error, Result};

/// governor's direct GCRA limiter on the wall clock with a small jitter.
type DirectLimiter = RateLimiter<
    NotKeyed,
    InMemoryState,
    SystemClock,
    governor::middleware::NoOpMiddleware<SystemTime>,
>;

/// Circuit breaker state as shown in the admin UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BreakerState {
    /// Normal operation.
    Closed,
    /// Failing fast after repeated transport failures.
    Open,
    /// Allowing one probe to test the host again.
    HalfOpen,
}

/// AIMD multiplicative decrease on host pushback.
const AIMD_DOWN: f64 = 0.75;
/// Consecutive successes at a lower rate before AIMD climbs a step.
const AIMD_STREAK: u32 = 25;

/// Breaker internals.
#[derive(Debug)]
struct Breaker {
    state: BreakerState,
    failures: u32,
    opened_at: Option<Instant>,
    threshold: u32,
    cooldown: Duration,
    probing: bool,
}

impl Breaker {
    fn new(threshold: u32, cooldown: Duration) -> Self {
        Self {
            state: BreakerState::Closed,
            failures: 0,
            opened_at: None,
            threshold: threshold.max(1),
            cooldown,
            probing: false,
        }
    }

    /// Admission decision for one request.
    fn admit(&mut self) -> Result<()> {
        match self.state {
            BreakerState::Closed => Ok(()),
            BreakerState::Open => {
                let Some(opened) = self.opened_at else {
                    self.state = BreakerState::Closed;
                    return Ok(());
                };
                if opened.elapsed() >= self.cooldown {
                    self.state = BreakerState::HalfOpen;
                    self.probing = false;
                    tracing::info!(state = "half_open", "circuit breaker allows a probe");
                    self.admit()
                } else {
                    let left = self.cooldown.saturating_sub(opened.elapsed());
                    Err(Error::Deferred {
                        reason: format!(
                            "host circuit open ({}s of its cooldown left)",
                            left.as_secs()
                        ),
                        retry_after: Some(left),
                    })
                }
            }
            BreakerState::HalfOpen => {
                if self.probing {
                    Err(Error::Deferred {
                        reason: "host circuit half-open: a probe is in flight".into(),
                        retry_after: None,
                    })
                } else {
                    self.probing = true;
                    Ok(())
                }
            }
        }
    }

    fn record_success(&mut self) {
        self.failures = 0;
        if self.state != BreakerState::Closed {
            tracing::info!(
                state = "closed",
                "circuit breaker closed after a successful probe"
            );
        }
        self.state = BreakerState::Closed;
        self.opened_at = None;
        self.probing = false;
    }

    fn record_failure(&mut self) {
        if self.state == BreakerState::HalfOpen {
            self.cooldown = (self.cooldown * 2).min(Duration::from_secs(600));
            self.state = BreakerState::Open;
            self.opened_at = Some(Instant::now());
            self.probing = false;
            tracing::info!(
                cooldown_secs = self.cooldown.as_secs(),
                "circuit breaker re-opened after a failed probe"
            );
        } else {
            self.failures = self.failures.saturating_add(1);
            if self.failures >= self.threshold {
                self.state = BreakerState::Open;
                self.opened_at = Some(Instant::now());
                self.probing = false;
                tracing::info!(failures = self.failures, "circuit breaker opened");
            }
        }
    }

    /// Returns an unused half-open probe slot (used when a later admission
    /// step fails, e.g. rate-limited before any request left).
    fn release_probe(&mut self) {
        if self.state == BreakerState::HalfOpen {
            self.probing = false;
        }
    }
}

/// Adjustable rate state (rebuilt GCRA limiter on every change).
struct RateState {
    configured_rps: f64,
    rate: f64,
    burst: u32,
    limiter: DirectLimiter,
}

impl RateState {
    fn new(configured_rps: f64, burst: u32) -> Self {
        let rate = configured_rps.max(0.001);
        let burst = burst.max(1);
        Self {
            configured_rps: rate,
            rate,
            burst,
            limiter: build_limiter(rate, burst),
        }
    }

    fn rebuild_limiter(&mut self) {
        self.limiter = build_limiter(self.rate, self.burst);
    }
}

/// A permit held for the duration of one network phase.
pub(crate) struct HostPermit {
    gov: Arc<HostGovernor>,
    _permit: tokio::sync::OwnedSemaphorePermit,
}

impl HostPermit {
    /// Records a successful transport outcome (breaker closes, AIMD climbs).
    pub fn record_success(&self) {
        self.gov.record_success();
    }

    /// Records a transport failure (breaker + AIMD).
    pub fn record_failure(&self) {
        self.gov.record_failure();
    }
}

/// One host's governance state.
pub(crate) struct HostGovernor {
    key: String,
    rate: RwLock<RateState>,
    semaphore: RwLock<Arc<Semaphore>>,
    not_before: Mutex<Option<Instant>>,
    breaker: Mutex<Breaker>,
    success_streak: AtomicU32,
    in_flight: AtomicU32,
}

impl HostGovernor {
    fn new(key: &str, configured_rps: f64, max_concurrent: u32) -> Self {
        let burst = max_concurrent.max(1);
        Self {
            key: key.to_string(),
            rate: RwLock::new(RateState::new(configured_rps, burst)),
            semaphore: RwLock::new(Arc::new(Semaphore::new(
                usize::try_from(burst).unwrap_or(usize::MAX),
            ))),
            not_before: Mutex::new(None),
            breaker: Mutex::new(Breaker::new(1, Duration::from_secs(30))),
            success_streak: AtomicU32::new(0),
            in_flight: AtomicU32::new(0),
        }
    }

    /// Rate-limit + pause + breaker admission; fails fast, never waits.
    fn admit_fast(&self) -> Result<()> {
        self.breaker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .admit()?;

        {
            let mut not_before = self
                .not_before
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(at) = *not_before {
                let now = Instant::now();
                if at > now {
                    drop(not_before);
                    self.breaker
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .release_probe();
                    return Err(Error::Deferred {
                        reason: "host paused by an earlier Retry-After".into(),
                        retry_after: Some(at - now),
                    });
                }
                *not_before = None;
            }
        }

        let rate = self
            .rate
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        rate.limiter.check().map_or_else(
            |not_until| {
                drop(rate);
                self.breaker
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .release_probe();
                Err(Error::Deferred {
                    reason: "host rate bucket empty".into(),
                    retry_after: Some(not_until.wait_time_from(SystemTime::now())),
                })
            },
            |()| Ok(()),
        )
    }

    /// AIMD: on host pushback, halve the rate toward the floor.
    fn back_off(&self) {
        let mut rate = self
            .rate
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let floor = (rate.configured_rps / 8.0).max(0.05);
        rate.rate = (rate.rate * AIMD_DOWN).max(floor);
        rate.rebuild_limiter();
        tracing::debug!(host = %self.key, rate = rate.rate, "AIMD backoff");
    }

    fn record_success(&self) {
        self.breaker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .record_success();
        let streak = self.success_streak.fetch_add(1, Ordering::Relaxed) + 1;
        if streak >= AIMD_STREAK {
            self.success_streak.store(0, Ordering::Relaxed);
            let mut rate = self
                .rate
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if rate.rate < rate.configured_rps {
                rate.rate = (rate.rate * 1.25).min(rate.configured_rps);
                rate.rebuild_limiter();
                tracing::debug!(host = %self.key, rate = rate.rate, "AIMD speed up");
            }
        }
    }

    fn record_failure(&self) {
        self.breaker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .record_failure();
        self.success_streak.store(0, Ordering::Relaxed);
        self.back_off();
    }

    /// Signals host pushback without a transport failure (e.g. a 429 arrived).
    pub fn signal_pushback(&self) {
        self.back_off();
        self.success_streak.store(0, Ordering::Relaxed);
    }

    /// Pauses the host until `until` (from a `Retry-After`).
    pub fn pause_until(&self, until: Instant) {
        let mut slot = self
            .not_before
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if slot.is_none_or(|old| until > old) {
            *slot = Some(until);
        }
    }

    /// Remaining pause, if any.
    #[must_use]
    pub fn paused_for(&self) -> Option<Duration> {
        let slot = self
            .not_before
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        slot.map(|at| at.saturating_duration_since(Instant::now()))
            .filter(|d| !d.is_zero())
    }
}

fn build_limiter(rps: f64, burst: u32) -> DirectLimiter {
    let burst = burst.max(1);
    // One cell every `1 / rps` seconds, `burst` of them held: the sustained
    // rate is `rps` however large the burst. A period of `burst / rps` would
    // divide it by the burst (and held a host declared at one request a
    // second, burst four, to one every four seconds in production).
    let period = Duration::from_secs_f64(1.0 / rps.max(0.001)).max(Duration::from_millis(1));
    let one = std::num::NonZeroU32::new(1).unwrap_or(std::num::NonZeroU32::MIN);
    let quota = Quota::with_period(period).unwrap_or_else(|| Quota::per_second(one));
    let quota = quota.allow_burst(std::num::NonZeroU32::new(burst).unwrap_or(one));
    RateLimiter::direct_with_clock(quota, SystemClock)
}

/// The table of hosts being governed.
pub(crate) struct Governance {
    hosts: RwLock<HashMap<String, Arc<HostGovernor>>>,
    default_rps: f64,
    default_concurrency: u32,
    breaker_failures: u32,
    breaker_cooldown: Duration,
}

impl Governance {
    #[must_use]
    pub fn new(
        default_rps: f64,
        default_concurrency: u32,
        breaker_failures: u32,
        breaker_cooldown: Duration,
    ) -> Self {
        Self {
            hosts: RwLock::new(HashMap::new()),
            default_rps: default_rps.max(0.001),
            default_concurrency: default_concurrency.max(1),
            breaker_failures: breaker_failures.max(1),
            breaker_cooldown,
        }
    }

    fn get_or_create(&self, key: &str) -> Arc<HostGovernor> {
        let mut hosts = self
            .hosts
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        hosts
            .entry(key.to_string())
            .or_insert_with(|| {
                let gov = HostGovernor::new(key, self.default_rps, self.default_concurrency);
                let breaker = Breaker::new(self.breaker_failures, self.breaker_cooldown);
                *gov.breaker
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = breaker;
                Arc::new(gov)
            })
            .clone()
    }

    /// Applies explicit host limits (creating the entry when needed).
    pub fn set_limits(&self, key: &str, rps: f64, max_concurrent: u32) {
        let gov = self.get_or_create(key);
        {
            let mut rate = gov
                .rate
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            rate.configured_rps = rps.max(0.001);
            rate.rate = rps.max(0.001);
            let burst = max_concurrent.max(1);
            if burst == rate.burst {
                rate.rebuild_limiter();
            } else {
                rate.burst = burst;
                rate.rebuild_limiter();
            }
        }
        *gov.semaphore
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Arc::new(Semaphore::new(
            usize::try_from(max_concurrent.max(1)).unwrap_or(usize::MAX),
        ));
    }

    /// Fast admission (breaker, pause, GCRA). Fails immediately when any
    /// check refuses. Returns the governor to acquire a slot against.
    pub fn admit_fast(&self, key: &str) -> Result<Arc<HostGovernor>> {
        let gov = self.get_or_create(key);
        gov.admit_fast().map(|()| gov)
    }

    /// The governor for `key` without admitting (pause/pushback bookkeeping).
    pub fn governor(&self, key: &str) -> Arc<HostGovernor> {
        self.get_or_create(key)
    }

    /// Awaits a concurrency slot (bounded by the caller's select).
    ///
    /// # Errors
    /// [`Error::Cancelled`] when the semaphore is closed (shutdown).
    pub async fn acquire(&self, gov: Arc<HostGovernor>) -> Result<HostPermit> {
        gov.in_flight.fetch_add(1, Ordering::Relaxed);
        let sem = gov
            .semaphore
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Ok(permit) = sem.acquire_owned().await {
            Ok(HostPermit {
                gov,
                _permit: permit,
            })
        } else {
            gov.in_flight.fetch_sub(1, Ordering::Relaxed);
            Err(Error::Cancelled)
        }
    }

    /// Per-host snapshots for the admin UI.
    #[must_use]
    pub fn host_states(&self) -> Vec<HostSnapshot> {
        let hosts = self
            .hosts
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut out: Vec<HostSnapshot> = hosts
            .values()
            .map(|gov| {
                let rate = gov
                    .rate
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let breaker = gov
                    .breaker
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                HostSnapshot {
                    key: gov.key.clone(),
                    rate_rps: rate.rate,
                    max_concurrent: rate.burst,
                    in_flight: gov.in_flight.load(Ordering::Relaxed),
                    paused_for: gov.paused_for(),
                    breaker: breaker.state,
                    consecutive_failures: breaker.failures,
                }
            })
            .collect();
        out.sort_by(|a, b| a.key.cmp(&b.key));
        out
    }
}

/// Admin-UI snapshot of one host's governance.
#[derive(Debug, Clone, Serialize)]
pub struct HostSnapshot {
    /// Governance key (`host` or `host:port`).
    pub key: String,
    /// Current adaptive rate (requests per second).
    pub rate_rps: f64,
    /// Concurrency cap.
    pub max_concurrent: u32,
    /// Requests currently holding a slot.
    pub in_flight: u32,
    /// Remaining `Retry-After` pause.
    pub paused_for: Option<Duration>,
    /// Circuit breaker state.
    pub breaker: BreakerState,
    /// Consecutive transport failures.
    pub consecutive_failures: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gov() -> Arc<HostGovernor> {
        let g = HostGovernor::new("h.test", 1000.0, 4);
        let breaker = Breaker::new(3, Duration::from_millis(10));
        *g.breaker.lock().unwrap() = breaker;
        Arc::new(g)
    }

    fn slow_gov() -> Arc<HostGovernor> {
        // 1 rps with burst 4: four permits are instantly available and the
        // fifth is refused with a wait of about a second.
        Arc::new(HostGovernor::new("slow.test", 1.0, 4))
    }

    #[test]
    fn burst_does_not_divide_the_sustained_rate() {
        // 1 per second with a burst of 4: the fifth permit is about a second
        // away, not four.
        let g = slow_gov();
        for _ in 0..4 {
            assert!(g.admit_fast().is_ok());
        }
        let err = g.admit_fast().unwrap_err();
        let Error::Deferred { retry_after, .. } = err else {
            panic!("expected Deferred, got {err:?}");
        };
        let wait = retry_after.unwrap_or_default();
        assert!(wait <= Duration::from_secs(1), "wait={wait:?}");
        assert!(wait >= Duration::from_millis(500), "wait={wait:?}");

        // And at 20 per second the permits come back at 20 a second.
        let g = Arc::new(HostGovernor::new("steady.test", 20.0, 4));
        for _ in 0..4 {
            assert!(g.admit_fast().is_ok());
        }
        assert!(g.admit_fast().is_err());
        std::thread::sleep(Duration::from_millis(120));
        assert!(
            g.admit_fast().is_ok(),
            "two cells arrive in 120 ms at 20 per second, none in 200"
        );
        assert!(g.admit_fast().is_ok());
    }

    #[test]
    fn rate_limit_fails_fast_with_wait() {
        let g = slow_gov();
        for _ in 0..4 {
            assert!(g.admit_fast().is_ok());
        }
        let err = g.admit_fast().unwrap_err();
        let Error::Deferred {
            retry_after,
            reason,
        } = err
        else {
            panic!("expected Deferred, got {err:?}");
        };
        assert!(retry_after.unwrap_or_default() > Duration::ZERO);
        assert!(reason.contains("rate bucket"), "{reason}");
    }

    #[test]
    fn pause_is_reported_and_then_cleared() {
        let g = gov();
        g.pause_until(Instant::now() + Duration::from_millis(50));
        let err = g.admit_fast().unwrap_err();
        assert!(matches!(err, Error::Deferred { .. }), "{err:?}");
        std::thread::sleep(Duration::from_millis(60));
        assert!(g.admit_fast().is_ok());
    }

    #[test]
    fn breaker_opens_halfopens_and_closes() {
        let g = gov();
        for _ in 0..3 {
            g.record_failure();
        }
        assert_eq!(g_breaker_state(&g), BreakerState::Open);
        assert!(g.admit_fast().is_err());
        std::thread::sleep(Duration::from_millis(15));
        // The first admission after the cooldown is the half-open probe.
        assert!(g.admit_fast().is_ok());
        assert_eq!(g_breaker_state(&g), BreakerState::HalfOpen);
        assert!(g.admit_fast().is_err(), "second concurrent probe refused");
        g.record_success();
        assert_eq!(g_breaker_state(&g), BreakerState::Closed);
    }

    fn g_breaker_state(g: &HostGovernor) -> BreakerState {
        g.breaker.lock().unwrap().state
    }

    #[test]
    fn aimd_moves_rate_between_floor_and_configured() {
        let g = gov();
        // One pushback cuts the rate; enough successes climb back to the top.
        g.record_failure();
        let down = g.rate.read().unwrap().rate;
        assert!((down - 1000.0 * AIMD_DOWN).abs() < 1e-9, "rate={down}");
        for _ in 0..(AIMD_STREAK * 2) {
            g.record_success();
        }
        let climbed = g.rate.read().unwrap().rate;
        assert!((climbed - 1000.0).abs() < 1e-6, "rate={climbed}");
        // Failures never push the rate below the floor (configured / 8).
        for _ in 0..24 {
            g.record_failure();
        }
        let floored = g.rate.read().unwrap().rate;
        assert!((floored - 1000.0 / 8.0).abs() < 1e-6, "rate={floored}");
        assert!(floored > 0.0);
    }
}
