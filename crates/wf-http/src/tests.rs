//! Pipeline tests: wiremock origins (real transports) plus fake transports
//! for the ladder. Nothing here touches the real network except the
//! `#[ignore]`d live smoke test gated by `WFP_LIVE=1`.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use http::HeaderMap;
use tempfile::TempDir;
use url::Url;
use wf_core::fetch::{
    CacheMode, ClientTier, FetchRequest, Fetcher, IpPreference, ResponseOrigin, RouteClass,
};
use wf_core::{Error, Result};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::config::HttpConfig;
use crate::pipeline::Pipeline;
#[cfg(feature = "impersonate")]
use crate::transport::SolvedSession;
use crate::transport::{Transport, TransportRequest, TransportResponse};

const FEED_BODY: &[u8] = b"<rss><channel><item>one</item></channel></rss>";
const FEED_ETAG: &str = "\"feed-v1\"";

/// A pipeline aimed at loopback wiremock origins.
fn loopback_config(dir: &TempDir) -> HttpConfig {
    HttpConfig::new(dir.path())
        .allow_plain_http_host("127.0.0.1")
        .allow_private_host("127.0.0.1")
        .rate_rps(10_000.0)
        .max_concurrent(64)
        .max_retries(2)
        .default_timeout(Duration::from_secs(10))
}

async fn open_pipeline(cfg: HttpConfig) -> Pipeline {
    Pipeline::with_real_transports(cfg).await.unwrap()
}

/// Pipeline + wiremock server + temp dir, all pre-allow-listed.
async fn setup() -> (Pipeline, MockServer, TempDir) {
    let server = MockServer::start().await;
    let dir = TempDir::new().unwrap();
    let cfg = loopback_config(&dir);
    let pipeline = open_pipeline(cfg).await;
    pipeline.set_host_limits(
        &format!("127.0.0.1:{}", server.address().port()),
        10_000.0,
        64,
    );
    (pipeline, server, dir)
}

fn feed_url(server: &MockServer) -> String {
    format!("{}/feed", server.uri())
}

async fn mount_conditional_feed(server: &MockServer, max_age: u64) {
    let body = Bytes::from_static(FEED_BODY);
    Mock::given(method("GET"))
        .and(path("/feed"))
        .respond_with(move |req: &wiremock::Request| {
            let sent = req
                .headers
                .get("if-none-match")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v == FEED_ETAG);
            if sent {
                ResponseTemplate::new(304).insert_header("etag", FEED_ETAG)
            } else {
                ResponseTemplate::new(200)
                    .set_body_bytes(body.clone())
                    .insert_header("cache-control", format!("max-age={max_age}"))
                    .insert_header("etag", FEED_ETAG)
            }
        })
        .mount(server)
        .await;
}

async fn received(server: &MockServer) -> Vec<wiremock::Request> {
    // The server records asynchronously; give it a moment, then read.
    for _ in 0..50 {
        if let Some(v) = server.received_requests().await
            && !v.is_empty()
        {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    server.received_requests().await.unwrap_or_default()
}

fn get(url: &str) -> FetchRequest {
    FetchRequest::get(Url::parse(url).unwrap())
}

// ---- cache modes ----

#[tokio::test]
async fn default_mode_honours_max_age() {
    let (pipeline, server, _dir) = setup().await;
    mount_conditional_feed(&server, 3600).await;
    let url = feed_url(&server);

    let r1 = pipeline.fetch(get(&url)).await.unwrap();
    assert_eq!(r1.origin, ResponseOrigin::Network);
    let r2 = pipeline.fetch(get(&url)).await.unwrap();
    assert_eq!(r2.origin, ResponseOrigin::Memory);
    assert_eq!(r2.body, r1.body);
    assert_eq!(
        received(&server).await.len(),
        1,
        "fresh entry answers from cache"
    );
}

#[tokio::test]
async fn revalidate_sends_if_none_match_and_revalidates() {
    let (pipeline, server, _dir) = setup().await;
    mount_conditional_feed(&server, 3600).await;
    let url = feed_url(&server);

    let r1 = pipeline.fetch(get(&url)).await.unwrap();
    assert_eq!(r1.status, 200);
    assert_eq!(
        r1.validators.as_ref().unwrap().etag.as_deref(),
        Some(FEED_ETAG)
    );

    let r2 = pipeline
        .fetch(get(&url).cache(CacheMode::Revalidate))
        .await
        .unwrap();
    assert_eq!(r2.status, 304, "the stored etag satisfies the origin");
    assert_eq!(r2.origin, ResponseOrigin::Revalidated);
    assert_eq!(r2.body, r1.body, "304 carries the cached body");
    let downloaded_before = pipeline.stats().bytes_downloaded;

    let reqs = received(&server).await;
    assert_eq!(reqs.len(), 2);
    let second = &reqs[1];
    assert!(
        second
            .headers
            .get("if-none-match")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v == FEED_ETAG),
        "Revalidate must send If-None-Match"
    );
    assert_eq!(
        pipeline.stats().bytes_downloaded,
        downloaded_before,
        "the 304 added no downloaded bytes"
    );
}

#[tokio::test]
async fn revalidate_ignores_max_age() {
    let (pipeline, server, _dir) = setup().await;
    mount_conditional_feed(&server, 3600).await;
    let url = feed_url(&server);

    pipeline
        .fetch(get(&url).cache(CacheMode::Revalidate))
        .await
        .unwrap();
    // The stored entry is still fresh (max-age=3600), but Revalidate must
    // always go to the origin.
    pipeline
        .fetch(get(&url).cache(CacheMode::Revalidate))
        .await
        .unwrap();
    assert_eq!(received(&server).await.len(), 2);
}

#[tokio::test]
async fn force_network_and_no_store() {
    let (pipeline, server, _dir) = setup().await;
    mount_conditional_feed(&server, 3600).await;
    let url = feed_url(&server);

    pipeline.fetch(get(&url)).await.unwrap();
    let forced = pipeline
        .fetch(get(&url).cache(CacheMode::ForceNetwork))
        .await
        .unwrap();
    assert_eq!(
        forced.origin,
        ResponseOrigin::Network,
        "ForceNetwork skips the cache read"
    );
    assert_eq!(forced.status, 200);
    assert_eq!(received(&server).await.len(), 2);

    // NoStore never reads and never writes.
    let fresh_dir = TempDir::new().unwrap();
    let cfg = loopback_config(&fresh_dir);
    let p2 = open_pipeline(cfg).await;
    p2.set_host_limits(
        &format!("127.0.0.1:{}", server.address().port()),
        10_000.0,
        64,
    );
    let nostore = p2.fetch(get(&url).cache(CacheMode::NoStore)).await.unwrap();
    assert_eq!(nostore.origin, ResponseOrigin::Network);
    assert_eq!(p2.cache_stats().entries, 0, "NoStore wrote nothing");
    let again = p2.fetch(get(&url)).await.unwrap();
    assert_eq!(again.origin, ResponseOrigin::Network);
    assert_eq!(p2.cache_stats().entries, 1, "Default mode stores again");
    assert_eq!(received(&server).await.len(), 4);
}

#[tokio::test]
async fn only_cached_never_touches_the_network() {
    let (pipeline, server, _dir) = setup().await;
    let url = feed_url(&server);
    let err = pipeline
        .fetch(get(&url).cache(CacheMode::OnlyCached))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::NotFound(_)), "{err:?}");
    assert_eq!(received(&server).await.len(), 0);
}

#[tokio::test]
async fn stale_if_error_serves_the_last_good_copy() {
    let (pipeline, server, _dir) = setup().await;
    let body = Bytes::from_static(FEED_BODY);
    let etag = FEED_ETAG;
    // wiremock answers with the first matching mock: one good response
    // (stale immediately: max-age=0), then 500s forever.
    Mock::given(method("GET"))
        .and(path("/feed"))
        .respond_with(move |_req: &wiremock::Request| {
            ResponseTemplate::new(200)
                .set_body_bytes(body.clone())
                .insert_header("etag", etag)
                .insert_header("cache-control", "max-age=0")
        })
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/feed"))
        .respond_with(move |_req: &wiremock::Request| ResponseTemplate::new(500))
        .mount(&server)
        .await;

    let url = feed_url(&server);
    let good = pipeline.fetch(get(&url)).await.unwrap();
    assert_eq!(good.status, 200);

    // The origin now fails (5xx); the stale copy is served.
    let stale = pipeline.fetch(get(&url)).await.unwrap();
    assert_eq!(stale.origin, ResponseOrigin::Stale);
    assert_eq!(stale.body, good.body);
    assert_eq!(pipeline.stats().stale_served, 1);
}

#[tokio::test]
async fn cache_survives_a_reopen() {
    let (pipeline, server, dir) = setup().await;
    mount_conditional_feed(&server, 3600).await;
    let url = feed_url(&server);
    let first = pipeline.fetch(get(&url)).await.unwrap();
    drop(pipeline);

    let cfg = loopback_config(&dir);
    let reopened = open_pipeline(cfg).await;
    reopened.set_host_limits(
        &format!("127.0.0.1:{}", server.address().port()),
        10_000.0,
        64,
    );
    let second = reopened.fetch(get(&url)).await.unwrap();
    assert_eq!(
        second.origin,
        ResponseOrigin::Disk,
        "served from disk after restart"
    );
    assert_eq!(second.body, first.body);
    assert_eq!(received(&server).await.len(), 1);
}

#[tokio::test]
async fn invalidate_forces_a_full_fetch() {
    let (pipeline, server, _dir) = setup().await;
    mount_conditional_feed(&server, 3600).await;
    let url = feed_url(&server);
    pipeline.fetch(get(&url)).await.unwrap();
    pipeline
        .invalidate(&Url::parse(&url).unwrap())
        .await
        .unwrap();
    let after = pipeline.fetch(get(&url)).await.unwrap();
    assert_eq!(after.origin, ResponseOrigin::Network);
    assert_eq!(received(&server).await.len(), 2);
}

#[tokio::test]
async fn coalescing_shares_one_upstream_call() {
    let (pipeline, server, _dir) = setup().await;
    let body = Bytes::from_static(FEED_BODY);
    Mock::given(method("GET"))
        .and(path("/feed"))
        .respond_with(move |_req: &wiremock::Request| {
            ResponseTemplate::new(200)
                .set_body_bytes(body.clone())
                .insert_header("cache-control", "max-age=60")
                .set_delay(Duration::from_millis(150))
        })
        .mount(&server)
        .await;
    let url = feed_url(&server);

    let mut tasks = tokio::task::JoinSet::new();
    for _ in 0..20 {
        let fetcher = pipeline.clone();
        let url = url.clone();
        tasks.spawn(async move { fetcher.fetch(get(&url)).await });
    }
    let mut results = Vec::new();
    while let Some(r) = tasks.join_next().await {
        results.push(r.unwrap().unwrap());
    }
    assert_eq!(results.len(), 20);
    assert!(results.iter().all(|r| r.status == 200));
    assert_eq!(
        pipeline.stats().coalesced,
        19,
        "one leader, nineteen waiters"
    );
    assert_eq!(
        received(&server).await.len(),
        1,
        "exactly one upstream request"
    );
}

// ---- governance ----

#[tokio::test]
async fn retry_after_pauses_the_host_immediately() {
    let (pipeline, server, _dir) = setup().await;
    let body = Bytes::from_static(FEED_BODY);
    Mock::given(method("GET"))
        .and(path("/feed"))
        .respond_with(move |_req: &wiremock::Request| {
            ResponseTemplate::new(429)
                .set_body_bytes(body.clone())
                .insert_header("retry-after", "120")
        })
        .mount(&server)
        .await;
    let url = feed_url(&server);

    let first = pipeline.fetch(get(&url)).await.unwrap();
    assert_eq!(first.status, 429);
    assert_eq!(first.retry_after, Some(Duration::from_secs(120)));

    let err = pipeline.fetch(get(&url)).await.unwrap_err();
    // Our own pause refused it: not attempted, and not the site's doing.
    let Error::Deferred { retry_after, .. } = err else {
        panic!("expected Deferred, got {err:?}");
    };
    let remaining = retry_after.unwrap_or_default();
    assert!(
        remaining > Duration::from_secs(100) && remaining <= Duration::from_secs(120),
        "remaining={remaining:?}"
    );
    assert_eq!(
        received(&server).await.len(),
        1,
        "the paused request never left"
    );
}

#[tokio::test]
async fn retries_a_503_then_succeeds() {
    let (pipeline, server, _dir) = setup().await;
    let body = Bytes::from_static(FEED_BODY);
    // wiremock answers with the first matching mock: the 503 answers exactly
    // once, then everything falls through to the healthy mock.
    Mock::given(method("GET"))
        .and(path("/feed"))
        .respond_with(move |_req: &wiremock::Request| ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/feed"))
        .respond_with(move |_req: &wiremock::Request| {
            ResponseTemplate::new(200)
                .set_body_bytes(body.clone())
                .insert_header("cache-control", "max-age=60")
        })
        .mount(&server)
        .await;
    let url = feed_url(&server);

    let resp = pipeline.fetch(get(&url)).await.unwrap();
    assert_eq!(resp.status, 200);
    assert_eq!(resp.origin, ResponseOrigin::Network);
    assert_eq!(received(&server).await.len(), 2, "one retry after the 503");
}

#[tokio::test]
async fn body_cap_is_enforced() {
    let (pipeline, server, _dir) = setup().await;
    let big = vec![b'x'; 4096];
    Mock::given(method("GET"))
        .and(path("/feed"))
        .respond_with(move |_req: &wiremock::Request| {
            ResponseTemplate::new(200).set_body_bytes(big.clone())
        })
        .mount(&server)
        .await;
    let url = feed_url(&server);
    let err = pipeline.fetch(get(&url).max_bytes(1024)).await.unwrap_err();
    assert!(matches!(err, Error::UnexpectedContent { .. }), "{err:?}");
}

// ---- safety ----

#[tokio::test]
async fn redirects_are_checked_hop_by_hop() {
    let (pipeline, target, dir) = setup().await;
    let hop = MockServer::start().await;
    let ok_body = Bytes::from_static(b"arrived");
    Mock::given(method("GET"))
        .and(path("/ok"))
        .respond_with(move |_req: &wiremock::Request| {
            ResponseTemplate::new(200).set_body_bytes(ok_body.clone())
        })
        .mount(&hop)
        .await;

    let port = hop.address().port();
    let allowed = format!("http://127.0.0.1:{port}/ok");
    let private = "https://10.9.9.9/x";

    Mock::given(method("GET"))
        .and(path("/go"))
        .respond_with(move |_req: &wiremock::Request| {
            ResponseTemplate::new(302).insert_header("location", allowed.clone())
        })
        .mount(&target)
        .await;
    Mock::given(method("GET"))
        .and(path("/evil"))
        .respond_with(move |_req: &wiremock::Request| {
            ResponseTemplate::new(302).insert_header("location", private)
        })
        .mount(&target)
        .await;

    let followed = pipeline
        .fetch(get(&format!("{}/go", target.uri())))
        .await
        .unwrap();
    assert_eq!(followed.status, 200);
    assert_eq!(followed.body, Bytes::from_static(b"arrived"));
    assert_eq!(
        followed.final_url.as_str(),
        format!("http://127.0.0.1:{port}/ok"),
        "final_url is the redirect destination"
    );

    let rejected = pipeline
        .fetch(get(&format!("{}/evil", target.uri())))
        .await
        .unwrap_err();
    assert!(
        rejected.to_string().contains("private"),
        "redirect to a private address must be rejected: {rejected}"
    );
    let _ = dir;
}

#[tokio::test]
async fn loopback_needs_an_allow_list_entry() {
    let server = MockServer::start().await;
    let body = Bytes::from_static(FEED_BODY);
    Mock::given(method("GET"))
        .respond_with(move |_req: &wiremock::Request| {
            ResponseTemplate::new(200).set_body_bytes(body.clone())
        })
        .mount(&server)
        .await;
    let dir = TempDir::new().unwrap();

    // Not allow-listed: rejected by the SSRF guard before any connection.
    let cfg = HttpConfig::new(dir.path()).allow_plain_http_host("127.0.0.1");
    let err = {
        let strict = open_pipeline(cfg).await;
        strict
            .fetch(get(&format!("{}/feed", server.uri())))
            .await
            .unwrap_err()
    };
    assert!(err.to_string().contains("private"), "{err}");

    // Allow-listed: the same URL goes through.
    let cfg = loopback_config(&dir);
    let lenient = open_pipeline(cfg).await;
    lenient.set_host_limits(
        &format!("127.0.0.1:{}", server.address().port()),
        10_000.0,
        64,
    );
    let ok = lenient
        .fetch(get(&format!("{}/feed", server.uri())))
        .await
        .unwrap();
    assert_eq!(ok.status, 200);
}

// ---- the escalation ladder, with fake transports ----

#[derive(Debug, Clone)]
struct FakeTier {
    calls: Arc<AtomicUsize>,
    challenge_for: Arc<AtomicUsize>,
    status_for_calls_beyond: u16,
}

impl FakeTier {
    fn challenge_first_then_ok(times: usize) -> (Self, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        (
            Self {
                calls: Arc::clone(&calls),
                challenge_for: Arc::new(AtomicUsize::new(times)),
                status_for_calls_beyond: 200,
            },
            calls,
        )
    }

    fn always(status: u16) -> (Self, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        (
            Self {
                calls: Arc::clone(&calls),
                challenge_for: Arc::new(AtomicUsize::new(0)),
                status_for_calls_beyond: status,
            },
            calls,
        )
    }
}

fn fake_response(status: u16) -> TransportResponse {
    let mut headers = HeaderMap::new();
    headers.insert(
        http::HeaderName::from_static("content-type"),
        http::HeaderValue::from_static("text/html"),
    );
    TransportResponse {
        status,
        headers,
        body: Bytes::from_static(b"ok body"),
        url: Url::parse("about:blank").unwrap(),
        version: Some(http::Version::HTTP_11),
        first_byte: Some(Duration::from_millis(1)),
        total: Duration::from_millis(2),
        session: None,
    }
}

#[async_trait]
impl Transport for FakeTier {
    async fn get(&self, req: &TransportRequest) -> Result<TransportResponse> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        let mut resp = if call < self.challenge_for.load(Ordering::SeqCst) {
            let mut h = HeaderMap::new();
            h.insert(
                http::HeaderName::from_static("cf-mitigated"),
                http::HeaderValue::from_static("challenge"),
            );
            TransportResponse {
                status: 403,
                headers: h,
                body: Bytes::from_static(b"just a moment"),
                url: req.url.clone(),
                version: Some(http::Version::HTTP_11),
                first_byte: None,
                total: Duration::from_millis(1),
                session: None,
            }
        } else {
            fake_response(self.status_for_calls_beyond)
        };
        resp.url = req.url.clone();
        Ok(resp)
    }
}

fn url_at(port: u16, path: &str) -> String {
    // Public-literal host so the SSRF guard passes without DNS.
    format!("https://93.184.216.34:{port}{path}")
}

/// A pipeline with injected fake transports and a permissive guard.
async fn fake_pipeline(
    dir: &TempDir,
    plain: Arc<dyn Transport>,
    browser: Arc<dyn Transport>,
    solver: Option<Arc<dyn Transport>>,
) -> Pipeline {
    let cfg = HttpConfig::new(dir.path())
        .allow_private_host("93.184.216.34")
        .rate_rps(10_000.0)
        .max_concurrent(64)
        .max_retries(0);
    let transports = crate::pipeline::TransportSet {
        plain,
        browser: Some(browser),
        solver,
    };
    Pipeline::open_with(cfg, transports).await.unwrap()
}

#[tokio::test]
#[cfg(feature = "impersonate")]
async fn ladder_escalates_sticks_and_steps_down() {
    let dir = TempDir::new().unwrap();
    let (plain, plain_calls) = FakeTier::challenge_first_then_ok(1);
    let (browser, browser_calls) = FakeTier::always(200);
    let pipeline = fake_pipeline(&dir, Arc::new(plain), Arc::new(browser), None).await;
    let url = url_at(443, "/page");

    // 1. Challenge at Plain escalates to BrowserProfile.
    let r1 = pipeline
        .fetch(get(&url).route(RouteClass::Page))
        .await
        .unwrap();
    assert_eq!(r1.status, 200);
    assert_eq!(
        r1.tier,
        ClientTier::BrowserProfile,
        "served by the escalated tier"
    );
    assert_eq!(pipeline.stats().escalations, 1);
    assert_eq!(plain_calls.load(Ordering::SeqCst), 1);
    assert_eq!(browser_calls.load(Ordering::SeqCst), 1);

    // 2. Sticky: the next request goes straight to BrowserProfile.
    pipeline
        .fetch(get(&url).route(RouteClass::Page))
        .await
        .unwrap();
    assert_eq!(
        plain_calls.load(Ordering::SeqCst),
        1,
        "Plain is skipped while sticky"
    );
    assert_eq!(browser_calls.load(Ordering::SeqCst), 2);

    // 3. After a streak of successes the ladder steps down.
    for _ in 0..3 {
        pipeline
            .fetch(get(&url).route(RouteClass::Page))
            .await
            .unwrap();
    }
    // 4 successes so far at BrowserProfile; the fifth steps down.
    pipeline
        .fetch(get(&url).route(RouteClass::Page))
        .await
        .unwrap();
    let r5 = pipeline
        .fetch(get(&url).route(RouteClass::Page))
        .await
        .unwrap();
    assert_eq!(
        r5.tier,
        ClientTier::Plain,
        "stepped back down to the cheap tier"
    );
    assert!(plain_calls.load(Ordering::SeqCst) >= 2);
    let state = pipeline
        .host_states()
        .into_iter()
        .find(|s| s.host == "93.184.216.34")
        .unwrap();
    assert_eq!(state.tier_by_class.get("page"), Some(&ClientTier::Plain));
}

// Challenges unless the request carries the solved session cookie —
// exactly how a stored `cf_clearance` behaves.
#[cfg(feature = "impersonate")]
struct SessionGate;
#[cfg(feature = "impersonate")]
#[async_trait]
impl Transport for SessionGate {
    async fn get(&self, req: &TransportRequest) -> Result<TransportResponse> {
        if req.headers.get(http::header::COOKIE).is_some() {
            return Ok(fake_response(200));
        }
        let mut resp = fake_response(403);
        resp.headers.insert(
            http::HeaderName::from_static("cf-mitigated"),
            http::HeaderValue::from_static("challenge"),
        );
        Ok(resp)
    }
}
#[cfg(feature = "impersonate")]
struct SolverOk;
#[cfg(feature = "impersonate")]
#[async_trait]
impl Transport for SolverOk {
    async fn get(&self, _req: &TransportRequest) -> Result<TransportResponse> {
        let mut resp = fake_response(200);
        resp.session = Some(SolvedSession {
            user_agent: "Solver UA".into(),
            cookies: vec![("cf_clearance".into(), "tok".into())],
        });
        Ok(resp)
    }
}

#[tokio::test]
#[cfg(feature = "impersonate")]
async fn solver_result_becomes_the_host_session() {
    let dir = TempDir::new().unwrap();
    let (plain, plain_calls) = FakeTier::challenge_first_then_ok(usize::MAX);
    let pipeline = fake_pipeline(
        &dir,
        Arc::new(plain),
        Arc::new(SessionGate),
        Some(Arc::new(SolverOk)),
    )
    .await;
    let url = url_at(443, "/page");

    // Plain is challenged -> BrowserProfile challenged -> Solver solves.
    let resp = pipeline
        .fetch(get(&url).route(RouteClass::Page))
        .await
        .unwrap();
    assert_eq!(resp.tier, ClientTier::Solver);
    assert_eq!(pipeline.stats().escalations, 3, "Plain->BP->BS->Solver");

    // The solved session is reused at the BrowserSession tier afterwards.
    let again = pipeline
        .fetch(get(&url).route(RouteClass::Page))
        .await
        .unwrap();
    assert_eq!(again.tier, ClientTier::BrowserSession);
    assert_eq!(again.status, 200);
    assert_eq!(
        pipeline.stats().escalations,
        3,
        "no further escalation: the session works"
    );
    assert_eq!(
        plain_calls.load(Ordering::SeqCst),
        1,
        "Plain never runs again"
    );
}

// Answers every request with a challenge, whichever tier asks.
struct Challenged;
#[async_trait]
impl Transport for Challenged {
    async fn get(&self, _req: &TransportRequest) -> Result<TransportResponse> {
        let mut resp = fake_response(403);
        resp.headers.insert(
            http::HeaderName::from_static("cf-mitigated"),
            http::HeaderValue::from_static("challenge"),
        );
        Ok(resp)
    }
}

/// A solve that takes a while, counting how many ran at once.
struct SlowSolver {
    in_flight: AtomicUsize,
    most_at_once: AtomicUsize,
    calls: AtomicUsize,
}

#[async_trait]
impl Transport for SlowSolver {
    async fn get(&self, _req: &TransportRequest) -> Result<TransportResponse> {
        let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.most_at_once.fetch_max(now, Ordering::SeqCst);
        self.calls.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(300)).await;
        self.in_flight.fetch_sub(1, Ordering::SeqCst);
        Ok(fake_response(200))
    }
}

#[tokio::test]
async fn the_solver_takes_one_request_at_a_time() {
    // Every tier below the solver is challenged, so each request climbs to
    // it; three climb at once.
    let dir = TempDir::new().unwrap();
    let (plain, _plain_calls) = FakeTier::challenge_first_then_ok(usize::MAX);
    let solver = Arc::new(SlowSolver {
        in_flight: AtomicUsize::new(0),
        most_at_once: AtomicUsize::new(0),
        calls: AtomicUsize::new(0),
    });
    let pipeline = fake_pipeline(
        &dir,
        Arc::new(plain),
        Arc::new(Challenged),
        Some(solver.clone()),
    )
    .await;

    let ask = |p: &'static str| pipeline.fetch(get(&url_at(443, p)).route(RouteClass::Page));
    let (a, b, c) = tokio::join!(ask("/one"), ask("/two"), ask("/three"));
    let outcomes = [a, b, c];
    let answered = outcomes
        .iter()
        .filter(|r| matches!(r, Ok(resp) if resp.status == 200 && resp.tier == ClientTier::Solver))
        .count();
    let refused = outcomes
        .iter()
        .filter(|r| matches!(r, Err(Error::Deferred { reason, .. }) if reason.contains("solver")))
        .count();
    assert_eq!(
        (answered, refused),
        (1, 2),
        "one solve ran, the other two were not attempted: {outcomes:?}"
    );
    assert_eq!(
        solver.calls.load(Ordering::SeqCst),
        1,
        "the sidecar saw one request"
    );
    assert_eq!(solver.most_at_once.load(Ordering::SeqCst), 1);

    // The gate is released with the solve: the next request is served.
    let again = pipeline
        .fetch(get(&url_at(443, "/one")).route(RouteClass::Page))
        .await;
    assert!(again.is_ok(), "the gate opened again: {again:?}");
    assert_eq!(solver.calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn fetching_off_refuses_every_request_and_nothing_leaves() {
    let dir = TempDir::new().unwrap();
    let (plain, plain_calls) = FakeTier::always(200);
    let (browser, browser_calls) = FakeTier::always(200);
    let cfg = HttpConfig::new(dir.path())
        .allow_private_host("93.184.216.34")
        .rate_rps(10_000.0)
        .max_retries(0)
        .fetching(false);
    let transports = crate::pipeline::TransportSet {
        plain: Arc::new(plain),
        browser: Some(Arc::new(browser)),
        solver: None,
    };
    let pipeline = Pipeline::open_with(cfg, transports).await.unwrap();

    let err = pipeline
        .fetch(get(&url_at(443, "/feed")).route(RouteClass::Feed))
        .await
        .unwrap_err();
    let Error::Deferred {
        reason,
        retry_after,
    } = err
    else {
        panic!("expected Deferred, got {err:?}");
    };
    assert!(reason.contains("fetching is off"), "{reason}");
    assert!(
        retry_after.is_some_and(|d| d >= Duration::from_secs(60)),
        "{retry_after:?}"
    );
    assert_eq!(
        plain_calls.load(Ordering::SeqCst),
        0,
        "nothing reached a transport"
    );
    assert_eq!(browser_calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn without_escalation_a_challenge_is_returned() {
    let dir = TempDir::new().unwrap();
    let (plain, _plain_calls) = FakeTier::challenge_first_then_ok(usize::MAX);
    let (browser, _browser_calls) = FakeTier::always(200);
    let pipeline = fake_pipeline(&dir, Arc::new(plain), Arc::new(browser), None).await;
    let url = url_at(443, "/page");
    let resp = pipeline
        .fetch(get(&url).route(RouteClass::Page).allow_escalation(false))
        .await
        .unwrap();
    assert_eq!(resp.status, 403);
    assert_eq!(resp.tier, ClientTier::Plain);
    assert_eq!(pipeline.stats().escalations, 0);
}

// ---- address-family preference ----

struct CaptureResolve(Arc<std::sync::Mutex<Vec<std::net::SocketAddr>>>);
#[async_trait]
impl Transport for CaptureResolve {
    async fn get(&self, req: &TransportRequest) -> Result<TransportResponse> {
        self.0.lock().unwrap().clone_from(&req.resolve);
        Ok(fake_response(200))
    }
}

#[tokio::test]
async fn v4_only_filters_resolution() {
    use crate::safety::Safety;
    let dir = TempDir::new().unwrap();
    let captured = Arc::new(std::sync::Mutex::new(Vec::new()));
    let plain = CaptureResolve(Arc::clone(&captured));
    let (browser, _calls) = FakeTier::always(200);
    let cfg = HttpConfig::new(dir.path())
        .allow_private_host("v4only.test")
        .allow_private_host("v6only.test")
        .rate_rps(10_000.0)
        .max_retries(0);
    let transports = crate::pipeline::TransportSet {
        plain: Arc::new(plain),
        browser: Some(Arc::new(browser)),
        solver: None,
    };
    // Fixed-DNS safety: the test never queries a real resolver.
    let pipeline = Pipeline::open_with(cfg, transports).await.unwrap();
    pipeline.override_safety(Arc::new(Safety::for_testing(
        &[],
        &["v4only.test", "v6only.test"],
        &[
            ("v4only.test", &["1.2.3.4", "2001:db8::5"]),
            ("v6only.test", &["2001:db8::5"]),
        ],
    )));

    let v4 = pipeline
        .fetch(get("https://v4only.test/x").ip(IpPreference::V4Only))
        .await
        .unwrap();
    assert_eq!(v4.status, 200);
    let pinned = captured.lock().unwrap().clone();
    assert_eq!(
        pinned,
        vec!["1.2.3.4:443".parse().unwrap()],
        "V4Only must pin IPv4 addresses only"
    );

    let v6err = pipeline
        .fetch(get("https://v6only.test/x").ip(IpPreference::V4Only))
        .await
        .unwrap_err();
    assert!(
        v6err.to_string().contains("no addresses"),
        "AAAA-only hosts fail under V4Only: {v6err}"
    );
}

// ---- live smoke test (opt-in) ----

/// Reads the first `source_url` for a provider out of a copy of the legacy
/// SQLite database.
fn legacy_source_url(copy: &std::path::Path, like: &str) -> Option<String> {
    let out = std::process::Command::new("python3")
        .arg("-I")
        .arg("-c")
        .arg(format!(
            "import sqlite3; c = sqlite3.connect({copy:?}); \
             row = c.execute('select source_url from series where source_url like ? \
             order by id limit 1', ('%' + '{like}' + '%',)).fetchone(); \
             print(row[0] if row else '')"
        ))
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!text.is_empty()).then_some(text)
}

/// Fetches through the pipeline; on a pipeline-level `Deferred` (AIMD/GCRA
/// tightening after a transient), waits the suggested pause once and retries.
/// The pipeline itself never sleeps; this test driver may.
async fn polite_fetch(pipeline: &Pipeline, req: FetchRequest) -> wf_core::fetch::FetchResponse {
    // AIMD can tighten a host rate several times in a row (one halving per
    // transient); honour every suggested pause until the host admits us.
    let mut attempts = 0;
    loop {
        attempts += 1;
        assert!(attempts <= 5, "host kept rate-limiting the live smoke");
        match pipeline.fetch(req.clone()).await {
            Err(Error::Deferred {
                retry_after: Some(d),
                ..
            }) => {
                eprintln!("live: rate-limited, pausing {d:?} (attempt {attempts})");
                tokio::time::sleep(d + Duration::from_millis(200)).await;
            }
            other => return other.unwrap(),
        }
    }
}

/// Politeness: at most 8 requests per host, >= 2 s apart, GET only.
struct PoliteSession {
    since: Option<std::time::Instant>,
    count: u32,
}

impl PoliteSession {
    fn new() -> Self {
        Self {
            since: None,
            count: 0,
        }
    }

    async fn wait(&mut self) {
        if let Some(at) = self.since {
            let elapsed = at.elapsed();
            if elapsed < Duration::from_secs(2) {
                tokio::time::sleep(Duration::from_secs(2).checked_sub(elapsed).unwrap()).await;
            }
        }
        self.count += 1;
        self.since = Some(std::time::Instant::now());
        assert!(self.count <= 8, "live smoke must stay within 8 requests");
    }
}

fn live_enabled() -> bool {
    std::env::var("WFP_LIVE").is_ok_and(|v| v == "1")
}

fn legacy_db_copy() -> Option<std::path::PathBuf> {
    let src = "/home/qed/Projects/go/webfiction_poller/data/data.db";
    let copy = std::env::temp_dir().join("wfp-wf-http-live-copy.db");
    std::fs::copy(src, &copy).ok()?;
    Some(copy)
}

#[tokio::test]
#[ignore = "live smoke: set WFP_LIVE=1"]
#[allow(clippy::too_many_lines)] // one leg per tracked host
async fn live_smoke() {
    if !live_enabled() {
        return;
    }
    let Some(copy) = legacy_db_copy() else { return };
    let dir = TempDir::new().unwrap();
    let pipeline = Pipeline::open(HttpConfig::new(dir.path())).await.unwrap();
    // >= 2 s spacing per the politeness rule (period exactly 2 s; the driver
    // sleeps 2.1 s so the GCRA has definitely replenished).
    pipeline.set_host_limits("www.royalroad.com", 0.5, 1);
    pipeline.set_host_limits("forums.spacebattles.com", 0.5, 1);
    pipeline.set_host_limits("www.fanfiction.net", 0.5, 1);
    let mut polite = PoliteSession::new();

    // Royal Road feed: 200 with no validators (hash diffing is the engine's job).
    polite.wait().await;
    let rr = pipeline
        .fetch(get("https://www.royalroad.com/syndication/21220"))
        .await
        .unwrap();
    eprintln!(
        "live: RR status={} validators={:?}",
        rr.status,
        rr.validators.is_some()
    );
    assert_eq!(rr.status, 200, "RR feed status");
    assert!(
        rr.validators
            .as_ref()
            .is_none_or(wf_core::fetch::Validators::is_empty),
        "RR feeds expose no validators"
    );

    // SpaceBattles threadmarks feed: 200, then 304 on revalidation.
    if let Some(thread_url) = legacy_source_url(&copy, "forums.spacebattles.com/threads") {
        let feed = format!("{}/threadmarks.rss", thread_url.trim_end_matches('/'));
        let feed = feed.replace("http://", "https://");
        polite.wait().await;
        let r1 = pipeline
            .fetch(
                get(&feed)
                    .cache(CacheMode::Revalidate)
                    .route(RouteClass::Feed),
            )
            .await
            .unwrap();
        eprintln!(
            "live: SB feed={feed} status={} validators={}",
            r1.status,
            r1.validators.is_some()
        );
        assert_eq!(r1.status, 200, "SB threadmarks feed status: {feed}");
        if let Some(validators) = r1.validators.clone() {
            polite.wait().await;
            let r2 = polite_fetch(
                &pipeline,
                get(&feed)
                    .cache(CacheMode::Revalidate)
                    .route(RouteClass::Feed)
                    .validators(Some(validators)),
            )
            .await;
            eprintln!(
                "live: SB revalidate status={} origin={:?}",
                r2.status, r2.origin
            );
            assert_eq!(
                r2.status, 304,
                "SB threadmarks honours If-None-Match on {feed}"
            );
            assert_eq!(r2.origin, ResponseOrigin::Revalidated);
        }
    }

    // FanFiction.net story page: If-Modified-Since is answered with 304.
    // The legacy snapshot may not track FFN; fall back to a stable story id.
    let story = legacy_source_url(&copy, "fanfiction.net/s/")
        .unwrap_or_else(|| "https://www.fanfiction.net/s/11980980/1/".to_string());
    {
        let story_url = story;
        let story_url = story_url.replace("http://", "https://");
        polite.wait().await;
        let mut r1 = pipeline
            .fetch(get(&story_url).route(RouteClass::Page))
            .await
            .unwrap();
        eprintln!(
            "live: FFN story={story_url} status={} last_modified={:?}",
            r1.status,
            r1.header("last-modified")
        );
        assert_eq!(r1.status, 200, "FFN story status: {story_url}");
        // Story pages send no Last-Modified; the homepage does (Spike 1) and
        // answers If-Modified-Since with a 304. The conditional request goes
        // to the same URL the validator came from.
        let mut probe_url = story_url.clone();
        if r1.header("last-modified").is_none() {
            polite.wait().await;
            probe_url = "https://www.fanfiction.net/".to_string();
            r1 = polite_fetch(&pipeline, get(&probe_url).route(RouteClass::Page)).await;
        }
        if let Some(lm) = r1
            .validators
            .clone()
            .and_then(|v| v.last_modified)
            .or_else(|| r1.header("last-modified").map(str::to_string))
        {
            polite.wait().await;
            let r2 = polite_fetch(
                &pipeline,
                get(&probe_url)
                    .route(RouteClass::Page)
                    .cache(CacheMode::Revalidate)
                    .header("if-modified-since", lm.as_str()),
            )
            .await;
            assert_eq!(
                r2.status, 304,
                "FFN answers If-Modified-Since on {probe_url}"
            );
        }
    }
}
