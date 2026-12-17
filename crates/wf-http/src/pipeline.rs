//! The fetch pipeline: safety → cache → coalescing → governance → transport
//! (escalation ladder) → classify → retry → store.
//!
//! Order per DESIGN §4. The [`Pipeline`] implements
//! [`wf_core::fetch::Fetcher`]. Everything above the transports lives here;
//! the transports themselves live in [`crate::transport`] and
//! [`crate::transports`].

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use crate::HostState;
use backon::{ExponentialBuilder, Retryable};
use bytes::Bytes;
use http::HeaderMap;
use tokio::sync::watch;
use url::Url;
use wf_core::fetch::{
    Accept, CacheMode, ClientTier, FetchRequest, FetchResponse, FetchStats, Fetcher, IpPreference,
    ResponseOrigin, RouteClass, Timings, Validators, is_cloudflare_challenge,
};
use wf_core::time::Timestamp;
use wf_core::{Error, Result};

use crate::cache::{Cache, CacheLayer, CacheMeta, CachedResponse, micros_now};
use crate::config::{HttpConfig, MAX_REDIRECTS};
use crate::governance::Governance;
use crate::ladder::{BrowserSession, Ladder, class_key};
use crate::metrics::Metrics;
use crate::safety::Safety;
use crate::transport::{
    SolvedSession, Transport, TransportRequest, TransportResponse, get_following_redirects,
};
#[cfg(feature = "impersonate")]
use crate::transports::WreqTransport;
use crate::transports::{FlareSolverrTransport, ReqwestTransport, install_crypto_provider};

/// Backoff bounds for the retry loop (jittered exponential, backon).
const RETRY_MIN_DELAY: Duration = Duration::from_millis(200);
const RETRY_MAX_DELAY: Duration = Duration::from_secs(8);

/// How long work refused because fetching is off waits before it asks again.
const FETCHING_OFF_RETRY: Duration = Duration::from_mins(15);

/// The set of transports backing the tiers.
pub(crate) struct TransportSet {
    pub(crate) plain: Arc<dyn Transport>,
    pub(crate) browser: Option<Arc<dyn Transport>>,
    pub(crate) solver: Option<Arc<dyn Transport>>,
}

/// One outcome of a network phase, shared with coalesced waiters.
#[derive(Debug, Clone)]
pub(crate) struct NetOutcome {
    pub(crate) status: u16,
    pub(crate) headers: HeaderMap,
    pub(crate) body: Bytes,
    pub(crate) final_url: Url,
    pub(crate) version: Option<http::Version>,
    pub(crate) tier: ClientTier,
    pub(crate) timings: Timings,
    pub(crate) session: Option<SolvedSession>,
}

impl NetOutcome {
    fn from_transport(resp: TransportResponse, tier: ClientTier) -> Self {
        Self {
            status: resp.status,
            headers: resp.headers,
            body: resp.body,
            final_url: resp.url,
            version: resp.version,
            tier,
            timings: Timings {
                dns: None,
                connect: None,
                tls: None,
                first_byte: resp.first_byte,
                total: Some(resp.total),
            },
            session: resp.session,
        }
    }
}

/// What went wrong in one retry attempt.
#[derive(Debug)]
enum AttemptError {
    /// Transport-level failure: retryable with backoff.
    Transient(Error),
    /// A 5xx response: retried, but the last answer wins when the budget is out.
    Server(Box<NetOutcome>),
    /// Admission failure (rate limit, breaker, missing transport): never
    /// retried inside the pipeline.
    Final(Error),
}

/// The leader's outcome as shared with coalesced waiters.
type SharedOutcome = Arc<std::result::Result<NetOutcome, Error>>;
/// The watch receiver every waiter holds.
type InflightRx = watch::Receiver<Option<SharedOutcome>>;

/// Context for one network phase (one URL, possibly several hops and tiers).
#[derive(Debug, Clone)]
struct NetworkCtx {
    url: Url,
    host_key: String,
    host_name: String,
    class: RouteClass,
    tag: String,
    /// The request's own headers (raw; defaults are added per tier).
    raw_headers: HeaderMap,
    accept: Accept,
    conditional: Option<Validators>,
    ip: IpPreference,
    max_bytes: usize,
    deadline: Instant,
    token: tokio_util::sync::CancellationToken,
    allow_escalation: bool,
    /// Resolved addresses when the host is pinned to IPv4.
    resolve: Vec<SocketAddr>,
}

/// Shared pipeline internals, so in-flight tasks can outlive the caller.
pub(crate) struct Inner {
    pub(crate) cfg: HttpConfig,
    pub(crate) cache: Cache,
    pub(crate) gov: Governance,
    pub(crate) ladder: Ladder,
    pub(crate) safety: std::sync::RwLock<Arc<Safety>>,
    pub(crate) transports: TransportSet,
    pub(crate) metrics: Metrics,
    pub(crate) inflight: Inflight,
    /// Held by the one solve in flight, whichever host or job asked for it.
    pub(crate) solver_gate: Arc<tokio::sync::Semaphore>,
}

/// The outbound fetch pipeline. See the crate documentation.
///
/// Clones share the same cache, governance and metrics.
#[derive(Clone)]
pub struct Pipeline {
    inner: Arc<Inner>,
}

/// The governance key for a URL: bare host on default ports, `host:port`
/// otherwise (keeps per-port test origins independent).
#[must_use]
pub fn gov_key(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default();
    let default_port = match url.scheme() {
        "https" => url.port_or_known_default() == Some(443),
        "http" => url.port_or_known_default() == Some(80),
        _ => false,
    };
    if default_port {
        host.to_string()
    } else {
        match url.port() {
            Some(p) => format!("{host}:{p}"),
            None => host.to_string(),
        }
    }
}

/// Parses a `Retry-After` value (delay-seconds or HTTP-date).
#[must_use]
pub fn parse_retry_after(value: &str, now: Timestamp) -> Option<Duration> {
    let trimmed = value.trim();
    if let Ok(secs) = trimmed.parse::<u64>() {
        return Some(Duration::from_secs(secs));
    }
    let at = Timestamp::parse_rfc2822(trimmed).ok()?;
    Some(at.duration_since(now))
}

fn retry_after_of(headers: &HeaderMap) -> Option<Duration> {
    let value = headers.get("retry-after").and_then(|v| v.to_str().ok())?;
    parse_retry_after(value, Timestamp::now())
}

fn version_discriminant(version: Option<http::Version>) -> Option<u8> {
    version.map(|v| match v {
        http::Version::HTTP_09 => 9u8,
        http::Version::HTTP_10 => 10,
        http::Version::HTTP_11 => 11,
        http::Version::HTTP_2 => 2,
        http::Version::HTTP_3 => 3,
        _ => 0,
    })
}

fn version_from_discriminant(v: Option<u8>) -> Option<http::Version> {
    match v? {
        9 => Some(http::Version::HTTP_09),
        10 => Some(http::Version::HTTP_10),
        11 => Some(http::Version::HTTP_11),
        2 => Some(http::Version::HTTP_2),
        3 => Some(http::Version::HTTP_3),
        _ => None,
    }
}

fn headers_to_pairs(headers: &HeaderMap) -> Vec<(String, String)> {
    headers
        .iter()
        .filter_map(|(k, v)| {
            v.to_str()
                .ok()
                .map(|v| (k.as_str().to_string(), v.to_string()))
        })
        .collect()
}

/// `http::request::Parts` for a GET, for the cache-policy engine.
fn request_parts(url: &Url, headers: &HeaderMap) -> Result<http::request::Parts> {
    let uri: http::Uri = url
        .as_str()
        .parse()
        .map_err(|e| Error::InvalidInput(format!("bad URI for cache policy: {e}")))?;
    let mut builder = http::Request::builder().method(http::Method::GET).uri(uri);
    for (k, v) in headers {
        builder = builder.header(k, v);
    }
    builder
        .body(())
        .map(|r| r.into_parts().0)
        .map_err(|e| Error::InvalidInput(format!("bad request for cache policy: {e}")))
}

fn response_parts(status: u16, headers: &HeaderMap) -> http::response::Parts {
    let build = |status: u16| {
        let mut builder = http::Response::builder().status(status);
        for (k, v) in headers {
            builder = builder.header(k, v);
        }
        builder.body(())
    };
    match build(status).or_else(|_| build(502)) {
        Ok(response) => response.into_parts().0,
        // Unreachable in practice (502 with valid headers always builds).
        Err(_) => http::Response::<()>::new(()).into_parts().0,
    }
}

fn accept_string(accept: Accept) -> &'static str {
    match accept {
        Accept::Any => "*/*",
        Accept::Html => "text/html,application/xhtml+xml;q=0.9,image/avif,image/webp,*/*;q=0.8",
        Accept::Xml => {
            "application/rss+xml,application/atom+xml,application/xml,text/xml;q=0.9,*/*;q=0.8"
        }
        Accept::Json => "application/json,*/*;q=0.8",
        Accept::Image => "image/avif,image/webp,image/*,*/*;q=0.8",
        Accept::Binary => "application/octet-stream,*/*;q=0.8",
    }
}

/// `true` when `err` means the origin (or the network to it) failed — the
/// stale-if-error trigger. Pipeline-level rejections (rate limits,
/// cancellation, invalid input) are not origin failures and pass through.
fn is_origin_failure(err: &Error) -> bool {
    matches!(err, Error::Network(_) | Error::Timeout(_))
}

fn coalescing_key(key: &str, conditional: Option<&Validators>) -> String {
    let (etag, lm) = match conditional {
        Some(v) => (
            v.etag.as_deref().unwrap_or_default(),
            v.last_modified.as_deref().unwrap_or_default(),
        ),
        None => ("", ""),
    };
    format!("{key}\u{1}{etag}\u{1}{lm}")
}

impl Pipeline {
    /// Opens (or creates) the pipeline for `config`.
    ///
    /// Installs the rustls ring provider once, opens the disk cache (a second
    /// `open` on the same directory serves from disk) and loads the persisted
    /// escalation state.
    ///
    /// # Errors
    /// Cache open failures or transport construction failures.
    pub async fn open(config: HttpConfig) -> Result<Self> {
        if config.cache_dir.as_os_str().is_empty() {
            return Err(Error::InvalidInput(
                "HttpConfig.cache_dir is required (the Default impl gives an empty path)".into(),
            ));
        }
        let transports = Self::real_transports()?;
        Self::open_with(config, transports).await
    }

    fn real_transports() -> Result<TransportSet> {
        install_crypto_provider();
        let plain = Arc::new(ReqwestTransport::new()?) as Arc<dyn Transport>;
        #[cfg(feature = "impersonate")]
        let browser = Some(Arc::new(WreqTransport::new()?) as Arc<dyn Transport>);
        #[cfg(not(feature = "impersonate"))]
        let browser = None;
        Ok(TransportSet {
            plain,
            browser,
            solver: None,
        })
    }

    /// Internal constructor with injected transports (tests).
    pub(crate) async fn open_with(config: HttpConfig, transports: TransportSet) -> Result<Self> {
        let solver = match config.flaresolverr_url.as_deref() {
            Some(url) => Some(Arc::new(FlareSolverrTransport::new(url)?) as Arc<dyn Transport>),
            // Keep an injected solver (tests) when none is configured.
            None => transports.solver,
        };
        let transports = TransportSet {
            solver,
            ..transports
        };

        let cache = Cache::open(
            &config.cache_dir,
            config.cache_max_bytes,
            config.memory_cache_bytes,
        )
        .await?;
        let gov = Governance::new(
            config.rate_rps,
            config.max_concurrent,
            config.breaker_failures,
            config.breaker_cooldown,
        );
        let ladder = Ladder::load(cache.disk_handle()).await?;
        let safety = std::sync::RwLock::new(Arc::new(Safety::new(
            config.allow_plain_http_hosts.clone(),
            config.allow_private_hosts.clone(),
        )?));
        Ok(Self {
            inner: Arc::new(Inner {
                cfg: config,
                cache,
                gov,
                ladder,
                safety,
                transports,
                metrics: Metrics::new(),
                inflight: Inflight::new(),
                solver_gate: Arc::new(tokio::sync::Semaphore::new(1)),
            }),
        })
    }

    /// Sets per-host governance limits (`rps` and `max_concurrent`).
    ///
    /// `host` matches the URL host on default ports (`www.example.com`) and
    /// `host:port` otherwise.
    pub fn set_host_limits(&self, host: &str, rps: f64, max_concurrent: u32) {
        self.inner.gov.set_limits(host, rps, max_concurrent);
    }

    /// Stores a browser session (cookies + user agent) for `host`, used by the
    /// `BrowserSession` ladder tier.
    pub fn set_browser_session(&self, host: &str, cookies: &[(String, String)], user_agent: &str) {
        self.inner.ladder.set_session_mem(
            host,
            BrowserSession {
                user_agent: (!user_agent.is_empty()).then(|| user_agent.to_string()),
                cookies: cookies.to_vec(),
            },
        );
        let inner = Arc::clone(&self.inner);
        let host = host.to_string();
        tokio::spawn(async move {
            inner.ladder.persist_session(&host).await;
        });
    }

    /// Clears a host's stored browser session.
    pub fn clear_browser_session(&self, host: &str) {
        self.inner.ladder.clear_session_mem(host);
        let inner = Arc::clone(&self.inner);
        let host = host.to_string();
        tokio::spawn(async move {
            inner.ladder.persist_session(&host).await;
        });
    }

    /// Governance and ladder state per host, for the admin UI.
    #[must_use]
    pub fn host_states(&self) -> Vec<HostState> {
        self.inner
            .gov
            .host_states()
            .into_iter()
            .map(|s| {
                let key = s.key.clone();
                HostState {
                    host: key.clone(),
                    tier_by_class: self.inner.ladder.tiers_for_host(&key),
                    rate_rps: s.rate_rps,
                    max_concurrent: s.max_concurrent,
                    in_flight: s.in_flight,
                    paused_for: s.paused_for,
                    breaker: s.breaker,
                    consecutive_failures: s.consecutive_failures,
                    tags: self.inner.metrics.tag_states(&key),
                }
            })
            .collect()
    }

    /// Cache statistics (entries, bytes, hits, misses).
    #[must_use]
    pub fn cache_stats(&self) -> crate::CacheStats {
        self.inner.cache.stats()
    }
}

impl Inner {
    fn tier_chain(&self) -> Vec<ClientTier> {
        let mut chain = vec![ClientTier::Plain];
        if cfg!(feature = "impersonate") && self.cfg.enable_impersonation {
            chain.push(ClientTier::BrowserProfile);
        }
        chain.push(ClientTier::BrowserSession);
        if self.transports.solver.is_some() {
            chain.push(ClientTier::Solver);
        }
        chain
    }

    fn transport_for(&self, tier: ClientTier) -> Result<Arc<dyn Transport>> {
        match tier {
            ClientTier::Plain => Ok(Arc::clone(&self.transports.plain)),
            ClientTier::BrowserProfile | ClientTier::BrowserSession => Ok(self
                .transports
                .browser
                .clone()
                .unwrap_or_else(|| Arc::clone(&self.transports.plain))),
            ClientTier::Solver => self.transports.solver.clone().ok_or_else(|| {
                Error::Network("solver tier requested but no FlareSolverr is configured".into())
            }),
        }
    }

    /// Assembles the request headers for one tier (defaults, session cookies,
    /// conditional headers).
    #[must_use]
    fn assemble(
        &self,
        raw_headers: &HeaderMap,
        accept: Accept,
        tier: ClientTier,
        host_name: &str,
        conditional: Option<&Validators>,
    ) -> HeaderMap {
        let mut headers = raw_headers.clone();
        let set_if_absent = |headers: &mut HeaderMap, name: &'static str, value: &str| {
            if headers.get(name).is_none()
                && let Ok(v) = http::HeaderValue::from_str(value)
            {
                headers.insert(http::HeaderName::from_static(name), v);
            }
        };

        if headers.get(http::header::USER_AGENT).is_none() {
            match tier {
                // The emulation profile supplies a faithful UA.
                ClientTier::BrowserProfile => {}
                ClientTier::BrowserSession => {
                    let ua = self
                        .ladder
                        .session(host_name)
                        .and_then(|s| s.user_agent)
                        .unwrap_or_else(|| self.cfg.user_agent.clone());
                    set_if_absent(&mut headers, "user-agent", &ua);
                }
                _ => set_if_absent(&mut headers, "user-agent", &self.cfg.user_agent),
            }
        }
        set_if_absent(&mut headers, "accept", accept_string(accept));
        set_if_absent(&mut headers, "accept-language", "en-US,en;q=0.9");
        set_if_absent(&mut headers, "accept-encoding", "br, gzip, zstd");

        if tier == ClientTier::BrowserSession
            && headers.get(http::header::COOKIE).is_none()
            && let Some(cookies) = self
                .ladder
                .session(host_name)
                .and_then(|s| s.cookie_header())
            && let Ok(v) = http::HeaderValue::from_str(&cookies)
        {
            headers.insert(http::header::COOKIE, v);
        }

        if let Some(v) = conditional {
            if let Some(etag) = &v.etag
                && headers.get(http::header::IF_NONE_MATCH).is_none()
                && let Ok(value) = http::HeaderValue::from_str(etag)
            {
                headers.insert(http::header::IF_NONE_MATCH, value);
            }
            if let Some(lm) = &v.last_modified
                && headers.get(http::header::IF_MODIFIED_SINCE).is_none()
                && let Ok(value) = http::HeaderValue::from_str(lm)
            {
                headers.insert(http::header::IF_MODIFIED_SINCE, value);
            }
        }
        headers
    }

    fn cached_origin(layer: CacheLayer) -> ResponseOrigin {
        match layer {
            CacheLayer::Memory => ResponseOrigin::Memory,
            CacheLayer::Disk => ResponseOrigin::Disk,
        }
    }

    fn served_from_cache(
        entry: &CachedResponse,
        origin: ResponseOrigin,
        started: Instant,
        dns: Option<Duration>,
    ) -> Result<FetchResponse> {
        let meta = &entry.meta;
        let validators = Validators {
            etag: meta.etag.clone(),
            last_modified: meta.last_modified.clone(),
        };
        let final_url = meta
            .final_url
            .parse()
            .or_else(|_| meta.url.parse())
            .map_err(|e| Error::InvalidInput(format!("cached final_url unparsable: {e}")))?;
        Ok(FetchResponse {
            status: meta.status,
            headers: meta.header_map(),
            body: Bytes::clone(&entry.body),
            validators: (!validators.is_empty()).then_some(validators),
            origin,
            final_url,
            http_version: version_from_discriminant(meta.http_version),
            tier: tier_from_discriminant(meta.tier),
            timings: Timings {
                dns,
                connect: None,
                tls: None,
                first_byte: None,
                total: Some(started.elapsed()),
            },
            retry_after: None,
        })
    }

    fn outcome_to_fetch(outcome: &NetOutcome, origin: ResponseOrigin) -> FetchResponse {
        let validators = Validators::from_headers(&outcome.headers);
        FetchResponse {
            status: outcome.status,
            headers: outcome.headers.clone(),
            body: Bytes::clone(&outcome.body),
            validators: (!validators.is_empty()).then_some(validators),
            origin,
            final_url: outcome.final_url.clone(),
            http_version: outcome.version,
            tier: outcome.tier,
            timings: Timings {
                dns: None,
                connect: None,
                tls: None,
                first_byte: outcome.timings.first_byte,
                total: outcome.timings.total,
            },
            retry_after: matches!(outcome.status, 429 | 503)
                .then(|| retry_after_of(&outcome.headers))
                .flatten(),
        }
    }

    /// Builds the storable cache entry for a 200 (None when the policy says
    /// the response must not be stored).
    fn store_entry(
        outcome: &NetOutcome,
        url: &Url,
        req_headers: &HeaderMap,
    ) -> Option<CachedResponse> {
        let policy = http_cache_semantics::CachePolicy::new(
            &request_parts(url, req_headers).ok()?,
            &response_parts(outcome.status, &outcome.headers),
        );
        if !policy.is_storable() {
            return None;
        }
        let validators = Validators::from_headers(&outcome.headers);
        let now = micros_now();
        Some(CachedResponse {
            meta: CacheMeta {
                url: url.to_string(),
                status: outcome.status,
                headers: headers_to_pairs(&outcome.headers),
                etag: validators.etag,
                last_modified: validators.last_modified,
                body_hash: String::new(),
                body_size: 0,
                stored_at_micros: now,
                last_used_micros: now,
                tier: outcome.tier as u8,
                final_url: outcome.final_url.to_string(),
                http_version: version_discriminant(outcome.version),
                policy,
            },
            body: Bytes::clone(&outcome.body),
        })
    }

    /// The main pipeline.
    async fn run(self: &Arc<Self>, req: FetchRequest) -> Result<FetchResponse> {
        let started = Instant::now();
        let deadline = started
            .checked_add(req.timeout)
            .unwrap_or_else(Instant::now);
        let host_key = gov_key(&req.url);
        let host_name = req.url.host_str().unwrap_or_default().to_string();
        self.metrics.record_request(&host_key, &req.tag);
        let result = self
            .run_stages(&req, deadline, started, &host_key, &host_name)
            .await;
        if result.is_err() {
            self.metrics.record_error(&host_key, &req.tag);
        }
        result
    }

    #[allow(clippy::too_many_lines)] // the cache-mode ladder reads best inline
    async fn run_stages(
        self: &Arc<Self>,
        req: &FetchRequest,
        deadline: Instant,
        started: Instant,
        host_key: &str,
        host_name: &str,
    ) -> Result<FetchResponse> {
        let key = req.url.as_str().to_string();
        let now = micros_now();
        let sticky = self.ladder.current(host_name, req.route);

        // 1. Cache stage.
        if req.cache == CacheMode::OnlyCached {
            return match self.cache.lookup(&key, now).await? {
                Some((entry, layer)) => {
                    let resp =
                        Self::served_from_cache(&entry, Self::cached_origin(layer), started, None)?;
                    self.metrics
                        .record_cache_hit(host_key, &req.tag, entry.body.len());
                    Ok(resp)
                }
                None => Err(Error::NotFound(format!("no cached copy of {}", req.url))),
            };
        }

        let store_result = !matches!(req.cache, CacheMode::NoStore);
        let mut conditional: Option<Validators> = None;

        if !matches!(req.cache, CacheMode::NoStore | CacheMode::ForceNetwork) {
            let entry = self.cache.lookup(&key, now).await?;
            match req.cache {
                CacheMode::Revalidate => {
                    // Always send validators; never answer from freshness.
                    conditional = Some(explicit_or_entry(req.validators.as_ref(), entry.as_ref()));
                }
                CacheMode::Default => match req.validators.clone() {
                    Some(explicit) => conditional = Some(explicit),
                    None => {
                        if let Some((entry, layer)) = entry {
                            let headers =
                                self.assemble(&req.headers, req.accept, sticky, host_name, None);
                            let fresh = matches!(
                                entry.meta.policy.before_request(
                                    &request_parts(&req.url, &headers)?,
                                    SystemTime::now(),
                                ),
                                http_cache_semantics::BeforeRequest::Fresh(_)
                            );
                            if fresh {
                                let resp = Self::served_from_cache(
                                    &entry,
                                    Self::cached_origin(layer),
                                    started,
                                    None,
                                )?;
                                self.metrics
                                    .record_cache_hit(host_key, &req.tag, entry.body.len());
                                return Ok(resp);
                            }
                            conditional = Some(Validators {
                                etag: entry.meta.etag.clone(),
                                last_modified: entry.meta.last_modified.clone(),
                            });
                        }
                    }
                },
                CacheMode::NoStore | CacheMode::ForceNetwork | CacheMode::OnlyCached => {}
            }
        }

        // 2. Network phase (safety → coalescing → governance → ladder → retry).
        let outcome = self
            .network_phase(
                req,
                &key,
                host_key,
                host_name,
                conditional.clone(),
                deadline,
            )
            .await;
        let stale_fallback = |entry: Arc<CachedResponse>| {
            tracing::info!(url = %req.url, "serving stale after origin failure");
            self.metrics.record_stale_served();
            Self::served_from_cache(&entry, ResponseOrigin::Stale, started, None)
        };
        let outcome = match outcome {
            Ok(o) if o.status >= 500 => {
                // The origin kept failing (5xx after retries): a cached copy
                // wins, otherwise the status passes through.
                match self.cache.lookup_stale(&key).await? {
                    Some(entry) => return stale_fallback(entry),
                    None => o,
                }
            }
            Ok(o) => o,
            Err(err) if is_origin_failure(&err) => {
                // Stale-if-error: the last good copy wins when we have one.
                // (Pipeline-level rejections — rate limits, cancellation —
                // are not origin failures and pass through untouched.)
                match self.cache.lookup_stale(&key).await? {
                    Some(entry) => return stale_fallback(entry),
                    None => return Err(err),
                }
            }
            Err(err) => return Err(err),
        };

        // 3. A 304 is satisfied from the cache; without a cached copy it is
        // retried once as a forced (unconditional) network request.
        let outcome = if outcome.status == 304 {
            let entry = self.cache.lookup_stale(&key).await?;
            if let Some(entry) = entry {
                let headers = self.assemble(&req.headers, req.accept, sticky, host_name, None);
                match self
                    .revalidated_response(&entry, &outcome, &headers, started)
                    .await
                {
                    Ok(resp) => {
                        self.metrics.record_not_modified(host_key, &req.tag);
                        return Ok(resp);
                    }
                    Err(e) => {
                        tracing::warn!(url = %req.url, error = %e, "revalidation failed; forcing a full fetch");
                    }
                }
            }
            tracing::debug!(url = %req.url, "304 without a cached copy; forcing a full fetch");
            let forced = self
                .network_phase(req, &key, host_key, host_name, None, deadline)
                .await;
            match forced {
                Ok(o) => o,
                Err(err) if is_origin_failure(&err) => {
                    if let Some(entry) = self.cache.lookup_stale(&key).await? {
                        self.metrics.record_stale_served();
                        return Self::served_from_cache(
                            &entry,
                            ResponseOrigin::Stale,
                            started,
                            None,
                        );
                    }
                    return Err(err);
                }
                Err(err) => return Err(err),
            }
        } else {
            outcome
        };

        // 4. Store, host pushback and response assembly.
        if matches!(outcome.status, 429 | 503)
            && let Some(d) = retry_after_of(&outcome.headers)
        {
            let gov = self.gov.governor(host_key);
            gov.pause_until(Instant::now() + d);
            gov.signal_pushback();
            tracing::info!(host = host_key, retry_after = ?d, "host paused by Retry-After");
        }
        if outcome.status == 200 && store_result {
            let headers = self.assemble(&req.headers, req.accept, sticky, host_name, None);
            if let Some(entry) = Self::store_entry(&outcome, &req.url, &headers)
                && let Err(e) = self.cache.store(entry, now).await
            {
                tracing::warn!(url = %req.url, error = %e, "could not store cache entry");
            }
        }
        if outcome.status == 200 {
            self.metrics
                .record_downloaded(host_key, &req.tag, outcome.body.len());
        }
        Ok(Self::outcome_to_fetch(&outcome, ResponseOrigin::Network))
    }

    /// Refreshes the stored policy from a 304 and returns the cached body as a
    /// `Revalidated` response (status 304, cached body). Errors when the 304
    /// does not match the stored validator (the caller then forces a full fetch).
    async fn revalidated_response(
        &self,
        entry: &Arc<CachedResponse>,
        outcome_304: &NetOutcome,
        req_headers: &HeaderMap,
        started: Instant,
    ) -> Result<FetchResponse> {
        let req_parts = request_parts(&outcome_304.final_url, req_headers)?;
        let resp304 = response_parts(304, &outcome_304.headers);
        match entry
            .meta
            .policy
            .after_response(&req_parts, &resp304, SystemTime::now())
        {
            http_cache_semantics::AfterResponse::NotModified(policy, parts) => {
                let now = micros_now();
                let mut meta = entry.meta.clone();
                meta.policy = policy;
                meta.headers = headers_to_pairs(&parts.headers);
                let validators = Validators::from_headers(&parts.headers);
                meta.etag = validators.etag;
                meta.last_modified = validators.last_modified;
                meta.stored_at_micros = now;
                meta.last_used_micros = now;
                let updated = CachedResponse {
                    meta: meta.clone(),
                    body: Bytes::clone(&entry.body),
                };
                let mut resp =
                    Self::served_from_cache(&updated, ResponseOrigin::Revalidated, started, None)?;
                let _ = self.cache.store(updated, now).await;
                resp.status = 304;
                resp.headers = outcome_304.headers.clone();
                Ok(resp)
            }
            http_cache_semantics::AfterResponse::Modified(_, _) => {
                // A 304 that echoes no validator at all still corresponds to
                // the conditional request we just sent: treat it as a match
                // and refresh timestamps only.
                let echoes_nothing = outcome_304.headers.get(http::header::ETAG).is_none()
                    && outcome_304
                        .headers
                        .get(http::header::LAST_MODIFIED)
                        .is_none();
                if !echoes_nothing {
                    return Err(Error::Network(
                        "origin 304 does not match the stored validator".into(),
                    ));
                }
                let now = micros_now();
                let mut meta = entry.meta.clone();
                meta.stored_at_micros = now;
                meta.last_used_micros = now;
                let updated = CachedResponse {
                    meta: meta.clone(),
                    body: Bytes::clone(&entry.body),
                };
                let mut resp =
                    Self::served_from_cache(&updated, ResponseOrigin::Revalidated, started, None)?;
                resp.status = 304;
                resp.headers = outcome_304.headers.clone();
                let _ = self.cache.store(updated, now).await;
                Ok(resp)
            }
        }
    }

    /// The safety guard (tests may swap it for one with fixed DNS).
    pub(crate) fn safety(&self) -> Arc<Safety> {
        self.safety
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Safety + coalescing; returns the leader's (or shared) outcome.
    async fn network_phase(
        self: &Arc<Self>,
        req: &FetchRequest,
        key: &str,
        host_key: &str,
        host_name: &str,
        conditional: Option<Validators>,
        deadline: Instant,
    ) -> std::result::Result<NetOutcome, Error> {
        let dns_started = Instant::now();
        let safety = self.safety();
        let target = safety.check_url(&req.url, req.ip).await?;
        let dns = dns_started.elapsed();
        let resolve = if req.ip == IpPreference::V4Only {
            target.addrs
        } else {
            Vec::new()
        };

        let ctx = NetworkCtx {
            url: req.url.clone(),
            host_key: host_key.to_string(),
            host_name: host_name.to_string(),
            class: req.route,
            tag: req.tag.clone(),
            raw_headers: req.headers.clone(),
            accept: req.accept,
            conditional,
            ip: req.ip,
            max_bytes: req.max_bytes,
            deadline,
            token: req.token.clone(),
            allow_escalation: req.allow_escalation,
            resolve,
        };

        let shared = self.join_or_lead(&ctx, key).await?;
        let mut outcome = shared.as_ref().clone();
        if let Ok(o) = &mut outcome {
            o.timings.dns = Some(dns);
        }
        outcome
    }

    /// Joins an in-flight identical request or becomes its leader.
    async fn join_or_lead(
        self: &Arc<Self>,
        ctx: &NetworkCtx,
        key: &str,
    ) -> std::result::Result<SharedOutcome, Error> {
        let co_key = coalescing_key(key, ctx.conditional.as_ref());
        if let Some(rx) = self.inflight.claim(&co_key) {
            self.metrics.record_coalesced();
            return wait_shared(&rx, &ctx.token, ctx.deadline, &ctx.url).await;
        }

        let (tx, rx) = watch::channel(None);
        let rx = self.inflight.insert_if_absent(&co_key, rx);
        if tx.is_closed() {
            // Lost the registration race: an identical request is in flight.
            self.metrics.record_coalesced();
            return wait_shared(&rx, &ctx.token, ctx.deadline, &ctx.url).await;
        }

        let inner = Arc::clone(self);
        let task_ctx = ctx.clone();
        tokio::spawn(async move {
            let result = tokio::select! {
                r = inner.run_escalation(&task_ctx) => r,
                () = task_ctx.token.cancelled() => Err(Error::Cancelled),
                () = tokio::time::sleep_until(tokio::time::Instant::from_std(task_ctx.deadline)) => {
                    Err(Error::Timeout(format!(": {}", task_ctx.url)))
                }
            };
            let _ = tx.send(Some(Arc::new(result)));
            inner.inflight.remove(&co_key);
        });
        wait_shared(&rx, &ctx.token, ctx.deadline, &ctx.url).await
    }

    /// Retry + escalation ladder for one network context.
    async fn run_escalation(&self, ctx: &NetworkCtx) -> std::result::Result<NetOutcome, Error> {
        let chain = self.tier_chain();
        let sticky = self.ladder.current(&ctx.host_name, ctx.class);
        let mut idx = chain.iter().position(|t| *t == sticky).unwrap_or(0);
        loop {
            let tier = chain[idx];
            let outcome = self.attempt_with_retries(ctx, tier).await;
            let outcome = match outcome {
                Ok(o) => o,
                Err(e) => return Err(e),
            };
            let challenge =
                is_cloudflare_challenge(outcome.status, &outcome.headers, &outcome.body);
            if challenge && ctx.allow_escalation && idx + 1 < chain.len() {
                self.metrics.record_escalation(&ctx.host_key, &ctx.tag);
                idx += 1;
                tracing::info!(
                    host = %ctx.host_name,
                    class = class_key(ctx.class),
                    tier = ?chain[idx],
                    "escalating: challenge detected"
                );
                self.ladder
                    .promote(&ctx.host_name, ctx.class, chain[idx])
                    .await;
                continue;
            }
            if tier == ClientTier::Solver {
                if let Some(solved) = &outcome.session {
                    self.ladder
                        .set_session(&ctx.host_name, BrowserSession::from_solved(solved))
                        .await;
                    // Reuse the solved session next time; never re-solve per request.
                    let reuse = chain
                        .get(idx.saturating_sub(1))
                        .copied()
                        .unwrap_or(ClientTier::BrowserSession);
                    self.ladder.promote(&ctx.host_name, ctx.class, reuse).await;
                    tracing::info!(host = %ctx.host_name, "solver session stored for reuse");
                }
            } else if !challenge {
                self.ladder
                    .record_success(&ctx.host_name, ctx.class, tier, &chain)
                    .await;
            }
            return Ok(outcome);
        }
    }

    /// What an attempt needs before it may ask anything of its host. `Err`
    /// means it was not attempted: fetching is off for this instance, or the
    /// solver is busy. The permit, when there is one, is the solver slot and
    /// is held for the attempt's life.
    fn gate_attempt(
        &self,
        ctx: &NetworkCtx,
        tier: ClientTier,
    ) -> std::result::Result<Option<tokio::sync::OwnedSemaphorePermit>, AttemptError> {
        if !self.cfg.fetching {
            // Nothing leaves; the line says what would have.
            tracing::info!(
                url = %ctx.url,
                class = class_key(ctx.class),
                tag = %ctx.tag,
                tier = ?tier,
                "not fetched: fetching is off"
            );
            return Err(AttemptError::Final(Error::Deferred {
                reason: "fetching is off for this instance".into(),
                retry_after: Some(FETCHING_OFF_RETRY),
            }));
        }
        if tier != ClientTier::Solver {
            return Ok(None);
        }
        // The sidecar runs a browser. One solve at a time, across every host
        // and job: a queue of solves is a queue of browsers, and a small
        // host has room for one. Asked before admission, so a refusal costs
        // the host's rate nothing.
        match self.solver_gate.clone().try_acquire_owned() {
            Ok(permit) => Ok(Some(permit)),
            Err(_) => Err(AttemptError::Final(Error::Deferred {
                reason: "the solver is busy with another request".into(),
                retry_after: None,
            })),
        }
    }

    /// One tier's attempt with jittered exponential backoff for transport
    /// errors, timeouts and 5xx, bounded by the request deadline and token.
    async fn attempt_with_retries(
        &self,
        ctx: &NetworkCtx,
        tier: ClientTier,
    ) -> std::result::Result<NetOutcome, Error> {
        let retries = usize::try_from(self.cfg.max_retries).unwrap_or(3);
        let builder = ExponentialBuilder::default()
            .with_jitter()
            .with_min_delay(RETRY_MIN_DELAY)
            .with_max_delay(RETRY_MAX_DELAY)
            .with_max_times(retries);
        let ctx = ctx.clone();
        let inner = self;
        let attempt = || {
            let ctx = ctx.clone();
            async move {
                let _solve = inner.gate_attempt(&ctx, tier)?;
                let gov = inner
                    .gov
                    .admit_fast(&ctx.host_key)
                    .map_err(AttemptError::Final)?;
                let permit = inner
                    .gov
                    .acquire(gov.clone())
                    .await
                    .map_err(AttemptError::Final)?;

                let remaining = ctx
                    .deadline
                    .checked_duration_since(Instant::now())
                    .unwrap_or(Duration::ZERO);
                if remaining.is_zero() {
                    return Err(AttemptError::Final(Error::Timeout(format!(
                        ": {}",
                        ctx.url
                    ))));
                }
                let transport = inner.transport_for(tier).map_err(AttemptError::Final)?;
                let headers = inner.assemble(
                    &ctx.raw_headers,
                    ctx.accept,
                    tier,
                    &ctx.host_name,
                    ctx.conditional.as_ref(),
                );
                let treq = TransportRequest {
                    url: ctx.url.clone(),
                    headers,
                    timeout: remaining,
                    max_bytes: ctx.max_bytes,
                    ip: ctx.ip,
                    resolve: ctx.resolve.clone(),
                };
                let safety = inner.safety();
                let result = get_following_redirects(
                    transport.as_ref(),
                    treq,
                    safety.as_ref(),
                    ctx.ip,
                    MAX_REDIRECTS,
                )
                .await;
                match result {
                    Ok(resp) => {
                        let outcome = NetOutcome::from_transport(resp, tier);
                        if is_cloudflare_challenge(outcome.status, &outcome.headers, &outcome.body)
                        {
                            // The transport works; only the challenge blocks us.
                            permit.record_success();
                            return Ok(outcome);
                        }
                        if outcome.status >= 500 {
                            permit.record_failure();
                            return Err(AttemptError::Server(Box::new(outcome)));
                        }
                        if outcome.status == 429
                            && let Some(d) = retry_after_of(&outcome.headers)
                        {
                            gov.pause_until(Instant::now() + d);
                            gov.signal_pushback();
                        }
                        permit.record_success();
                        Ok(outcome)
                    }
                    Err(e) => {
                        permit.record_failure();
                        Err(AttemptError::Transient(e))
                    }
                }
            }
        };
        match attempt
            .retry(builder)
            .when(|e| matches!(e, AttemptError::Transient(_) | AttemptError::Server(_)))
            .await
        {
            Ok(outcome) => Ok(outcome),
            Err(AttemptError::Server(outcome)) => Ok(*outcome),
            Err(AttemptError::Transient(e) | AttemptError::Final(e)) => Err(e),
        }
    }
}

fn explicit_or_entry(
    explicit: Option<&Validators>,
    entry: Option<&(Arc<CachedResponse>, CacheLayer)>,
) -> Validators {
    if let Some(v) = explicit {
        return v.clone();
    }
    match entry {
        Some((e, _)) => Validators {
            etag: e.meta.etag.clone(),
            last_modified: e.meta.last_modified.clone(),
        },
        None => Validators::default(),
    }
}

async fn wait_shared(
    rx: &InflightRx,
    token: &tokio_util::sync::CancellationToken,
    deadline: Instant,
    url: &Url,
) -> std::result::Result<SharedOutcome, Error> {
    let mut rx = rx.clone();
    loop {
        if let Some(shared) = rx.borrow().clone() {
            return Ok(shared);
        }
        tokio::select! {
            _ = rx.changed() => {}
            () = token.cancelled() => return Err(Error::Cancelled),
            () = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)) => {
                return Err(Error::Timeout(format!(": {url}")));
            }
        }
    }
}

fn tier_from_discriminant(v: u8) -> ClientTier {
    match v {
        1 => ClientTier::BrowserProfile,
        2 => ClientTier::BrowserSession,
        3 => ClientTier::Solver,
        _ => ClientTier::Plain,
    }
}

/// Coalescing map: identical in-flight requests (same cache key) share one
/// network call.
pub(crate) struct Inflight {
    map: std::sync::Mutex<std::collections::HashMap<String, InflightRx>>,
}

impl Inflight {
    fn new() -> Self {
        Self {
            map: std::sync::Mutex::new(std::collections::HashMap::new()),
        }
    }

    fn claim(&self, key: &str) -> Option<InflightRx> {
        self.map
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(key)
            .cloned()
    }

    fn insert_if_absent(&self, key: &str, rx: InflightRx) -> InflightRx {
        self.map
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(key.to_string())
            .or_insert(rx)
            .clone()
    }

    fn remove(&self, key: &str) {
        self.map
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(key);
    }
}

#[async_trait::async_trait]
impl Fetcher for Pipeline {
    async fn fetch(&self, req: FetchRequest) -> Result<FetchResponse> {
        let inner = Arc::clone(&self.inner);
        inner.run(req).await
    }

    async fn invalidate(&self, url: &Url) -> Result<()> {
        self.inner.cache.invalidate(url.as_str()).await
    }

    fn stats(&self) -> FetchStats {
        self.inner.metrics.fetch_stats()
    }
}

#[cfg(test)]
impl Pipeline {
    /// Real transports (reqwest + wreq when built with `impersonate`) for
    /// wiremock-driven tests, leaving the solver unset.
    pub(crate) async fn with_real_transports(config: HttpConfig) -> Result<Self> {
        install_crypto_provider();
        let plain = Arc::new(ReqwestTransport::new()?) as Arc<dyn Transport>;
        #[cfg(feature = "impersonate")]
        let browser = Some(Arc::new(WreqTransport::new()?) as Arc<dyn Transport>);
        #[cfg(not(feature = "impersonate"))]
        let browser = None;
        Self::open_with(
            config,
            TransportSet {
                plain,
                browser,
                solver: None,
            },
        )
        .await
    }

    /// Swaps the safety guard (tests with fixed DNS).
    pub(crate) fn override_safety(&self, safety: Arc<Safety>) {
        *self
            .inner
            .safety
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = safety;
    }
}
