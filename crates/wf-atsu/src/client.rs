//! Client for the atsu.moe surfaces the sync uses.
//!
//! - [`AtsuApi`]: the official developer API at `{base}/api/v1` — `/me`,
//!   `/me/library`, `/me/history` (cursor/`hasMore` pagination) — plus two
//!   helpers: the anonymous deployment status at `{base}/api` (`buildVersion`,
//!   used by the churn watch) and the anonymous internal
//!   `/api/manga/page?id=` identity block (AniList/MAL ids + authors) used for
//!   linking.
//! - [`HttpCore`]/[`RateGate`]: one `reqwest` client (rustls **ring**
//!   provider, installed once process-wide), a governor GCRA limiter at the
//!   documented sandbox ceiling of 30 requests/minute, and a `Retry-After`
//!   pause. Both are **fail-fast**: a request that would violate the rate
//!   limit or a pause is refused with [`Error::RateLimited`] immediately —
//!   nothing sleeps a worker, the job queue reschedules.
//!
//! Status mapping: 429 → [`Error::RateLimited`] (with `retry_after`), 401 →
//! one refresh then one retry, then [`Error::Unauthenticated`], everything
//! else → [`Error::Status`]. Transport failures map to
//! [`Error::Network`]/[`Error::Timeout`].

use std::num::NonZeroU32;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant, SystemTime};

use governor::clock::SystemClock as GovernorSystemClock;
use governor::middleware::NoOpMiddleware;
use governor::state::{InMemoryState, NotKeyed};
use governor::{Quota, RateLimiter};
use reqwest::Method;
use secrecy::ExposeSecret;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use url::Url;
use wf_core::time::Timestamp;
use wf_core::{Error, Result};

use crate::config::AtsuConfig;
use crate::oauth::TokenHandle;

/// Same identification string the anonymous atsu engine uses.
const USER_AGENT: &str = "webfictionpoller/0.1 (manga chapter tracker; +https://github.com/linuxnoodle/webfictionpoller)";

/// The documented sandbox ceiling (report 04 §3.2): 30 requests per minute.
const REQUESTS_PER_MINUTE: u32 = 30;

/// Hard cap on `hasMore` pages per list (100 pages x 100 rows = 10k entries).
const MAX_PAGES: u32 = 100;

/// Rows per page for the paginated `/me/...` endpoints (documented max 100).
const PER_PAGE: u32 = 100;

/// The pause after a 429 that carries no `Retry-After`: one window of the
/// documented per-minute ceiling.
const DEFAULT_RETRY_AFTER: Duration = Duration::from_secs(60);

// ---------------------------------------------------------------------------
// rate gate
// ---------------------------------------------------------------------------

/// governor's direct GCRA limiter on the system clock.
type DirectLimiter =
    RateLimiter<NotKeyed, InMemoryState, GovernorSystemClock, NoOpMiddleware<SystemTime>>;

/// Admission control: GCRA rate limit plus a `Retry-After` pause. Fail-fast,
/// never sleeps.
#[derive(Debug)]
pub struct RateGate {
    limiter: DirectLimiter,
    not_before: StdMutex<Option<Instant>>,
}

impl RateGate {
    /// A gate at the documented 30 requests/minute ceiling.
    #[must_use]
    pub fn new() -> Self {
        // `REQUESTS_PER_MINUTE` is a nonzero constant, so both fallbacks are
        // structurally unreachable.
        let burst = NonZeroU32::new(REQUESTS_PER_MINUTE).unwrap_or(NonZeroU32::MIN);
        Self {
            limiter: RateLimiter::direct_with_clock(Quota::per_minute(burst), GovernorSystemClock),
            not_before: StdMutex::new(None),
        }
    }

    /// Admission for one request. Refuses immediately (with the wait) when
    /// the pause or the rate budget says no.
    ///
    /// # Errors
    /// [`Error::RateLimited`] with the remaining wait.
    pub fn admit(&self) -> Result<()> {
        {
            let mut slot = self
                .not_before
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(at) = *slot {
                let now = Instant::now();
                if at > now {
                    return Err(Error::RateLimited {
                        retry_after: Some(at - now),
                    });
                }
                *slot = None;
            }
        }
        self.limiter.check().map_or_else(
            |not_until| {
                Err(Error::RateLimited {
                    retry_after: Some(not_until.wait_time_from(SystemTime::now())),
                })
            },
            |()| Ok(()),
        )
    }

    /// Extends the pause to cover `until` (from a `Retry-After`).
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

impl Default for RateGate {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// HTTP core
// ---------------------------------------------------------------------------

/// Installs the rustls **ring** crypto provider once per process, tolerating
/// an already-installed provider (reqwest is built `rustls-no-provider` here).
fn install_crypto_provider() {
    static DONE: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    DONE.get_or_init(|| {
        if rustls::crypto::CryptoProvider::get_default().is_none() {
            // reqwest's `rustls-no-provider` needs a process-wide default;
            // the distro aws-lc backend lacks ML-KEM symbols on this host.
            #[allow(deprecated)]
            let provider = rustls::crypto::ring::default_provider();
            let installed = provider.install_default().is_ok();
            tracing::debug!(installed, "rustls ring crypto provider for wf-atsu");
        }
    });
}

/// The shared HTTP plumbing for every atsu.moe request (official API, token
/// endpoint, anonymous RPC and the unofficial rich path): one client, one
/// rate gate.
#[derive(Debug, Clone)]
pub struct HttpCore {
    http: reqwest::Client,
    gate: Arc<RateGate>,
}

impl HttpCore {
    /// Builds the client for a config (timeouts, UA, no redirects).
    ///
    /// # Errors
    /// [`Error::Network`] when the client cannot be built (TLS backend).
    pub fn new(config: &AtsuConfig) -> Result<Self> {
        Self::build(config, Arc::new(RateGate::new()))
    }

    /// Builds a client sharing an existing rate gate (the two paths share one
    /// 30 req/min budget).
    ///
    /// # Errors
    /// As [`HttpCore::new`].
    pub fn build(config: &AtsuConfig, gate: Arc<RateGate>) -> Result<Self> {
        install_crypto_provider();
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(USER_AGENT)
            .connect_timeout(config.connect_timeout())
            .timeout(config.request_timeout())
            .build()
            .map_err(|e| Error::Network(format!("atsu.moe HTTP client: {e}")))?;
        Ok(Self { http, gate })
    }

    /// The shared rate gate.
    #[must_use]
    pub fn gate(&self) -> &Arc<RateGate> {
        &self.gate
    }

    /// Sends one request and returns the status and body. Maps transport
    /// errors to domain errors, honours `Retry-After` on 429 by pausing the
    /// gate, and fails fast on admission.
    ///
    /// # Errors
    /// [`Error::RateLimited`] (admission refused or a 429),
    /// [`Error::Timeout`]/[`Error::Network`] on transport failures.
    pub async fn send(
        &self,
        method: reqwest::Method,
        url: &Url,
        headers: &[(reqwest::header::HeaderName, String)],
        form: Option<&[(String, String)]>,
    ) -> Result<(reqwest::StatusCode, String)> {
        self.gate.admit()?;
        let mut builder = self.http.request(method, url.clone());
        for (name, value) in headers {
            builder = builder.header(name.clone(), value.clone());
        }
        if let Some(form) = form {
            // reqwest's `form` helper needs a feature the workspace client
            // does not enable; encode the pairs by hand (url crate, same
            // encoding the OAuth spec uses).
            let mut encoded = url::form_urlencoded::Serializer::new(String::new());
            for (k, v) in form {
                encoded.append_pair(k, v);
            }
            builder = builder
                .header(
                    reqwest::header::CONTENT_TYPE,
                    "application/x-www-form-urlencoded",
                )
                .body(encoded.finish());
        }
        self.execute(builder, url).await
    }

    /// `POST` with a form body (the OAuth token endpoint).
    ///
    /// # Errors
    /// As [`HttpCore::send`].
    pub async fn send_post_form(
        &self,
        url: &Url,
        form: &[(String, String)],
    ) -> Result<(reqwest::StatusCode, String)> {
        self.send(Method::POST, url, &[], Some(form)).await
    }

    /// `POST` with a JSON body (the unofficial write-back).
    ///
    /// # Errors
    /// As [`HttpCore::send`].
    pub async fn send_post_json(
        &self,
        url: &Url,
        headers: &[(reqwest::header::HeaderName, String)],
        body: &serde_json::Value,
    ) -> Result<(reqwest::StatusCode, String)> {
        self.gate.admit()?;
        let mut builder = self.http.request(Method::POST, url.clone()).json(body);
        for (name, value) in headers {
            builder = builder.header(name.clone(), value.clone());
        }
        self.execute(builder, url).await
    }

    /// Sends a prepared request: transport errors, the 429 pause and the
    /// body read, shared by every request shape.
    async fn execute(
        &self,
        request: reqwest::RequestBuilder,
        url: &Url,
    ) -> Result<(reqwest::StatusCode, String)> {
        let response = request.send().await.map_err(|e| transport_error(&e, url))?;
        let status = response.status();
        if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
            // A 429 without `Retry-After` still means "stop": wait out one
            // window of the documented per-minute limit.
            let retry_after = response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(retry_after_duration)
                .unwrap_or(DEFAULT_RETRY_AFTER);
            self.gate.pause_until(Instant::now() + retry_after);
            tracing::warn!(
                url = url.as_str(),
                retry_after_secs = retry_after.as_secs(),
                "atsu.moe rate limited the request"
            );
            return Err(Error::RateLimited {
                retry_after: Some(retry_after),
            });
        }
        let body = response
            .text()
            .await
            .map_err(|e| transport_error(&e, url))?;
        Ok((status, body))
    }
}

/// Maps a reqwest transport error; messages carry the URL only, never
/// headers (which can hold bearer tokens or cookies).
fn transport_error(e: &reqwest::Error, url: &Url) -> Error {
    if e.is_timeout() {
        Error::Timeout(format!("{url}: {e}"))
    } else {
        Error::Network(format!("{url}: {e}"))
    }
}

/// `Retry-After`: seconds (documented form), falling back to an HTTP date.
fn retry_after_duration(value: &reqwest::header::HeaderValue) -> Option<Duration> {
    let text = value.to_str().ok()?.trim();
    if let Ok(secs) = text.parse::<u64>() {
        return Some(Duration::from_secs(secs));
    }
    let at = Timestamp::parse_rfc2822(text).ok()?;
    let delta = at.diff_micros(Timestamp::now());
    if delta <= 0 {
        None
    } else {
        Some(Duration::from_micros(delta.unsigned_abs()))
    }
}

// ---------------------------------------------------------------------------
// wire payload helpers
// ---------------------------------------------------------------------------

/// A wire timestamp that arrives either as an ISO 8601 string (official API)
/// or epoch milliseconds (internal RPC).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WireTime(pub Timestamp);

impl<'de> Deserialize<'de> for WireTime {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(d)?;
        if let Some(ms) = value.as_i64() {
            return Ok(Self(Timestamp::from_millis(ms)));
        }
        if let Some(text) = value.as_str() {
            if let Ok(ts) = Timestamp::parse_rfc3339(text) {
                return Ok(Self(ts));
            }
            if let Ok(ms) = text.trim().parse::<i64>() {
                return Ok(Self(Timestamp::from_millis(ms)));
            }
        }
        Err(serde::de::Error::custom("unrecognised timestamp shape"))
    }
}

impl Serialize for WireTime {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0.to_rfc3339())
    }
}

/// The remote library status spellings (`Reading`, `ReReading`, ...) mapped
/// onto the domain enum. `CaughtUp` has no remote equivalent, and a spelling
/// this tracker does not know maps to `None` so the caller can leave the
/// local status alone instead of guessing.
#[must_use]
pub fn map_remote_status(remote: &str) -> Option<wf_store::LibraryStatus> {
    match remote.trim().to_ascii_lowercase().as_str() {
        "rereading" | "reading" => Some(wf_store::LibraryStatus::Reading),
        "plantoread" | "plan_to_read" => Some(wf_store::LibraryStatus::PlanToRead),
        "completed" => Some(wf_store::LibraryStatus::Completed),
        "onhold" | "on_hold" => Some(wf_store::LibraryStatus::OnHold),
        "dropped" => Some(wf_store::LibraryStatus::Dropped),
        _ => None,
    }
}

/// The `Authorization` header carrying a bearer token.
fn bearer(token: &secrecy::SecretString) -> [(reqwest::header::HeaderName, String); 1] {
    [(
        reqwest::header::AUTHORIZATION,
        format!("Bearer {}", token.expose_secret()),
    )]
}

/// The `series` object shared by `/me/library` and `/me/history`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct RemoteSeries {
    /// atsu.moe series id (5-char base62).
    #[serde(default)]
    pub id: String,
    /// Title as shown on the site.
    #[serde(default)]
    pub title: String,
    /// English title, when distinct.
    #[serde(default, rename = "englishTitle")]
    pub english_title: Option<String>,
    /// Site URL, when present.
    #[serde(default)]
    pub url: Option<String>,
}

/// One chapter in `/me/history` (`chapter: {id, title, number}`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct RemoteChapter {
    /// atsu.moe chapter id (the engine's `ch_key`).
    #[serde(default)]
    pub id: String,
    /// Chapter title.
    #[serde(default)]
    pub title: String,
    /// Chapter number.
    #[serde(default)]
    pub number: Option<f64>,
}

/// One row of `GET /me/library`: a bookmark with its status.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibraryEntry {
    /// The bookmarked series.
    #[serde(default)]
    pub series: RemoteSeries,
    /// Remote status spelling (`Reading`, ...).
    #[serde(default)]
    pub status: String,
    /// When the series was added to the library.
    #[serde(default, rename = "addedAt")]
    pub added_at: Option<WireTime>,
}

/// One row of `GET /me/history`: the last chapter read per series.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryEntry {
    /// The series.
    #[serde(default)]
    pub series: RemoteSeries,
    /// The last chapter read.
    #[serde(default)]
    pub chapter: RemoteChapter,
    /// Whether the user finished that chapter (per the server's view).
    #[serde(default)]
    pub completed: bool,
    /// When the chapter was read.
    #[serde(default, rename = "readAt")]
    pub read_at: Option<WireTime>,
}

/// `GET /me` (`profile:read`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct MeProfile {
    /// atsu.moe user id (cuid2).
    #[serde(default)]
    pub id: String,
    /// Username.
    #[serde(default)]
    pub username: String,
    /// Profile URL.
    #[serde(default)]
    pub url: String,
}

/// The anonymous deployment payload of `GET /api` (churn watch).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct BuildInfo {
    /// Deployment build version; changes on every deploy.
    #[serde(default, rename = "buildVersion")]
    pub build_version: String,
    /// Deployment slot (`blue`/`green`).
    #[serde(default, rename = "deploymentSlot")]
    pub deployment_slot: String,
}

/// The cross-source identity block recovered from the anonymous internal
/// `/api/manga/page?id=` payload (report 04 §7). Used for linking when no
/// local atsu source exists yet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct RemoteIdentity {
    /// Series id.
    #[serde(default)]
    pub id: String,
    /// Title.
    #[serde(default)]
    pub title: String,
    /// English title, when distinct.
    #[serde(default, rename = "englishTitle")]
    pub english_title: Option<String>,
    /// `AniList` media id, when known.
    #[serde(default, rename = "anilistId")]
    pub anilist_id: Option<String>,
    /// `MyAnimeList` id, when known.
    #[serde(default, rename = "malId")]
    pub mal_id: Option<String>,
    /// Author names (`authors: [{name}]`).
    #[serde(default)]
    pub authors: Vec<AuthorName>,
}

/// An author entry on the manga page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct AuthorName {
    /// Display name.
    #[serde(default)]
    pub name: Option<String>,
}

impl RemoteIdentity {
    /// The first non-empty author name, if any.
    #[must_use]
    pub fn primary_author(&self) -> Option<&str> {
        self.authors
            .iter()
            .find_map(|a| a.name.as_deref().filter(|n| !n.trim().is_empty()))
    }
}

#[derive(Debug, Deserialize, Default)]
struct MangaPageEnvelope {
    #[serde(default, rename = "mangaPage")]
    manga_page: Option<RemoteIdentity>,
}

#[derive(Debug, Deserialize, Default)]
struct MeEnvelope {
    #[serde(default)]
    data: Option<MeProfile>,
}

// Option fields (no `#[serde(default)]`) so the generic parameter carries no
// spurious `Default` bound.
#[derive(Debug, Deserialize)]
struct ListEnvelope<T> {
    data: Option<Vec<T>>,
    has_more: Option<bool>,
}

impl<T> ListEnvelope<T> {
    fn into_parts(self) -> (Vec<T>, bool) {
        (
            self.data.unwrap_or_default(),
            self.has_more.unwrap_or(false),
        )
    }
}

// ---------------------------------------------------------------------------
// the official API client
// ---------------------------------------------------------------------------

/// The official developer-API client (`https://atsu.moe/api/v1`).
#[derive(Clone)]
pub struct AtsuApi {
    core: HttpCore,
    site_base: Url,
    api_base: Url,
    tokens: Arc<TokenHandle>,
}

impl std::fmt::Debug for AtsuApi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AtsuApi")
            .field("site_base", &self.site_base.as_str())
            .field("api_base", &self.api_base.as_str())
            .finish_non_exhaustive()
    }
}

impl AtsuApi {
    /// Builds the client over a shared HTTP core and a token handle.
    ///
    /// # Errors
    /// [`Error::InvalidInput`] when the configured base URL cannot host the
    /// API paths.
    pub fn new(core: HttpCore, config: &AtsuConfig, tokens: Arc<TokenHandle>) -> Result<Self> {
        Ok(Self {
            api_base: config.api_base()?,
            site_base: config.base_url.clone(),
            core,
            tokens,
        })
    }

    /// The shared HTTP core (the rich client reuses it for one shared rate
    /// budget).
    #[must_use]
    pub fn core(&self) -> &HttpCore {
        &self.core
    }

    /// `GET /api` — anonymous deployment status (churn watch).
    ///
    /// # Errors
    /// [`Error::RateLimited`], [`Error::Status`], parse errors.
    pub async fn build_info(&self) -> Result<BuildInfo> {
        let url = join(&self.site_base, "api")?;
        let value = self.get_anonymous(&url).await?;
        serde_json::from_value(value).map_err(|e| Error::parse(format!("atsu.moe /api: {e}")))
    }

    /// `GET /me` — the authorized user's profile.
    ///
    /// # Errors
    /// Rate limit / auth / status errors as documented on the type.
    pub async fn me(&self) -> Result<MeProfile> {
        let url = join(&self.api_base, "me")?;
        let value = self.get_authenticated(&url).await?;
        let envelope: MeEnvelope = serde_json::from_value(value)
            .map_err(|e| Error::parse(format!("atsu.moe /me: {e}")))?;
        envelope
            .data
            .ok_or_else(|| Error::Parse("atsu.moe /me response carries no data object".to_string()))
    }

    /// `GET /me/library` — every bookmark, status and `addedAt`, following
    /// the `hasMore` cursor.
    ///
    /// # Errors
    /// Rate limit / auth / status errors as documented on the type.
    pub async fn library(&self) -> Result<Vec<LibraryEntry>> {
        let url = join(&self.api_base, "me/library")?;
        self.collect_pages(&url).await
    }

    /// `GET /me/history` — the last chapter read per series, following the
    /// `hasMore` cursor.
    ///
    /// # Errors
    /// Rate limit / auth / status errors as documented on the type.
    pub async fn history(&self) -> Result<Vec<HistoryEntry>> {
        let url = join(&self.api_base, "me/history")?;
        self.collect_pages(&url).await
    }

    /// The anonymous identity block of a series (AniList/MAL ids, authors)
    /// from the internal RPC, used for linking. `None` when the series has no
    /// page payload (e.g. an adult series, which the official API hides).
    ///
    /// # Errors
    /// Rate limit and transport errors; a non-200 status maps to
    /// [`Error::Status`].
    pub async fn series_identity(&self, series_id: &str) -> Result<Option<RemoteIdentity>> {
        let url = join_with_query(
            &self.site_base,
            "api/manga/page",
            &[("id", series_id.to_string())],
        )?;
        let value = match self.get_anonymous(&url).await {
            Ok(value) => value,
            Err(Error::NotFound(_)) => return Ok(None),
            Err(e) => return Err(e),
        };
        let envelope: MangaPageEnvelope = serde_json::from_value(value)
            .map_err(|e| Error::parse(format!("atsu.moe /api/manga/page: {e}")))?;
        Ok(envelope.manga_page)
    }

    /// Paginates a `/me/...` list endpoint until `hasMore` is false.
    async fn collect_pages<T: DeserializeOwned>(&self, url: &Url) -> Result<Vec<T>> {
        let mut out = Vec::new();
        for page in 1..=MAX_PAGES {
            let paged = with_query(
                url,
                &[
                    ("page", page.to_string()),
                    ("perPage", PER_PAGE.to_string()),
                ],
            );
            let value = self.get_authenticated(&paged).await?;
            let envelope: ListEnvelope<T> = serde_json::from_value(value)
                .map_err(|e| Error::parse(format!("atsu.moe list response: {e}")))?;
            let (data, has_more) = envelope.into_parts();
            out.extend(data);
            if !has_more {
                return Ok(out);
            }
        }
        Err(Error::UnexpectedContent {
            url: url.to_string(),
            reason: format!("more than {MAX_PAGES} pages of data"),
        })
    }

    /// Authenticated GET with the documented 401 handling: one forced refresh
    /// (single-flight) then one retry, then `Unauthenticated`.
    async fn get_authenticated(&self, url: &Url) -> Result<serde_json::Value> {
        let observed = Timestamp::now();
        let token = self.tokens.access().await?;
        let (status, body) = self
            .core
            .send(Method::GET, url, &bearer(&token), None)
            .await?;
        if status.as_u16() != 401 {
            return finish(status, &body, url);
        }
        // The server rejected a token that may still look valid locally
        // (rotation, revocation): refresh once, then retry once with the
        // refreshed token — never with the one just refused.
        let token = self.tokens.force_refresh(observed).await?;
        let (status, body) = self
            .core
            .send(Method::GET, url, &bearer(&token), None)
            .await?;
        if status.as_u16() == 401 {
            return Err(Error::Unauthenticated(format!(
                "atsu.moe rejected the refreshed token for {url}"
            )));
        }
        finish(status, &body, url)
    }

    /// Anonymous GET (deployment status, internal RPC).
    async fn get_anonymous(&self, url: &Url) -> Result<serde_json::Value> {
        let (status, body) = self.core.send(Method::GET, url, &[], None).await?;
        finish(status, &body, url)
    }
}

/// Shared status-to-result mapping for response bodies.
fn finish(status: reqwest::StatusCode, body: &str, url: &Url) -> Result<serde_json::Value> {
    if !status.is_success() {
        if status.as_u16() == 404 {
            return Err(Error::NotFound(url.to_string()));
        }
        return Err(Error::Status {
            status: status.as_u16(),
            url: url.to_string(),
        });
    }
    serde_json::from_str(body.trim()).map_err(|e| {
        Error::Parse(format!(
            "atsu.moe response from {url} is not JSON: {}; body starts {:?}",
            e,
            truncate(body, 120)
        ))
    })
}

/// A message-safe preview of a body (no secrets expected here, but bounded).
fn truncate(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// Joins a path segment under a base, keeping the base's path prefix
/// (`Url::join` with a relative path would replace the last segment).
pub(crate) fn join(base: &Url, segment: &str) -> Result<Url> {
    let trimmed = base.as_str().trim_end_matches('/');
    let built = format!("{trimmed}/{segment}");
    Url::parse(&built).map_err(|e| Error::invalid(format!("bad atsu.moe URL: {e}")))
}

/// Joins a path and appends query pairs.
fn join_with_query(base: &Url, path: &str, params: &[(&str, String)]) -> Result<Url> {
    let mut url = join(base, path)?;
    {
        let mut q = url.query_pairs_mut();
        for (k, v) in params {
            q.append_pair(k, v);
        }
    }
    Ok(url)
}

/// Appends query pairs to an existing URL (for paginating an already-joined
/// endpoint).
fn with_query(url: &Url, params: &[(&str, String)]) -> Url {
    let mut paged = url.clone();
    {
        let mut q = paged.query_pairs_mut();
        for (k, v) in params {
            q.append_pair(k, v);
        }
    }
    paged
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_time_accepts_both_shapes() {
        let iso: WireTime =
            serde_json::from_value(serde_json::json!("2026-12-11T15:09:46.584Z")).unwrap();
        assert_eq!(
            iso.0,
            Timestamp::parse_rfc3339("2026-12-11T15:09:46.584Z").unwrap()
        );
        let ms: WireTime = serde_json::from_value(serde_json::json!(1_794_666_326_770i64)).unwrap();
        assert_eq!(ms.0, Timestamp::from_millis(1_794_666_326_770));
        let ms_str: WireTime = serde_json::from_value(serde_json::json!("1794666326770")).unwrap();
        assert_eq!(ms_str.0, Timestamp::from_millis(1_794_666_326_770));
        assert!(serde_json::from_value::<WireTime>(serde_json::json!("nope")).is_err());
    }

    #[test]
    fn remote_status_spellings_map() {
        use wf_store::LibraryStatus;
        assert_eq!(map_remote_status("Reading"), Some(LibraryStatus::Reading));
        assert_eq!(map_remote_status("ReReading"), Some(LibraryStatus::Reading));
        assert_eq!(
            map_remote_status("PlanToRead"),
            Some(LibraryStatus::PlanToRead)
        );
        assert_eq!(
            map_remote_status("Completed"),
            Some(LibraryStatus::Completed)
        );
        assert_eq!(map_remote_status("OnHold"), Some(LibraryStatus::OnHold));
        assert_eq!(map_remote_status("Dropped"), Some(LibraryStatus::Dropped));
        assert_eq!(
            map_remote_status("whatever"),
            None,
            "an unknown spelling must not be guessed"
        );
    }

    #[test]
    fn retry_after_parses_seconds_and_dates() {
        let secs = reqwest::header::HeaderValue::from_static("42");
        assert_eq!(retry_after_duration(&secs), Some(Duration::from_secs(42)));
        let past = reqwest::header::HeaderValue::from_static("Wed, 21 Oct 2015 07:28:00 GMT");
        assert_eq!(retry_after_duration(&past), None);
        assert_eq!(
            retry_after_duration(&reqwest::header::HeaderValue::from_static("junk")),
            None
        );
    }

    #[test]
    fn rate_gate_refuses_when_exhausted_and_pauses() {
        let gate = RateGate::new();
        // Drain the 30/min budget.
        let mut refused = false;
        for _ in 0..REQUESTS_PER_MINUTE {
            if gate.admit().is_err() {
                refused = true;
            }
        }
        assert!(!refused);
        assert!(gate.admit().is_err(), "31st request in the minute refused");
        gate.pause_until(Instant::now() + Duration::from_secs(5));
        let err = gate.admit().unwrap_err();
        assert!(matches!(err, Error::RateLimited { .. }), "{err:?}");
        assert!(gate.paused_for().is_some());
    }
}
