//! A worked example of the engine contract.
//!
//! `ExampleEngine` is the smallest engine that is still complete, and the
//! tests below pin the guarantees every real engine relies on. When writing a
// Tests may assert with `unwrap`/`expect`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! new engine, copy this file's shape: build an [`Engine`], drive it through a
//! [`Ctx`] backed by a [`FixtureFetcher`], and assert both on what it parsed
//! and on what it requested.

use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;
use url::Url;
use wf_core::fetch::CacheMode;
use wf_core::ids::providers;
use wf_core::kinds::{Kind, PublishStatus};
use wf_core::{Error, Result};
use wf_engine::client::Doc;
use wf_engine::testing::FixtureFetcher;
use wf_engine::{
    Capabilities, ChapterBody, ChapterList, ChapterRef, ContentState, Credentials, Ctx, Descriptor,
    Engine, EngineOptions, Fetched, HtmlFragment, ListMode, ListState, Registry, SearchQuery,
    SourceRef, Window,
};

/// `https://example.test/story/{id}` with a text feed at `/story/{id}/feed`
/// whose body is `key|title|epoch_secs` lines, newest first.
struct ExampleEngine {
    desc: Descriptor,
}

impl ExampleEngine {
    fn arc() -> Arc<dyn Engine> {
        Arc::new(Self {
            desc: Descriptor::new(
                providers::ROYALROAD,
                "Example",
                "https://example.test",
                Kind::Text,
            )
            .capabilities(Capabilities {
                list: true,
                content: true,
                search: true,
                ..CAPABILITIES_DEFAULT
            }),
        })
    }
}

const CAPABILITIES_DEFAULT: Capabilities = Capabilities {
    list: false,
    content: false,
    pages: false,
    search: false,
    browse: false,
};

#[async_trait]
impl Engine for ExampleEngine {
    fn descriptor(&self) -> &Descriptor {
        &self.desc
    }

    fn parse_url(&self, url: &Url) -> Option<SourceRef> {
        if url.host_str() != Some("example.test") {
            return None;
        }
        let id = url.path_segments()?.nth(1)?.parse::<u64>().ok()?;
        Some(SourceRef::new(
            providers::ROYALROAD,
            id.to_string(),
            Url::parse(&format!("https://example.test/story/{id}")).ok()?,
        ))
    }

    fn chapter_key(&self, url: &Url) -> Option<String> {
        let mut segments = url.path_segments()?;
        if segments.next()? != "chapter" {
            return None;
        }
        Some(segments.next()?.to_string())
    }

    async fn list(
        &self,
        cx: &mut Ctx<'_>,
        src: &SourceRef,
        _mode: ListMode,
        prev: Option<&ListState>,
    ) -> Result<Fetched<ChapterList>> {
        let url = Url::parse(&format!("https://example.test/story/{}/feed", src.ext_id))?;
        // A listing: route class Feed, cache mode Revalidate, validators sent.
        let doc = match cx.get(&url).listing().list_state(prev).send().await? {
            Fetched::Modified(doc) => doc,
            Fetched::NotModified => return Ok(Fetched::NotModified),
        };
        let mut chapters = parse_feed(&doc);
        chapters.sort_by(|a, b| {
            a.published_at
                .cmp(&b.published_at)
                .then_with(|| a.key.cmp(&b.key))
        });
        Ok(Fetched::Modified(ChapterList {
            info: wf_engine::SeriesInfo {
                title: format!("Story {}", src.ext_id),
                status: PublishStatus::Ongoing,
                ..Default::default()
            },
            chapters,
            state: ListState {
                validators: doc.validators.clone(),
                body_hash: Some(doc.body_hash.clone()),
                complete: false,
                ..ListState::default()
            },
            window: Window::Tail,
        }))
    }

    async fn content(
        &self,
        cx: &mut Ctx<'_>,
        src: &SourceRef,
        chapter: &ChapterRef,
        prev: Option<&ContentState>,
    ) -> Result<Fetched<ChapterBody>> {
        let url = Url::parse(&format!(
            "https://example.test/story/{}/chapter/{}",
            src.ext_id, chapter.key
        ))?;
        let doc = match cx.get(&url).content_state(prev).send().await? {
            Fetched::Modified(doc) => doc,
            Fetched::NotModified => return Ok(Fetched::NotModified),
        };
        Ok(Fetched::Modified(ChapterBody::Text(HtmlFragment {
            html: doc.text_owned(),
            base_url: Some(url),
            title: Some(chapter.title.clone()),
        })))
    }

    async fn search(
        &self,
        cx: &mut Ctx<'_>,
        query: &SearchQuery,
    ) -> Result<Vec<wf_engine::SearchHit>> {
        let url = Url::parse(&format!(
            "https://example.test/search?q={}",
            url::form_urlencoded::byte_serialize(query.text.as_bytes()).collect::<String>()
        ))?;
        let doc = cx
            .get(&url)
            .route(wf_core::fetch::RouteClass::Search)
            .send_doc()
            .await?;
        Ok(parse_feed(&doc)
            .into_iter()
            .map(|c| wf_engine::SearchHit {
                source: SourceRef::new(
                    providers::ROYALROAD,
                    c.key.clone(),
                    wf_core::fetch::parse_url_or_blank(&format!(
                        "https://example.test/story/{}",
                        c.key
                    )),
                ),
                info: wf_engine::SeriesInfo {
                    title: c.title,
                    ..Default::default()
                },
                chapter_count: None,
                updated_at: c.published_at,
            })
            .collect())
    }
}

fn parse_feed(doc: &Doc) -> Vec<ChapterRef> {
    doc.text()
        .lines()
        .filter_map(|line| {
            let mut parts = line.split('|');
            let key = parts.next()?.trim().to_string();
            let title = parts.next()?.trim().to_string();
            let secs: i64 = parts.next()?.trim().parse().ok()?;
            let mut chapter = ChapterRef::new(key, title);
            chapter.published_at = Some(wf_core::time::Timestamp::from_secs(secs));
            Some(chapter)
        })
        .collect()
}

fn ctx<'a>(fetcher: &'a FixtureFetcher, creds: Option<&'a Credentials>) -> Ctx<'a> {
    Ctx {
        fetcher,
        creds,
        options: EngineOptions::empty(),
        deadline: Instant::now() + Duration::from_secs(5),
        token: CancellationToken::new(),
        provider: providers::ROYALROAD,
    }
}

const FEED: &str = "https://example.test/story/42/feed";
const FEED_BODY: &str =
    "103|Chapter Three|1797000000\n102|Chapter Two|1796900000\n101|Chapter One|1796800000\n";

#[tokio::test]
async fn registry_resolves_engines_and_keys() {
    let mut registry = Registry::empty();
    registry.register(ExampleEngine::arc());

    let (engine, src) = registry
        .by_url(&Url::parse("https://example.test/story/42?page=2").expect("valid url"))
        .expect("engine matches");
    assert_eq!(engine.descriptor().provider, providers::ROYALROAD);
    assert_eq!(src.ext_id, "42");
    assert_eq!(src.url.as_str(), "https://example.test/story/42");

    assert!(
        registry
            .by_url(&Url::parse("https://other.test/story/42").expect("valid url"))
            .is_none()
    );
    let (_, key) = registry
        .chapter_key(&Url::parse("https://example.test/chapter/103").expect("valid url"))
        .expect("chapter key");
    assert_eq!(key, "103");
    assert_eq!(registry.ids().count(), 1);
}

#[tokio::test]
async fn listing_is_conditional_and_returns_not_modified_on_304() {
    let fetcher = FixtureFetcher::new().with(
        FEED,
        200,
        &[("etag", "\"v1\""), ("content-type", "text/plain")],
        FEED_BODY,
    );
    let engine = ExampleEngine::arc();
    let src = SourceRef::new(
        providers::ROYALROAD,
        "42",
        Url::parse("https://example.test/story/42").expect("valid url"),
    );

    let first = engine
        .list(&mut ctx(&fetcher, None), &src, ListMode::Tail, None)
        .await
        .expect("first poll")
        .modified()
        .expect("first poll is modified");
    assert_eq!(first.chapters.len(), 3);
    // Oldest first, whatever the feed's order.
    assert_eq!(first.chapters[0].key, "101");
    assert_eq!(first.chapters[2].key, "103");
    assert_eq!(
        first
            .state
            .validators
            .as_ref()
            .and_then(|v| v.etag.as_deref()),
        Some("\"v1\"")
    );

    let second = engine
        .list(
            &mut ctx(&fetcher, None),
            &src,
            ListMode::Tail,
            Some(&first.state),
        )
        .await
        .expect("second poll");
    assert!(second.is_not_modified());

    let requests = fetcher.requests();
    assert_eq!(requests.len(), 2);
    // The second request carried the validator and used Revalidate.
    assert_eq!(
        requests[1]
            .validators
            .as_ref()
            .and_then(|v| v.etag.as_deref()),
        Some("\"v1\"")
    );
    assert_eq!(requests[1].cache, CacheMode::Revalidate);
}

#[tokio::test]
async fn listing_without_validators_short_circuits_on_body_hash() {
    let fetcher =
        FixtureFetcher::new().with(FEED, 200, &[("content-type", "text/plain")], FEED_BODY);
    let engine = ExampleEngine::arc();
    let src = SourceRef::new(
        providers::ROYALROAD,
        "42",
        Url::parse("https://example.test/story/42").expect("valid url"),
    );

    let state = engine
        .list(&mut ctx(&fetcher, None), &src, ListMode::Tail, None)
        .await
        .expect("first poll")
        .modified()
        .expect("modified")
        .state;

    // An engine that persists a body hash (as Royal Road must, since it serves
    // no validators) gets NotModified from an identical body.
    let prev = ListState {
        body_hash: Some(wf_engine::client::body_hash(FEED_BODY.as_bytes())),
        ..state
    };
    let second = engine
        .list(&mut ctx(&fetcher, None), &src, ListMode::Tail, Some(&prev))
        .await
        .expect("second poll");
    assert!(
        second.is_not_modified(),
        "identical body must not be re-parsed"
    );
}

#[tokio::test]
async fn required_body_is_never_a_304() {
    let fetcher = FixtureFetcher::new().with(FEED, 200, &[("etag", "\"v1\"")], FEED_BODY);
    let url = Url::parse(FEED).expect("valid url");
    let validators = wf_core::fetch::Validators::etag("\"v1\"");

    // With validators and Revalidate the origin answers 304.
    let not_modified = ctx(&fetcher, None)
        .get(&url)
        .listing()
        .validators(Some(&validators))
        .send()
        .await
        .expect("send");
    assert!(not_modified.is_not_modified());

    // `send_doc` strips the validators and insists on a body.
    let doc = ctx(&fetcher, None)
        .get(&url)
        .listing()
        .validators(Some(&validators))
        .send_doc()
        .await
        .expect("body");
    assert_eq!(doc.text().lines().count(), 3);
}

#[tokio::test]
async fn responses_are_classified() {
    let url = "https://example.test/story/7/feed";

    let limited = FixtureFetcher::new().with(url, 429, &[("retry-after", "120")], "slow down");
    match ctx(&limited, None)
        .get(&Url::parse(url).expect("valid url"))
        .send()
        .await
    {
        Err(Error::RateLimited {
            retry_after: Some(d),
        }) => assert_eq!(d, Duration::from_secs(120)),
        other => panic!("expected rate limit, got {other:?}"),
    }

    let challenged = FixtureFetcher::new().with(
        url,
        403,
        &[("cf-mitigated", "challenge")],
        "<html>Just a moment</html>",
    );
    assert!(matches!(
        ctx(&challenged, None)
            .get(&Url::parse(url).expect("valid url"))
            .send()
            .await,
        Err(Error::Blocked(_))
    ));

    // An application-level 403 (not a challenge) stays a plain status error for the engine to interpret.
    let forbidden = FixtureFetcher::new().with(
        url,
        403,
        &[("content-type", "application/rss+xml")],
        "<errors><error>nope</error></errors>",
    );
    assert!(matches!(
        ctx(&forbidden, None)
            .get(&Url::parse(url).expect("valid url"))
            .send()
            .await,
        Err(Error::Status { status: 403, .. })
    ));

    let missing = FixtureFetcher::new();
    assert!(matches!(
        ctx(&missing, None)
            .get(&Url::parse(url).expect("valid url"))
            .send()
            .await,
        Err(Error::NotFound(_))
    ));

    let gone = FixtureFetcher::new().with(url, 410, &[], "");
    assert!(matches!(
        ctx(&gone, None)
            .get(&Url::parse(url).expect("valid url"))
            .send()
            .await,
        Err(Error::Gone(_))
    ));
}

#[tokio::test]
async fn context_attaches_cookies_and_honours_the_deadline() {
    let fetcher = FixtureFetcher::new().with(FEED, 200, &[], FEED_BODY);
    let creds = Credentials {
        cookies: Some("session=abc".into()),
        ..Credentials::default()
    };
    let url = Url::parse(FEED).expect("valid url");

    ctx(&fetcher, Some(&creds))
        .get(&url)
        .send()
        .await
        .expect("send");
    assert_eq!(fetcher.requests()[0].cookie.as_deref(), Some("session=abc"));

    // An explicit Cookie header from the engine wins.
    ctx(&fetcher, Some(&creds))
        .get(&url)
        .header("cookie", "session=override")
        .send()
        .await
        .expect("send");
    assert_eq!(
        fetcher.requests()[1].cookie.as_deref(),
        Some("session=override")
    );

    // A past deadline fails before any request is made.
    let mut expired = ctx(&fetcher, None);
    expired.deadline = Instant::now();
    assert!(matches!(
        expired.get(&url).send().await,
        Err(Error::Timeout(_))
    ));

    // A cancelled token fails without a request.
    let cancelled = ctx(&fetcher, None);
    cancelled.token.cancel();
    assert!(matches!(
        cancelled.get(&url).send().await,
        Err(Error::Cancelled)
    ));
    assert_eq!(fetcher.request_count(), 2);
}

#[tokio::test]
async fn search_decodes_and_hits_carry_sources() {
    let fetcher = FixtureFetcher::new().with(
        "https://example.test/search?q=worm",
        200,
        &[],
        "103|Worm|1797000000\n",
    );
    let engine = ExampleEngine::arc();
    let hits = engine
        .search(&mut ctx(&fetcher, None), &SearchQuery::new("worm"))
        .await
        .expect("search");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].info.title, "Worm");
    assert_eq!(hits[0].source.ext_id, "103");
    assert_eq!(
        fetcher.requests()[0].route,
        wf_core::fetch::RouteClass::Search
    );
}

#[test]
fn fixture_loader_round_trips() {
    let dir = std::env::temp_dir().join(format!("wf-engine-fixture-{}", std::process::id()));
    wf_engine::testing::write_fixture(
        &dir,
        "plain",
        "https://example.test/a",
        200,
        &[("etag", "\"p\"")],
        b"<hello>",
        false,
    )
    .expect("write plain");
    let big = vec![0u8; 100_000];
    wf_engine::testing::write_fixture(
        &dir,
        "packed",
        "https://example.test/b",
        404,
        &[],
        &big,
        true,
    )
    .expect("write packed");

    let plain = wf_engine::testing::load_fixture(&dir, "plain").expect("load plain");
    assert_eq!(plain.status, 200);
    assert_eq!(plain.body.as_ref(), b"<hello>");
    assert_eq!(
        plain.headers.get("etag").and_then(|v| v.to_str().ok()),
        Some("\"p\"")
    );
    assert_eq!(plain.url.as_str(), "https://example.test/a");

    let packed = wf_engine::testing::load_fixture(&dir, "packed").expect("load packed");
    assert_eq!(packed.status, 404);
    assert_eq!(packed.body.len(), 100_000);
    assert!(
        dir.join("packed.body.zst").metadata().expect("stat").len() < 1_000,
        "large bodies compress well"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
