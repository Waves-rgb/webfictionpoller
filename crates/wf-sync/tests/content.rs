//! Offline policies, content jobs (sanitised text + comic pages) and content
//! on demand (single-flight).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::*;
use wf_core::events::EventKind;
use wf_core::ids::ChapterId;
use wf_core::kinds::{ArchivePolicy, Kind};
use wf_sync::ContentRef;

/// Each offline policy enqueues the right jobs.
#[tokio::test]
async fn offline_policies_enqueue_the_right_jobs() {
    // Policy `none`: no content jobs at all.
    let h = harness(fast_config()).await;
    h.set_feed("n", &[("1", "One"), ("2", "Two")], "\"v1\"");
    let (_work, source) = h.track("n", Kind::Text, ArchivePolicy::None).await;
    let mut events = h.sync.bus().subscribe(0);
    h.start();
    h.sync.check_now(source).await.unwrap();
    h.idle().await;
    let _ = wait_kind(
        &mut events,
        EventKind::ChaptersAdded,
        1,
        Duration::from_secs(5),
    )
    .await;
    h.idle().await;
    let content_keys: usize = h
        .chapters(source)
        .await
        .iter()
        .filter(|c| c.content_key.is_some())
        .count();
    assert_eq!(content_keys, 0, "policy none fetches nothing");

    // Policy `new` on a changed poll: only the new chapters get jobs.
    let h = harness(fast_config()).await;
    h.set_feed("w", &[("1", "One"), ("2", "Two")], "\"v1\"");
    let (_work, source) = h.track("w", Kind::Text, ArchivePolicy::New).await;
    let mut events = h.sync.bus().subscribe(0);
    h.start();
    h.sync.check_now(source).await.unwrap();
    h.idle().await;
    // First run fetches everything (2 jobs) and the cover.
    let first = wait_matching(
        &mut events,
        |e| e.kind == EventKind::JobChanged && e.data["kind"] == "fetch_content",
        2,
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(first.len(), 2);
    h.idle().await;
    assert_eq!(
        h.chapters(source)
            .await
            .iter()
            .filter(|c| c.content_key.is_some())
            .count(),
        2,
        "first-run policy new fetched every discovered chapter"
    );

    // A changed poll adds one chapter: exactly one new content job.
    h.set_feed("w", &[("1", "One"), ("2", "Two"), ("3", "Three")], "\"v2\"");
    h.sync.check_now(source).await.unwrap();
    h.idle().await;
    let new_jobs = wait_matching(
        &mut events,
        |e| e.kind == EventKind::JobChanged && e.data["kind"] == "fetch_content",
        1,
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(new_jobs.len(), 1, "only the new chapter got a job");
    h.idle().await;
    assert_eq!(
        h.chapters(source)
            .await
            .iter()
            .filter(|c| c.content_key.is_some())
            .count(),
        3,
    );

    // Policy `all` fetches everything on the first run and new chapters as
    // they appear; the explicit backfill path is tested below.
    let h = harness(fast_config()).await;
    h.set_feed("t", &[("1", "One"), ("2", "Two"), ("3", "Three")], "\"v1\"");
    let (_work, source) = h.track("t", Kind::Text, ArchivePolicy::All).await;
    let mut events = h.sync.bus().subscribe(0);
    h.start();
    h.sync.check_now(source).await.unwrap();
    h.idle().await;
    wait_matching(
        &mut events,
        |e| e.kind == EventKind::JobChanged && e.data["kind"] == "fetch_content",
        3,
        Duration::from_secs(5),
    )
    .await;
    h.idle().await;
    assert_eq!(
        h.chapters(source)
            .await
            .iter()
            .filter(|c| c.content_key.is_some())
            .count(),
        3,
        "policy all fetched every chapter on the first run"
    );
}

/// `fetch_content` sanitises once and stores text and images in the blob
/// store, then writes the chapter's content pointer.
#[tokio::test]
async fn fetch_content_stores_sanitised_text_and_images() {
    let h = harness(fast_config()).await;
    h.set_feed("s", &[("1", "One")], "\"v1\"");
    let (_work, source) = h.track("s", Kind::Text, ArchivePolicy::New).await;
    let mut events = h.sync.bus().subscribe(0);
    h.start();
    h.sync.check_now(source).await.unwrap();
    h.idle().await;
    let _ = wait_kind(
        &mut events,
        EventKind::ChapterContentReady,
        1,
        Duration::from_secs(5),
    )
    .await;

    let chapter = &h.chapters(source).await[0];
    let key = chapter.content_key.clone().expect("content stored");
    assert!(chapter.content_error.is_none());
    assert!(chapter.word_count.unwrap_or(0) > 0, "word count recorded");

    // The stored HTML is sanitised: no script, image rewritten locally.
    let bytes = h.sync.blob_bytes(&key).expect("blob readable");
    let html = String::from_utf8(bytes).unwrap();
    assert!(html.contains("<p>Chapter 1 text.</p>"), "text kept: {html}");
    assert!(!html.contains("script"), "script stripped");
    assert!(html.contains("src=\"/img/"), "image src rewritten: {html}");
    assert!(!html.contains("img.test"), "no upstream URLs remain");

    // The inline image was fetched and stored under its own key.
    let img_key_start = html.find("/img/").unwrap() + "/img/".len();
    let img_key: String = html[img_key_start..]
        .chars()
        .take_while(char::is_ascii_hexdigit)
        .collect();
    let img_bytes = h.sync.blob_bytes(&img_key).expect("image blob readable");
    assert_eq!(
        &img_bytes[..4],
        &common::png_bytes(1, 1)[..4],
        "stored bytes are the PNG"
    );
}

/// `fetch_pages` resolves the manifest through `resolve_pages` and
/// materialises every page.
#[tokio::test]
async fn fetch_pages_materialises_comic_pages() {
    let h = harness(fast_config()).await;
    {
        let mut state = h.state.lock().unwrap();
        let s = state.sources.entry("c".to_owned()).or_default();
        s.comic = true;
        s.feed_body = feed_lines(&[("1", "Ch1"), ("2", "Ch2")]);
        s.etag = "\"v1\"".to_owned();
    }
    let (_work, source) = h.track("c", Kind::Comic, ArchivePolicy::New).await;
    let mut events = h.sync.bus().subscribe(0);
    h.start();
    h.sync.check_now(source).await.unwrap();
    h.idle().await;

    // Comics get fetch_pages jobs, not fetch_content.
    wait_matching(
        &mut events,
        |e| e.kind == EventKind::JobChanged && e.data["kind"] == "fetch_pages",
        2,
        Duration::from_secs(5),
    )
    .await;
    let _ = wait_kind(
        &mut events,
        EventKind::PagesReady,
        2,
        Duration::from_secs(5),
    )
    .await;

    for chapter in h.chapters(source).await {
        let pages = h.store.pages().list(chapter.id).await.unwrap();
        assert_eq!(pages.len(), 2, "two pages materialised");
        for page in &pages {
            assert_eq!(page.state, wf_store::PageState::Ready);
            assert!(page.blob_key.is_some());
            assert_eq!((page.width, page.height), (Some(800), Some(1200)));
            assert!(page.content_type.starts_with("image/"));
        }
        // Reading order preserved.
        assert_eq!(
            pages.iter().map(|p| p.page_index).collect::<Vec<_>>(),
            vec![0, 1]
        );
        assert!(chapter.page_count.unwrap_or(0) == 2, "page count recorded");
    }
    // The resolve step ran once per chapter.
    let resolve_requests = h.fetcher.requests_to("https://test.example/pages/");
    assert_eq!(resolve_requests.len(), 2);
}

/// Content on demand: many concurrent callers, one fetch.
#[tokio::test]
async fn content_on_demand_is_single_flight() {
    let h = harness(fast_config()).await;
    h.set_feed("d", &[("1", "One"), ("2", "Two"), ("3", "Three")], "\"v1\"");
    let (_work, source) = h.track("d", Kind::Text, ArchivePolicy::None).await;
    let mut events = h.sync.bus().subscribe(0);
    h.start();
    h.sync.check_now(source).await.unwrap();
    h.idle().await;
    let _ = wait_kind(
        &mut events,
        EventKind::SourcePolled,
        1,
        Duration::from_secs(5),
    )
    .await;
    let chapter = &h.chapters(source).await[0];
    let chapter_id = chapter.id;
    assert!(chapter.content_key.is_none(), "policy none stored nothing");

    // Ten concurrent readers open the same uncached chapter.
    let sync = h.sync.clone();
    let start = Arc::new(tokio::sync::Barrier::new(10));
    let mut handles = Vec::new();
    for _ in 0..10 {
        let sync = sync.clone();
        let start = Arc::clone(&start);
        handles.push(tokio::spawn(async move {
            start.wait().await;
            sync.ensure_content(chapter_id, Duration::from_secs(20))
                .await
        }));
    }
    let mut first_key: Option<String> = None;
    for handle in handles {
        let result = handle.await.expect("task").expect("content");
        let ContentRef::Text { blob_key } = result else {
            panic!("expected text content");
        };
        match &first_key {
            None => first_key = Some(blob_key),
            Some(key) => assert_eq!(key, &blob_key, "all callers got the same content"),
        }
    }
    assert!(first_key.is_some());

    // Exactly one content fetch happened (plus the single inline image).
    let content_requests = h
        .fetcher
        .requests_to("https://test.example/story/d/chapter/");
    assert_eq!(content_requests.len(), 1, "single-flight: one fetch");
    // The ready event fired once.
    let ready = wait_kind(
        &mut events,
        EventKind::ChapterContentReady,
        1,
        Duration::from_secs(2),
    )
    .await;
    assert_eq!(ready.len(), 1);
    assert_eq!(ready[0].chapter_id, Some(chapter_id));

    // A later caller is served from the store without any request.
    let again = h
        .sync
        .ensure_content(chapter_id, Duration::from_secs(5))
        .await
        .unwrap();
    let ContentRef::Text { blob_key } = again else {
        panic!("text")
    };
    assert_eq!(blob_key, first_key.unwrap());
    assert_eq!(
        h.fetcher
            .requests_to("https://test.example/story/d/chapter/")
            .len(),
        1,
        "cached chapter makes no request"
    );
}

/// A chapter the engine cannot provide becomes `Unavailable`, with the
/// reason recorded on the chapter row.
#[tokio::test]
async fn unavailable_content_is_recorded_not_retried_forever() {
    let h = harness(fast_config()).await;
    h.set_feed("u", &[("1", "One")], "\"v1\"");
    {
        let mut state = h.state.lock().unwrap();
        state
            .sources
            .entry("u".to_owned())
            .or_default()
            .content_unavailable =
            Some("licensed chapter, hosted on the publisher's reader".to_owned());
    }
    let (_work, source) = h.track("u", Kind::Text, ArchivePolicy::New).await;
    let mut events = h.sync.bus().subscribe(0);
    h.start();
    h.sync.check_now(source).await.unwrap();
    h.idle().await;

    let batch = wait_kind(
        &mut events,
        EventKind::ChapterContentReady,
        1,
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(batch[0].data["ok"], false);
    assert!(
        batch[0].data["error"]
            .as_str()
            .unwrap_or("")
            .contains("licensed"),
        "the reason reaches the event"
    );
    let chapter = &h.chapters(source).await[0];
    assert!(chapter.content_key.is_none());
    assert!(
        chapter
            .content_error
            .as_deref()
            .unwrap_or("")
            .contains("unavailable"),
        "the chapter row records why: {:?}",
        chapter.content_error
    );
    // On demand returns Unavailable (a terminal state, not an error).
    let chapter_id = chapter.id;
    drop(batch);
    let result = h
        .sync
        .ensure_content(chapter_id, Duration::from_secs(5))
        .await
        .unwrap();
    assert!(matches!(result, ContentRef::Unavailable { .. }));
}

/// An engine failure marks the chapter and surfaces through on-demand
/// callers as an error.
#[tokio::test]
async fn failing_content_sets_the_chapter_error() {
    let h = harness(fast_config()).await;
    h.set_feed("f", &[("1", "One")], "\"v1\"");
    {
        let mut state = h.state.lock().unwrap();
        state
            .sources
            .entry("f".to_owned())
            .or_default()
            .content_error = true;
    }
    let (_work, source) = h.track("f", Kind::Text, ArchivePolicy::New).await;
    let mut events = h.sync.bus().subscribe(0);
    h.start();
    h.sync.check_now(source).await.unwrap();
    h.idle().await;

    // The job failed (retry ladder) and the chapter carries the error.
    wait_matching(
        &mut events,
        |e| {
            e.kind == EventKind::JobChanged
                && e.data["state"] == "queued"
                && e.data["error"].is_string()
        },
        1,
        Duration::from_secs(5),
    )
    .await;
    let chapter = &h.chapters(source).await[0];
    assert!(chapter.content_key.is_none());
    assert!(chapter.content_error.is_some(), "the error is recorded");
    // On demand: bounded error, not a hang.
    let chapter_id = chapter.id;
    drop(events);
    let result = h
        .sync
        .ensure_content(chapter_id, Duration::from_secs(20))
        .await;
    assert!(result.is_err(), "the failure propagates to the reader");
}

/// `apply_archive_policy` backfills a work when the user changes the policy.
#[tokio::test]
async fn changing_the_policy_backfills_the_work() {
    let h = harness(fast_config()).await;
    h.set_feed("b", &[("1", "One"), ("2", "Two")], "\"v1\"");
    let (_work, source) = h.track("b", Kind::Text, ArchivePolicy::None).await;
    h.start();
    h.sync.check_now(source).await.unwrap();
    h.idle().await;
    assert_eq!(
        h.chapters(source)
            .await
            .iter()
            .filter(|c| c.content_key.is_some())
            .count(),
        0,
        "policy none fetched nothing"
    );

    // The user switches the work to `all`.
    h.store
        .library()
        .set_archive_policy(
            h.source(source).await.work_id,
            ArchivePolicy::All,
            wf_core::time::Timestamp::now(),
        )
        .await
        .unwrap();
    let enqueued = h
        .sync
        .apply_archive_policy(h.source(source).await.work_id)
        .await
        .unwrap();
    assert_eq!(enqueued, 2, "both chapters queued");
    h.idle().await;
    assert_eq!(
        h.chapters(source)
            .await
            .iter()
            .filter(|c| c.content_key.is_some())
            .count(),
        2,
        "the backfill ran"
    );
    let _ = ChapterId::default;
}
