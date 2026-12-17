//! Pipeline configuration ([`HttpConfig`]).

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;

use wf_core::fetch::DEFAULT_TIMEOUT;

/// Desktop Chrome 149 user agent, proven to pass every tracked host on this
/// network (see `docs/breakdown/08-rust-spikes.md`, Spike 1).
pub const DEFAULT_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/149.0.0.0 Safari/537.36";

/// Default cache size cap (2 GiB of uncompressed bodies).
pub const DEFAULT_CACHE_MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Default memory-cache budget for small hot bodies.
pub const DEFAULT_MEMORY_CACHE_BYTES: u64 = 64 * 1024 * 1024;

/// Bodies at or below this size are kept in the memory cache.
pub const MEMORY_CACHE_MAX_BODY: usize = 256 * 1024;

/// Redirects are followed manually, at most five hops (DESIGN §4).
pub const MAX_REDIRECTS: usize = 5;

/// Outbound fetch pipeline configuration.
///
/// Construct with [`HttpConfig::new`] (which fills in safe defaults) and
/// override with the chainable setters.
#[derive(Debug, Clone)]
pub struct HttpConfig {
    /// Directory for the disk cache (redb index plus zstd body files).
    /// Required: [`Default`] fills in an empty path and [`Pipeline::open`]
    /// (`crate::Pipeline::open`) rejects it.
    pub cache_dir: PathBuf,
    /// LRU cap for the disk cache, in uncompressed body bytes.
    pub cache_max_bytes: u64,
    /// User agent used unless a request supplies its own.
    pub user_agent: String,
    /// `FlareSolverr` sidecar base URL (`http://host:8191`), if one is available.
    pub flaresolverr_url: Option<String>,
    /// Hosts for which plain `http://` is acceptable (everything else is
    /// https-only). This is where a local `FlareSolverr` sidecar is allowed.
    pub allow_plain_http_hosts: HashSet<String>,
    /// Hosts whose resolved addresses may be loopback / private / link-local
    /// (SSRF guard). Everything else must resolve to public addresses.
    pub allow_private_hosts: HashSet<String>,
    /// Timeout for requests that do not set their own.
    pub default_timeout: Duration,
    /// Retries for transport errors, timeouts and 5xx.
    pub max_retries: u32,
    /// Use the browser-profile client (wreq) on the escalation ladder. Only
    /// takes effect with the `impersonate` cargo feature.
    pub enable_impersonation: bool,
    /// Default per-host rate limit (requests per second) until
    /// [`Pipeline::set_host_limits`](crate::Pipeline::set_host_limits) says
    /// otherwise.
    pub rate_rps: f64,
    /// Default per-host concurrency cap.
    pub max_concurrent: u32,
    /// Budget of the in-memory hot-body cache.
    pub memory_cache_bytes: u64,
    /// Transport failures before a host's circuit breaker opens.
    pub breaker_failures: u32,
    /// How long an open circuit stays open before a half-open probe.
    pub breaker_cooldown: Duration,
    /// Whether a request may leave this instance at all. `false` refuses
    /// every outbound request with [`Error::Deferred`](wf_core::Error::Deferred)
    /// and logs what it would have asked for: a rehearsal of a deployment, a
    /// read-only restore, or a machine that must not reach any site.
    pub fetching: bool,
}

impl HttpConfig {
    /// A configuration with defaults for `cache_dir`.
    #[must_use]
    pub fn new(cache_dir: impl Into<PathBuf>) -> Self {
        Self {
            cache_dir: cache_dir.into(),
            cache_max_bytes: DEFAULT_CACHE_MAX_BYTES,
            user_agent: DEFAULT_USER_AGENT.to_string(),
            flaresolverr_url: None,
            allow_plain_http_hosts: HashSet::new(),
            allow_private_hosts: HashSet::new(),
            default_timeout: DEFAULT_TIMEOUT,
            max_retries: 3,
            enable_impersonation: true,
            rate_rps: 1.0,
            max_concurrent: 4,
            memory_cache_bytes: DEFAULT_MEMORY_CACHE_BYTES,
            breaker_failures: 5,
            breaker_cooldown: Duration::from_secs(30),
            fetching: true,
        }
    }

    /// Allows or refuses every outbound request (see [`HttpConfig::fetching`]).
    #[must_use]
    pub fn fetching(mut self, on: bool) -> Self {
        self.fetching = on;
        self
    }

    /// Sets the disk-cache size cap.
    #[must_use]
    pub fn cache_max_bytes(mut self, v: u64) -> Self {
        self.cache_max_bytes = v;
        self
    }

    /// Sets the user agent.
    #[must_use]
    pub fn user_agent(mut self, v: impl Into<String>) -> Self {
        self.user_agent = v.into();
        self
    }

    /// Enables a `FlareSolverr` sidecar at `url`.
    #[must_use]
    pub fn flaresolverr_url(mut self, v: impl Into<String>) -> Self {
        self.flaresolverr_url = Some(v.into());
        self
    }

    /// Allows plain `http://` for one host (match on `url.host_str()`).
    #[must_use]
    pub fn allow_plain_http_host(mut self, host: impl Into<String>) -> Self {
        self.allow_plain_http_hosts.insert(host.into());
        self
    }

    /// Allows private/loopback addresses for one host (SSRF guard exception).
    #[must_use]
    pub fn allow_private_host(mut self, host: impl Into<String>) -> Self {
        self.allow_private_hosts.insert(host.into());
        self
    }

    /// Sets the default per-request timeout.
    #[must_use]
    pub fn default_timeout(mut self, v: Duration) -> Self {
        self.default_timeout = v;
        self
    }

    /// Sets the retry budget for transport errors, timeouts and 5xx.
    #[must_use]
    pub fn max_retries(mut self, v: u32) -> Self {
        self.max_retries = v;
        self
    }

    /// Enables or disables the browser-profile tier.
    #[must_use]
    pub fn enable_impersonation(mut self, v: bool) -> Self {
        self.enable_impersonation = v;
        self
    }

    /// Sets the default per-host rate (requests per second).
    #[must_use]
    pub fn rate_rps(mut self, v: f64) -> Self {
        self.rate_rps = v.max(0.001);
        self
    }

    /// Sets the default per-host concurrency cap.
    #[must_use]
    pub fn max_concurrent(mut self, v: u32) -> Self {
        self.max_concurrent = v.max(1);
        self
    }

    /// Sets the memory-cache budget.
    #[must_use]
    pub fn memory_cache_bytes(mut self, v: u64) -> Self {
        self.memory_cache_bytes = v;
        self
    }
}

impl Default for HttpConfig {
    fn default() -> Self {
        Self::new("")
    }
}
