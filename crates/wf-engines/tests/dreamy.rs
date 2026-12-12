//! Offline, fixture-driven tests for the Dreamy Translations engine.
//!
//! Fixtures under `fixtures/dreamy/` record the story page (`/novel/imc`,
//! 306 chapter anchors) and a chapter page (`/novel/imc/chapter/0`) as served
//! on 2026-12-11 — selectors re-verified live that day. Re-record with
//! `WFP_RECORD=1 cargo test -p wf-engines --test dreamy -- --ignored`
//! (dev machine only; anonymous GETs, spaced).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "../src/record_forums.rs"]
mod record;

use std::sync::Arc;
use std::time::{Duration, Instant};

use url::Url;
use wf_core::Error;
use wf_core::fetch::CacheMode;
use wf_core::ids::providers;
use wf_engine::testing::{Fixture, FixtureFetcher, load_fixture};
use wf_engine::types::{ChapterRef, SourceRef};
use wf_engine::{Credentials, Ctx, Engine, EngineOptions, ListMode};
use wf_engines::dreamy;

fn ctx<'a>(fetcher: &'a FixtureFetcher, creds: Option<&'a Credentials>) -> Ctx<'a> {
    Ctx {
        fetcher,
        creds,
        options: EngineOptions::empty(),
        deadline: Instant::now() + Duration::from_secs(5),
        token: wf_core::fetch::FetchRequest::get("about:blank").token,
        provider: providers::DREAMY,
    }
}

fn fixture_dir() -> std::path::PathBuf {
    wf_engine::fixture_dir!().join("dreamy")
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
    dreamy::engine()
}

fn src(slug: &str) -> SourceRef {
    SourceRef::new(
        providers::DREAMY,
        slug,
        Url::parse(&format!("https://dreamy-translations.com/novel/{slug}")).expect("story url"),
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
async fn record_dreamy_fixtures() {
    assert!(record::enabled(), "set WFP_RECORD=1 to record fixtures");
    let dir = fixture_dir();

    let story = record::record(&dir, "story", "https://dreamy-translations.com/novel/imc")
        .expect("story page");
    assert_eq!(story.status, 200);
    let page = String::from_utf8_lossy(&story.body);
    assert!(
        page.contains("data-chapter-index"),
        "the story page must carry chapter anchors"
    );
    record::pause();

    let chapter = record::record(
        &dir,
        "chapter",
        "https://dreamy-translations.com/novel/imc/chapter/0",
    )
    .expect("chapter page");
    assert_eq!(chapter.status, 200);
    let page = String::from_utf8_lossy(&chapter.body);
    assert!(
        page.contains("chapter-content"),
        "the chapter page must carry the content article"
    );
}

// ---------------------------------------------------------------------------
// URL parsing.
// ---------------------------------------------------------------------------

#[test]
fn parse_url_handles_story_and_chapter_urls() {
    let engine = engine();
    let cases = [
        (
            "https://dreamy-translations.com/novel/imc",
            "imc",
            "https://dreamy-translations.com/novel/imc",
        ),
        (
            "https://dreamy-translations.com/novel/imc/",
            "imc",
            "https://dreamy-translations.com/novel/imc",
        ),
        (
            "https://dreamy-translations.com/novel/imc/chapter/0",
            "imc",
            "https://dreamy-translations.com/novel/imc",
        ),
        (
            "https://dreamy-translations.com/novel/imc/chapter/245",
            "imc",
            "https://dreamy-translations.com/novel/imc",
        ),
    ];
    for (input, ext_id, canonical) in cases {
        let src = engine
            .parse_url(&url_of(input))
            .unwrap_or_else(|| panic!("must parse {input}"));
        assert_eq!(src.ext_id, ext_id, "ext_id for {input}");
        assert_eq!(src.url.as_str(), canonical, "canonical for {input}");
        assert_eq!(src.provider, providers::DREAMY);
    }

    // Non-novel paths and foreign hosts are rejected.
    assert!(
        engine
            .parse_url(&url_of("https://dreamy-translations.com/store"))
            .is_none()
    );
    assert!(
        engine
            .parse_url(&url_of("https://dreamy-translations.com/novel/"))
            .is_none()
    );
    assert!(
        engine
            .parse_url(&url_of(
                "https://dreamy-translations.com.evil.test/novel/imc"
            ))
            .is_none()
    );
}

#[test]
fn chapter_key_is_the_index() {
    let engine = engine();
    assert_eq!(
        engine
            .chapter_key(&url_of(
                "https://dreamy-translations.com/novel/imc/chapter/0"
            ))
            .as_deref(),
        Some("0")
    );
    assert_eq!(
        engine
            .chapter_key(&url_of(
                "https://dreamy-translations.com/novel/imc/chapter/305"
            ))
            .as_deref(),
        Some("305")
    );
    assert!(
        engine
            .chapter_key(&url_of("https://dreamy-translations.com/novel/imc"))
            .is_none()
    );
    assert!(
        engine
            .chapter_key(&url_of("https://evil.test/novel/imc/chapter/1"))
            .is_none()
    );
}

// ---------------------------------------------------------------------------
// Story page poll (= the complete list).
// ---------------------------------------------------------------------------

#[tokio::test]
async fn story_poll_parses_metadata_and_the_chapter_list() {
    let engine = engine();
    let fetcher = fetcher_with(&["story"]);

    let list = engine
        .list(&mut ctx(&fetcher, None), &src("imc"), ListMode::Tail, None)
        .await
        .expect("poll")
        .modified()
        .expect("first poll is modified");

    // Metadata.
    assert_eq!(list.info.title, "Be Careful When Installing Mods");
    assert_eq!(list.info.author, "네뮤");
    assert_eq!(list.info.description, "This world will soon be destroyed.");
    assert!(
        list.info.cover_url.as_ref().is_some_and(|u| u
            .as_str()
            .starts_with("https://supabase.dreamy-translations.com/")),
        "cover from og:image"
    );

    // Chapters: 306 unique anchors, ascending by index (the "Start Reading"
    // duplicate never appears on today's page, but the dedupe stands guard).
    assert_eq!(list.chapters.len(), 306);
    assert_eq!(list.chapters[0].key, "0");
    assert_eq!(
        list.chapters[0].title, "0. Prologue",
        "meaningful N. prefixes kept"
    );
    assert_eq!(list.chapters[305].key, "305");
    let index_of = |c: &wf_engine::ChapterRef| c.key.parse::<u64>().expect("numeric key");
    assert!(
        list.chapters
            .windows(2)
            .all(|w| index_of(&w[0]) < index_of(&w[1])),
        "oldest first by chapter index"
    );
    assert_eq!(
        list.chapters[0].url.as_ref().map(Url::as_str),
        Some("https://dreamy-translations.com/novel/imc/chapter/0")
    );

    // The story page *is* the complete list: full window, complete state, and
    // a body hash for the next poll (the origin serves no validators).
    assert_eq!(list.window, wf_engine::Window::Full);
    assert!(list.state.complete);
    assert_eq!(list.state.newest_key.as_deref(), Some("305"));
    assert!(list.state.body_hash.is_some());
    assert!(
        list.state
            .validators
            .as_ref()
            .is_none_or(wf_core::fetch::Validators::is_empty)
    );

    // Listing requests are revalidated.
    assert_eq!(fetcher.requests()[0].cache, CacheMode::Revalidate);
}

#[tokio::test]
async fn identical_story_body_short_circuits() {
    let engine = engine();
    let fetcher = fetcher_with(&["story"]);

    let first = engine
        .list(&mut ctx(&fetcher, None), &src("imc"), ListMode::Tail, None)
        .await
        .expect("first poll")
        .modified()
        .expect("modified");

    let second = engine
        .list(
            &mut ctx(&fetcher, None),
            &src("imc"),
            ListMode::Tail,
            Some(&first.state),
        )
        .await
        .expect("second poll");
    assert!(
        second.is_not_modified(),
        "identical story page must not re-parse"
    );
    assert_eq!(fetcher.request_count(), 2);
}

// ---------------------------------------------------------------------------
// Chapter content.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn chapter_content_parses_the_recorded_page() {
    let engine = engine();
    let fetcher = fetcher_with(&["chapter"]);
    let chapter = ChapterRef::new("0", "0. Prologue");

    let body = engine
        .content(&mut ctx(&fetcher, None), &src("imc"), &chapter, None)
        .await
        .expect("content")
        .modified()
        .expect("modified");

    let wf_engine::ChapterBody::Text(html) = body else {
        panic!("expected text, got {body:?}");
    };
    // The inner HTML of article.chapter-content — raw, unsanitised.
    assert!(
        !html.html.is_empty(),
        "the chapter article carries the prose"
    );
    assert!(
        html.base_url
            .as_ref()
            .is_some_and(|u| u.as_str().ends_with("/novel/imc/chapter/0")),
        "base_url is the chapter page: {:?}",
        html.base_url
    );
    // Title from the big button under <main>.
    assert_eq!(html.title.as_deref(), Some("0. Prologue"));
}

#[tokio::test]
async fn premium_chapters_report_unavailable() {
    let engine = engine();
    let page = r#"<html><body>
        <main><p>You are reading "Some Novel".</p><p>Sign in for Pass to read premium chapters.</p></main>
    </body></html>"#;
    let fetcher = FixtureFetcher::new().with(
        "https://dreamy-translations.com/novel/imc/chapter/9",
        200,
        &[("content-type", "text/html")],
        page,
    );
    let chapter = ChapterRef::new("9", "Chapter 9");
    let body = engine
        .content(&mut ctx(&fetcher, None), &src("imc"), &chapter, None)
        .await
        .expect("ok")
        .modified()
        .expect("modified");
    let wf_engine::ChapterBody::Unavailable { reason } = body else {
        panic!("expected Unavailable, got {body:?}");
    };
    assert!(
        reason.contains("premium"),
        "reason explains the paywall: {reason}"
    );
}

#[tokio::test]
async fn a_page_without_content_or_paywall_is_a_parse_error() {
    let engine = engine();
    let fetcher = FixtureFetcher::new().with(
        "https://dreamy-translations.com/novel/imc/chapter/0",
        200,
        &[("content-type", "text/html")],
        "<html><body><main><p>nothing here</p></main></body></html>",
    );
    let chapter = ChapterRef::new("0", "0. Prologue");
    let result = engine
        .content(&mut ctx(&fetcher, None), &src("imc"), &chapter, None)
        .await;
    assert!(
        matches!(&result, Err(Error::UnexpectedContent { .. })),
        "expected UnexpectedContent, got {result:?}"
    );
}

// ---------------------------------------------------------------------------
// Descriptor.
// ---------------------------------------------------------------------------

#[test]
fn descriptor_matches_the_dreamy_budget() {
    let engine = engine();
    let d = engine.descriptor();
    assert_eq!(d.provider, providers::DREAMY);
    assert!((d.rate.requests_per_second - 0.5).abs() < 1e-9);
    assert_eq!(d.rate.max_concurrent, 1);
    assert_eq!(d.cadence.target, Duration::from_mins(60));
    assert!(d.capabilities.list && d.capabilities.content);
    assert!(!d.capabilities.search, "the site has no search");
}
