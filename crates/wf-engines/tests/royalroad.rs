//! Offline, fixture-driven regression tests for the Royal Road engine.
//!
//! Fixtures were recorded live from www.royalroad.com (fiction 21220, Mother
//! of Learning) on 2026-12-12; see `src/royalroad.rs` for the recorder.
//! Tests may assert with `unwrap`/`expect`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use url::Url;
use wf_core::fetch::CacheMode;
use wf_core::ids::providers;
use wf_core::time::Timestamp;
use wf_core::{Error, Result};
use wf_engine::testing::{FixtureFetcher, load_fixture};
use wf_engine::{
    ChapterBody, Ctx, EngineOptions, ListMode, ListState, Registry, SearchQuery, SourceRef,
};
use wf_engines::royalroad::{chapter_url, engine, feed_url, fiction_url};

fn ctx(fetcher: &FixtureFetcher) -> Ctx<'_> {
    // `wf-engines` does not depend on `tokio-util`, so the token is minted
    // through `wf_core::fetch::FetchRequest`'s public field instead.
    let token = wf_core::fetch::FetchRequest::get("about:blank").token;
    Ctx {
        fetcher,
        creds: None,
        options: EngineOptions::empty(),
        deadline: Instant::now() + Duration::from_secs(30),
        token,
        provider: providers::ROYALROAD,
    }
}

fn fixtures_dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/royalroad")
}

fn fetcher_with(names: &[&str]) -> FixtureFetcher {
    let mut fetcher = FixtureFetcher::new();
    for name in names {
        let fixture = load_fixture(&fixtures_dir(), name).expect("fixture loads");
        fetcher = fetcher.with_fixture(fixture);
    }
    fetcher
}

fn src() -> SourceRef {
    SourceRef::new(
        providers::ROYALROAD,
        "21220",
        fiction_url("21220").expect("static url"),
    )
}

#[test]
fn parse_url_accepts_id_with_or_without_slug() {
    let rr = engine();
    let cases = [
        ("https://www.royalroad.com/fiction/21220", "21220"),
        (
            "https://www.royalroad.com/fiction/21220/mother-of-learning",
            "21220",
        ),
        ("https://royalroad.com/fiction/21220", "21220"),
        (
            "https://www.royalroad.com/fiction/21220/mother-of-learning?x=1",
            "21220",
        ),
        ("https://www.royalroad.com/fiction/21220/", "21220"),
        ("https://mirror.royalroad.com/fiction/21220", "21220"),
        // The feed URL names the same fiction (OPML, the legacy app).
        ("https://www.royalroad.com/syndication/21220", "21220"),
    ];
    for (raw, id) in cases {
        let url = Url::parse(raw).expect("valid url");
        let parsed = rr.parse_url(&url).unwrap_or_else(|| panic!("parses {raw}"));
        assert_eq!(parsed.provider, providers::ROYALROAD);
        assert_eq!(parsed.ext_id, id);
        assert_eq!(
            parsed.url.as_str(),
            "https://www.royalroad.com/fiction/{id}".replace("{id}", id)
        );
    }
}

#[test]
fn parse_url_rejects_chapters_and_foreign_hosts() {
    let rr = engine();
    let rejects = [
        // A chapter URL never reveals its fiction id.
        "https://www.royalroad.com/fiction/chapter/301778",
        "https://www.royalroad.com/fiction/21220/mother-of-learning/chapter/301778/1-good-morning-brother",
        // Not a fiction path.
        "https://www.royalroad.com/syndication",
        "https://www.royalroad.com/fictions/search?search=x",
        "https://www.royalroad.com/",
        // Foreign hosts and junk ids.
        "https://www.fanfiction.net/s/5782108/1/",
        "https://forums.spacebattles.com/threads/x.12345/",
        "https://www.royalroad.evil/fiction/21220",
        "https://www.royalroad.com/fiction/not-a-number",
    ];
    for raw in rejects {
        let url = Url::parse(raw).expect("valid url");
        assert!(rr.parse_url(&url).is_none(), "must reject {raw}");
    }
}

#[test]
fn chapter_key_is_the_chapter_id() {
    let rr = engine();
    let cases = [
        (
            "https://www.royalroad.com/fiction/chapter/301778",
            Some("301778"),
        ),
        (
            "https://www.royalroad.com/fiction/21220/mother-of-learning/chapter/301778/1-good-morning-brother",
            Some("301778"),
        ),
        (
            "https://www.royalroad.com/fiction/21220/mother-of-learning/chapter/301778",
            Some("301778"),
        ),
        (
            "https://www.royalroad.com/fiction/21220/mother-of-learning",
            None,
        ),
        ("https://example.com/fiction/chapter/9", None),
    ];
    for (raw, want) in cases {
        let url = Url::parse(raw).expect("valid url");
        assert_eq!(rr.chapter_key(&url).as_deref(), want, "for {raw}");
    }
}

#[tokio::test]
async fn feed_poll_parses_ten_items_with_chapter_bodies() {
    let fetcher = fetcher_with(&["feed"]);
    let rr = engine();
    let list = rr
        .list(&mut ctx(&fetcher), &src(), ListMode::Tail, None)
        .await
        .expect("poll")
        .modified()
        .expect("modified");

    // Exactly the 10 most recent chapter events, oldest first.
    assert_eq!(list.chapters.len(), 10);
    let keys: Vec<&str> = list.chapters.iter().map(|c| c.key.as_str()).collect();
    assert_eq!(
        keys,
        [
            "371224", "386938", "400666", "452729", "452730", "452733", "452736", "455876",
            "455877", "1269041"
        ]
    );

    let first = &list.chapters[0];
    assert!(first.title.contains("Mother of Learning"));
    assert_eq!(
        first.published_at,
        Timestamp::parse_rfc3339("2019-06-11T22:07:41+00:00").ok(),
        "oldest item's real pubDate"
    );

    // The RSS <description> is the full chapter HTML, delivered with the poll.
    for chapter in &list.chapters {
        match &chapter.body {
            Some(ChapterBody::Text(fragment)) => {
                assert!(fragment.html.contains("<p"), "chapter html is present");
                assert_eq!(
                    fragment.base_url.as_ref(),
                    chapter.url.as_ref(),
                    "base url is the chapter link"
                );
            }
            other => panic!("expected an embedded text body, got {other:?}"),
        }
    }

    // Feed-level metadata is free.
    assert_eq!(list.info.title, "Mother of Learning");
    assert_eq!(list.window, wf_engine::Window::Tail);
    assert!(!list.state.complete);
    assert_eq!(list.state.newest_key.as_deref(), Some("1269041"));
}

#[tokio::test]
async fn unchanged_feed_is_detected_by_body_hash() {
    let fetcher = fetcher_with(&["feed"]);
    let rr = engine();

    let first = rr
        .list(&mut ctx(&fetcher), &src(), ListMode::Tail, None)
        .await
        .expect("first poll")
        .modified()
        .expect("first poll is modified");

    // Royal Road serves no validators: change detection is the body hash.
    assert!(
        first
            .state
            .validators
            .as_ref()
            .is_none_or(wf_core::fetch::Validators::is_empty),
        "origin offers no validators"
    );
    assert!(first.state.body_hash.is_some());

    let second = rr
        .list(
            &mut ctx(&fetcher),
            &src(),
            ListMode::Tail,
            Some(&first.state),
        )
        .await
        .expect("second poll");
    assert!(
        second.is_not_modified(),
        "identical body must short-circuit"
    );

    let requests = fetcher.requests();
    assert_eq!(requests.len(), 2, "no parsing, no extra requests");
    assert_eq!(
        requests[1].validators.as_ref().and_then(|v| v.etag.clone()),
        None,
        "nothing to send conditionally"
    );
    assert_eq!(requests[1].cache, CacheMode::Revalidate);
    assert_eq!(requests[1].route, wf_core::fetch::RouteClass::Feed);
}

#[tokio::test]
async fn full_list_parses_the_chapter_table() {
    let fetcher = fetcher_with(&["fiction"]);
    let rr = engine();
    let list = rr
        .list(&mut ctx(&fetcher), &src(), ListMode::Full, None)
        .await
        .expect("full list")
        .modified()
        .expect("full list is modified");

    assert_eq!(list.chapters.len(), 109, "every chapter row parses");
    assert_eq!(list.window, wf_engine::Window::Full);
    assert!(list.state.complete);
    assert_eq!(list.state.newest_key.as_deref(), Some("1269041"));

    // Oldest first: chapter 1 leads, with its exact timestamp.
    let first = &list.chapters[0];
    assert_eq!(first.key, "301778");
    assert_eq!(first.number, Some(301_778.0));
    assert!(
        first.title.ends_with("1. Good Morning Brother"),
        "{}",
        first.title
    );
    assert_eq!(
        first.published_at,
        Timestamp::parse_rfc3339("2018-10-28T21:34:43+00:00").ok()
    );
    assert_eq!(list.chapters.last().expect("non-empty").key, "1269041");
    for pair in list.chapters.windows(2) {
        assert!(
            pair[0].key.parse::<u64>().expect("numeric")
                <= pair[1].key.parse::<u64>().expect("numeric"),
            "keys ascend"
        );
    }

    // Metadata comes from the page's application/ld+json.
    assert_eq!(list.info.title, "Mother of Learning");
    assert_eq!(list.info.author, "nobody103");
    assert!(list.info.description.contains("Zorian"), "ld+json synopsis");
    assert_eq!(
        list.info.cover_url.as_ref().map(Url::as_str),
        Some(
            "https://www.royalroadcdn.com/public/covers-full/21220-mother-of-learning.webp?time=1637247458"
        )
    );
}

#[tokio::test]
async fn full_list_insists_on_a_body() {
    // The fiction page route with a stored etag: Full mode must strip the
    // validator (send_doc) rather than accept a 304.
    let fetcher = fetcher_with(&["fiction"]);
    let rr = engine();
    let prev = ListState {
        validators: Some(wf_core::fetch::Validators::etag("\"fiction\"")),
        complete: false,
        ..ListState::default()
    };
    let list = rr
        .list(&mut ctx(&fetcher), &src(), ListMode::Full, Some(&prev))
        .await
        .expect("full list")
        .modified()
        .expect("body-backed in Full mode");
    assert_eq!(list.chapters.len(), 109);
    let request = &fetcher.requests()[0];
    assert!(
        request.validators.is_none(),
        "Full mode sends no validators"
    );
}

#[tokio::test]
async fn auto_switches_from_full_to_tail() {
    let fetcher = fetcher_with(&["feed", "fiction"]);
    let rr = engine();

    // First Auto run: no complete list yet -> the fiction page.
    let first = rr
        .list(&mut ctx(&fetcher), &src(), ListMode::Auto, None)
        .await
        .expect("first auto")
        .modified()
        .expect("modified");
    assert!(first.state.complete);
    assert_eq!(fetcher.requests()[0].url, fiction_url("21220").unwrap());

    // Second Auto run: complete list stored -> the syndication feed.
    let second = rr
        .list(
            &mut ctx(&fetcher),
            &src(),
            ListMode::Auto,
            Some(&first.state),
        )
        .await
        .expect("second auto")
        .modified()
        .expect("modified");
    assert_eq!(fetcher.requests()[1].url, feed_url("21220").unwrap());
    assert_eq!(second.chapters.len(), 10);
}

#[tokio::test]
async fn content_parses_chapter_pages() {
    let fetcher = fetcher_with(&["chapter"]);
    let rr = engine();
    let mut chapter = wf_engine::ChapterRef::new("1269041", "New story is out - Zenith of Sorcery");
    chapter.url = Some(chapter_url("1269041").unwrap());

    let body = rr
        .content(&mut ctx(&fetcher), &src(), &chapter, None)
        .await
        .expect("content")
        .modified()
        .expect("modified");
    match body {
        ChapterBody::Text(fragment) => {
            assert!(
                fragment.html.contains("<p"),
                "inner HTML of .chapter-content"
            );
            assert!(
                fragment.html.contains("Hello dear readers"),
                "the chapter text"
            );
            assert_eq!(
                fragment.title.as_deref(),
                Some("New story is out - Zenith of Sorcery")
            );
            assert_eq!(
                fragment.base_url.as_ref(),
                Some(&chapter_url("1269041").unwrap())
            );
        }
        other => panic!("expected text body, got {other:?}"),
    }

    // A stored body hash turns the refetch into NotModified.
    let fixture = load_fixture(&fixtures_dir(), "chapter").expect("fixture");
    let prev = wf_engine::ContentState {
        body_hash: Some(wf_engine::client::body_hash(&fixture.body)),
        ..wf_engine::ContentState::default()
    };
    let again = rr
        .content(&mut ctx(&fetcher), &src(), &chapter, Some(&prev))
        .await
        .expect("content");
    assert!(again.is_not_modified());
}

#[tokio::test]
async fn search_parses_fiction_blurbs() {
    let fetcher = fetcher_with(&["search"]);
    let rr = engine();
    let hits = rr
        .search(&mut ctx(&fetcher), &SearchQuery::new("mother of learning"))
        .await
        .expect("search");
    assert!(!hits.is_empty(), "the recorded page has 20 results");
    let first = &hits[0];
    assert_eq!(first.info.title, "Mother of Learning");
    assert_eq!(first.source.ext_id, "21220");
    assert_eq!(
        first.source.url.as_str(),
        "https://www.royalroad.com/fiction/21220"
    );
    assert_eq!(first.info.status, wf_core::kinds::PublishStatus::Unknown);
    // Every hit is a well-formed fiction reference.
    for hit in &hits {
        assert!(hit.source.ext_id.parse::<u64>().is_ok());
        assert!(
            hit.source
                .url
                .as_str()
                .starts_with("https://www.royalroad.com/fiction/")
        );
    }
    let request = fetcher
        .request_to("https://www.royalroad.com/fictions/search")
        .expect("searched");
    assert_eq!(request.route, wf_core::fetch::RouteClass::Search);
}

#[tokio::test]
async fn browse_rejects_unknown_lists_and_parses_known_ones() {
    let fetcher = fetcher_with(&["browse"]);
    let rr = engine();
    let err = rr
        .browse(&mut ctx(&fetcher), "not-a-list", 1)
        .await
        .expect_err("unknown list");
    assert!(matches!(err, Error::InvalidInput(_)));

    let hits = rr
        .browse(&mut ctx(&fetcher), "trending", 1)
        .await
        .expect("browse");
    assert!(!hits.is_empty());
    for hit in &hits {
        assert!(hit.source.ext_id.parse::<u64>().is_ok());
        assert!(!hit.info.title.is_empty());
    }
    let request = fetcher
        .request_to("https://www.royalroad.com/fictions/trending")
        .expect("browsed");
    assert_eq!(request.route, wf_core::fetch::RouteClass::Search);
}

#[tokio::test]
async fn error_responses_are_classified() {
    let rr = engine();
    let feed = "https://www.royalroad.com/syndication/99";

    let missing = fetcher_with(&[]); // no route -> the fetcher 404s
    match rr
        .list(&mut ctx(&missing), &src_of("99"), ListMode::Tail, None)
        .await
    {
        Err(Error::NotFound(_)) => {}
        other => panic!("expected NotFound, got {other:?}"),
    }

    let limited = FixtureFetcher::new().with(feed, 429, &[("retry-after", "90")], "slow down");
    match rr
        .list(&mut ctx(&limited), &src_of("99"), ListMode::Tail, None)
        .await
    {
        Err(Error::RateLimited {
            retry_after: Some(d),
        }) => assert_eq!(d, Duration::from_secs(90)),
        other => panic!("expected RateLimited, got {other:?}"),
    }

    let challenged = FixtureFetcher::new().with(
        feed,
        403,
        &[("cf-mitigated", "challenge")],
        "<html>Just a moment</html>",
    );
    assert!(matches!(
        rr.list(&mut ctx(&challenged), &src_of("99"), ListMode::Tail, None)
            .await,
        Err(Error::Blocked(_))
    ));

    // An application-level 403 (not a challenge) stays a plain status error.
    let forbidden =
        FixtureFetcher::new().with(feed, 403, &[("content-type", "text/xml")], "<errors/>");
    assert!(matches!(
        rr.list(&mut ctx(&forbidden), &src_of("99"), ListMode::Tail, None)
            .await,
        Err(Error::Status { status: 403, .. })
    ));
}

fn src_of(id: &str) -> SourceRef {
    SourceRef::new(
        providers::ROYALROAD,
        id,
        fiction_url(id).expect("static url"),
    )
}

#[test]
fn descriptor_and_capabilities_are_truthful() {
    let rr = engine();
    let desc = rr.descriptor();
    assert_eq!(desc.provider, providers::ROYALROAD);
    assert_eq!(desc.kind, wf_core::kinds::Kind::Text);
    assert_eq!(desc.homepage.as_str(), "https://www.royalroad.com/");
    let caps = &desc.capabilities;
    assert!(caps.list && caps.content && caps.search && caps.browse);
    assert!(!caps.pages);
    assert!((desc.rate.requests_per_second - 1.0).abs() < f64::EPSILON);
    assert_eq!(desc.rate.max_concurrent, 2);
    assert_eq!(desc.rate.burst, 2);
    assert_eq!(desc.cadence.target, Duration::from_mins(15));
}

#[test]
fn registers_into_the_registry() {
    let mut registry = Registry::empty();
    registry.register(engine());
    let (found, parsed) = registry
        .by_url(
            &Url::parse("https://www.royalroad.com/fiction/21220/mother-of-learning").expect("url"),
        )
        .expect("engine matches");
    assert_eq!(found.descriptor().provider, providers::ROYALROAD);
    assert_eq!(parsed.ext_id, "21220");
    let (_, key) = registry
        .chapter_key(&Url::parse("https://www.royalroad.com/fiction/chapter/1269041").expect("url"))
        .expect("chapter key");
    assert_eq!(key, "1269041");
    assert!(
        registry
            .by_url(&Url::parse("https://example.com/fiction/1").expect("url"))
            .is_none()
    );
}

#[test]
fn feed_url_helpers_are_stable() {
    assert_eq!(
        feed_url("21220").unwrap().as_str(),
        "https://www.royalroad.com/syndication/21220"
    );
    assert_eq!(
        fiction_url("21220").unwrap().as_str(),
        "https://www.royalroad.com/fiction/21220"
    );
    assert_eq!(
        chapter_url("1269041").unwrap().as_str(),
        "https://www.royalroad.com/fiction/chapter/1269041"
    );
    let _ = Arc::clone(&engine());
    let _ = Result::<()>::Ok(());
}
