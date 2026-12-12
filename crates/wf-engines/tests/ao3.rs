//! Offline, fixture-driven regression tests for the Archive of Our Own
//! engine.
//!
//! The work and chapter fixtures were recorded live from
//! archiveofourown.org (work 537876, Twist and Shout) on 2026-12-12 with the
//! courtesy bot UA; series and search pages are hand-built from the current
//! markup because AO3 rate-limits aggressively. Tests may assert with
//! `unwrap`/`expect`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::time::{Duration, Instant};

use url::Url;
use wf_core::Error;
use wf_core::fetch::CacheMode;
use wf_core::ids::providers;
use wf_core::kinds::PublishStatus;
use wf_core::time::Timestamp;
use wf_engine::client::body_hash;
use wf_engine::testing::{FixtureFetcher, load_fixture};
use wf_engine::{
    ChapterBody, ChapterRef, Ctx, EngineOptions, ListMode, SearchQuery, SourceRef, Window,
};
use wf_engines::ao3::{chapter_url, engine, series_url, work_url};

fn ctx(fetcher: &FixtureFetcher) -> Ctx<'_> {
    // `wf-engines` does not depend on `tokio-util`, so the token is minted
    // through `wf_core::fetch::FetchRequest`'s public field.
    let token = wf_core::fetch::FetchRequest::get("about:blank").token;
    Ctx {
        fetcher,
        creds: None,
        options: EngineOptions::empty(),
        deadline: Instant::now() + Duration::from_secs(30),
        token,
        provider: providers::AO3,
    }
}

fn fixtures_dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/ao3")
}

fn fetcher_with(names: &[&str]) -> FixtureFetcher {
    let mut fetcher = FixtureFetcher::new();
    for name in names {
        let fixture = load_fixture(&fixtures_dir(), name).expect("fixture loads");
        fetcher = fetcher.with_fixture(fixture);
    }
    fetcher
}

fn work_src() -> SourceRef {
    SourceRef::new(
        providers::AO3,
        "537876",
        work_url("537876").expect("static url"),
    )
}

/// The live work-page markup, condensed to the elements the engine reads.
fn work_page_html() -> String {
    r#"<html><body>
    <div id="main">
      <h2 class="title heading"> Twist and Shout </h2>
      <h3 class="byline heading"><a rel="author" href="/users/gabriel/pseuds/gabriel">gabriel</a></h3>
      <dl class="work meta group">
        <dt class="language">Language:</dt><dd class="language">English</dd>
        <dt class="chapters">Chapters:</dt><dd class="chapters">12/?</dd>
        <dt class="status">Completed:</dt><dd class="status">2014-08-01</dd>
      </dl>
      <div class="summary module"><h3 class="heading">Summary:</h3>
        <blockquote class="userstuff"><p>What if Dean never said yes?</p></blockquote>
      </div>
      <ul id="chapter_index" class="expandable secondary hidden">
        <li><form action="/works/537876/chapters/955188" method="get">
          <select name="selected_id" id="selected_id">
            <option selected="selected" value="955188">1. Chapter 1</option>
            <option value="955176">2. Chapter 2</option>
            <option value="955191">3. Chapter 3</option>
            <option value="955214">12. Epilogue</option>
          </select></form></li>
        <li><a href="/works/537876/navigate">Full-Page Index</a></li>
      </ul>
    </div></body></html>"#.to_string()
}

#[test]
fn parse_url_accepts_works_and_series() {
    let ao3 = engine();
    let cases = [
        (
            "https://archiveofourown.org/works/537876",
            "537876",
            "https://archiveofourown.org/works/537876",
        ),
        (
            "https://archiveofourown.org/works/537876?view_adult=true",
            "537876",
            "https://archiveofourown.org/works/537876",
        ),
        (
            "https://archiveofourown.org/works/537876?view_adult=true&view_full_work=true&show_comments=true",
            "537876",
            "https://archiveofourown.org/works/537876",
        ),
        (
            "https://archiveofourown.org/works/537876/chapters/955176",
            "537876",
            "https://archiveofourown.org/works/537876",
        ),
        (
            "https://archiveofourown.org/works/537876/navigate",
            "537876",
            "https://archiveofourown.org/works/537876",
        ),
        (
            "https://archiveofourown.org/series/1234567",
            "1234567",
            "https://archiveofourown.org/series/1234567",
        ),
        (
            "https://archiveofourown.org/series/1234567?view_adult=true",
            "1234567",
            "https://archiveofourown.org/series/1234567",
        ),
        (
            "https://www.archiveofourown.org/works/537876",
            "537876",
            "https://archiveofourown.org/works/537876",
        ),
    ];
    for (raw, id, canonical) in cases {
        let url = Url::parse(raw).expect("valid url");
        let parsed = ao3
            .parse_url(&url)
            .unwrap_or_else(|| panic!("parses {raw}"));
        assert_eq!(parsed.provider, providers::AO3, "{raw}");
        assert_eq!(parsed.ext_id, id, "{raw}");
        assert_eq!(parsed.url.as_str(), canonical, "{raw}");
    }
}

#[test]
fn parse_url_rejects_other_pages_and_hosts() {
    let ao3 = engine();
    let rejects = [
        "https://archiveofourown.org/tags/Fluff/works",
        "https://archiveofourown.org/users/someone",
        "https://archiveofourown.org/",
        "https://example.com/works/537876",
        "https://archiveofourown.org/works/not-a-number",
        "https://fanfiction.net/works/537876",
    ];
    for raw in rejects {
        let url = Url::parse(raw).expect("valid url");
        assert!(ao3.parse_url(&url).is_none(), "must reject {raw}");
    }
}

#[test]
fn chapter_key_is_the_chapter_id() {
    let ao3 = engine();
    let cases = [
        (
            "https://archiveofourown.org/works/537876/chapters/955176",
            Some("955176"),
        ),
        // The bare work URL is the single-chapter entry.
        ("https://archiveofourown.org/works/537876", Some("537876")),
        ("https://archiveofourown.org/series/1234567", None),
        ("https://archiveofourown.org/works/537876/navigate", None),
        ("https://example.com/works/1/chapters/2", None),
    ];
    for (raw, want) in cases {
        let url = Url::parse(raw).expect("valid url");
        assert_eq!(ao3.chapter_key(&url).as_deref(), want, "for {raw}");
    }
}

#[tokio::test]
async fn multi_chapter_work_lists_the_dropdown_chapters() {
    let html = work_page_html();
    let fetcher = FixtureFetcher::new().with(
        "https://archiveofourown.org/works/537876?view_adult=true",
        200,
        &[("content-type", "text/html; charset=utf-8")],
        html,
    );
    let ao3 = engine();
    let list = ao3
        .list(&mut ctx(&fetcher), &work_src(), ListMode::Tail, None)
        .await
        .expect("poll")
        .modified()
        .expect("modified");

    assert_eq!(list.window, Window::Full);
    assert!(list.state.complete);
    // Publication order follows the dropdown's "N." numbers, not the ids
    // (chapter 1's id is larger than chapter 2's on this work).
    let keys: Vec<&str> = list.chapters.iter().map(|c| c.key.as_str()).collect();
    assert_eq!(keys, ["955188", "955176", "955191", "955214"]);
    assert_eq!(list.chapters[0].number, Some(1.0));
    assert_eq!(list.chapters[1].number, Some(2.0));
    assert_eq!(
        list.chapters[1].url.as_ref().map(Url::as_str),
        Some("https://archiveofourown.org/works/537876/chapters/955176")
    );
    assert_eq!(list.chapters[0].title, "1. Chapter 1");

    assert_eq!(list.info.title, "Twist and Shout");
    assert_eq!(list.info.author, "gabriel");
    assert_eq!(
        list.info.status,
        PublishStatus::Completed,
        "dd.status present"
    );
    assert!(
        list.info
            .description
            .contains("What if Dean never said yes?")
    );

    // The courtesy bot UA, on the listing request too.
    assert!(
        fetcher.requests()[0]
            .headers
            .get("user-agent")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ua| ua.contains("WebfictionPoller/1.0"))
    );
}

#[tokio::test]
async fn unchanged_work_is_detected_by_body_hash() {
    let html = work_page_html();
    let body_hash = body_hash(html.as_bytes());
    let fetcher = FixtureFetcher::new().with(
        "https://archiveofourown.org/works/537876?view_adult=true",
        200,
        &[("content-type", "text/html; charset=utf-8")],
        html,
    );
    let ao3 = engine();
    let first = ao3
        .list(&mut ctx(&fetcher), &work_src(), ListMode::Tail, None)
        .await
        .expect("first poll")
        .modified()
        .expect("modified");
    assert_eq!(first.state.body_hash.as_deref(), Some(body_hash.as_str()));

    let second = ao3
        .list(
            &mut ctx(&fetcher),
            &work_src(),
            ListMode::Tail,
            Some(&first.state),
        )
        .await
        .expect("second poll");
    assert!(second.is_not_modified(), "identical body short-circuits");
    assert_eq!(fetcher.request_count(), 2);
    assert_eq!(fetcher.requests()[1].cache, CacheMode::Revalidate);
}

#[tokio::test]
async fn single_chapter_work_is_one_entry() {
    let html = r#"<html><body>
    <h2 class="title heading"> One Shot </h2>
    <a rel="author" href="/users/writer/pseuds/writer">writer</a>
    <dl class="work meta group"><dt class="chapters">Chapters:</dt><dd class="chapters">1/1</dd></dl>
    </body></html>"#;
    let fetcher = FixtureFetcher::new().with(
        "https://archiveofourown.org/works/42?view_adult=true",
        200,
        &[("content-type", "text/html; charset=utf-8")],
        html,
    );
    let ao3 = engine();
    let src = SourceRef::new(providers::AO3, "42", work_url("42").expect("static url"));
    let list = ao3
        .list(&mut ctx(&fetcher), &src, ListMode::Full, None)
        .await
        .expect("list")
        .modified()
        .expect("modified");
    assert_eq!(list.chapters.len(), 1);
    assert_eq!(list.chapters[0].key, "42");
    assert_eq!(list.chapters[0].title, "One Shot");
    assert_eq!(
        list.chapters[0].url.as_ref().map(Url::as_str),
        Some("https://archiveofourown.org/works/42")
    );
}

#[tokio::test]
async fn series_lists_works_oldest_first_from_updated_at_comments() {
    // The live series markup: one li.work.blurb per work, update instant in
    // an HTML comment inside div.header.module, blurbs newest first.
    let html = r#"<html><body>
    <h2 class="heading"> A Series </h2>
    <ol class="series works index group">
      <li class="work blurb group" id="work_333">
        <div class="header module">
          <h4 class="heading"><a href="/works/333">Newest Work</a>
            <a rel="author" href="/users/w/pseuds/w">w</a></h4>
          <!--updated_at=1700000000-->
        </div>
        <p class="datetime">14 Nov 2023</p>
      </li>
      <li class="work blurb group" id="work_111">
        <div class="header module">
          <h4 class="heading"><a href="/works/111">First Work</a>
            <a rel="author" href="/users/w/pseuds/w">w</a></h4>
          <!--updated_at=1600000000-->
        </div>
        <p class="datetime">13 Sep 2020</p>
      </li>
      <li class="work blurb group" id="work_222">
        <div class="header module">
          <h4 class="heading"><a href="/works/222">Middle Work</a></h4>
        </div>
        <p class="datetime">01 Jan 2022</p>
      </li>
    </ol></body></html>"#;
    let fetcher = FixtureFetcher::new().with(
        "https://archiveofourown.org/series/1234567?view_adult=true",
        200,
        &[("content-type", "text/html; charset=utf-8")],
        html,
    );
    let ao3 = engine();
    let src = SourceRef::new(
        providers::AO3,
        "1234567",
        series_url("1234567").expect("static url"),
    );
    let list = ao3
        .list(&mut ctx(&fetcher), &src, ListMode::Tail, None)
        .await
        .expect("series poll")
        .modified()
        .expect("modified");

    let keys: Vec<&str> = list.chapters.iter().map(|c| c.key.as_str()).collect();
    // Oldest first, whatever order the page printed.
    assert_eq!(keys, ["111", "222", "333"]);
    assert_eq!(
        list.chapters[0].published_at,
        Some(Timestamp::from_secs(1_600_000_000))
    );
    // No comment: fall back to the printed "DD Mon YYYY" date.
    assert_eq!(
        list.chapters[1].published_at,
        Timestamp::parse_rfc3339("2022-01-01T00:00:00+00:00").ok()
    );
    assert_eq!(list.chapters[2].title, "Newest Work");
}

#[tokio::test]
async fn content_parses_the_chapter_body() {
    let fetcher = fetcher_with(&["chapter"]);
    let ao3 = engine();
    let mut chapter = ChapterRef::new("955176", "2. Chapter 2");
    chapter.url = Some(chapter_url("537876", "955176").expect("static url"));

    let body = ao3
        .content(&mut ctx(&fetcher), &work_src(), &chapter, None)
        .await
        .expect("content")
        .modified()
        .expect("modified");
    match body {
        ChapterBody::Text(fragment) => {
            assert!(fragment.html.contains("<p"), "inner HTML of div.userstuff");
            // Title: `.chapter-title` is absent on current pages; the preface
            // block title names the chapter.
            assert_eq!(fragment.title.as_deref(), Some("Chapter 2"));
            assert_eq!(
                fragment.base_url.as_ref().map(Url::as_str),
                Some("https://archiveofourown.org/works/537876/chapters/955176?view_adult=true")
            );
        }
        other => panic!("expected text body, got {other:?}"),
    }

    // The view_adult parameter is appended to the chapter URL.
    assert!(
        fetcher.requests()[0]
            .url
            .as_str()
            .ends_with("chapters/955176?view_adult=true")
    );

    // A stored body hash turns the refetch into NotModified.
    let fixture = load_fixture(&fixtures_dir(), "chapter").expect("fixture");
    let prev = wf_engine::ContentState {
        body_hash: Some(body_hash(&fixture.body)),
        ..wf_engine::ContentState::default()
    };
    let again = ao3
        .content(&mut ctx(&fetcher), &work_src(), &chapter, Some(&prev))
        .await
        .expect("content");
    assert!(again.is_not_modified());
}

#[tokio::test]
async fn content_without_userstuff_is_unexpected() {
    let fetcher = FixtureFetcher::new().with(
        "https://archiveofourown.org/works/537876/chapters/955176?view_adult=true",
        200,
        &[("content-type", "text/html")],
        "<html><body><div>nothing here</div></body></html>",
    );
    let ao3 = engine();
    let mut chapter = ChapterRef::new("955176", "");
    chapter.url = Some(chapter_url("537876", "955176").expect("static url"));
    let err = ao3
        .content(&mut ctx(&fetcher), &work_src(), &chapter, None)
        .await
        .expect_err("no body");
    assert!(matches!(err, Error::UnexpectedContent { .. }));
}

#[tokio::test]
async fn search_parses_work_blurbs() {
    let html = r#"<html><body>
    <ol class="work index group">
      <li class="work blurb group">
        <div class="header module">
          <h4 class="heading">
            <a href="/works/537876?view_adult=true#main">Twist and Shout</a>
            <a rel="author" href="/users/gabriel/pseuds/gabriel">gabriel</a>
          </h4>
          <p class="datetime">01 Aug 2014</p>
        </div>
        <blockquote class="userstuff summary"><p>Supernatural AU.</p></blockquote>
        <dd class="chapters">12/?</dd>
        <ul class="tags commas"><li><a class="tag" href="/tags/X">Alternate Universe</a></li></ul>
      </li>
      <li class="work blurb group">
        <div class="header module">
          <h4 class="heading"><a href="/collections/1">A Collection</a></h4>
        </div>
      </li>
    </ol></body></html>"#;
    let search_url = Url::parse_with_params(
        "https://archiveofourown.org/works/search",
        &[
            ("commit", "Search"),
            ("page", "1"),
            ("work_search[query]", "twist and shout"),
        ],
    )
    .unwrap();
    let fetcher = FixtureFetcher::new().with(
        search_url.as_str(),
        200,
        &[("content-type", "text/html; charset=utf-8")],
        html,
    );
    let ao3 = engine();
    let hits = ao3
        .search(&mut ctx(&fetcher), &SearchQuery::new("twist and shout"))
        .await
        .expect("search");
    // The non-work blurb is skipped.
    assert_eq!(hits.len(), 1);
    let hit = &hits[0];
    assert_eq!(hit.info.title, "Twist and Shout");
    assert_eq!(hit.source.ext_id, "537876");
    // Canonical: query string stripped from the hit URL.
    assert_eq!(
        hit.source.url.as_str(),
        "https://archiveofourown.org/works/537876"
    );
    assert_eq!(hit.info.author, "gabriel");
    assert_eq!(hit.chapter_count, Some(12));
    assert_eq!(
        hit.updated_at,
        Timestamp::parse_rfc3339("2014-08-01T00:00:00+00:00").ok()
    );
    assert_eq!(hit.info.tags, vec!["Alternate Universe"]);
    assert_eq!(
        fetcher.requests()[0].route,
        wf_core::fetch::RouteClass::Search
    );
}

#[tokio::test]
async fn error_responses_are_classified() {
    let ao3 = engine();
    let work = "https://archiveofourown.org/works/9?view_adult=true";

    // AO3's real 429 body, verbatim from the live probe.
    let limited = FixtureFetcher::new().with(
        work,
        429,
        &[("content-type", "text/plain")],
        "The bot servers are currently overloaded, please try again later.",
    );
    match ao3
        .list(&mut ctx(&limited), &work_src_of("9"), ListMode::Tail, None)
        .await
    {
        Err(Error::RateLimited { retry_after }) => {
            assert!(retry_after.is_none(), "AO3 sends no Retry-After");
        }
        other => panic!("expected RateLimited, got {other:?}"),
    }

    let challenged = FixtureFetcher::new().with(
        work,
        403,
        &[("cf-mitigated", "challenge")],
        "<html>Just a moment</html>",
    );
    assert!(matches!(
        ao3.list(
            &mut ctx(&challenged),
            &work_src_of("9"),
            ListMode::Tail,
            None
        )
        .await,
        Err(Error::Blocked(_))
    ));

    let missing = FixtureFetcher::new();
    assert!(matches!(
        ao3.list(&mut ctx(&missing), &work_src_of("9"), ListMode::Tail, None)
            .await,
        Err(Error::NotFound(_))
    ));

    let gone = FixtureFetcher::new().with(work, 410, &[], "deleted");
    assert!(matches!(
        ao3.list(&mut ctx(&gone), &work_src_of("9"), ListMode::Tail, None)
            .await,
        Err(Error::Gone(_))
    ));
}

fn work_src_of(id: &str) -> SourceRef {
    SourceRef::new(providers::AO3, id, work_url(id).expect("static url"))
}

#[test]
fn descriptor_and_capabilities_are_truthful() {
    let ao3 = engine();
    let desc = ao3.descriptor();
    assert_eq!(desc.provider, providers::AO3);
    assert_eq!(desc.homepage.as_str(), "https://archiveofourown.org/");
    let caps = &desc.capabilities;
    assert!(caps.list && caps.content && caps.search);
    assert!(!caps.browse && !caps.pages);
    // ~0.2 rps, one in flight, >= 5 s spacing, IPv4 only.
    assert!((desc.rate.requests_per_second - 0.2).abs() < f64::EPSILON);
    assert_eq!(desc.rate.max_concurrent, 1);
    assert_eq!(desc.rate.burst, 1);
    assert_eq!(desc.rate.min_spacing, Some(Duration::from_secs(5)));
    assert_eq!(desc.rate.ip, wf_core::fetch::IpPreference::V4Only);
    // Cadence target: 6 hours.
    assert_eq!(desc.cadence.target, Duration::from_hours(6));
}

#[test]
fn url_helpers_are_stable() {
    assert_eq!(
        work_url("537876").unwrap().as_str(),
        "https://archiveofourown.org/works/537876"
    );
    assert_eq!(
        series_url("1234567").unwrap().as_str(),
        "https://archiveofourown.org/series/1234567"
    );
    assert_eq!(
        chapter_url("537876", "955176").unwrap().as_str(),
        "https://archiveofourown.org/works/537876/chapters/955176"
    );
}
