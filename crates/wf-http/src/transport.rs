//! The transport layer: one trait, a per-hop request/response pair, and the
//! manual redirect driver.
//!
//! Transports deliberately know nothing about redirects, caching, retries or
//! governance: `get` performs exactly one HTTP GET (no automatic redirects)
//! and enforces the body cap. Redirects are driven here, hop by hop, so the
//! safety guard can inspect every destination. That also keeps the ladder and
//! the cache testable against a fake transport.

use std::time::{Duration, Instant};

use async_trait::async_trait;
use bytes::Bytes;
use http::HeaderMap;
use url::Url;
use wf_core::fetch::IpPreference;
use wf_core::{Error, Result};

/// A single-hop GET request handed to a [`Transport`].
#[derive(Debug, Clone)]
pub struct TransportRequest {
    /// Absolute URL (scheme and host already safety-checked by the caller).
    pub url: Url,
    /// Full header set (UA, accept, cookies, conditional headers, ...).
    pub headers: HeaderMap,
    /// Timeout for this hop.
    pub timeout: Duration,
    /// Hard cap on the (decompressed) body.
    pub max_bytes: usize,
    /// Address-family preference.
    pub ip: IpPreference,
    /// Resolved addresses to pin the connection to, when the safety pass has
    /// already resolved the host (empty = let the transport resolve).
    pub resolve: Vec<std::net::SocketAddr>,
}

impl TransportRequest {
    /// A plain GET for `url` with the given timeout and body cap.
    #[must_use]
    pub fn new(url: Url, timeout: Duration, max_bytes: usize) -> Self {
        Self {
            url,
            headers: HeaderMap::new(),
            timeout,
            max_bytes,
            ip: IpPreference::Any,
            resolve: Vec::new(),
        }
    }
}

/// One hop's answer (no redirect following inside the transport).
#[derive(Debug, Clone)]
pub struct TransportResponse {
    /// HTTP status.
    pub status: u16,
    /// Response headers.
    pub headers: HeaderMap,
    /// Body, capped at [`TransportRequest::max_bytes`].
    pub body: Bytes,
    /// The URL this response actually came from (after any internal hop the
    /// transport could not avoid, e.g. a solver sidecar).
    pub url: Url,
    /// Negotiated HTTP version, when known.
    pub version: Option<http::Version>,
    /// Time to first byte, when measurable.
    pub first_byte: Option<Duration>,
    /// Total time of the hop.
    pub total: Duration,
    /// A browser session produced by the transport (solver sidecars return
    /// the solved cookies and user agent).
    pub session: Option<SolvedSession>,
}

/// A browser session produced by a solve (or supplied by the user).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SolvedSession {
    /// The user agent the solve used.
    pub user_agent: String,
    /// Cookies as `(name, value)` pairs.
    pub cookies: Vec<(String, String)>,
}

/// A single-tier HTTP client.
///
/// Implementations must not follow redirects themselves (`reqwest` is built
/// with `Policy::none`); the pipeline drives hops so that each destination is
/// safety-checked.
#[async_trait]
pub trait Transport: Send + Sync {
    /// Performs one GET hop.
    ///
    /// # Errors
    /// Transport failures map to [`Error::Network`] / [`Error::Timeout`];
    /// an oversized body to [`Error::UnexpectedContent`].
    async fn get(&self, req: &TransportRequest) -> Result<TransportResponse>;
}

/// Status codes that redirect.
pub(crate) fn is_redirect(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

/// Drives `transport` across up to `max_redirects` hops, safety-checking every
/// destination with the SSRF guard.
///
/// The initial URL must already be safety-checked; each `Location` hop goes
/// through [`Safety::check_url`](crate::safety::Safety::check_url) before it is
/// followed.
pub(crate) async fn get_following_redirects<T>(
    transport: &T,
    mut req: TransportRequest,
    safety: &crate::safety::Safety,
    ip: IpPreference,
    max_redirects: usize,
) -> Result<TransportResponse>
where
    T: Transport + ?Sized,
{
    let start = Instant::now();
    let first_url = req.url.clone();
    let mut hops = 0u32;
    loop {
        let resp = transport.get(&req).await?;
        if !is_redirect(resp.status) {
            return Ok(TransportResponse {
                total: start.elapsed(),
                ..resp
            });
        }
        if hops >= u32::try_from(max_redirects).unwrap_or(u32::MAX) {
            return Err(Error::Network(format!(
                "more than {max_redirects} redirects from {first_url}"
            )));
        }
        let location = resp
            .headers
            .get(http::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .ok_or_else(|| {
                Error::Network(format!(
                    "redirect {} from {} without a Location header",
                    resp.status, req.url
                ))
            })?;
        let next = req
            .url
            .join(location)
            .map_err(|e| Error::InvalidInput(format!("bad redirect target {location:?}: {e}")))?;
        let target = safety.check_url(&next, ip).await?;
        req.url = next;
        req.resolve = if ip == IpPreference::V4Only {
            target.addrs
        } else {
            Vec::new()
        };
        hops += 1;
        tracing::debug!(from = %first_url, to = %req.url, hops, "following redirect");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tr(url: &str) -> TransportRequest {
        TransportRequest::new(Url::parse(url).unwrap(), Duration::from_secs(5), 1024)
    }

    struct FakeTransport {
        hops: Vec<(String, u16, Option<String>)>, // (url, status, location)
    }

    #[async_trait]
    impl Transport for FakeTransport {
        async fn get(&self, req: &TransportRequest) -> Result<TransportResponse> {
            let (status, location) = self
                .hops
                .iter()
                .find(|(u, _, _)| u == req.url.as_str())
                .map(|(_, s, l)| (*s, l.clone()))
                .ok_or_else(|| Error::NotFound(format!("no hop for {}", req.url)))?;
            let mut headers = HeaderMap::new();
            if let Some(loc) = location
                && let Ok(v) = http::HeaderValue::from_str(&loc)
            {
                headers.insert(http::header::LOCATION, v);
            }
            Ok(TransportResponse {
                status,
                headers,
                body: Bytes::from_static(b"body"),
                url: req.url.clone(),
                version: Some(http::Version::HTTP_11),
                first_byte: Some(Duration::from_millis(1)),
                total: Duration::from_millis(2),
                session: None,
            })
        }
    }

    fn safety_allow_all() -> crate::safety::Safety {
        crate::safety::Safety::for_testing(
            &["a.test"],
            &["a.test"],
            &[("a.test", &["93.184.216.34"])],
        )
    }

    #[tokio::test]
    async fn follows_redirect_chain_and_returns_final_total() {
        let t = FakeTransport {
            hops: vec![
                (
                    "https://a.test/1".into(),
                    302,
                    Some("https://a.test/2".into()),
                ),
                ("https://a.test/2".into(), 301, Some("/3".into())),
                ("https://a.test/3".into(), 200, None),
            ],
        };
        let safety = safety_allow_all();
        let resp =
            get_following_redirects(&t, tr("https://a.test/1"), &safety, IpPreference::Any, 5)
                .await
                .unwrap();
        assert_eq!(resp.status, 200);
        assert_eq!(resp.url.as_str(), "https://a.test/3");
        assert_eq!(resp.body, Bytes::from_static(b"body"));
        assert!(resp.total >= Duration::ZERO);
    }

    #[tokio::test]
    async fn too_many_redirects_is_an_error() {
        let t = FakeTransport {
            hops: (0..10)
                .map(|i| {
                    (
                        format!("https://a.test/{i}"),
                        302u16,
                        Some(format!("https://a.test/{}", i + 1)),
                    )
                })
                .collect(),
        };
        let safety = safety_allow_all();
        let err =
            get_following_redirects(&t, tr("https://a.test/0"), &safety, IpPreference::Any, 2)
                .await
                .unwrap_err();
        assert!(err.to_string().contains("redirects"), "{err}");
    }

    #[tokio::test]
    async fn redirect_without_location_is_an_error() {
        let t = FakeTransport {
            hops: vec![("https://a.test/1".into(), 302, None)],
        };
        let safety = safety_allow_all();
        assert!(
            get_following_redirects(&t, tr("https://a.test/1"), &safety, IpPreference::Any, 5)
                .await
                .is_err()
        );
    }
}
