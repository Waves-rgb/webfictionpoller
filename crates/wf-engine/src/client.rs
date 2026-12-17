//! The typed request helper every engine uses.
//!
//! It wraps the raw [`Fetcher`] port with the behaviour all engines share:
//! conditional requests, skip-parsing-when-unchanged, deadline enforcement,
//! response classification (429 / challenge / 404 / 5xx) and charset-aware
//! decoding.

use std::borrow::Cow;
use std::future::Future;
use std::time::Duration;

use bytes::Bytes;
use http::{HeaderMap, HeaderName, HeaderValue};
use serde::de::DeserializeOwned;
use url::Url;
use wf_core::fetch::{
    Accept, CacheMode, ClientTier, FetchRequest, FetchResponse, IpPreference, ResponseOrigin,
    RouteClass, Validators, is_cloudflare_challenge,
};
use wf_core::{Error, Result};

use crate::context::Ctx;
use crate::types::{ContentState, Fetched, ListState};

/// A successful, classified response body.
#[derive(Debug, Clone)]
pub struct Doc {
    /// HTTP status.
    pub status: u16,
    /// Final URL.
    pub url: Url,
    /// Response headers.
    pub headers: HeaderMap,
    /// Body bytes.
    pub body: Bytes,
    /// Validators offered by the response.
    pub validators: Option<Validators>,
    /// Where the bytes came from.
    pub origin: ResponseOrigin,
    /// Which client tier produced it.
    pub tier: ClientTier,
    /// Lowercase hex blake3 of the body.
    pub body_hash: String,
    /// Media type without parameters, lowercase.
    pub content_type: Option<String>,
}

impl Doc {
    /// Decodes the body: UTF-8 when valid, otherwise the declared charset
    /// (falling back to a BOM detection).
    #[must_use]
    pub fn text(&self) -> Cow<'_, str> {
        if let Ok(s) = std::str::from_utf8(&self.body) {
            Cow::Borrowed(s)
        } else {
            let charset = self.charset_declared();
            let encoding = charset
                .as_deref()
                .and_then(|c| encoding_rs::Encoding::for_label(c.as_bytes()))
                .unwrap_or(encoding_rs::UTF_8);
            let (text, _, _) = encoding.decode(&self.body);
            Cow::Owned(text.into_owned())
        }
    }

    fn charset_declared(&self) -> Option<String> {
        let ct = self
            .headers
            .get(http::header::CONTENT_TYPE)?
            .to_str()
            .ok()?;
        ct.split(';').skip(1).find_map(|p| {
            let p = p.trim();
            let v = p
                .strip_prefix("charset=")
                .or_else(|| p.strip_prefix("Charset="))?;
            Some(v.trim_matches('"').to_string())
        })
    }

    /// Parses the body as an HTML document.
    #[must_use]
    pub fn html(&self) -> scraper::Html {
        let text = self.text();
        scraper::Html::parse_document(&text)
    }

    /// Parses the body as JSON.
    pub fn json<T: DeserializeOwned>(&self) -> Result<T> {
        serde_json::from_slice(&self.body).map_err(|e| Error::Parse(format!("{}: {e}", self.url)))
    }

    /// The body as an owned string (decodes when needed).
    #[must_use]
    pub fn text_owned(&self) -> String {
        self.text().into_owned()
    }

    /// `true` when the media type equals `t` exactly (parameters ignored).
    #[must_use]
    pub fn is_content_type(&self, t: &str) -> bool {
        self.content_type.as_deref() == Some(t)
    }

    /// The content state to persist for this body.
    #[must_use]
    pub fn content_state(&self) -> ContentState {
        ContentState {
            validators: self.validators.clone(),
            body_hash: Some(self.body_hash.clone()),
        }
    }
}

/// Builder for a GET through the [`Fetcher`] port.
#[must_use]
pub struct RequestBuilder<'c, 'a> {
    cx: &'c Ctx<'a>,
    url: Url,
    headers: HeaderMap,
    validators: Option<Validators>,
    body_hash: Option<String>,
    cache: CacheMode,
    route: RouteClass,
    accept: Accept,
    ip: IpPreference,
    max_bytes: usize,
    timeout: Option<Duration>,
    allow_escalation: bool,
    required: bool,
}

impl<'c, 'a> RequestBuilder<'c, 'a> {
    /// Starts a GET for `url`.
    pub fn new(cx: &'c Ctx<'a>, url: Url) -> Self {
        Self {
            cx,
            url,
            headers: HeaderMap::new(),
            validators: None,
            body_hash: None,
            cache: CacheMode::Default,
            route: RouteClass::Page,
            accept: Accept::Any,
            ip: IpPreference::Any,
            max_bytes: wf_core::fetch::DEFAULT_MAX_BODY_BYTES,
            timeout: None,
            allow_escalation: true,
            required: false,
        }
    }

    /// Adds a header (the engine's own headers win over defaults).
    pub fn header(
        mut self,
        name: impl TryInto<HeaderName>,
        value: impl TryInto<HeaderValue>,
    ) -> Self {
        if let (Ok(name), Ok(value)) = (name.try_into(), value.try_into()) {
            self.headers.insert(name, value);
        }
        self
    }

    /// Sends these validators (`If-None-Match` / `If-Modified-Since`).
    pub fn validators(mut self, v: Option<&Validators>) -> Self {
        self.validators = v.cloned().filter(|v| !v.is_empty());
        self
    }

    /// Uses the validators of a persisted list state.
    pub fn list_state(mut self, prev: Option<&ListState>) -> Self {
        self.validators = prev
            .and_then(|p| p.validators.clone())
            .filter(|v| !v.is_empty());
        self.body_hash = prev.and_then(|p| p.body_hash.clone());
        self
    }

    /// Uses the validators of a persisted content state.
    pub fn content_state(mut self, prev: Option<&ContentState>) -> Self {
        self.validators = prev
            .and_then(|p| p.validators.clone())
            .filter(|v| !v.is_empty());
        self.body_hash = prev.and_then(|p| p.body_hash.clone());
        self
    }

    /// Treats a body with this hash as unchanged (for origins without validators).
    pub fn body_hash(mut self, hash: Option<&str>) -> Self {
        self.body_hash = hash.map(ToOwned::to_owned);
        self
    }

    /// Sets the cache mode. Listing requests default to [`CacheMode::Revalidate`].
    pub fn cache(mut self, mode: CacheMode) -> Self {
        self.cache = mode;
        self
    }

    /// Marks this as a listing request: feed route, always revalidated.
    pub fn listing(mut self) -> Self {
        self.route = RouteClass::Feed;
        if self.cache == CacheMode::Default {
            self.cache = CacheMode::Revalidate;
        }
        self
    }

    pub fn route(mut self, route: RouteClass) -> Self {
        self.route = route;
        self
    }

    pub fn accept(mut self, accept: Accept) -> Self {
        self.accept = accept;
        self
    }

    pub fn ip(mut self, ip: IpPreference) -> Self {
        self.ip = ip;
        self
    }

    pub fn max_bytes(mut self, max: usize) -> Self {
        self.max_bytes = max;
        self
    }

    /// Per-request timeout (still bounded by the context deadline).
    pub fn timeout(mut self, d: Duration) -> Self {
        self.timeout = Some(d);
        self
    }

    /// Forbids moving up the escalation ladder when challenged.
    pub fn no_escalation(mut self) -> Self {
        self.allow_escalation = false;
        self
    }

    /// A body is mandatory: a 304 is turned into a forced re-request.
    pub fn required(mut self) -> Self {
        self.required = true;
        self
    }

    fn build(&self) -> FetchRequest {
        let mut req = FetchRequest::get(self.url.clone())
            .cache(self.cache)
            .route(self.route)
            .accept(self.accept)
            .ip(self.ip)
            .max_bytes(self.max_bytes)
            .validators(self.validators.clone())
            .allow_escalation(self.allow_escalation)
            .tag(self.cx.provider.to_string());
        req.headers = self.headers.clone();
        req.timeout = self.timeout.unwrap_or(req.timeout);
        req.token = self.cx.token.clone();
        if let Some(cookies) = self.cx.cookies()
            && !req.headers.contains_key(http::header::COOKIE)
            && let Ok(value) = HeaderValue::from_str(cookies)
        {
            req.headers.insert(http::header::COOKIE, value);
        }
        req
    }

    async fn execute(&self, req: FetchRequest) -> Result<FetchResponse> {
        self.cx.check_deadline()?;
        let token = self.cx.token.clone();
        let deadline = tokio::time::Instant::from_std(self.cx.deadline);
        tokio::select! {
            r = self.cx.fetcher.fetch(req) => r,
            () = token.cancelled() => Err(Error::Cancelled),
            () = tokio::time::sleep_until(deadline) => {
                Err(Error::Timeout(format!(": {}", self.url)))
            }
        }
    }

    /// Sends the request; `Ok(None)` means "nothing changed".
    async fn send_inner(mut self) -> Result<Option<Doc>> {
        if self.required {
            self.validators = None;
        }
        let req = self.build();
        let url = req.url.clone();
        let resp = self.execute(req).await?;
        let resp = classify(resp, &url)?;
        // A listing, or anything that insists on a body, is a statement about
        // now. When the site did not answer and the pipeline offers the last
        // good copy instead, that copy is not one: an old feed taken for a
        // fresh answer would record an outage as "checked, nothing new".
        // Reading a chapter is different — its text does not change with the
        // hour — so there the copy is served, marked stale in `Doc::origin`.
        if resp.origin == ResponseOrigin::Stale && (self.required || self.route == RouteClass::Feed)
        {
            return Err(Error::Network(format!(
                "{url}: the site did not answer (the last good copy is stale and was not used)"
            )));
        }
        if resp.is_not_modified() {
            return Ok(None);
        }
        let doc = to_doc(resp);
        if self.body_hash.as_deref() == Some(doc.body_hash.as_str()) {
            return Ok(None);
        }
        Ok(Some(doc))
    }

    /// Sends the request. Returns [`Fetched::NotModified`] on a 304 or when the
    /// body hash equals the one given.
    pub async fn send(self) -> Result<Fetched<Doc>> {
        Ok(self
            .send_inner()
            .await?
            .map_or(Fetched::NotModified, Fetched::Modified))
    }

    /// Sends the request and insists on a body.
    pub async fn send_doc(self) -> Result<Doc> {
        let url = self.url.clone();
        self.required()
            .send_inner()
            .await?
            .ok_or_else(|| Error::UnexpectedContent {
                url: url.to_string(),
                reason: "origin answered 304 to a request that carries no validator".into(),
            })
    }
}

/// Maps non-success responses onto typed errors. 2xx and 304 pass through.
pub fn classify(resp: FetchResponse, requested: &Url) -> Result<FetchResponse> {
    let status = resp.status;
    if status == 304 || resp.is_success() {
        return Ok(resp);
    }
    let url = requested.to_string();
    if status == 429 {
        return Err(Error::RateLimited {
            retry_after: resp.retry_after,
        });
    }
    if is_cloudflare_challenge(status, &resp.headers, &resp.body) {
        return Err(Error::Blocked(url));
    }
    match status {
        404 => Err(Error::NotFound(url)),
        410 => Err(Error::Gone(url)),
        401 => Err(Error::Unauthenticated(url)),
        s => Err(Error::Status { status: s, url }),
    }
}

fn to_doc(resp: FetchResponse) -> Doc {
    let FetchResponse {
        status,
        headers,
        body,
        validators,
        origin,
        final_url,
        tier,
        ..
    } = resp;
    let hash = blake3::hash(&body).to_hex().to_string();
    let content_type = headers
        .get(http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|ct| {
            ct.split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase()
        })
        .filter(|s| !s.is_empty());
    Doc {
        status,
        url: final_url,
        headers,
        body,
        validators,
        origin,
        tier,
        body_hash: hash,
        content_type,
    }
}

/// Computes the hash a [`RequestBuilder::body_hash`] compares against.
#[must_use]
pub fn body_hash(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

/// Parses a `Retry-After` header value (delay-seconds or HTTP-date).
#[must_use]
pub fn parse_retry_after(value: &str, now: wf_core::time::Timestamp) -> Option<Duration> {
    let value = value.trim();
    if let Ok(secs) = value.parse::<u64>() {
        return Some(Duration::from_secs(secs));
    }
    let at = wf_core::time::Timestamp::parse_rfc2822(value).ok()?;
    Some(at.duration_since(now))
}

/// Runs `fut` with a timeout, mapping expiry to [`Error::Timeout`].
pub async fn with_timeout<T, E>(
    d: Duration,
    label: &str,
    fut: impl Future<Output = std::result::Result<T, E>>,
) -> std::result::Result<T, E>
where
    E: From<Error>,
{
    tokio::select! {
        r = fut => r,
        () = tokio::time::sleep(d) => Err(E::from(Error::Timeout(format!(": {label}")))),
    }
}
