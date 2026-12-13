//! The engine client's rule for a stale copy. When a site stops answering,
//! the fetch pipeline serves the last good copy it kept, marked
//! `ResponseOrigin::Stale`. For a listing that copy must not pass for an
//! answer; for a chapter it is the text the reader asked for.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::{Duration, Instant};

use async_trait::async_trait;
use bytes::Bytes;
use tokio_util::sync::CancellationToken;
use url::Url;
use wf_core::fetch::{
    ClientTier, FetchRequest, FetchResponse, FetchStats, Fetcher, ResponseOrigin, RouteClass,
    Timings,
};
use wf_core::ids::providers;
use wf_core::{Error, Result};
use wf_engine::{Ctx, EngineOptions};

const FEED: &str = "https://example.test/story/42/feed";
const POST: &str = "https://example.test/posts/9/";
const BODY: &[u8] = b"<html>kept from an earlier, good answer</html>";

/// Answers every request with the same body, as a stale copy.
struct StaleOnly;

#[async_trait]
impl Fetcher for StaleOnly {
    async fn fetch(&self, req: FetchRequest) -> Result<FetchResponse> {
        Ok(FetchResponse {
            status: 200,
            headers: http::HeaderMap::new(),
            body: Bytes::from_static(BODY),
            validators: None,
            origin: ResponseOrigin::Stale,
            final_url: req.url,
            http_version: None,
            tier: ClientTier::Plain,
            timings: Timings::default(),
            retry_after: None,
        })
    }

    async fn invalidate(&self, _url: &Url) -> Result<()> {
        Ok(())
    }

    fn stats(&self) -> FetchStats {
        FetchStats::default()
    }
}

fn cx(fetcher: &StaleOnly) -> Ctx<'_> {
    Ctx {
        fetcher,
        creds: None,
        options: EngineOptions::empty(),
        deadline: Instant::now() + Duration::from_secs(5),
        token: CancellationToken::new(),
        provider: providers::ROYALROAD,
    }
}

#[tokio::test]
async fn a_stale_listing_is_not_an_answer() {
    let fetcher = StaleOnly;
    let err = Ctx::get(&cx(&fetcher), &Url::parse(FEED).unwrap())
        .listing()
        .send()
        .await
        .expect_err("an old copy must not pass for a fresh listing");
    let Error::Network(message) = err else {
        panic!("expected a network error, got {err:?}");
    };
    assert!(message.starts_with(FEED), "{message}");
    assert!(message.contains("did not answer"), "{message}");
}

#[tokio::test]
async fn a_stale_body_is_refused_where_a_body_is_insisted_on() {
    // The full listings (`required()`) ask for a page, not a feed: the route
    // alone would not catch them.
    let fetcher = StaleOnly;
    let err = Ctx::get(&cx(&fetcher), &Url::parse(POST).unwrap())
        .route(RouteClass::Page)
        .required()
        .send_doc()
        .await
        .expect_err("a stale page is not a fresh full listing");
    assert!(matches!(err, Error::Network(_)), "{err:?}");
}

#[tokio::test]
async fn a_stale_chapter_is_still_readable() {
    // How every engine fetches a chapter: `.send()`, never `required()`.
    let fetcher = StaleOnly;
    let doc = Ctx::get(&cx(&fetcher), &Url::parse(POST).unwrap())
        .route(RouteClass::Page)
        .send()
        .await
        .expect("a chapter's text does not change with the hour")
        .modified()
        .expect("a body came back");
    assert_eq!(doc.origin, ResponseOrigin::Stale, "and it says so");
    assert_eq!(doc.body.as_ref(), BODY);
}
