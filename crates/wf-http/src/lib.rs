//! `wf-http` — the outbound fetch pipeline (`wf_core::fetch::Fetcher`).
//!
//! Every outbound request goes through [`Pipeline::fetch`] as a
//! [`wf_core::fetch::FetchRequest`], in this order (DESIGN §4):
//!
//! 1. **Safety**: https only (plain http for allow-listed hosts, e.g. a
//!    `FlareSolverr` sidecar), SSRF guard on the initial URL *and every
//!    redirect hop* (manual redirects, at most 5, resolved with a cached
//!    Hickory resolver; loopback / private / link-local / multicast /
//!    unspecified addresses are rejected unless the host is allow-listed).
//! 2. **Cache**: memory LRU (moka, bodies ≤ 256 KiB), then a disk cache
//!    (redb index + content-addressed zstd body files, LRU-evicted to a size
//!    cap). Freshness follows RFC 9111/5861 via `http-cache-semantics`. The
//!    cache survives a restart.
//! 3. **Cache modes**: `Default` honours origin freshness, `Revalidate`
//!    always sends validators (a feed's `max-age` can never hide a change),
//!    `NoStore` / `ForceNetwork` / `OnlyCached` do what they say.
//! 4. **Conditional GET**: `If-None-Match` / `If-Modified-Since` from the
//!    request and/or the cache entry; a 304 serves the cached body with
//!    `origin = Revalidated`; a 304 with no cached copy is retried as a
//!    forced network request.
//! 5. **Coalescing**: identical in-flight requests share one network call.
//! 6. **Host governance**: GCRA rate limit (governor), concurrency
//!    semaphore, circuit breaker, and a `not_before` pause from
//!    `Retry-After`. A violating request was not attempted and fails
//!    immediately with [`wf_core::Error::Deferred`] — nothing ever sleeps
//!    inside the pipeline, and nothing is recorded against the resource.
//!    (A 429 from the site is [`wf_core::Error::RateLimited`].) Rates adapt
//!    AIMD between a floor and the configured rate.
//! 7. **Escalation ladder**, sticky per `(host, route class)` and persisted:
//!    `Plain` (reqwest) → `BrowserProfile` (wreq, feature `impersonate`) →
//!    `BrowserSession` (stored cookies + user agent) → `Solver`
//!    (`FlareSolverr`). A solver's session is stored and reused; tiers step
//!    down after a streak of successes. One solve is in flight at a time,
//!    across every host: the sidecar runs a browser, and a queue of solves
//!    is a queue of browsers.
//! 8. **Retry**: jittered exponential backoff (backon) for transport errors,
//!    timeouts and 5xx only, bounded by the request timeout and token.
//! 9. **Deadlines and cancellation**: `req.timeout` and `req.token` are
//!    honoured at every await.
//!
//! Bodies are capped at `req.max_bytes` (over the cap is
//! [`wf_core::Error::UnexpectedContent`]).
//!
//! ```no_run
//! use wf_core::fetch::{CacheMode, FetchRequest, Fetcher};
//! use wf_http::{HttpConfig, Pipeline};
//!
//! # async fn demo() -> wf_core::Result<()> {
//! let pipeline = Pipeline::open(
//!     HttpConfig::new("/var/lib/wfp/http-cache").allow_private_host("127.0.0.1"),
//! )
//! .await?;
//! let resp = pipeline
//!     .fetch(FetchRequest::get("https://www.royalroad.com/syndication/21220")
//!         .cache(CacheMode::Revalidate)
//!         .tag("royalroad"))
//!     .await?;
//! # Ok(())
//! # }
//! ```

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod cache;
pub mod config;
pub mod governance;
pub mod ladder;
pub mod metrics;
pub mod pipeline;
pub mod safety;
#[cfg(test)]
mod tests;
pub mod transport;
pub mod transports;

use std::collections::BTreeMap;
use std::time::Duration;

use serde::Serialize;
use wf_core::fetch::ClientTier;

pub use config::{DEFAULT_USER_AGENT, HttpConfig};
pub use governance::BreakerState;
pub use metrics::TagState;
pub use pipeline::{Pipeline, gov_key, parse_retry_after};
pub use transport::{SolvedSession, Transport, TransportRequest, TransportResponse};

/// One host's governance and ladder state, for the admin UI.
#[derive(Debug, Clone, Serialize)]
pub struct HostState {
    /// Governance key (`host`, or `host:port` on non-default ports).
    pub host: String,
    /// Sticky ladder tier per route class.
    pub tier_by_class: BTreeMap<String, ClientTier>,
    /// Current adaptive rate (requests per second).
    pub rate_rps: f64,
    /// Concurrency cap.
    pub max_concurrent: u32,
    /// Requests currently holding a concurrency slot.
    pub in_flight: u32,
    /// Remaining `Retry-After` pause.
    pub paused_for: Option<Duration>,
    /// Circuit breaker state.
    pub breaker: BreakerState,
    /// Consecutive transport failures.
    pub consecutive_failures: u32,
    /// Per-tag counters.
    pub tags: BTreeMap<String, TagState>,
}

/// Cache statistics for the admin UI.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct CacheStats {
    /// Disk index entries.
    pub entries: u64,
    /// Uncompressed bytes held on disk (under the size cap).
    pub bytes: u64,
    /// Cache lookups answered from memory or disk.
    pub hits: u64,
    /// Cache lookups that missed.
    pub misses: u64,
}
