//! Offline, fixture-driven tests for the `NovelDex` engine.
//!
//! Fixtures under `fixtures/noveldex/` record the keyless `/api/ai/*` JSON
//! endpoints (2026-12-11): search results, series metadata (`chapters=none`)
//! and a first chapters page (`limit=100`). The v1 content endpoint needs an
//! API key, so its response is a hand-written JSON body in the test. Re-record
//! with `WFP_RECORD=1 cargo test -p wf-engines --test noveldex -- --ignored`
//! (dev machine only; anonymous GETs, spaced).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "../src/record_forums.rs"]
mod record;

use std::sync::Arc;
use std::time::{Duration, Instant};

use url::Url;
use wf_core::Error;
use wf_core::fetch::RouteClass;
use wf_core::ids::providers;
use wf_engine::testing::{Fixture, FixtureFetcher, load_fixture};
use wf_engine::types::{ChapterRef, SearchQuery, SourceRef};
use wf_engine::{Credentials, Ctx, Engine, EngineOptions, ListMode};
use wf_engines::noveldex;

const SLUG: &str = "the-medieval-heretic-king-develops-way-too-well";
const SERIES_URL: &str =
    "https://noveldex.io/series/novel/the-medieval-heretic-king-develops-way-too-well/";

fn ctx<'a>(fetcher: &'a FixtureFetcher, creds: Option<&'a Credentials>) -> Ctx<'a> {
    Ctx {
        fetcher,
        creds,
        options: EngineOptions::empty(),
        deadline: Instant::now() + Duration::from_secs(5),
        token: wf_core::fetch::FetchRequest::get("about:blank").token,
        provider: providers::NOVELDEX,
    }
}

fn fixture_dir() -> std::path::PathBuf {
    wf_engine::fixture_dir!().join("noveldex")
}

fn load(name: &str) -> Fixture {
    load_fixture(&fixture_dir(), name).unwrap_or_else(|e| panic!("fixture {name}: {e}"))
}

fn fetcher_with(names: &[&str]) -> FixtureFetcher {
    let mut f = FixtureFetcher::new();
    for name in names {
        f = f.with_fixture(load(name));
    }
    f
}

fn engine() -> Arc<dyn Engine> {
    noveldex::engine()
}

fn src() -> SourceRef {
    SourceRef::new(
        providers::NOVELDEX,
        SLUG,
        Url::parse(SERIES_URL).expect("series url"),
    )
}

fn url_of(s: &str) -> Url {
    Url::parse(s).expect("valid test url")
}

// ---------------------------------------------------------------------------
// Recording driver (opt-in, dev machine only).
// ---------------------------------------------------------------------------

#[tokio::test]
#[ignore = "records live fixtures; run with WFP_RECORD=1"]
async fn record_noveldex_fixtures() {
    assert!(record::enabled(), "set WFP_RECORD=1 to record fixtures");
    let dir = fixture_dir();

    // 1. Keyless search.
    let search = record::record(
        &dir,
        "search",
        "https://noveldex.io/api/ai/search?q=heretic",
    )
    .expect("search");
    assert_eq!(search.status, 200);
    let text = String::from_utf8_lossy(&search.body);
    assert!(
        text.contains("\"results\""),
        "search JSON shape changed: {text:.200}"
    );
    record::pause();

    // 2. Series metadata + 3. first chapter page, for one novel from search.
    let re = regex::Regex::new(r#""slug":"([^"]+)""#).expect("static regex");
    let slug = re
        .captures(&text)
        .map(|c| c[1].to_string())
        .expect("a slug in search results");
    let series = record::record(
        &dir,
        "series",
        &format!("https://noveldex.io/api/ai/series/{slug}?chapters=none"),
    )
    .expect("series");
    assert_eq!(series.status, 200);
    assert!(
        String::from_utf8_lossy(&series.body).contains("\"latest_chapter\""),
        "metadata must carry the change signal"
    );
    record::pause();
    let chapters = record::record(
        &dir,
        "chapters",
        &format!("https://noveldex.io/api/ai/series/{slug}/chapters?limit=100"),
    )
    .expect("chapters");
    assert_eq!(chapters.status, 200);
    assert!(
        String::from_utf8_lossy(&chapters.body).contains("\"chapters\":["),
        "chapter page shape changed"
    );
}

// ---------------------------------------------------------------------------
// URL parsing.
// ---------------------------------------------------------------------------

#[test]
fn parse_url_handles_series_and_chapter_urls() {
    let engine = engine();
    let cases = [
        (
            "https://noveldex.io/series/novel/omniscient-reader",
            "omniscient-reader",
            "https://noveldex.io/series/novel/omniscient-reader/",
        ),
        (
            "https://noveldex.io/series/comic/solo-leveling/",
            "solo-leveling",
            "https://noveldex.io/series/comic/solo-leveling/",
        ),
        (
            "https://noveldex.io/series/novel/x/chapter/12",
            "x",
            "https://noveldex.io/series/novel/x/",
        ),
    ];
    for (input, ext_id, canonical) in cases {
        let src = engine
            .parse_url(&url_of(input))
            .unwrap_or_else(|| panic!("must parse {input}"));
        assert_eq!(src.ext_id, ext_id);
        assert_eq!(src.url.as_str(), canonical);
    }

    // Kind detection.
    let comic = engine
        .parse_url(&url_of("https://noveldex.io/series/comic/solo-leveling/"))
        .expect("comic url");
    assert_eq!(
        comic.url.as_str(),
        "https://noveldex.io/series/comic/solo-leveling/"
    );

    // Foreign hosts and non-series paths are rejected.
    assert!(
        engine
            .parse_url(&url_of("https://noveldex.com/series/novel/x/"))
            .is_none()
    );
    assert!(
        engine
            .parse_url(&url_of("https://noveldex.io/community/x"))
            .is_none()
    );
    assert!(engine.parse_url(&url_of("https://noveldex.io/")).is_none());
}

#[test]
fn chapter_key_is_the_chapter_number() {
    let engine = engine();
    assert_eq!(
        engine
            .chapter_key(&url_of(
                "https://noveldex.io/series/novel/omniscient-reader/chapter/340"
            ))
            .as_deref(),
        Some("340")
    );
    assert_eq!(
        engine
            .chapter_key(&url_of(
                "https://noveldex.io/series/comic/x/chapter/7#reading"
            ))
            .as_deref(),
        Some("7")
    );
    assert!(
        engine
            .chapter_key(&url_of(
                "https://noveldex.io/series/novel/omniscient-reader"
            ))
            .is_none()
    );
    assert!(
        engine
            .chapter_key(&url_of("https://evil.test/series/novel/x/chapter/1"))
            .is_none()
    );
}

// ---------------------------------------------------------------------------
// Poll (Tail).
// ---------------------------------------------------------------------------

#[tokio::test]
async fn tail_poll_parses_metadata_and_the_first_chapter_page() {
    let engine = engine();
    let fetcher = fetcher_with(&["series", "chapters"]);

    let list = engine
        .list(&mut ctx(&fetcher, None), &src(), ListMode::Tail, None)
        .await
        .expect("poll")
        .modified()
        .expect("first poll is modified");

    // Metadata from /api/ai/series/{slug}?chapters=none.
    assert_eq!(
        list.info.title,
        "The Medieval Heretic King Develops Way Too Well"
    );
    assert_eq!(list.info.author, "서자아");
    assert!(list.info.description.contains("Hussite Wars"));
    assert_eq!(list.info.status, wf_core::kinds::PublishStatus::Ongoing);
    assert_eq!(list.info.kind, wf_core::kinds::Kind::Text);
    assert!(
        list.info
            .cover_url
            .as_ref()
            .is_some_and(|u| u.as_str().starts_with("https://media.noveldex.io/")),
        "cover from cover_image"
    );
    assert!(list.info.tags.contains(&"Isekai".to_string()));

    // Chapters: the recorded page carries 100 items (340 down to 241); the
    // contract orders them oldest first.
    assert_eq!(list.chapters.len(), 100);
    assert_eq!(list.chapters[0].key, "241");
    assert_eq!(list.chapters[99].key, "340");
    assert_eq!(list.chapters[99].title, "The Congress of Vienna (5)");
    assert_eq!(list.chapters[99].number, Some(340.0));
    assert!(
        list.chapters[99].published_at.is_some(),
        "published_at parsed from the API timestamp"
    );
    assert_eq!(
        list.chapters[99].url.as_ref().map(Url::as_str),
        Some(
            "https://noveldex.io/series/novel/the-medieval-heretic-king-develops-way-too-well/chapter/340"
        )
    );

    // Change detection: no validators on this API (no-store), so the state
    // carries only the body hash; window is a tail.
    assert_eq!(list.state.newest_key.as_deref(), Some("340"));
    assert!(list.state.body_hash.is_some());
    assert!(
        list.state
            .validators
            .as_ref()
            .is_none_or(wf_core::fetch::Validators::is_empty)
    );
    assert!(!list.state.complete);
    assert_eq!(list.window, wf_engine::Window::Tail);

    // The metadata request used the exact ?chapters=none URL and the listing
    // cache mode.
    let requests = fetcher.requests();
    assert_eq!(
        requests[0].url.as_str(),
        format!("https://noveldex.io/api/ai/series/{SLUG}?chapters=none")
    );
    assert_eq!(requests[0].cache, wf_core::fetch::CacheMode::Revalidate);
    assert_eq!(requests[0].route, RouteClass::Api);
    // …and the chapter page followed it, latest first.
    assert_eq!(
        requests[1].url.as_str(),
        format!("https://noveldex.io/api/ai/series/{SLUG}/chapters?limit=100")
    );
}

#[tokio::test]
async fn identical_body_short_circuits_via_the_hash() {
    let engine = engine();
    let fetcher = fetcher_with(&["series", "chapters"]);

    let first = engine
        .list(&mut ctx(&fetcher, None), &src(), ListMode::Tail, None)
        .await
        .expect("first poll")
        .modified()
        .expect("modified");

    let second = engine
        .list(
            &mut ctx(&fetcher, None),
            &src(),
            ListMode::Tail,
            Some(&first.state),
        )
        .await
        .expect("second poll");
    assert!(
        second.is_not_modified(),
        "an unchanged 1.1 KB JSON must not re-parse"
    );

    let requests = fetcher.requests();
    assert_eq!(requests.len(), 3, "second poll: metadata only, then stop");
    assert_eq!(
        requests[2].url.as_str(),
        format!("https://noveldex.io/api/ai/series/{SLUG}?chapters=none")
    );
}

// ---------------------------------------------------------------------------
// Full list pagination.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn full_list_walks_pages_and_stops_on_fresh_exhaustion() {
    let engine = engine();
    let first_page = load("chapters");
    let mut fetcher = FixtureFetcher::new().with_fixture(first_page.clone());
    // A second page requested with the `number` cursor: registered with the
    // same recorded body — the dedupe logic must recognise that nothing is
    // new and stop (a real site would answer with older chapters, in which
    // case the walk continues the same way).
    let headers: Vec<(String, String)> = first_page
        .headers
        .iter()
        .map(|(k, v)| {
            (
                k.as_str().to_owned(),
                v.to_str().unwrap_or_default().to_owned(),
            )
        })
        .collect();
    let refs: Vec<(&str, &str)> = headers
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    fetcher = fetcher.with(
        &format!("https://noveldex.io/api/ai/series/{SLUG}/chapters?limit=100&number=241"),
        first_page.status,
        &refs,
        first_page.body,
    );
    // The metadata endpoint must exist too.
    let series = load("series");
    let series_headers: Vec<(String, String)> = series
        .headers
        .iter()
        .map(|(k, v)| {
            (
                k.as_str().to_owned(),
                v.to_str().unwrap_or_default().to_owned(),
            )
        })
        .collect();
    let series_refs: Vec<(&str, &str)> = series_headers
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    fetcher = fetcher.with(
        &format!("https://noveldex.io/api/ai/series/{SLUG}?chapters=none"),
        series.status,
        &series_refs,
        series.body,
    );

    let list = engine
        .list(&mut ctx(&fetcher, None), &src(), ListMode::Full, None)
        .await
        .expect("full list")
        .modified()
        .expect("modified");

    // The second page added nothing new (same recorded body), so exactly two
    // chapter pages were fetched and the list is complete.
    assert_eq!(list.chapters.len(), 100);
    assert_eq!(list.chapters[0].key, "241");
    assert_eq!(list.chapters[99].key, "340");
    assert!(list.state.complete);
    assert_eq!(list.window, wf_engine::Window::Full);
    let chapter_requests = fetcher
        .requests()
        .iter()
        .filter(|r| r.url.as_str().contains("/chapters"))
        .count();
    assert_eq!(
        chapter_requests, 2,
        "walk stops when a page yields nothing new"
    );
}

// ---------------------------------------------------------------------------
// Content.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn content_without_an_api_key_is_unavailable() {
    let engine = engine();
    let fetcher = FixtureFetcher::new();
    let chapter = ChapterRef::new("340", "Chapter 340");
    let body = engine
        .content(&mut ctx(&fetcher, None), &src(), &chapter, None)
        .await
        .expect("ok")
        .modified()
        .expect("modified");
    let wf_engine::ChapterBody::Unavailable { reason } = body else {
        panic!("expected Unavailable, got {body:?}");
    };
    assert!(
        reason.contains("API key"),
        "reason explains the fix: {reason}"
    );
    assert_eq!(
        fetcher.request_count(),
        0,
        "no fetch attempted without a key"
    );
}

#[tokio::test]
async fn content_with_an_api_key_fetches_the_v1_chapter() {
    let engine = engine();
    let fetcher = FixtureFetcher::new().with(
        &format!("https://noveldex.io/api/v1/series/{SLUG}/chapters/340"),
        200,
        &[("content-type", "application/json")],
        r#"{"number":340,"title":"The Congress of Vienna (5)","content":"<p>Smoke hung over the city.</p>","published_at":"2026-12-11T19:55:16.893Z"}"#,
    );
    let creds = Credentials {
        secrets: [("api_key".to_string(), "ndx_sk_test".to_string())]
            .into_iter()
            .collect(),
        ..Credentials::default()
    };
    let chapter = ChapterRef::new("340", "Chapter 340");
    let body = engine
        .content(&mut ctx(&fetcher, Some(&creds)), &src(), &chapter, None)
        .await
        .expect("ok")
        .modified()
        .expect("modified");
    let wf_engine::ChapterBody::Text(html) = body else {
        panic!("expected text, got {body:?}");
    };
    assert_eq!(html.html, "<p>Smoke hung over the city.</p>");
    assert_eq!(html.title.as_deref(), Some("The Congress of Vienna (5)"));
    let request = &fetcher.requests()[0];
    assert_eq!(
        request.url.as_str(),
        format!("https://noveldex.io/api/v1/series/{SLUG}/chapters/340")
    );
    assert_eq!(
        request
            .headers
            .get("authorization")
            .and_then(|v| v.to_str().ok()),
        Some("Bearer ndx_sk_test"),
        "the v1 request carries the key"
    );
}

#[tokio::test]
async fn rejected_v1_keys_are_unauthenticated() {
    let engine = engine();
    let fetcher = FixtureFetcher::new().with(
        &format!("https://noveldex.io/api/v1/series/{SLUG}/chapters/340"),
        401,
        &[("content-type", "application/json")],
        r#"{"code":"AUTH-HEADER-MISSING"}"#,
    );
    let creds = Credentials {
        secrets: [("api_key".to_string(), "stale".to_string())]
            .into_iter()
            .collect(),
        ..Credentials::default()
    };
    let chapter = ChapterRef::new("340", "Chapter 340");
    let result = engine
        .content(&mut ctx(&fetcher, Some(&creds)), &src(), &chapter, None)
        .await;
    assert!(
        matches!(&result, Err(Error::Unauthenticated(_))),
        "expected Unauthenticated, got {result:?}"
    );
}

// ---------------------------------------------------------------------------
// Search.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn search_parses_the_recorded_results() {
    let engine = engine();
    let fetcher = fetcher_with(&["search"]);
    let hits = engine
        .search(&mut ctx(&fetcher, None), &SearchQuery::new("heretic"))
        .await
        .expect("search");
    assert!(!hits.is_empty(), "the recorded query has results");
    let first = &hits[0];
    assert_eq!(
        first.info.title,
        "The Medieval Heretic King Develops Way Too Well"
    );
    assert_eq!(first.source.ext_id, SLUG);
    assert_eq!(first.source.url.as_str(), SERIES_URL);
    assert_eq!(first.chapter_count, Some(340));
    assert_eq!(first.info.kind, wf_core::kinds::Kind::Text);
    assert!(first.info.author.contains("서자아") || first.info.author.is_empty());
}

#[tokio::test]
async fn search_honours_the_kind_filter() {
    let engine = engine();
    let fetcher = FixtureFetcher::new().with(
        "https://noveldex.io/api/ai/search?q=solo&type=COMIC",
        200,
        &[("content-type", "application/json")],
        r#"{"query":"solo","results":[{"slug":"solo-leveling","title":"Solo Leveling","type":"COMIC","author":"slug","chapter_count":180}],"total":1}"#,
    );
    let hits = engine
        .search(
            &mut ctx(&fetcher, None),
            &SearchQuery {
                kind: Some(wf_core::kinds::Kind::Comic),
                ..SearchQuery::new("solo")
            },
        )
        .await
        .expect("search");
    assert_eq!(hits.len(), 1);
    assert_eq!(
        hits[0].source.url.as_str(),
        "https://noveldex.io/series/comic/solo-leveling/"
    );
    assert_eq!(hits[0].info.kind, wf_core::kinds::Kind::Comic);
    assert_eq!(
        fetcher.requests()[0].url.as_str(),
        "https://noveldex.io/api/ai/search?q=solo&type=COMIC"
    );
}

// ---------------------------------------------------------------------------
// Descriptor.
// ---------------------------------------------------------------------------

#[test]
fn descriptor_matches_the_noveldex_budget() {
    let engine = engine();
    let d = engine.descriptor();
    assert_eq!(d.provider, providers::NOVELDEX);
    assert!(d.rate.requests_per_second <= 2.0);
    assert_eq!(d.cadence.target, Duration::from_mins(30));
    assert!(d.capabilities.list && d.capabilities.search && d.capabilities.content);
}
