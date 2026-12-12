//! The outbound-fetch port.
//!
//! Engines never talk to the network directly. They build a [`FetchRequest`]
//! and hand it to a [`Fetcher`], which is implemented by `wf-http` (the real
//! pipeline: cache, conditional GET, coalescing, rate governance, escalation)
//! or by a test double. Keeping the port here lets engines depend only on
//! `wf-core`.

use std::sync::LazyLock;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use http::{HeaderMap, HeaderValue};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::error::Result;

/// Default cap on a response body (32 MiB): far above any feed or page, well
/// below anything that could exhaust memory.
pub const DEFAULT_MAX_BODY_BYTES: usize = 32 * 1024 * 1024;

/// Default per-request timeout when the caller does not set one.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// How the cache may be used for a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CacheMode {
    /// Honour the origin's freshness headers (RFC 9111).
    #[default]
    Default,
    /// Always send a conditional request; the cached body is used only to
    /// satisfy a 304. Polls use this so an origin `max-age` can never hide a
    /// change.
    Revalidate,
    /// Never read from and never write to the cache.
    NoStore,
    /// Skip the cache on read (force a full 200) but store the result.
    ForceNetwork,
    /// Never touch the network; an error if nothing is cached.
    OnlyCached,
}

/// What kind of resource is being fetched. The escalation ladder is sticky per
/// `(host, class)` because a host may challenge its HTML pages but not its feeds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RouteClass {
    /// A feed or listing polled for change detection.
    #[default]
    Feed,
    /// A JSON API.
    Api,
    /// An HTML page.
    Page,
    /// A search result page or endpoint.
    Search,
    /// An image.
    Image,
    /// Any other binary blob.
    Binary,
}

/// What the caller wants back; selects the `Accept` header and compression.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Accept {
    /// No preference.
    #[default]
    Any,
    /// An HTML document.
    Html,
    /// RSS / Atom / XML.
    Xml,
    /// JSON.
    Json,
    /// An image.
    Image,
    /// Opaque bytes.
    Binary,
}

/// Address-family preference; some hosts (AO3) black-hole IPv6.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum IpPreference {
    /// Either family.
    #[default]
    Any,
    /// IPv4 only.
    V4Only,
}

/// `about:blank`: the placeholder for a URL that failed to parse. Every fetch
/// pipeline rejects it as unsafe, so a bad URL can never leave the process.
static BLANK_URL: LazyLock<Url> = LazyLock::new(blank_url);

fn blank_url() -> Url {
    #[allow(clippy::expect_used)]
    let url = Url::parse("about:blank").expect("`about:blank` is a valid URL");
    url
}

/// Parses `s`, falling back to `about:blank` when it is not a valid URL.
#[must_use]
pub fn parse_url_or_blank(s: &str) -> Url {
    s.parse().unwrap_or_else(|_| BLANK_URL.clone())
}

/// Origin validators for conditional requests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Validators {
    /// Value of `ETag`.
    pub etag: Option<String>,
    /// Value of `Last-Modified`.
    pub last_modified: Option<String>,
}

impl Validators {
    /// Extracts the validators a response offers.
    #[must_use]
    pub fn from_headers(headers: &HeaderMap) -> Self {
        Self {
            etag: header_str(headers, "etag"),
            last_modified: header_str(headers, "last-modified"),
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.etag.is_none() && self.last_modified.is_none()
    }

    #[must_use]
    pub fn etag(value: impl Into<String>) -> Self {
        Self {
            etag: Some(value.into()),
            last_modified: None,
        }
    }
}

fn header_str(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

/// A single outbound GET.
#[derive(Debug, Clone)]
pub struct FetchRequest {
    /// The URL to fetch.
    pub url: Url,
    /// Extra request headers (cookies, engine-specific headers). The pipeline
    /// supplies `host`, `accept-encoding`, `user-agent` (unless overridden)
    /// and the conditional headers derived from [`validators`](Self::validators).
    pub headers: HeaderMap,
    /// Send `If-None-Match` / `If-Modified-Since`.
    pub validators: Option<Validators>,
    /// How the cache may be used.
    pub cache: CacheMode,
    /// Resource class, for stickiness of the escalation ladder.
    pub route: RouteClass,
    /// Desired representation.
    pub accept: Accept,
    /// Address-family preference.
    pub ip: IpPreference,
    /// Hard cap on the response body.
    pub max_bytes: usize,
    /// Overall timeout for this request.
    pub timeout: Duration,
    /// Cancels the request (shutdown, superseded job).
    pub token: CancellationToken,
    /// Whether the pipeline may escalate to a browser-profile client, stored
    /// browser session or solver when challenged.
    pub allow_escalation: bool,
    /// Labels the request in metrics and logs (typically the engine id).
    pub tag: String,
}

impl FetchRequest {
    /// A plain GET with default settings. A URL that fails to parse yields
    /// `about:blank`, which every pipeline rejects as unsafe.
    #[must_use]
    pub fn get(url: impl TryInto<Url>) -> Self {
        Self {
            url: url.try_into().unwrap_or_else(|_| BLANK_URL.clone()),
            headers: HeaderMap::new(),
            validators: None,
            cache: CacheMode::Default,
            route: RouteClass::Page,
            accept: Accept::Any,
            ip: IpPreference::Any,
            max_bytes: DEFAULT_MAX_BODY_BYTES,
            timeout: DEFAULT_TIMEOUT,
            token: CancellationToken::new(),
            allow_escalation: true,
            tag: String::new(),
        }
    }

    #[must_use]
    pub fn header(
        mut self,
        name: impl TryInto<http::HeaderName>,
        value: impl TryInto<HeaderValue>,
    ) -> Self {
        if let (Ok(name), Ok(value)) = (name.try_into(), value.try_into()) {
            self.headers.insert(name, value);
        }
        self
    }

    #[must_use]
    pub fn validators(mut self, v: Option<Validators>) -> Self {
        self.validators = v.filter(|v| !v.is_empty());
        self
    }

    #[must_use]
    pub fn cache(mut self, mode: CacheMode) -> Self {
        self.cache = mode;
        self
    }

    #[must_use]
    pub fn route(mut self, route: RouteClass) -> Self {
        self.route = route;
        self
    }

    #[must_use]
    pub fn accept(mut self, accept: Accept) -> Self {
        self.accept = accept;
        self
    }

    #[must_use]
    pub fn ip(mut self, ip: IpPreference) -> Self {
        self.ip = ip;
        self
    }

    #[must_use]
    pub fn max_bytes(mut self, max: usize) -> Self {
        self.max_bytes = max;
        self
    }

    #[must_use]
    pub fn timeout(mut self, d: Duration) -> Self {
        self.timeout = d;
        self
    }

    #[must_use]
    pub fn token(mut self, token: CancellationToken) -> Self {
        self.token = token;
        self
    }

    #[must_use]
    pub fn allow_escalation(mut self, allow: bool) -> Self {
        self.allow_escalation = allow;
        self
    }

    #[must_use]
    pub fn tag(mut self, tag: impl Into<String>) -> Self {
        self.tag = tag.into();
        self
    }
}

/// Where the bytes of a response came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResponseOrigin {
    /// Fresh from the origin.
    Network,
    /// Served from the in-memory cache while still fresh.
    Memory,
    /// Served from the disk cache while still fresh.
    Disk,
    /// The origin answered 304; the body came from the cache.
    Revalidated,
    /// The origin failed; a stale cached copy was served instead.
    Stale,
}

impl ResponseOrigin {
    /// `true` when the network was not contacted for the body.
    #[must_use]
    pub const fn is_cache(self) -> bool {
        matches!(self, Self::Memory | Self::Disk | Self::Revalidated)
    }

    /// `true` when no body bytes were downloaded.
    #[must_use]
    pub const fn saved_bytes(self) -> bool {
        matches!(self, Self::Memory | Self::Disk | Self::Revalidated)
    }
}

/// Which client tier produced a response.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ClientTier {
    /// The default HTTP client.
    #[default]
    Plain,
    /// A client that emulates a real browser's TLS/HTTP fingerprint.
    BrowserProfile,
    /// A client carrying a stored browser session (`cf_clearance` cookies).
    BrowserSession,
    /// A real browser solved the challenge (`FlareSolverr`).
    Solver,
}

/// Phase timings of a request, where known.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Timings {
    /// DNS resolution.
    pub dns: Option<Duration>,
    /// TCP connect.
    pub connect: Option<Duration>,
    /// TLS handshake.
    pub tls: Option<Duration>,
    /// Time to first byte.
    pub first_byte: Option<Duration>,
    /// Total.
    pub total: Option<Duration>,
}

/// The outcome of a [`Fetcher::fetch`].
#[derive(Debug, Clone)]
pub struct FetchResponse {
    /// HTTP status (304 is passed through with an empty body).
    pub status: u16,
    /// Response headers.
    pub headers: HeaderMap,
    /// Body bytes.
    pub body: Bytes,
    /// Validators the response offers, if any.
    pub validators: Option<Validators>,
    /// Where the bytes came from.
    pub origin: ResponseOrigin,
    /// Final URL after redirects.
    pub final_url: Url,
    /// Negotiated HTTP version, when known.
    pub http_version: Option<http::Version>,
    /// Which tier produced the response.
    pub tier: ClientTier,
    /// Phase timings.
    pub timings: Timings,
    /// Value of `Retry-After` on a 429/503, already parsed.
    pub retry_after: Option<Duration>,
}

impl FetchResponse {
    /// `true` for 2xx.
    #[must_use]
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// `true` for 304.
    #[must_use]
    pub fn is_not_modified(&self) -> bool {
        self.status == 304
    }

    /// Value of a response header, trimmed.
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
    }

    /// The media type of `content-type` without parameters, lowercased.
    #[must_use]
    pub fn content_type(&self) -> Option<String> {
        self.header("content-type").map(|ct| {
            ct.split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase()
        })
    }

    /// The `charset` parameter of `content-type`, if any.
    #[must_use]
    pub fn charset(&self) -> Option<String> {
        let ct = self.header("content-type")?;
        ct.split(';').skip(1).find_map(|p| {
            let p = p.trim();
            p.strip_prefix("charset=")
                .or_else(|| p.strip_prefix("Charset="))
                .map(|v| v.trim_matches('"').to_string())
        })
    }

    /// A lossy UTF-8 view of the body. Use a charset-aware decoder when the
    /// charset may not be UTF-8.
    #[must_use]
    pub fn text_lossy(&self) -> std::borrow::Cow<'_, str> {
        String::from_utf8_lossy(&self.body)
    }
}

/// Counters exposed for the admin UI and `/metrics`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FetchStats {
    /// Requests received.
    pub requests: u64,
    /// Answered from a fresh cache entry.
    pub cache_hits: u64,
    /// Origin answered 304.
    pub not_modified: u64,
    /// A stale copy was served after an origin failure.
    pub stale_served: u64,
    /// Callers waited on an identical in-flight request instead of issuing one.
    pub coalesced: u64,
    /// Requests that moved up the escalation ladder.
    pub escalations: u64,
    /// Requests answered with 429.
    pub rate_limited: u64,
    /// Requests that failed.
    pub errors: u64,
    /// Body bytes downloaded from origins.
    pub bytes_downloaded: u64,
    /// Body bytes served from cache.
    pub bytes_from_cache: u64,
}

/// Detects an anti-bot challenge interstitial. Decides from the
/// `cf-mitigated` response header first; falls back to a cheap body scan only
/// for the classic 403/503 small-page shape.
#[must_use]
pub fn is_cloudflare_challenge(status: u16, headers: &HeaderMap, body: &[u8]) -> bool {
    const NEEDLES: [&[u8]; 3] = [b"just a moment", b"/cdn-cgi/challenge-platform/", b"cf-chl"];
    if headers
        .get("cf-mitigated")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("challenge"))
    {
        return true;
    }
    if !matches!(status, 403 | 503) || body.len() > 32 * 1024 {
        return false;
    }
    let low: Vec<u8> = body.iter().map(u8::to_ascii_lowercase).collect();
    NEEDLES
        .iter()
        .any(|n| low.windows(n.len()).any(|w| w == *n))
}

/// The outbound-fetch port. See the module documentation.
#[async_trait]
pub trait Fetcher: Send + Sync {
    /// Performs the request through the full pipeline.
    async fn fetch(&self, req: FetchRequest) -> Result<FetchResponse>;

    /// Drops any cached entry for `url` (and its validators).
    async fn invalidate(&self, url: &Url) -> Result<()>;

    /// Current counters.
    fn stats(&self) -> FetchStats;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resp(status: u16, headers: &[(&str, &str)], body: &[u8]) -> FetchResponse {
        let mut h = HeaderMap::new();
        for (k, v) in headers {
            h.insert(
                http::HeaderName::from_bytes(k.as_bytes()).expect("valid header name"),
                HeaderValue::from_str(v).expect("valid header value"),
            );
        }
        let validators = Validators::from_headers(&h);
        FetchResponse {
            status,
            headers: h,
            body: Bytes::copy_from_slice(body),
            validators: Some(validators),
            origin: ResponseOrigin::Network,
            final_url: Url::parse("https://example.test/").expect("static url"),
            http_version: None,
            tier: ClientTier::Plain,
            timings: Timings::default(),
            retry_after: None,
        }
    }

    #[test]
    fn challenge_detection_prefers_header() {
        let challenged = resp(403, &[("cf-mitigated", "challenge")], b"");
        assert!(is_cloudflare_challenge(
            403,
            &challenged.headers,
            &challenged.body
        ));

        let interstitial = resp(403, &[], b"<title>Just a moment...</title>");
        assert!(is_cloudflare_challenge(
            403,
            &interstitial.headers,
            &interstitial.body
        ));

        let normal = resp(
            403,
            &[],
            b"<?xml version=\"1.0\"?><errors><error>nope</error></errors>",
        );
        assert!(!is_cloudflare_challenge(403, &normal.headers, &normal.body));
    }

    #[test]
    fn validators_and_content_type() {
        let r = resp(
            200,
            &[
                ("etag", "\"abc\""),
                ("last-modified", "Fri, 11 Dec 2026 05:52:56 GMT"),
                ("content-type", "text/html; charset=ISO-8859-1"),
            ],
            b"",
        );
        assert_eq!(
            r.validators.as_ref().map(|v| v.etag.clone()),
            Some(Some("\"abc\"".into()))
        );
        assert_eq!(r.content_type().as_deref(), Some("text/html"));
        assert_eq!(r.charset().as_deref(), Some("ISO-8859-1"));
        assert!(Validators::default().is_empty());
    }

    #[test]
    fn builder_defaults() {
        let req = FetchRequest::get("https://example.test/a")
            .cache(CacheMode::Revalidate)
            .tag("t");
        assert_eq!(req.cache, CacheMode::Revalidate);
        assert_eq!(req.tag, "t");
        assert_eq!(req.max_bytes, DEFAULT_MAX_BODY_BYTES);
        assert_eq!(req.validators(None).validators, None);
        assert!(resp(304, &[], b"").is_not_modified());
        assert!(ResponseOrigin::Revalidated.saved_bytes());
        assert!(!ResponseOrigin::Network.saved_bytes());
    }
}
