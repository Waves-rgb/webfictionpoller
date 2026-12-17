//! Test kit: a fixture-backed [`Fetcher`] and a loader for recorded responses.
//!
//! Engine tests never touch the network. They register canned responses on a
//! [`FixtureFetcher`] and assert on what the engine parsed *and* on what the
//! engine requested (validators sent, cache mode used).
//!
//! Recorded responses live on disk as a pair:
//! `<name>.meta.json` — `{"url": "...", "status": 200, "headers": {"etag": "..."}}`
//! `<name>.body` or `<name>.body.zst` — the raw body (compress large ones).

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use async_trait::async_trait;
use bytes::Bytes;
use http::{HeaderMap, HeaderName, HeaderValue};
use url::Url;
use wf_core::fetch::{
    CacheMode, ClientTier, FetchRequest, FetchResponse, FetchStats, Fetcher, ResponseOrigin,
    RouteClass, Timings, Validators,
};
use wf_core::{Error, Result};

/// A canned response for one exact URL.
#[derive(Debug, Clone)]
pub struct Route {
    /// The exact request URL this answers.
    pub url: Url,
    /// Status code.
    pub status: u16,
    /// Response headers.
    pub headers: HeaderMap,
    /// Body.
    pub body: Bytes,
}

impl Route {
    /// A route for `url`.
    ///
    /// `headers` are `(name, value)` pairs; include `etag` and/or
    /// `last-modified` to let the fetcher answer conditional requests with 304.
    #[must_use]
    pub fn new(url: &str, status: u16, headers: &[(&str, &str)], body: impl Into<Bytes>) -> Self {
        let mut map = HeaderMap::new();
        for (k, v) in headers {
            if let (Ok(name), Ok(value)) = (
                http::HeaderName::from_bytes(k.as_bytes()),
                HeaderValue::from_str(v),
            ) {
                map.insert(name, value);
            }
        }
        Self {
            url: wf_core::fetch::parse_url_or_blank(url),
            status,
            headers: map,
            body: body.into(),
        }
    }
}

/// What the fixture fetcher was asked.
#[derive(Debug, Clone)]
pub struct Recorded {
    /// The request URL.
    pub url: Url,
    /// Validators the engine sent.
    pub validators: Option<Validators>,
    /// Cache mode the engine chose.
    pub cache: CacheMode,
    /// Route class the engine chose.
    pub route: RouteClass,
    /// `Cookie` header the engine sent, if any.
    pub cookie: Option<String>,
    /// All request headers.
    pub headers: HeaderMap,
}

/// An in-memory [`Fetcher`] that answers from canned routes and honours
/// conditional requests the way a real origin + cache would.
#[derive(Default)]
pub struct FixtureFetcher {
    routes: Vec<Route>,
    log: Mutex<Vec<Recorded>>,
}

impl FixtureFetcher {
    /// An empty fetcher.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Answers `url` with a canned response. Later routes win over earlier ones.
    #[must_use]
    pub fn with(
        mut self,
        url: &str,
        status: u16,
        headers: &[(&str, &str)],
        body: impl Into<Bytes>,
    ) -> Self {
        self.routes.push(Route::new(url, status, headers, body));
        self
    }

    /// Adds a loaded fixture.
    #[must_use]
    pub fn with_fixture(mut self, fixture: Fixture) -> Self {
        self.routes.push(Route {
            url: fixture.url,
            status: fixture.status,
            headers: fixture.headers,
            body: fixture.body,
        });
        self
    }

    /// Every request made so far, in order.
    #[must_use]
    pub fn requests(&self) -> Vec<Recorded> {
        self.log.lock().map(|l| l.clone()).unwrap_or_default()
    }

    /// How many requests were made.
    #[must_use]
    pub fn request_count(&self) -> usize {
        self.log.lock().map_or(0, |l| l.len())
    }

    /// The first request whose URL starts with `prefix`.
    #[must_use]
    pub fn request_to(&self, prefix: &str) -> Option<Recorded> {
        self.requests()
            .into_iter()
            .find(|r| r.url.as_str().starts_with(prefix))
    }
}

fn header_opt(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(ToOwned::to_owned)
}

#[async_trait]
impl Fetcher for FixtureFetcher {
    async fn fetch(&self, req: FetchRequest) -> Result<FetchResponse> {
        self.log
            .lock()
            .map(|mut l| {
                l.push(Recorded {
                    url: req.url.clone(),
                    validators: req.validators.clone(),
                    cache: req.cache,
                    route: req.route,
                    cookie: header_opt(&req.headers, "cookie"),
                    headers: req.headers.clone(),
                });
            })
            .ok();

        let route = self
            .routes
            .iter()
            .rev()
            .find(|r| r.url == req.url)
            .ok_or_else(|| Error::NotFound(format!("no fixture for {}", req.url)))?;

        let etag = header_opt(&route.headers, "etag");
        let last_modified = header_opt(&route.headers, "last-modified");
        let cache_allowed = !matches!(req.cache, CacheMode::NoStore | CacheMode::ForceNetwork);
        let conditional_hit = cache_allowed
            && req.validators.as_ref().is_some_and(|v| {
                v.etag.is_some() && v.etag == etag
                    || v.last_modified.is_some() && v.last_modified == last_modified
            });

        if conditional_hit {
            let mut headers = HeaderMap::new();
            if let Some(e) = &etag
                && let Ok(value) = HeaderValue::from_str(e)
            {
                headers.insert(http::header::ETAG, value);
            }
            if let Some(m) = &last_modified
                && let Ok(value) = HeaderValue::from_str(m)
            {
                headers.insert(http::header::LAST_MODIFIED, value);
            }
            return Ok(FetchResponse {
                status: 304,
                headers,
                body: Bytes::new(),
                validators: req.validators.clone(),
                origin: ResponseOrigin::Revalidated,
                final_url: req.url,
                http_version: Some(http::Version::HTTP_2),
                tier: ClientTier::Plain,
                timings: Timings::default(),
                retry_after: None,
            });
        }

        let retry_after = if route.status == 429 {
            header_opt(&route.headers, "retry-after")
                .and_then(|v| v.trim().parse::<u64>().ok())
                .map(std::time::Duration::from_secs)
        } else {
            None
        };
        Ok(FetchResponse {
            status: route.status,
            headers: route.headers.clone(),
            body: route.body.clone(),
            validators: Some(Validators::from_headers(&route.headers)),
            origin: ResponseOrigin::Network,
            final_url: req.url,
            http_version: Some(http::Version::HTTP_2),
            tier: ClientTier::Plain,
            timings: Timings::default(),
            retry_after,
        })
    }

    async fn invalidate(&self, _url: &Url) -> Result<()> {
        Ok(())
    }

    fn stats(&self) -> FetchStats {
        FetchStats {
            requests: u64::try_from(self.request_count()).unwrap_or(u64::MAX),
            ..FetchStats::default()
        }
    }
}

/// A recorded response loaded from disk.
#[derive(Debug, Clone)]
pub struct Fixture {
    /// The URL that was recorded.
    pub url: Url,
    /// Status code.
    pub status: u16,
    /// Response headers.
    pub headers: HeaderMap,
    /// Body bytes.
    pub body: Bytes,
}

/// Loads `<dir>/<name>.meta.json` and its body (`<name>.body` or
/// `<name>.body.zst`).
pub fn load_fixture(dir: &Path, name: &str) -> Result<Fixture> {
    let meta_path = dir.join(format!("{name}.meta.json"));
    let meta: serde_json::Value = serde_json::from_slice(
        &std::fs::read(&meta_path)
            .map_err(|e| Error::Io(format!("{}: {e}", meta_path.display())))?,
    )
    .map_err(|e| Error::Parse(format!("{}: {e}", meta_path.display())))?;
    let url = Url::parse(meta["url"].as_str().unwrap_or_default())
        .map_err(|e| Error::Parse(e.to_string()))?;
    let status = u16::try_from(meta["status"].as_u64().unwrap_or(200)).unwrap_or(200);
    let mut headers = HeaderMap::new();
    match &meta["headers"] {
        serde_json::Value::Object(map) => {
            for (k, v) in map {
                if let Some(v) = v.as_str()
                    && let (Ok(name), Ok(value)) = (
                        HeaderName::from_bytes(k.as_bytes()),
                        HeaderValue::from_str(v),
                    )
                {
                    headers.insert(name, value);
                }
            }
        }
        serde_json::Value::Array(pairs) => {
            for pair in pairs {
                if let (Some(k), Some(v)) = (pair[0].as_str(), pair[1].as_str())
                    && let (Ok(name), Ok(value)) = (
                        HeaderName::from_bytes(k.as_bytes()),
                        HeaderValue::from_str(v),
                    )
                {
                    headers.insert(name, value);
                }
            }
        }
        _ => {}
    }
    let plain = dir.join(format!("{name}.body"));
    let packed = dir.join(format!("{name}.body.zst"));
    let body = if plain.is_file() {
        std::fs::read(&plain).map_err(|e| Error::Io(format!("{}: {e}", plain.display())))?
    } else if packed.is_file() {
        let file = std::fs::File::open(&packed)
            .map_err(|e| Error::Io(format!("{}: {e}", packed.display())))?;
        let mut decoder =
            zstd::Decoder::new(file).map_err(|e| Error::Parse(format!("zstd: {e}")))?;
        let mut out = Vec::new();
        decoder
            .read_to_end(&mut out)
            .map_err(|e| Error::Parse(format!("zstd: {e}")))?;
        out
    } else {
        return Err(Error::NotFound(format!(
            "no body for fixture {name} in {}",
            dir.display()
        )));
    };
    Ok(Fixture {
        url,
        status,
        headers,
        body: Bytes::from(body),
    })
}

/// Resolves a fixtures directory relative to the calling crate.
///
/// `fixture_dir!()` → `<crate>/fixtures`.
#[macro_export]
macro_rules! fixture_dir {
    () => {
        ::std::path::Path::new(::std::env!("CARGO_MANIFEST_DIR")).join("fixtures")
    };
}

/// Compresses `body` (when `compress`) and writes the `(meta, body)` pair to `dir`.
pub fn write_fixture(
    dir: &Path,
    name: &str,
    url: &str,
    status: u16,
    headers: &[(&str, &str)],
    body: &[u8],
    compress: bool,
) -> Result<PathBuf> {
    std::fs::create_dir_all(dir).map_err(|e| Error::Io(e.to_string()))?;
    let mut map = serde_json::Map::new();
    map.insert("url".into(), serde_json::Value::String(url.to_string()));
    map.insert("status".into(), serde_json::Value::from(status));
    map.insert(
        "headers".into(),
        serde_json::Value::Object(
            headers
                .iter()
                .map(|(k, v)| {
                    (
                        (*k).to_string(),
                        serde_json::Value::String((*v).to_string()),
                    )
                })
                .collect(),
        ),
    );
    std::fs::write(
        dir.join(format!("{name}.meta.json")),
        serde_json::to_vec_pretty(&serde_json::Value::Object(map))?,
    )
    .map_err(|e| Error::Io(e.to_string()))?;
    let body_path = if compress {
        let p = dir.join(format!("{name}.body.zst"));
        std::fs::write(&p, zstd::encode_all(body, 19)?).map_err(|e| Error::Io(e.to_string()))?;
        p
    } else {
        let p = dir.join(format!("{name}.body"));
        std::fs::write(&p, body).map_err(|e| Error::Io(e.to_string()))?;
        p
    };
    Ok(body_path)
}
