//! Offline, fixture-driven regression tests for the FanFiction.net engine.
//!
//! Fixtures were recorded live from www.fanfiction.net (story 5782108, Harry
//! Potter and the Methods of Rationality) on 2026-12-12, including a real
//! `If-Modified-Since` → 304 exchange. Tests may assert with `unwrap`/`expect`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::time::{Duration, Instant};

use url::Url;
use wf_core::Error;
use wf_core::fetch::CacheMode;
use wf_core::ids::providers;
use wf_core::kinds::PublishStatus;
use wf_core::time::Timestamp;
use wf_engine::testing::{FixtureFetcher, load_fixture};
use wf_engine::{
    ChapterBody, ChapterRef, Ctx, EngineOptions, ListMode, ListState, SearchQuery, SourceRef,
    Window,
};
use wf_engines::fanfictionnet::{chapter_url, engine, story_url};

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
        provider: providers::FANFICTIONNET,
    }
}

fn fixtures_dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/fanfictionnet")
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
        providers::FANFICTIONNET,
        "5782108",
        story_url("5782108", 1).expect("static url"),
    )
}

#[test]
fn parse_url_accepts_story_pages() {
    let ffn = engine();
    let cases = [
        ("https://www.fanfiction.net/s/5782108/1/", "5782108"),
        (
            "https://www.fanfiction.net/s/5782108/1/Harry-Potter-and-the-Methods-of-Rationality",
            "5782108",
        ),
        ("https://www.fanfiction.net/s/5782108/122", "5782108"),
        ("https://www.fanfiction.net/s/5782108", "5782108"),
        ("https://fanfiction.net/s/5782108/1/", "5782108"),
        ("https://m.fanfiction.net/s/5782108/1/", "5782108"),
    ];
    for (raw, id) in cases {
        let url = Url::parse(raw).expect("valid url");
        let parsed = ffn
            .parse_url(&url)
            .unwrap_or_else(|| panic!("parses {raw}"));
        assert_eq!(parsed.provider, providers::FANFICTIONNET);
        assert_eq!(parsed.ext_id, id);
        // The canonical URL is chapter 1's page: the poll endpoint.
        assert_eq!(
            parsed.url.as_str(),
            "https://www.fanfiction.net/s/5782108/1/"
        );
    }
}

#[test]
fn parse_url_rejects_non_story_pages() {
    let ffn = engine();
    let rejects = [
        "https://www.fanfiction.net/u/2269863/Less-Wrong",
        "https://www.fanfiction.net/book/Harry-Potter/",
        "https://www.fanfiction.net/comm/community/1/",
        "https://www.fanfiction.net/",
        "https://www.royalroad.com/fiction/21220",
        "https://example.com/s/5782108/1/",
        "https://www.fanfiction.net/s/not-a-number/1/",
    ];
    for raw in rejects {
        let url = Url::parse(raw).expect("valid url");
        assert!(ffn.parse_url(&url).is_none(), "must reject {raw}");
    }
}

#[test]
fn chapter_key_is_the_chapter_number() {
    let ffn = engine();
    let cases = [
        ("https://www.fanfiction.net/s/5782108/1", Some("1")),
        ("https://www.fanfiction.net/s/5782108/122", Some("122")),
        (
            "https://www.fanfiction.net/s/5782108/122/Something-to-Protect",
            Some("122"),
        ),
        ("https://www.fanfiction.net/s/5782108/1/", Some("1")),
        // No chapter number: not a chapter URL.
        ("https://www.fanfiction.net/s/5782108", None),
        ("https://www.fanfiction.net/s/abc/1", None),
        ("https://example.com/s/5782108/1", None),
    ];
    for (raw, want) in cases {
        let url = Url::parse(raw).expect("valid url");
        assert_eq!(ffn.chapter_key(&url).as_deref(), want, "for {raw}");
    }
}

#[tokio::test]
async fn story_page_yields_the_full_chapter_list() {
    let fetcher = fetcher_with(&["story1"]);
    let ffn = engine();
    let list = ffn
        .list(&mut ctx(&fetcher), &src(), ListMode::Tail, None)
        .await
        .expect("poll")
        .modified()
        .expect("modified");

    // The dropdown is rendered twice (above and below the story): 244 raw
    // options, 122 distinct chapters.
    assert_eq!(list.chapters.len(), 122);
    assert_eq!(list.window, Window::Full);
    assert!(list.state.complete);
    assert_eq!(list.state.newest_key.as_deref(), Some("122"));

    // Oldest first, keyed by chapter number.
    assert_eq!(list.chapters[0].key, "1");
    assert_eq!(list.chapters[121].key, "122");
    assert_eq!(list.chapters[0].number, Some(1.0));
    assert_eq!(
        list.chapters[0].url.as_ref().map(Url::as_str),
        Some("https://www.fanfiction.net/s/5782108/1")
    );

    // The `data-xutime` stamps: oldest = publish, newest = last update,
    // middle chapters carry none (the legacy Go mapping).
    assert_eq!(
        list.chapters[0].published_at,
        Some(Timestamp::from_secs(1_267_344_759))
    );
    assert_eq!(
        list.chapters[121].published_at,
        Some(Timestamp::from_secs(1_426_348_782))
    );
    assert_eq!(list.chapters[60].published_at, None);

    // Metadata from #profile_top.
    assert_eq!(
        list.info.title,
        "Harry Potter and the Methods of Rationality"
    );
    assert_eq!(list.info.author, "Less Wrong");
    assert_eq!(list.info.status, PublishStatus::Completed);
    assert!(list.info.description.contains("Chapters: 122"));
}

#[tokio::test]
async fn second_poll_takes_the_304_path() {
    let fetcher = fetcher_with(&["story1"]);
    let ffn = engine();

    let first = ffn
        .list(&mut ctx(&fetcher), &src(), ListMode::Tail, None)
        .await
        .expect("first poll")
        .modified()
        .expect("modified");
    let stored_lm = first
        .state
        .validators
        .as_ref()
        .and_then(|v| v.last_modified.clone())
        .expect("FFN serves Last-Modified");
    assert_eq!(stored_lm, "Sat, 12 Dec 2026 00:52:25 GMT");

    let second = ffn
        .list(
            &mut ctx(&fetcher),
            &src(),
            ListMode::Tail,
            Some(&first.state),
        )
        .await
        .expect("second poll");
    assert!(second.is_not_modified(), "unchanged page must be a 304");

    let requests = fetcher.requests();
    assert_eq!(requests.len(), 2, "304 means no parsing, no extra requests");
    assert_eq!(
        requests[1]
            .validators
            .as_ref()
            .and_then(|v| v.last_modified.clone()),
        Some(stored_lm)
    );
    assert_eq!(requests[1].cache, CacheMode::Revalidate);
    // The courtesy desktop Chrome UA on every request.
    assert!(
        requests[1]
            .headers
            .get("user-agent")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ua| ua.contains("Chrome/131"))
    );
}

#[tokio::test]
async fn a_recorded_real_304_returns_not_modified_immediately() {
    // story304 is the live response to the conditional request; registering
    // it last makes it win over story1 for the same URL.
    let fetcher = fetcher_with(&["story1", "story304"]);
    let ffn = engine();
    let result = ffn
        .list(&mut ctx(&fetcher), &src(), ListMode::Tail, None)
        .await
        .expect("poll");
    assert!(result.is_not_modified());
    assert_eq!(fetcher.request_count(), 1);
}

#[tokio::test]
async fn full_list_insists_on_a_body() {
    let fetcher = fetcher_with(&["story1"]);
    let ffn = engine();
    let prev = ListState {
        validators: Some(wf_core::fetch::Validators {
            etag: None,
            last_modified: Some("Sat, 12 Dec 2026 00:52:25 GMT".into()),
        }),
        ..ListState::default()
    };
    let list = ffn
        .list(&mut ctx(&fetcher), &src(), ListMode::Full, Some(&prev))
        .await
        .expect("full list")
        .modified()
        .expect("Full mode never returns NotModified");
    assert_eq!(list.chapters.len(), 122);
    assert!(
        fetcher.requests()[0].validators.is_none(),
        "send_doc strips validators"
    );
}

#[tokio::test]
async fn single_chapter_stories_have_no_dropdown() {
    // Real FFN single-chapter pages render no #chap_select at all.
    let html = r#"<html><body>
    <div id="pre_story_links"><a href="/book/">Books</a></div>
    <div id="profile_top" style="min-height:112px;">
      <b>One Shot Story</b>
      <a href="/u/12345/AuthorName">AuthorName</a>
      <div class="xgray xcontrast_txt">Rated: Fiction K - English - Words: 1,234 - Published: <span data-xutime='1700000000'>11/14/2023</span> - id: 9999999</div>
      <img src="/image/80871/180/">
    </div>
    <div id="storytext"><p>Hello.</p></div>
    </body></html>"#;
    let fetcher = FixtureFetcher::new().with(
        "https://www.fanfiction.net/s/9999999/1/",
        200,
        &[("content-type", "text/html; charset=utf-8")],
        html,
    );
    let ffn = engine();
    let src = SourceRef::new(
        providers::FANFICTIONNET,
        "9999999",
        story_url("9999999", 1).expect("static url"),
    );
    let list = ffn
        .list(&mut ctx(&fetcher), &src, ListMode::Tail, None)
        .await
        .expect("poll")
        .modified()
        .expect("modified");
    assert_eq!(list.chapters.len(), 1);
    assert_eq!(list.chapters[0].key, "1");
    assert_eq!(list.chapters[0].title, "One Shot Story");
    assert_eq!(
        list.chapters[0].published_at,
        Some(Timestamp::from_secs(1_700_000_000))
    );
    assert_eq!(list.info.title, "One Shot Story");
    assert_eq!(list.info.author, "AuthorName");
    assert_eq!(
        list.info.cover_url.as_ref().map(Url::as_str),
        Some("https://www.fanfiction.net/image/80871/180/")
    );
}

#[tokio::test]
async fn content_parses_storytext_and_strips_the_number_prefix() {
    let fetcher = fetcher_with(&["story_last"]);
    let ffn = engine();
    let mut chapter = ChapterRef::new("122", "122. Something to Protect: Hermione Granger");
    chapter.url = Some(chapter_url("5782108", "122").expect("static url"));

    let body = ffn
        .content(&mut ctx(&fetcher), &src(), &chapter, None)
        .await
        .expect("content")
        .modified()
        .expect("modified");
    match body {
        ChapterBody::Text(fragment) => {
            assert!(fragment.html.contains("<p"), "inner HTML of #storytext");
            // Title comes from the selected #chap_select option, "N. " stripped.
            assert_eq!(
                fragment.title.as_deref(),
                Some("Something to Protect: Hermione Granger")
            );
            assert_eq!(
                fragment.base_url.as_ref(),
                Some(&chapter_url("5782108", "122").unwrap())
            );
        }
        other => panic!("expected text body, got {other:?}"),
    }

    // Refetch with the stored body hash short-circuits.
    let fixture = load_fixture(&fixtures_dir(), "story_last").expect("fixture");
    let prev = wf_engine::ContentState {
        body_hash: Some(wf_engine::client::body_hash(&fixture.body)),
        ..wf_engine::ContentState::default()
    };
    let again = ffn
        .content(&mut ctx(&fetcher), &src(), &chapter, Some(&prev))
        .await
        .expect("content");
    assert!(again.is_not_modified());
}

#[tokio::test]
async fn content_without_storytext_is_unexpected() {
    let fetcher = FixtureFetcher::new().with(
        "https://www.fanfiction.net/s/5782108/122",
        200,
        &[("content-type", "text/html")],
        "<html><body><div>not a story page</div></body></html>",
    );
    let ffn = engine();
    let mut chapter = ChapterRef::new("122", "");
    chapter.url = Some(chapter_url("5782108", "122").expect("static url"));
    let err = ffn
        .content(&mut ctx(&fetcher), &src(), &chapter, None)
        .await
        .expect_err("no #storytext");
    assert!(matches!(err, Error::UnexpectedContent { .. }));
}

#[tokio::test]
async fn error_responses_are_classified() {
    let ffn = engine();
    let story = "https://www.fanfiction.net/s/4242424/1/";

    let limited = FixtureFetcher::new().with(story, 429, &[("retry-after", "30")], "slow down");
    assert!(matches!(
        ffn.list(&mut ctx(&limited), &src_of("4242424"), ListMode::Tail, None)
            .await,
        Err(Error::RateLimited { .. })
    ));

    let challenged = FixtureFetcher::new().with(
        story,
        403,
        &[("cf-mitigated", "challenge")],
        "<html>Just a moment</html>",
    );
    assert!(matches!(
        ffn.list(
            &mut ctx(&challenged),
            &src_of("4242424"),
            ListMode::Tail,
            None
        )
        .await,
        Err(Error::Blocked(_))
    ));

    let missing = FixtureFetcher::new(); // no route: fetcher-level 404
    assert!(matches!(
        ffn.list(&mut ctx(&missing), &src_of("4242424"), ListMode::Tail, None)
            .await,
        Err(Error::NotFound(_))
    ));
}

fn src_of(id: &str) -> SourceRef {
    SourceRef::new(
        providers::FANFICTIONNET,
        id,
        story_url(id, 1).expect("static url"),
    )
}

#[test]
fn descriptor_and_capabilities_are_truthful() {
    let ffn = engine();
    let desc = ffn.descriptor();
    assert_eq!(desc.provider, providers::FANFICTIONNET);
    assert_eq!(desc.homepage.as_str(), "https://www.fanfiction.net/");
    let caps = &desc.capabilities;
    assert!(caps.list && caps.content);
    assert!(!caps.search && !caps.browse && !caps.pages);
    assert_eq!(desc.rate.max_concurrent, 2);
    assert_eq!(desc.cadence.target, Duration::from_mins(15));
}

#[tokio::test]
async fn search_capability_is_absent() {
    let fetcher = fetcher_with(&[]);
    let ffn = engine();
    // The trait default: an empty result set, no network.
    let hits = ffn
        .search(&mut ctx(&fetcher), &SearchQuery::new("anything"))
        .await
        .expect("no search capability means no hits");
    assert!(hits.is_empty());
    assert_eq!(fetcher.request_count(), 0);
}

#[test]
fn url_helpers_are_stable() {
    assert_eq!(
        story_url("5782108", 1).unwrap().as_str(),
        "https://www.fanfiction.net/s/5782108/1/"
    );
    assert_eq!(
        chapter_url("5782108", "122").unwrap().as_str(),
        "https://www.fanfiction.net/s/5782108/122"
    );
}
