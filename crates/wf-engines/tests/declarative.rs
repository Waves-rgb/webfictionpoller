//! Offline tests for the declarative TOML engine.
//!
//! TOML parsing itself needs the `toml` crate, which `wf-engines/Cargo.toml`
//! does not declare yet (see the module docs in `src/declarative.rs`), so
//! these tests build `declarative::Spec` values directly — exactly what the
//! real parser will feed it. HTML and RSS responses are inline strings in the
//! spirit of `docs/provider.example.toml`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use url::Url;
use wf_core::fetch::{CacheMode, RouteClass};
use wf_core::ids::ProviderId;
use wf_core::{Error, Result};
use wf_engine::testing::FixtureFetcher;
use wf_engine::types::{ChapterRef, SourceRef};
use wf_engine::{Ctx, Engine, EngineOptions, ListMode};
use wf_engines::declarative::{self, Spec};

fn ctx(fetcher: &FixtureFetcher) -> Ctx<'_> {
    Ctx {
        fetcher,
        creds: None,
        options: EngineOptions::empty(),
        deadline: Instant::now() + Duration::from_secs(5),
        token: wf_core::fetch::FetchRequest::get("about:blank").token,
        provider: ProviderId::custom("example"),
    }
}

fn url_of(s: &str) -> Url {
    Url::parse(s).expect("valid test url")
}

fn rss_spec() -> Spec {
    Spec {
        name: "example".into(),
        display_name: "Example Fiction Site".into(),
        homepage: "https://example-fiction.test".into(),
        rss_feed_template: "https://example-fiction.test/rss/{id}".into(),
        poll_interval: Some(Duration::from_mins(30)),
        ..Spec::default()
    }
}

fn scrape_spec() -> Spec {
    Spec {
        name: "example".into(),
        display_name: "Example Fiction Site".into(),
        homepage: "https://example-fiction.test".into(),
        series_title_selector: "h1.fic-title".into(),
        series_author_selector: "a.author".into(),
        series_summary_selector: "div.description".into(),
        chapter_list_selector: "a.chapter-link".into(),
        chapter_content_selector: "div.chapter-content".into(),
        ..Spec::default()
    }
}

fn engine(spec: Spec) -> Arc<dyn Engine> {
    declarative::from_spec(spec)
}

fn src(id: &str) -> SourceRef {
    SourceRef::new(
        ProviderId::custom("example"),
        id,
        url_of("https://example-fiction.test/fiction/12345/title"),
    )
}

const RSS_BODY: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0">
  <channel>
    <title>Example Fiction: The Lost City</title>
    <item>
      <title>Chapter 3: The Depths</title>
      <link>https://example-fiction.test/fiction/12345/title/chapter/3</link>
      <guid isPermaLink="false">chapter-3</guid>
      <pubDate>Tue, 8 Dec 2026 10:00:00 GMT</pubDate>
    </item>
    <item>
      <title>Chapter 2: The Door</title>
      <link>https://example-fiction.test/fiction/12345/title/chapter/2</link>
      <guid isPermaLink="false">chapter-2</guid>
      <pubDate>Mon, 7 Dec 2026 10:00:00 GMT</pubDate>
    </item>
  </channel>
</rss>"#;

const SERIES_HTML: &str = r#"<html><body>
  <h1 class="fic-title">The Lost City</h1>
  <div><a class="author" href="/members/writer">Writer</a></div>
  <div class="description">An adventure beneath the sands.</div>
  <a class="chapter-link" href="/fiction/12345/title/chapter/1">One</a>
  <a class="chapter-link" href="/fiction/12345/title/chapter/2">Two</a>
  <a class="chapter-link" href="https://other.test/chapter/3">Three (offsite)</a>
</body></html>"#;

const CHAPTER_HTML: &str = r#"<html><body>
  <div class="chapter-content"><p>Down they went, into the dark.</p></div>
</body></html>"#;

// ---------------------------------------------------------------------------
// TOML entry point.
// ---------------------------------------------------------------------------

#[test]
fn from_toml_parses_multi_provider_tables() {
    let toml_src = r#"
        [[provider]]
        name = "example"
        homepage = "https://example-fiction.test"
        [provider.poll]
        rss_feed_template = "https://example-fiction.test/rss/{id}"
        interval = "30m"

        [[provider]]
        name = "scraper"
        homepage = "https://scraper.test"
        [provider.scrape]
        chapter_list_selector = "a.chapter-link"
    "#;
    let engines = declarative::from_toml(toml_src).expect("two engines");
    assert_eq!(engines.len(), 2);
    let first = engines[0].descriptor();
    assert_eq!(first.provider.as_str(), "example");
    assert_eq!(first.cadence.target, Duration::from_mins(30));
    assert_eq!(engines[1].descriptor().provider.as_str(), "scraper");
}

#[test]
fn from_toml_accepts_the_legacy_single_provider_file() {
    let engines = declarative::from_toml(include_str!("../../../docs/provider.example.toml"))
        .expect("example parses");
    assert_eq!(engines.len(), 1);
    let desc = engines[0].descriptor();
    assert_eq!(desc.provider.as_str(), "example");
    assert_eq!(desc.display_name, "Example Fiction Site");
    assert_eq!(desc.cadence.target, Duration::from_mins(30));
    assert!((desc.rate.requests_per_second - 0.5).abs() < 1e-9);
    assert_eq!(desc.rate.burst, 1);
    assert_eq!(desc.rate.max_concurrent, 1);
}

#[test]
fn from_toml_reports_clear_errors() {
    let bad = declarative::from_toml("name = ")
        .err()
        .expect("malformed TOML");
    assert!(matches!(bad, Error::InvalidInput(ref m) if m.contains("declarative provider TOML")));

    let unsupported = declarative::from_toml(
        "name = \"c\"\nhomepage = \"https://c.test\"\nkind = \"comic\"\n[scrape]\nchapter_list_selector = \"a\"",
    )
    .err().expect("declarative providers are text-only");
    assert!(matches!(unsupported, Error::InvalidInput(ref m) if m.contains("text-only")));

    let interval = declarative::from_toml(
        "name = \"d\"\nhomepage = \"https://d.test\"\n[scrape]\nchapter_list_selector = \"a\"\n[poll]\ninterval = \"soon\"",
    )
    .err().expect("interval must be a duration");
    assert!(matches!(interval, Error::InvalidInput(ref m) if m.contains("poll.interval")));

    let empty = declarative::from_toml("").err().expect("no provider");
    assert!(matches!(empty, Error::InvalidInput(_)));
}

#[test]
fn parse_interval_accepts_go_style_durations() {
    let base = "name = \"e\"\nhomepage = \"https://e.test\"\n[scrape]\nchapter_list_selector = \"a\"\n[poll]\n";
    for (text, expected) in [
        ("15m", Duration::from_mins(15)),
        ("1h", Duration::from_hours(1)),
        ("90s", Duration::from_secs(90)),
        ("2", Duration::from_mins(2)),
        ("500ms", Duration::from_millis(500)),
    ] {
        let specs = declarative::parse_specs(&format!("{base}interval = \"{text}\""))
            .expect("interval parses");
        assert_eq!(specs[0].poll_interval, Some(expected), "{text}");
    }
}

// ---------------------------------------------------------------------------
// RSS poll.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn rss_poll_lists_chapters_oldest_first_and_short_circuits() {
    let spec = rss_spec();
    let engine = engine(spec.clone());
    let fetcher = FixtureFetcher::new().with(
        "https://example-fiction.test/rss/12345",
        200,
        &[
            ("etag", "\"feed-v1\""),
            ("content-type", "application/rss+xml"),
        ],
        RSS_BODY,
    );

    let list = engine
        .list(&mut ctx(&fetcher), &src("12345"), ListMode::Tail, None)
        .await
        .expect("first poll")
        .modified()
        .expect("modified");

    assert_eq!(list.chapters.len(), 2);
    // Oldest first: the feed lists newest first. The guid is not a URL here,
    // so the key falls back to the (canonical) link.
    assert_eq!(
        list.chapters[0].key,
        "https://example-fiction.test/fiction/12345/title/chapter/2"
    );
    assert_eq!(
        list.chapters[1].key,
        "https://example-fiction.test/fiction/12345/title/chapter/3"
    );
    assert_eq!(list.chapters[1].title, "Chapter 3: The Depths");
    assert!(list.chapters[1].published_at.is_some());
    assert_eq!(
        list.chapters[1].url.as_ref().map(Url::as_str),
        Some("https://example-fiction.test/fiction/12345/title/chapter/3")
    );
    assert_eq!(
        list.info.title, "Example Fiction: The Lost City",
        "channel title"
    );
    assert_eq!(list.window, wf_engine::Window::Tail);
    assert_eq!(
        list.state
            .validators
            .as_ref()
            .and_then(|v| v.etag.as_deref()),
        Some("\"feed-v1\"")
    );

    // The `{id}` placeholder resolved to the numeric path segment.
    assert_eq!(
        fetcher.requests()[0].url.as_str(),
        "https://example-fiction.test/rss/12345"
    );
    assert_eq!(fetcher.requests()[0].route, RouteClass::Feed);
    assert_eq!(fetcher.requests()[0].cache, CacheMode::Revalidate);

    // Second poll: the stored etag goes out, the 304 comes back, nothing is
    // parsed.
    let second = engine
        .list(
            &mut ctx(&fetcher),
            &src("12345"),
            ListMode::Tail,
            Some(&list.state),
        )
        .await
        .expect("second poll");
    assert!(second.is_not_modified());
    let requests = fetcher.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[1]
            .validators
            .as_ref()
            .and_then(|v| v.etag.as_deref()),
        Some("\"feed-v1\"")
    );
}

// ---------------------------------------------------------------------------
// Selector poll.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn selector_poll_scrapes_the_series_page() {
    let engine = engine(scrape_spec());
    let fetcher = FixtureFetcher::new().with(
        "https://example-fiction.test/fiction/12345/title",
        200,
        &[("content-type", "text/html")],
        SERIES_HTML,
    );

    let list = engine
        .list(&mut ctx(&fetcher), &src("12345"), ListMode::Full, None)
        .await
        .expect("poll")
        .modified()
        .expect("modified");

    // Series metadata from the configured selectors.
    assert_eq!(list.info.title, "The Lost City");
    assert_eq!(list.info.author, "Writer");
    assert_eq!(list.info.description, "An adventure beneath the sands.");

    // Chapters: relative hrefs absolutized, keys are the canonical URLs.
    assert_eq!(list.chapters.len(), 3);
    assert_eq!(
        list.chapters[0].url.as_ref().map(Url::as_str),
        Some("https://example-fiction.test/fiction/12345/title/chapter/1")
    );
    assert_eq!(
        list.chapters[0].key,
        "https://example-fiction.test/fiction/12345/title/chapter/1"
    );
    assert_eq!(list.chapters[0].title, "One");
    // The offsite link still resolves (the origin join keeps absolute hrefs).
    assert_eq!(
        list.chapters[2].url.as_ref().map(Url::as_str),
        Some("https://other.test/chapter/3")
    );

    // Complete list, body-hash state.
    assert_eq!(list.window, wf_engine::Window::Full);
    assert!(list.state.complete);
    assert_eq!(
        list.state.newest_key.as_deref(),
        Some("https://other.test/chapter/3")
    );

    // An identical page is not re-parsed.
    let second = engine
        .list(
            &mut ctx(&fetcher),
            &src("12345"),
            ListMode::Full,
            Some(&list.state),
        )
        .await
        .expect("second poll");
    assert!(second.is_not_modified());
}

// ---------------------------------------------------------------------------
// Content.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn content_extracts_the_configured_selector() {
    let engine = engine(scrape_spec());
    let fetcher = FixtureFetcher::new().with(
        "https://example-fiction.test/fiction/12345/title/chapter/1",
        200,
        &[("content-type", "text/html")],
        CHAPTER_HTML,
    );
    let chapter = ChapterRef::new(
        "https://example-fiction.test/fiction/12345/title/chapter/1",
        "One",
    );
    let body = engine
        .content(&mut ctx(&fetcher), &src("12345"), &chapter, None)
        .await
        .expect("content")
        .modified()
        .expect("modified");
    let wf_engine::ChapterBody::Text(html) = body else {
        panic!("expected text, got {body:?}");
    };
    assert!(
        html.html.contains("Down they went"),
        "raw inner HTML: {}",
        html.html
    );
    assert_eq!(html.title.as_deref(), Some("One"));
}

#[tokio::test]
async fn content_without_a_selector_errors_clearly() {
    let engine = engine(rss_spec()); // no chapter_content_selector
    let fetcher = FixtureFetcher::new();
    let chapter = ChapterRef::new("https://example-fiction.test/chapter/1", "One");
    let result = engine
        .content(&mut ctx(&fetcher), &src("12345"), &chapter, None)
        .await;
    assert!(
        matches!(&result, Err(Error::InvalidInput(_))),
        "expected InvalidInput, got {result:?}"
    );
    assert_eq!(fetcher.request_count(), 0);

    // The capability is honest about it, too.
    assert!(!engine.descriptor().capabilities.content);
}

#[tokio::test]
async fn empty_selector_match_is_an_unexpected_content_error() {
    let engine = engine(scrape_spec());
    let fetcher = FixtureFetcher::new().with(
        "https://example-fiction.test/chapter/1",
        200,
        &[("content-type", "text/html")],
        "<html><body><p>no content div</p></body></html>",
    );
    let chapter = ChapterRef::new("https://example-fiction.test/chapter/1", "One");
    let result = engine
        .content(&mut ctx(&fetcher), &src("12345"), &chapter, None)
        .await;
    assert!(
        matches!(&result, Err(Error::UnexpectedContent { .. })),
        "expected UnexpectedContent, got {result:?}"
    );
}

// ---------------------------------------------------------------------------
// URL handling.
// ---------------------------------------------------------------------------

#[test]
fn parse_url_scopes_to_the_configured_host() {
    let engine = engine(scrape_spec());
    let src = engine
        .parse_url(&url_of(
            "https://example-fiction.test/fiction/12345/title?ref=x#top",
        ))
        .expect("host matches");
    assert_eq!(src.ext_id, "12345", "ext id is the numeric path segment");
    assert_eq!(
        src.url.as_str(),
        "https://example-fiction.test/fiction/12345/title"
    );
    assert_eq!(src.provider, ProviderId::custom("example"));

    assert!(
        engine
            .parse_url(&url_of("https://other.test/fiction/1/x"))
            .is_none()
    );
    assert!(
        engine
            .parse_url(&url_of("https://example-fiction.test.evil.test/x"))
            .is_none()
    );
    assert!(
        engine
            .parse_url(&url_of("https://example-fiction.test/"))
            .is_none()
    );
}

#[test]
fn chapter_key_is_the_canonical_url() {
    let engine = engine(scrape_spec());
    let chapter_url = "https://example-fiction.test/fiction/12345/title/chapter/2";
    assert_eq!(
        engine.chapter_key(&url_of(chapter_url)).as_deref(),
        Some(chapter_url)
    );
    assert!(
        engine
            .chapter_key(&url_of("https://other.test/chapter/2"))
            .is_none()
    );
}

#[test]
fn descriptor_carries_the_spec_rate_and_cadence() {
    let engine = engine(rss_spec());
    let d = engine.descriptor();
    assert_eq!(d.provider, ProviderId::custom("example"));
    assert_eq!(d.display_name, "Example Fiction Site");
    assert_eq!(d.cadence.target, Duration::from_mins(30));
    assert!(
        (d.rate.requests_per_second - 1.0).abs() < 1e-9,
        "default rate"
    );
    assert!(d.capabilities.list && !d.capabilities.search);

    // TOML rates pass through.
    let custom = Spec {
        name: "slow".into(),
        homepage: "https://slow.test".into(),
        rss_feed_template: "https://slow.test/rss/{id}".into(),
        requests_per_second: 0.5,
        burst: 2,
        concurrency: 3,
        ..Spec::default()
    };
    let slow = declarative::from_spec(custom);
    let d = slow.descriptor();
    assert!((d.rate.requests_per_second - 0.5).abs() < 1e-9);
    assert_eq!(d.rate.burst, 2);
    assert_eq!(d.rate.max_concurrent, 3);
}

// Silence unused-import warnings for types exercised indirectly.
const _: fn() = || {
    let _: Option<Result<()>> = None;
};
