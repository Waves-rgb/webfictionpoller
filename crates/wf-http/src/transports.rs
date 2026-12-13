//! Concrete transports: plain reqwest, browser-profile wreq (feature
//! `impersonate`) and the `FlareSolverr` sidecar.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bytes::Bytes;
use http::HeaderMap;
use serde_json::json;
use url::Url;
use wf_core::{Error, Result};

use crate::transport::{SolvedSession, Transport, TransportRequest, TransportResponse};

/// Connect timeout shared by all real clients.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// Protocol slack on top of the solve budget given to `FlareSolverr`.
const SOLVER_SLACK: Duration = Duration::from_secs(10);

/// The shortest and longest solve `FlareSolverr` is given: the request's own
/// remaining time, inside these bounds.
const SOLVER_MIN: Duration = Duration::from_secs(5);
const SOLVER_MAX: Duration = Duration::from_secs(60);

/// Installs the rustls **ring** provider exactly once per process, before any
/// reqwest client is built.
///
/// reqwest is built with `rustls-no-provider` because the distro aws-lc-sys
/// bindings on this host lack ML-KEM symbols (`docs/breakdown/08`); it needs a
/// process-wide default provider.
pub(crate) fn install_crypto_provider() {
    static DONE: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    DONE.get_or_init(|| {
        if rustls::crypto::CryptoProvider::get_default().is_none() {
            // `default_provider` is deprecated in favour of explicit provider
            // selection at client-build time, but reqwest's `rustls-no-provider`
            // feature requires a globally installed default.
            #[allow(deprecated)]
            let provider = rustls::crypto::ring::default_provider();
            let installed = provider.install_default().is_ok();
            tracing::debug!(installed, "rustls ring crypto provider");
        }
    });
}

fn map_transport_error(e: &reqwest::Error, url: &Url) -> Error {
    if e.is_timeout() {
        Error::Timeout(format!("{url}: {e}"))
    } else {
        Error::Network(format!("{url}: {e}"))
    }
}

fn oversized(url: &Url, max: usize) -> Error {
    Error::UnexpectedContent {
        url: url.to_string(),
        reason: format!("body exceeds the {max} byte cap"),
    }
}

/// The default HTTP client (rustls, no automatic redirects, per-request
/// timeouts). Hosts pinned to IPv4 get a dedicated per-host client.
pub struct ReqwestTransport {
    client: reqwest::Client,
    v4_clients: Mutex<HashMap<String, reqwest::Client>>,
}

impl ReqwestTransport {
    /// Builds the client. Call [`install_crypto_provider`](crate::transports::install_crypto_provider)
    /// first.
    ///
    /// # Errors
    /// When the client cannot be built (TLS backend trouble).
    pub fn new() -> Result<Self> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .pool_idle_timeout(Some(Duration::from_secs(90)))
            .pool_max_idle_per_host(8)
            .build()
            .map_err(|e| Error::Network(format!("reqwest client: {e}")))?;
        Ok(Self {
            client,
            v4_clients: Mutex::new(HashMap::new()),
        })
    }

    fn client_for(&self, req: &TransportRequest) -> Result<reqwest::Client> {
        let host = req
            .url
            .host_str()
            .filter(|h| !h.is_empty())
            .ok_or_else(|| Error::InvalidInput(format!("URL has no host: {}", req.url)))?
            .to_string();
        if req.resolve.is_empty() {
            return Ok(self.client.clone());
        }
        let mut pinned = self
            .v4_clients
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(c) = pinned.get(&host) {
            return Ok(c.clone());
        }
        let addrs = req.resolve.clone();
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .resolve_to_addrs(&host, &addrs)
            .build()
            .map_err(|e| Error::Network(format!("reqwest client for {host}: {e}")))?;
        pinned.insert(host, client.clone());
        Ok(client)
    }
}

async fn read_capped(resp: &mut reqwest::Response, url: &Url, max: usize) -> Result<Bytes> {
    if let Some(len) = resp.content_length()
        && usize::try_from(len).is_ok_and(|len| len > max)
    {
        return Err(oversized(url, max));
    }
    let mut out = Vec::new();
    loop {
        let chunk = resp
            .chunk()
            .await
            .map_err(|e| map_transport_error(&e, url))?;
        let Some(chunk) = chunk else { break };
        if out.len().saturating_add(chunk.len()) > max {
            return Err(oversized(url, max));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(Bytes::from(out))
}

#[async_trait]
impl Transport for ReqwestTransport {
    async fn get(&self, req: &TransportRequest) -> Result<TransportResponse> {
        let client = self.client_for(req)?;
        let started = Instant::now();
        let mut resp = client
            .get(req.url.clone())
            .headers(req.headers.clone())
            .timeout(req.timeout)
            .send()
            .await
            .map_err(|e| map_transport_error(&e, &req.url))?;
        let status = u16::from(resp.status());
        let version = Some(resp.version());
        let headers = resp.headers().clone();
        let first_byte = Some(started.elapsed());
        let body = read_capped(&mut resp, &req.url, req.max_bytes).await?;
        Ok(TransportResponse {
            status,
            headers,
            body,
            url: req.url.clone(),
            version,
            first_byte,
            total: started.elapsed(),
            session: None,
        })
    }
}

/// The browser-profile client (wreq, Chrome 149 / Windows emulation), behind
/// the `impersonate` feature.
#[cfg(feature = "impersonate")]
pub struct WreqTransport {
    client: wreq::Client,
}

#[cfg(feature = "impersonate")]
impl WreqTransport {
    /// Builds the emulated client.
    ///
    /// # Errors
    /// When the client cannot be built.
    pub fn new() -> Result<Self> {
        let emulation = wreq_util::Emulation::builder()
            .profile(wreq_util::Profile::Chrome149)
            .platform(wreq_util::Platform::Windows)
            .build();
        let client = wreq::Client::builder()
            .emulation(emulation)
            .cookie_store(true)
            .connect_timeout(CONNECT_TIMEOUT)
            .build()
            .map_err(|e| Error::Network(format!("wreq client: {e}")))?;
        Ok(Self { client })
    }
}

#[cfg(feature = "impersonate")]
#[async_trait]
impl Transport for WreqTransport {
    async fn get(&self, req: &TransportRequest) -> Result<TransportResponse> {
        let started = Instant::now();
        let resp = self
            .client
            .get(req.url.as_str())
            .headers(req.headers.clone())
            .timeout(req.timeout)
            .send()
            .await
            .map_err(|e| {
                if e.is_timeout() {
                    Error::Timeout(format!("{}: {e}", req.url))
                } else {
                    Error::Network(format!("{}: {e}", req.url))
                }
            })?;
        let status = u16::from(resp.status());
        let version = Some(resp.version());
        let headers = resp.headers().clone();
        let first_byte = Some(started.elapsed());
        // wreq exposes no incremental chunk read through this API; enforce the
        // cap with a content-length pre-check and a full-body post-check.
        if let Some(len) = resp.content_length()
            && usize::try_from(len).is_ok_and(|len| len > req.max_bytes)
        {
            return Err(oversized(&req.url, req.max_bytes));
        }
        let body = resp
            .bytes()
            .await
            .map_err(|e| Error::Network(format!("{}: {e}", req.url)))?;
        if body.len() > req.max_bytes {
            return Err(oversized(&req.url, req.max_bytes));
        }
        Ok(TransportResponse {
            status,
            headers,
            body,
            url: req.url.clone(),
            version,
            first_byte,
            total: started.elapsed(),
            session: None,
        })
    }
}

/// `FlareSolverr` sidecar transport. The sidecar runs a real browser; its answer
/// preserves the origin status (including 304) and yields the solved session.
pub struct FlareSolverrTransport {
    endpoint: Url,
    client: reqwest::Client,
}

impl FlareSolverrTransport {
    /// Builds a transport for a `FlareSolverr` base URL (e.g.
    /// `http://solver.lan:8191`); the JSON-RPC endpoint is `{base}/v1`.
    ///
    /// # Errors
    /// When the base URL cannot be parsed or the client cannot be built.
    pub fn new(base_url: &str) -> Result<Self> {
        let base = Url::parse(base_url.trim())
            .map_err(|e| Error::InvalidInput(format!("bad flaresolverr url {base_url:?}: {e}")))?;
        let endpoint = base
            .join("v1")
            .map_err(|e| Error::InvalidInput(format!("bad flaresolverr url {base_url:?}: {e}")))?;
        install_crypto_provider();
        let client = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .build()
            .map_err(|e| Error::Network(format!("solver client: {e}")))?;
        Ok(Self { endpoint, client })
    }

    /// The sidecar endpoint.
    #[must_use]
    pub fn endpoint(&self) -> &Url {
        &self.endpoint
    }
}

/// Parses the `FlareSolverr` reply. Returns the origin status, headers, body and
/// the solved session.
fn parse_solution(
    payload: &serde_json::Value,
    url: &Url,
) -> Result<(u16, HeaderMap, Bytes, Option<SolvedSession>)> {
    let status = payload["status"].as_str().unwrap_or_default();
    if !status.eq_ignore_ascii_case("ok") {
        let message = payload["message"].as_str().unwrap_or("unknown error");
        return Err(Error::Network(format!(
            "flaresolverr error for {url}: {message}"
        )));
    }
    let solution = &payload["solution"];
    let origin_status = match &solution["status"] {
        serde_json::Value::Number(n) => u16::try_from(n.as_u64().unwrap_or(502)).unwrap_or(502),
        serde_json::Value::String(s) => s.trim().parse().unwrap_or(502),
        _ => 502,
    };
    let mut headers = HeaderMap::new();
    if let serde_json::Value::Object(map) = &solution["headers"] {
        for (k, v) in map {
            let value = v.as_str().and_then(|s| http::HeaderValue::from_str(s).ok());
            if let (Ok(name), Some(value)) = (http::HeaderName::from_bytes(k.as_bytes()), value) {
                headers.insert(name, value);
            }
        }
    }
    let body = solution["response"].as_str().unwrap_or_default();
    let session = solution["userAgent"].as_str().map(|ua| SolvedSession {
        user_agent: ua.to_string(),
        cookies: solution["cookies"]
            .as_array()
            .map(|list| {
                list.iter()
                    .filter_map(|c| {
                        let name = c["name"].as_str()?.to_string();
                        let value = c["value"].as_str()?.to_string();
                        Some((name, value))
                    })
                    .collect()
            })
            .unwrap_or_default(),
    });
    Ok((
        origin_status,
        headers,
        Bytes::from(body.to_string()),
        session,
    ))
}

#[async_trait]
impl Transport for FlareSolverrTransport {
    async fn get(&self, req: &TransportRequest) -> Result<TransportResponse> {
        let started = Instant::now();
        // The sidecar gives up when this request's own time is over. A solve
        // abandoned here must not go on running there: solves that outlive
        // their callers stack up behind one browser.
        let budget = req.timeout.clamp(SOLVER_MIN, SOLVER_MAX);
        let payload = json!({
            "cmd": "request.get",
            "url": req.url.as_str(),
            "maxTimeout": u64::try_from(budget.as_millis()).unwrap_or(60_000),
        });
        let body = serde_json::to_vec(&payload)?;
        let resp = self
            .client
            .post(self.endpoint.clone())
            .timeout(budget + SOLVER_SLACK)
            .header(http::header::CONTENT_TYPE, "application/json")
            .body(body)
            .send()
            .await
            .map_err(|e| map_transport_error(&e, &req.url))?;
        let status = u16::from(resp.status());
        if !(200..300).contains(&status) {
            return Err(Error::Network(format!(
                "flaresolverr returned HTTP {status} for {}",
                req.url
            )));
        }
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| map_transport_error(&e, &req.url))?;
        let payload: serde_json::Value = serde_json::from_slice(&bytes)?;
        let (origin_status, headers, body, session) = parse_solution(&payload, &req.url)?;
        if body.len() > req.max_bytes {
            return Err(oversized(&req.url, req.max_bytes));
        }
        Ok(TransportResponse {
            status: origin_status,
            headers,
            body,
            url: req.url.clone(),
            version: None,
            first_byte: Some(started.elapsed()),
            total: started.elapsed(),
            session,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_flaresolver_solution() {
        let payload: serde_json::Value = serde_json::from_str(
            r#"{
                "status": "ok",
                "message": "",
                "solution": {
                    "url": "https://x.test/",
                    "status": 200,
                    "headers": {"content-type": "text/html", "cf-mitigated": "challenge"},
                    "response": "<html>ok</html>",
                    "cookies": [{"name": "cf_clearance", "value": "abc"}, {"name": "x", "value": "y"}],
                    "userAgent": "Mozilla/5.0 Test"
                }
            }"#,
        )
        .unwrap();
        let url = Url::parse("https://x.test/").unwrap();
        let (status, headers, body, session) = parse_solution(&payload, &url).unwrap();
        assert_eq!(status, 200);
        assert_eq!(headers.get("content-type").unwrap(), "text/html");
        assert_eq!(body, Bytes::from_static(b"<html>ok</html>"));
        let session = session.unwrap();
        assert_eq!(session.user_agent, "Mozilla/5.0 Test");
        assert_eq!(session.cookies.len(), 2);
        assert_eq!(session.cookies[0].0, "cf_clearance");
    }

    #[test]
    fn reports_solver_failure() {
        let payload: serde_json::Value =
            serde_json::from_str(r#"{"status": "error", "message": "Challenge is not solved"}"#)
                .unwrap();
        let url = Url::parse("https://x.test/").unwrap();
        let err = parse_solution(&payload, &url).unwrap_err();
        assert!(err.to_string().contains("not solved"), "{err}");
    }

    #[test]
    fn string_status_and_missing_cookies() {
        let payload: serde_json::Value = serde_json::from_str(
            r#"{"status":"ok","solution":{"status":"304","response":"x","userAgent":"UA"}}"#,
        )
        .unwrap();
        let url = Url::parse("https://x.test/").unwrap();
        let (status, _, _, session) = parse_solution(&payload, &url).unwrap();
        assert_eq!(status, 304);
        let session = session.unwrap();
        assert!(session.cookies.is_empty());
    }
}
