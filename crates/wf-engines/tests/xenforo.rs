//! Offline, fixture-driven tests for the `XenForo` engines.
//!
//! The fixtures under `fixtures/xenforo/` are recordings of real responses
//! (2026-12-11/12): `SpaceBattles` and Sufficient Velocity threadmarks feeds,
//! the guest-restricted 403, a Cloudflare challenge, a Sufficient Velocity
//! threadmarks page and post page, and Questionable Questing feeds. Re-record
//! with `WFP_RECORD=1 cargo test -p wf-engines --test xenforo -- --ignored`
//! (dev machine only; anonymous GETs, spaced, at most 8 per host).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "../src/record_forums.rs"]
mod record;

use std::sync::Arc;
use std::time::{Duration, Instant};

use url::Url;
use wf_core::Error;
use wf_core::fetch::{CacheMode, RouteClass};
use wf_core::ids::{ProviderId, providers};
use wf_engine::testing::{Fixture, FixtureFetcher, load_fixture};
use wf_engine::types::{ChapterRef, SearchQuery, SourceRef};
use wf_engine::{Credentials, Ctx, Engine, EngineOptions, ListMode};
use wf_engines::xenforo;

fn ctx<'a>(
    fetcher: &'a FixtureFetcher,
    provider: ProviderId,
    creds: Option<&'a Credentials>,
) -> Ctx<'a> {
    // The token comes from a throwaway `FetchRequest` so this test crate does
    // not need `tokio-util` as a direct dependency.
    Ctx {
        fetcher,
        creds,
        options: EngineOptions::empty(),
        deadline: Instant::now() + Duration::from_secs(5),
        token: wf_core::fetch::FetchRequest::get("about:blank").token,
        provider,
    }
}

fn fixture_dir() -> std::path::PathBuf {
    wf_engine::fixture_dir!().join("xenforo")
}

fn load(name: &str) -> Fixture {
    load_fixture(&fixture_dir(), name).unwrap_or_else(|e| panic!("fixture {name}: {e}"))
}

/// Registers loaded fixtures on a fetcher.
fn fetcher_with(names: &[&str]) -> FixtureFetcher {
    let mut f = FixtureFetcher::new();
    for name in names {
        f = f.with_fixture(load(name));
    }
    f
}

/// Registers a recorded response under a different URL, so a recorded
/// challenge or 403 can be aimed at the exact URL the engine requests.
fn fetcher_with_fixture_at(fixture_name: &str, url: &str) -> FixtureFetcher {
    let fixture = load(fixture_name);
    let headers: Vec<(String, String)> = fixture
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
    FixtureFetcher::new().with(url, fixture.status, &refs, fixture.body)
}

fn sb() -> Arc<dyn Engine> {
    xenforo::spacebattles()
}

fn sv() -> Arc<dyn Engine> {
    xenforo::sufficientvelocity()
}

fn qq() -> Arc<dyn Engine> {
    xenforo::questionablequesting()
}

/// A `SourceRef` exactly as `parse_url` produces it for a thread URL.
fn parsed_src(engine: &Arc<dyn Engine>, url: &str) -> SourceRef {
    engine
        .parse_url(&url_of(url))
        .unwrap_or_else(|| panic!("engine accepts its own thread URL: {url}"))
}

fn url_of(s: &str) -> Url {
    Url::parse(s).expect("valid test url")
}

const SB_THREAD: &str =
    "https://forums.spacebattles.com/threads/warhammer-naruto-a-senju-in-the-stars.1213556";
const SV_THREAD: &str =
    "https://forums.sufficientvelocity.com/threads/a-broken-god-worm-oc-si.118661";
const QQ_THREAD: &str =
    "https://forum.questionablequesting.com/threads/partially-fixing-the-tag-system.38716";

// ---------------------------------------------------------------------------
// Recording driver (opt-in, dev machine only).
// ---------------------------------------------------------------------------

#[tokio::test]
#[ignore = "records live fixtures; run with WFP_RECORD=1"]
async fn record_xenforo_fixtures() {
    assert!(record::enabled(), "set WFP_RECORD=1 to record fixtures");
    let dir = fixture_dir();

    // 1. SpaceBattles threadmarks feed (dot form) with its stable ETag.
    let sb_feed = record::record(
        &dir,
        "sb_threadmarks",
        &format!("{SB_THREAD}/threadmarks.rss"),
    )
    .expect("record sb feed");
    assert_eq!(sb_feed.status, 200, "SB feed must be readable anonymously");
    record::pause();

    // 2. Guest-restricted thread: 403 + application/rss+xml <errors> body
    //    ("The requested page cannot be represented in this format.").
    let restricted = record::record(
        &dir,
        "sb_restricted_403",
        "https://forums.spacebattles.com/threads/worm-complete.291693/threadmarks.rss",
    )
    .expect("record 403");
    assert_eq!(
        restricted.status, 403,
        "expected the known restricted thread"
    );
    let err_body = String::from_utf8_lossy(&restricted.body).into_owned();
    assert!(
        err_body.contains("<errors>"),
        "restricted shape changed: {err_body}"
    );
    record::pause();

    // 3. SpaceBattles thread HTML: a managed challenge (expected finding).
    let challenge = record::record(
        &dir,
        "sb_thread_challenge",
        "https://forums.spacebattles.com/threads/7s-and-2s.1238702/",
    )
    .expect("record challenge");
    assert_eq!(challenge.status, 403, "SB thread HTML is challenged");
    // Stop touching SpaceBattles HTML from here on (403 etiquette).

    // 4. Sufficient Velocity feed.
    let sv_resp = record::record(
        &dir,
        "sv_threadmarks",
        &format!("{SV_THREAD}/threadmarks.rss"),
    )
    .expect("record sv feed");
    assert_eq!(sv_resp.status, 200);
    let _ = &sb_feed;
    record::pause();

    // 5. Sufficient Velocity full threadmarks page (not challenged today).
    let full = record::record(
        &dir,
        "sv_threadmarks_page",
        &format!("{SV_THREAD}/threadmarks-load-range?category_id=1&min=-1&max=5000"),
    )
    .expect("record sv threadmarks page");
    assert_eq!(full.status, 200, "SV HTML is not challenged today");
    assert!(
        String::from_utf8_lossy(&full.body).contains("structItem--threadmark"),
        "threadmarks page must carry threadmark rows"
    );
    record::pause();

    // 6. A Sufficient Velocity post page via the canonical /posts/{id}/ URL.
    let post_id = first_post_id(&sv_resp.body).expect("sv feed carries a guid");
    let post = record::record(
        &dir,
        "sv_post_page",
        &format!("https://forums.sufficientvelocity.com/posts/{post_id}/"),
    )
    .expect("record sv post page");
    assert_eq!(post.status, 200);
    let page = String::from_utf8_lossy(&post.body);
    assert!(
        page.contains("bbWrapper"),
        "post page must contain the bbWrapper body"
    );
    record::pause();

    // 7. Questionable Questing. Guest-visible QQ threads serve the feed
    //    anonymously today (the blanket guest wall has narrowed to threads in
    //    guest-hidden forums, which anonymous probing cannot even name — the
    //    `<errors>` XML classification is covered by fixture 2). A vanished
    //    thread answers with the same XML shape and a 404, recorded here so
    //    the engine's NotFound path is pinned too.
    let home = record::get("https://forum.questionablequesting.com/").expect("qq home");
    assert_eq!(home.status, 200);
    let Some(thread_path) = thread_paths(&home.body, 1).pop() else {
        panic!("no thread link on the QQ homepage");
    };
    record::pause();
    let feed = record::record(
        &dir,
        "qq_threadmarks",
        &format!("https://forum.questionablequesting.com{thread_path}/threadmarks.rss"),
    )
    .expect("record qq feed");
    assert_eq!(feed.status, 200, "guest-visible QQ thread feed");
    record::pause();
    let gone = record::record(
        &dir,
        "qq_notfound_404",
        "https://forum.questionablequesting.com/threads/you-get-robbed-to-the-far-past-will-you-survive.42299/threadmarks.rss",
    )
    .expect("record qq 404");
    assert_eq!(gone.status, 404);
    let body = String::from_utf8_lossy(&gone.body);
    assert!(
        body.contains("<errors>"),
        "QQ answers 404s with the XML error"
    );
}

fn thread_paths(home: &[u8], max: usize) -> Vec<String> {
    let text = String::from_utf8_lossy(home);
    let re = regex::Regex::new(r##"href="(/threads/[^"#?]+[.][0-9]+)/""##).expect("static regex");
    let mut seen = std::collections::BTreeSet::new();
    for c in re.captures_iter(&text) {
        seen.insert(c[1].to_string());
        if seen.len() >= max {
            break;
        }
    }
    seen.into_iter().collect()
}

fn first_post_id(feed: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(feed);
    let re = regex::Regex::new(r"<guid>[^<]*/posts/(\d+)</guid>").expect("static regex");
    re.captures(&text).map(|c| c[1].to_string())
}

// ---------------------------------------------------------------------------
// URL parsing and canonicalisation.
// ---------------------------------------------------------------------------

#[test]
fn parse_url_accepts_every_thread_shape() {
    let engine = sb();
    let cases = [
        (
            "https://forums.spacebattles.com/threads/worm-complete.291693/",
            "291693",
            "https://forums.spacebattles.com/threads/worm-complete.291693/",
        ),
        (
            "https://forums.spacebattles.com/threads/worm-complete.291693",
            "291693",
            "https://forums.spacebattles.com/threads/worm-complete.291693/",
        ),
        (
            "https://forums.spacebattles.com/threads/291693/",
            "291693",
            "https://forums.spacebattles.com/threads/291693/",
        ),
        (
            "https://forums.spacebattles.com/threads/7s-and-2s.1238702/page-3",
            "1238702",
            "https://forums.spacebattles.com/threads/7s-and-2s.1238702/",
        ),
        (
            "https://forums.spacebattles.com/threads/7s-and-2s.1238702/threadmarks",
            "1238702",
            "https://forums.spacebattles.com/threads/7s-and-2s.1238702/",
        ),
        (
            "https://forums.spacebattles.com/threads/7s-and-2s.1238702/threadmarks.rss",
            "1238702",
            "https://forums.spacebattles.com/threads/7s-and-2s.1238702/",
        ),
        (
            "https://forums.spacebattles.com/threads/7s-and-2s.1238702/unread?reader=1#post-123",
            "1238702",
            "https://forums.spacebattles.com/threads/7s-and-2s.1238702/",
        ),
        (
            "https://forums.spacebattles.com/threads/7s-and-2s.1238702/post-98765",
            "1238702",
            "https://forums.spacebattles.com/threads/7s-and-2s.1238702/",
        ),
    ];
    for (input, ext_id, canonical) in cases {
        let src = engine
            .parse_url(&url_of(input))
            .unwrap_or_else(|| panic!("must parse {input}"));
        assert_eq!(src.ext_id, ext_id, "ext_id for {input}");
        assert_eq!(src.url.as_str(), canonical, "canonical for {input}");
        assert_eq!(src.provider, providers::SPACEBATTLES);
    }

    // A bare post URL is accepted but cannot name its thread.
    let post = engine
        .parse_url(&url_of("https://forums.spacebattles.com/posts/127829187/"))
        .expect("post URL accepted");
    assert_eq!(post.ext_id, "post-127829187");

    // Non-thread paths on the right host are rejected.
    assert!(
        engine
            .parse_url(&url_of("https://forums.spacebattles.com/forums/18/"))
            .is_none()
    );
    assert!(
        engine
            .parse_url(&url_of("https://forums.spacebattles.com/"))
            .is_none()
    );
}

#[test]
fn parse_url_is_host_scoped() {
    let engine = sb();
    for foreign in [
        "https://forums.sufficientvelocity.com/threads/x.1/",
        "https://forum.questionablequesting.com/threads/x.1/",
        "https://evil.test/threads/x.1/",
    ] {
        assert!(
            engine.parse_url(&url_of(foreign)).is_none(),
            "{foreign} is not ours"
        );
    }
    assert!(
        sv().parse_url(&url_of(
            "https://forums.sufficientvelocity.com/threads/x.1/"
        ))
        .is_some()
    );
    assert!(
        qq().parse_url(&url_of(
            "https://forum.questionablequesting.com/threads/x.1/"
        ))
        .is_some()
    );
    // Subdomains of the board host match; lookalike suffixes do not.
    assert!(
        sv().parse_url(&url_of(
            "https://www.forums.sufficientvelocity.com/threads/x.1/"
        ))
        .is_some()
    );
    assert!(
        sv().parse_url(&url_of(
            "https://forums.sufficientvelocity.com.evil.test/threads/x.1/"
        ))
        .is_none()
    );
}

#[test]
fn chapter_key_derives_the_post_id_from_every_form() {
    let engine = sb();
    let cases = [
        (
            "https://forums.spacebattles.com/threads/x.1/page-5#post-127829187",
            Some("127829187"),
        ),
        (
            "https://forums.spacebattles.com/posts/127829187/",
            Some("127829187"),
        ),
        (
            "https://forums.spacebattles.com/threads/x.1/post-127829187",
            Some("127829187"),
        ),
        ("https://forums.spacebattles.com/threads/x.1/", None),
        (
            "https://forums.spacebattles.com/threads/x.1/threadmarks",
            None,
        ),
        ("https://forums.sufficientvelocity.com/posts/1/", None),
        ("https://evil.test/posts/123/", None),
    ];
    for (input, expected) in cases {
        assert_eq!(
            engine.chapter_key(&url_of(input)).as_deref(),
            expected,
            "chapter key for {input}"
        );
    }
}

// ---------------------------------------------------------------------------
// Feed poll (Tail) against the recorded SpaceBattles feed.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn tail_poll_parses_the_recorded_sb_feed() {
    let engine = sb();
    let fetcher = fetcher_with(&["sb_threadmarks"]);
    let src = parsed_src(&engine, SB_THREAD);

    let list = engine
        .list(
            &mut ctx(&fetcher, providers::SPACEBATTLES, None),
            &src,
            ListMode::Tail,
            None,
        )
        .await
        .expect("first poll")
        .modified()
        .expect("first poll is modified");

    // Exactly 10 items, oldest first.
    assert_eq!(list.chapters.len(), 10);
    let dates: Vec<_> = list.chapters.iter().map(|c| c.published_at).collect();
    let mut sorted = dates.clone();
    sorted.sort();
    assert_eq!(dates, sorted, "chapters must be oldest first");

    // Keys are post ids derived from the <guid>; word counts from
    // <threadmarks:words>.
    assert_eq!(
        list.chapters[9].key, "125830523",
        "newest item is Chapter 73"
    );
    assert_eq!(list.chapters[9].title, "Chapter 73:");
    assert_eq!(
        list.chapters[9].published_at,
        Some(wf_core::time::Timestamp::parse_rfc2822("Sun, 27 Sep 2026 05:52:56 +0000").unwrap()),
        "<pubDate> is parsed (case-insensitive local names)"
    );
    assert_eq!(list.chapters[9].word_count, Some(2000));
    assert_eq!(
        list.chapters[9].url.as_ref().map(Url::as_str),
        Some("https://forums.spacebattles.com/posts/125830523/")
    );
    assert_eq!(
        list.chapters[9]
            .extras
            .get("creator")
            .and_then(|v| v.as_str()),
        Some("denheim"),
        "dc:creator lands in extras"
    );
    assert!(
        list.chapters[9]
            .extras
            .get("preview")
            .and_then(|v| v.as_str())
            .is_some_and(|p| p.contains("bbWrapper")),
        "content:encoded preview lands in extras"
    );

    // Metadata from the feed channel.
    assert_eq!(list.info.title, "(Warhammer/Naruto) A Senju in the Stars");
    assert_eq!(list.window, wf_engine::Window::Tail);

    // State: etag + body hash + newest key, ready for the next poll.
    assert_eq!(
        list.state
            .validators
            .as_ref()
            .and_then(|v| v.etag.as_deref()),
        Some("\"746516b195f2df3ff4276582c0ca922e\"")
    );
    assert_eq!(list.state.newest_key.as_deref(), Some("125830523"));
    assert!(!list.state.complete);
}

/// A source the legacy app already listed starts here with that state
/// (`{"complete": true}`), and its first poll is the feed. Without it the
/// first poll is the full list — the threadmarks page — which on `SpaceBattles`
/// is a Cloudflare challenge: the first switch of an install asked for six
/// hundred of them inside a minute.
#[tokio::test]
async fn a_source_listed_before_is_polled_through_its_feed_first() {
    let engine = sb();
    let fetcher = fetcher_with(&["sb_threadmarks"]);
    let src = parsed_src(&engine, SB_THREAD);
    let listed: wf_engine::ListState = serde_json::from_str(r#"{"complete":true}"#).unwrap();

    let list = engine
        .list(
            &mut ctx(&fetcher, providers::SPACEBATTLES, None),
            &src,
            ListMode::Auto,
            Some(&listed),
        )
        .await
        .expect("the feed is polled")
        .modified()
        .expect("a body comes back");

    assert_eq!(list.window, wf_engine::Window::Tail);
    assert_eq!(list.chapters.len(), 10);
    assert_eq!(fetcher.request_count(), 1, "one request: the feed");
    assert!(
        fetcher.requests()[0]
            .url
            .as_str()
            .ends_with("/threadmarks.rss"),
        "asked for the feed, not the threadmarks page"
    );
}

#[tokio::test]
async fn a_source_never_listed_is_asked_for_its_full_list_first() {
    // The contrast, and the reason the listing state is carried: with no
    // state the first request is the threadmarks page.
    let engine = sb();
    let src = parsed_src(
        &engine,
        "https://forums.spacebattles.com/threads/7s-and-2s.1238702/",
    );
    let load_range = "https://forums.spacebattles.com/threads/7s-and-2s.1238702/threadmarks-load-range?category_id=1&min=-1&max=5000";
    let fetcher = fetcher_with_fixture_at("sb_thread_challenge", load_range);

    match engine
        .list(
            &mut ctx(&fetcher, providers::SPACEBATTLES, None),
            &src,
            ListMode::Auto,
            None,
        )
        .await
    {
        Err(Error::Blocked(target)) => assert!(target.contains("threadmarks-load-range")),
        other => panic!("expected Blocked, got {other:?}"),
    }
    assert_eq!(fetcher.request_count(), 1);
}

#[tokio::test]
async fn second_poll_sends_the_stored_etag_and_short_circuits() {
    let engine = sb();
    let fetcher = fetcher_with(&["sb_threadmarks"]);
    let src = parsed_src(&engine, SB_THREAD);

    let first = engine
        .list(
            &mut ctx(&fetcher, providers::SPACEBATTLES, None),
            &src,
            ListMode::Tail,
            None,
        )
        .await
        .expect("first poll")
        .modified()
        .expect("modified");

    let second = engine
        .list(
            &mut ctx(&fetcher, providers::SPACEBATTLES, None),
            &src,
            ListMode::Tail,
            Some(&first.state),
        )
        .await
        .expect("second poll");
    assert!(second.is_not_modified(), "identical feed must not re-parse");

    let requests = fetcher.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[1]
            .validators
            .as_ref()
            .and_then(|v| v.etag.as_deref()),
        Some("\"746516b195f2df3ff4276582c0ca922e\""),
        "second poll carries If-None-Match"
    );
    assert_eq!(requests[1].cache, CacheMode::Revalidate);
    assert_eq!(requests[1].route, RouteClass::Feed);
    assert_eq!(
        requests[0].url.as_str(),
        format!("{SB_THREAD}/threadmarks.rss"),
        "the poll hits the dot-form feed URL"
    );
}

#[tokio::test]
async fn guest_restricted_403_maps_to_restricted() {
    let engine = sb();
    let fetcher = fetcher_with(&["sb_restricted_403"]);
    let src = parsed_src(
        &engine,
        "https://forums.spacebattles.com/threads/worm-complete.291693/",
    );

    match engine
        .list(
            &mut ctx(&fetcher, providers::SPACEBATTLES, None),
            &src,
            ListMode::Tail,
            None,
        )
        .await
    {
        Err(Error::Restricted(target)) => {
            assert!(
                target.contains("worm-complete"),
                "error names the feed: {target}"
            );
        }
        other => panic!("expected Restricted, got {other:?}"),
    }
}

#[tokio::test]
async fn cloudflare_challenge_maps_to_blocked() {
    // The recorded SpaceBattles challenge, aimed at the first rung of the
    // full-list ladder. The engine must stop immediately (one request) and
    // return the error unchanged — engines never solve challenges.
    let engine = sb();
    let src = parsed_src(
        &engine,
        "https://forums.spacebattles.com/threads/7s-and-2s.1238702/",
    );
    let load_range = "https://forums.spacebattles.com/threads/7s-and-2s.1238702/threadmarks-load-range?category_id=1&min=-1&max=5000";
    let fetcher = fetcher_with_fixture_at("sb_thread_challenge", load_range);

    match engine
        .list(
            &mut ctx(&fetcher, providers::SPACEBATTLES, None),
            &src,
            ListMode::Full,
            None,
        )
        .await
    {
        Err(Error::Blocked(target)) => {
            assert!(target.contains("threadmarks-load-range"));
        }
        other => panic!("expected Blocked, got {other:?}"),
    }
    assert_eq!(fetcher.request_count(), 1, "a challenge ends the ladder");
}

#[tokio::test]
async fn content_on_a_challenged_host_maps_to_blocked() {
    let engine = sb();
    let fetcher = fetcher_with_fixture_at(
        "sb_thread_challenge",
        "https://forums.spacebattles.com/posts/98765/",
    );
    let src = parsed_src(&engine, SB_THREAD);
    let chapter = ChapterRef::new("98765", "Chapter X");
    let result = engine
        .content(
            &mut ctx(&fetcher, providers::SPACEBATTLES, None),
            &src,
            &chapter,
            None,
        )
        .await;
    assert!(
        matches!(result, Err(Error::Blocked(_))),
        "expected Blocked, got {result:?}"
    );
}

#[tokio::test]
async fn qq_notfound_maps_to_notfound() {
    let engine = qq();
    let fetcher = fetcher_with(&["qq_notfound_404"]);
    let src = parsed_src(
        &engine,
        "https://forum.questionablequesting.com/threads/you-get-robbed-to-the-far-past-will-you-survive.42299/",
    );
    match engine
        .list(
            &mut ctx(&fetcher, providers::QUESTIONABLEQUESTING, None),
            &src,
            ListMode::Tail,
            None,
        )
        .await
    {
        Err(Error::NotFound(_)) => {}
        other => panic!("expected NotFound, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// Full list (threadmarks HTML page) against the recorded Sufficient Velocity
// page.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn full_list_parses_the_sv_threadmarks_page() {
    let engine = sv();
    let fetcher = fetcher_with(&["sv_threadmarks_page"]);
    let src = parsed_src(&engine, SV_THREAD);

    let list = engine
        .list(
            &mut ctx(&fetcher, providers::SUFFICIENTVELOCITY, None),
            &src,
            ListMode::Full,
            None,
        )
        .await
        .expect("full list")
        .modified()
        .expect("full list is modified");

    // Ten rows on the page; the "Remove ads" row carries no post id and is
    // skipped; titles without a chapter number get the position prepended.
    assert_eq!(list.chapters.len(), 9);
    assert_eq!(list.chapters[0].key, "28130768");
    assert_eq!(list.chapters[8].key, "28342023");
    assert_eq!(list.chapters[0].title, "1. Prelude", "position prepended");
    assert_eq!(list.chapters[1].title, "Chapter 1", "numbered titles kept");
    assert_eq!(list.chapters[8].title, "Chapter 8");
    assert!(
        list.chapters[0].published_at.is_some(),
        "datetime/data-time provides dates"
    );

    // The last threadmark is the newest key; the window is complete.
    assert_eq!(list.state.newest_key.as_deref(), Some("28342023"));
    assert!(list.state.complete);
    assert_eq!(list.window, wf_engine::Window::Full);

    // Canonical post URLs.
    assert_eq!(
        list.chapters[0].url.as_ref().map(Url::as_str),
        Some("https://forums.sufficientvelocity.com/posts/28130768/")
    );
}

#[tokio::test]
async fn full_list_ladder_falls_through_404s() {
    let engine = sv();
    // No fixtures: every rung 404s on the FixtureFetcher.
    let fetcher = FixtureFetcher::new();
    let src = parsed_src(&engine, SV_THREAD);
    match engine
        .list(
            &mut ctx(&fetcher, providers::SUFFICIENTVELOCITY, None),
            &src,
            ListMode::Full,
            None,
        )
        .await
    {
        Err(Error::NotFound(_)) => {}
        other => panic!("expected NotFound after the ladder, got {other:?}"),
    }
    assert_eq!(fetcher.request_count(), 3, "load-range, ?params, plain");
}

// ---------------------------------------------------------------------------
// Post content.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn post_content_parses_the_sv_page() {
    let engine = sv();
    let fetcher = fetcher_with(&["sv_post_page"]);
    let src = parsed_src(&engine, SV_THREAD);
    let chapter = ChapterRef::new("28342023", "Chapter 8");

    let body = engine
        .content(
            &mut ctx(&fetcher, providers::SUFFICIENTVELOCITY, None),
            &src,
            &chapter,
            None,
        )
        .await
        .expect("content")
        .modified()
        .expect("modified");

    let wf_engine::ChapterBody::Text(html) = body else {
        panic!("expected text, got {body:?}");
    };
    // The inner HTML of the post's div.bbWrapper: real chapter prose, with
    // the wrapping div itself stripped.
    assert!(
        html.html.contains("Emily stretched"),
        "the bbWrapper inner HTML is the body: {:.200}",
        html.html
    );
    // base_url is the final URL the fetcher reports (in production the
    // pipeline's redirect makes this the thread page; the fixture fetcher
    // echoes the requested /posts/{id}/ URL).
    assert!(html.base_url.is_some(), "base_url is present");

    // The engine fetched the canonical /posts/{id}/ URL (redirects self-heal
    // stale page numbers).
    assert_eq!(
        fetcher.requests()[0].url.as_str(),
        "https://forums.sufficientvelocity.com/posts/28342023/"
    );
}

#[tokio::test]
async fn missing_post_is_an_unexpected_content_error() {
    let engine = sv();
    // The threadmarks listing page has no post articles at all; served as a
    // post page it must yield the typed extraction failure.
    let fixture = load("sv_threadmarks_page");
    let headers: Vec<(String, String)> = fixture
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
    let fetcher = FixtureFetcher::new().with(
        "https://forums.sufficientvelocity.com/posts/1/",
        fixture.status,
        &refs,
        fixture.body,
    );
    let src = parsed_src(&engine, SV_THREAD);
    let chapter = ChapterRef::new("1", "Chapter 1");
    let result = engine
        .content(
            &mut ctx(&fetcher, providers::SUFFICIENTVELOCITY, None),
            &src,
            &chapter,
            None,
        )
        .await;
    assert!(
        matches!(&result, Err(Error::UnexpectedContent { .. })),
        "a page without the post is a typed parse failure: {result:?}"
    );
}

#[tokio::test]
async fn restricted_post_403_maps_to_restricted() {
    // The recorded guest-wall XML, aimed at a post URL on QQ.
    let engine = qq();
    let fetcher = fetcher_with_fixture_at(
        "sb_restricted_403",
        "https://forum.questionablequesting.com/posts/12345/",
    );
    let src = parsed_src(&qq(), "https://forum.questionablequesting.com/threads/x.1/");
    let chapter = ChapterRef::new("12345", "Chapter 1");
    let result = engine
        .content(
            &mut ctx(&fetcher, providers::QUESTIONABLEQUESTING, None),
            &src,
            &chapter,
            None,
        )
        .await;
    assert!(
        matches!(&result, Err(Error::Restricted(_))),
        "expected Restricted, got {result:?}"
    );
}

#[tokio::test]
async fn cookies_are_attached_when_configured() {
    let engine = qq();
    let fetcher = fetcher_with(&["qq_threadmarks"]);
    let src = parsed_src(&engine, QQ_THREAD);
    let creds = Credentials {
        cookies: Some("xf_user=abc".into()),
        ..Credentials::default()
    };
    engine
        .list(
            &mut ctx(&fetcher, providers::QUESTIONABLEQUESTING, Some(&creds)),
            &src,
            ListMode::Tail,
            None,
        )
        .await
        .expect("poll");
    assert_eq!(
        fetcher.requests()[0].cookie.as_deref(),
        Some("xf_user=abc"),
        "the client helper attaches configured cookies"
    );
}

// ---------------------------------------------------------------------------
// QQ guest-readable feed (recorded 200).
// ---------------------------------------------------------------------------

#[tokio::test]
async fn qq_feed_parses_for_guests() {
    let engine = qq();
    let fetcher = fetcher_with(&["qq_threadmarks"]);
    let src = parsed_src(&engine, QQ_THREAD);
    let list = engine
        .list(
            &mut ctx(&fetcher, providers::QUESTIONABLEQUESTING, None),
            &src,
            ListMode::Tail,
            None,
        )
        .await
        .expect("poll")
        .modified()
        .expect("modified");
    assert_eq!(list.chapters.len(), 10);
    let dates: Vec<_> = list.chapters.iter().map(|c| c.published_at).collect();
    let mut sorted = dates.clone();
    sorted.sort();
    assert_eq!(dates, sorted, "oldest first");
}

// ---------------------------------------------------------------------------
// Search.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn search_parses_content_rows() {
    let engine = sb();
    let page = r#"<html><body>
        <div class="contentRow">
            <div class="contentRow-title"><a href="/threads/great-story.42/page-4#post-99">Great Story</a></div>
            <div class="contentRow-minor"><a href="/members/author.1/" class="username">Author</a></div>
            <div class="contentRow-snippet">A snippet about worms.</div>
        </div>
        <div class="searchResult">
            <h3><a href="/threads/other.77/">Other</a></h3>
        </div>
    </body></html>"#;
    let fetcher = FixtureFetcher::new().with(
        "https://forums.spacebattles.com/search/search?keywords=worm&type=thread&order=relevance",
        200,
        &[("content-type", "text/html")],
        page,
    );
    let hits = engine
        .search(
            &mut ctx(&fetcher, providers::SPACEBATTLES, None),
            &SearchQuery::new("worm"),
        )
        .await
        .expect("search");
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].info.title, "Great Story");
    assert_eq!(hits[0].info.author, "Author");
    assert_eq!(hits[0].info.description, "A snippet about worms.");
    assert_eq!(hits[0].source.ext_id, "42");
    assert_eq!(
        hits[0].source.url.as_str(),
        "https://forums.spacebattles.com/threads/great-story.42/"
    );
    assert_eq!(hits[1].source.ext_id, "77");
    assert_eq!(
        fetcher.requests()[0].route,
        RouteClass::Search,
        "search requests are tagged as such"
    );
}

// ---------------------------------------------------------------------------
// Descriptors and misc contract points.
// ---------------------------------------------------------------------------

#[test]
fn descriptors_match_the_board_rates() {
    let engine = sb();
    let d = engine.descriptor();
    assert_eq!(d.provider, providers::SPACEBATTLES);
    assert!((d.rate.requests_per_second - 1.0).abs() < 1e-9);
    assert_eq!(d.rate.max_concurrent, 4);
    assert!(d.capabilities.list && d.capabilities.content && d.capabilities.search);

    let engine = qq();
    let d = engine.descriptor();
    assert!((d.rate.requests_per_second - 0.5).abs() < 1e-9);
    assert_eq!(d.rate.max_concurrent, 2);
    assert_eq!(d.cadence.target, Duration::from_mins(15));
}

#[tokio::test]
async fn unpollable_post_source_errors_clearly() {
    let engine = sb();
    let fetcher = FixtureFetcher::new();
    let src = engine
        .parse_url(&url_of("https://forums.spacebattles.com/posts/127829187/"))
        .expect("accepted");
    let result = engine
        .list(
            &mut ctx(&fetcher, providers::SPACEBATTLES, None),
            &src,
            ListMode::Tail,
            None,
        )
        .await;
    assert!(
        matches!(&result, Err(Error::InvalidInput(_))),
        "post-only sources cannot be polled: {result:?}"
    );
    assert_eq!(fetcher.request_count(), 0);
}
