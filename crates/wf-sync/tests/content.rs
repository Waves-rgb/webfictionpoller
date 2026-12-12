//! Offline policies, content jobs (sanitised text + comic pages) and content
//! on demand (single-flight).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::*;
use wf_core::events::EventKind;
use wf_core::ids::SourceId;
use wf_core::kinds::{ArchivePolicy, Kind};
use wf_core::time::Timestamp;
use wf_store::{Chapter, JobState, NewJob};
use wf_sync::job_kinds::{APPLY_POLICY, FETCH_CONTENT, FETCH_PAGES};
use wf_sync::{ApplyPolicyJob, ContentRef};

/// How many of the source's chapters carry content.
async fn with_content(h: &Harness, source: SourceId) -> usize {
    h.chapters(source)
        .await
        .iter()
        .filter(|c| c.content_key.is_some())
        .count()
}

/// The source's chapter with `key`.
async fn chapter_by_key(h: &Harness, source: SourceId, key: &str) -> Chapter {
    h.chapters(source)
        .await
        .into_iter()
        .find(|c| c.ch_key == key)
        .unwrap_or_else(|| panic!("chapter {key} is not listed"))
}

/// Polls `ext_id` once with `first`, then again after `later` were
/// published, and drains the queue each time. The first poll is the work's
/// first listing: its chapters are backlog and `New` never archives them.
/// The chapters of `later` that were not in `first` are the arrivals.
async fn first_listing_then_arrival(
    h: &Harness,
    ext_id: &str,
    source: SourceId,
    first: &[(&str, &str)],
    later: &[(&str, &str)],
) {
    h.set_feed(ext_id, first, "\"v1\"");
    h.start();
    h.sync.check_now(source).await.unwrap();
    h.idle().await;
    h.set_feed(ext_id, later, "\"v2\"");
    h.sync.check_now(source).await.unwrap();
    h.idle().await;
}

/// Each offline policy enqueues the right jobs.
#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn offline_policies_enqueue_the_right_jobs() {
    // Policy `none`: no content jobs, not even for a chapter that arrives.
    let h = harness(fast_config()).await;
    h.set_feed("n", &[("1", "One"), ("2", "Two")], "\"v1\"");
    let (_work, source) = h.track("n", Kind::Text, ArchivePolicy::None).await;
    let mut events = h.sync.bus().subscribe(0);
    first_listing_then_arrival(
        &h,
        "n",
        source,
        &[("1", "One"), ("2", "Two")],
        &[("1", "One"), ("2", "Two"), ("3", "Three")],
    )
    .await;
    let arrivals = wait_kind(
        &mut events,
        EventKind::ChaptersAdded,
        1,
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(arrivals[0].data["keys"], serde_json::json!(["3"]));
    assert!(
        h.fetcher
            .requests_to("https://test.example/story/n/chapter/")
            .is_empty(),
        "policy none fetches nothing"
    );
    assert_eq!(with_content(&h, source).await, 0);

    // Policy `new`: the chapters a work arrives with are backlog and stay
    // unfetched; a chapter that arrives afterwards is the only one fetched.
    let h = harness(fast_config()).await;
    h.set_feed("w", &[("1", "One"), ("2", "Two")], "\"v1\"");
    let (_work, source) = h.track("w", Kind::Text, ArchivePolicy::New).await;
    let mut events = h.sync.bus().subscribe(0);
    first_listing_then_arrival(
        &h,
        "w",
        source,
        &[("1", "One"), ("2", "Two")],
        &[("1", "One"), ("2", "Two"), ("3", "Three")],
    )
    .await;
    let jobs = wait_matching(
        &mut events,
        |e| e.kind == EventKind::JobChanged && e.data["kind"] == FETCH_CONTENT,
        1,
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(jobs.len(), 1, "only the new chapter got a job");
    let chapter_requests = h
        .fetcher
        .requests_to("https://test.example/story/w/chapter/");
    assert_eq!(chapter_requests.len(), 1, "one chapter was requested");
    assert!(
        chapter_requests[0].url.ends_with("/chapter/3"),
        "the new one: {}",
        chapter_requests[0].url
    );
    assert_eq!(with_content(&h, source).await, 1);
    assert!(&chapter_by_key(&h, source, "1").await.content_key.is_none());
    assert!(&chapter_by_key(&h, source, "2").await.content_key.is_none());
    assert!(&chapter_by_key(&h, source, "3").await.content_key.is_some());

    // A poll that changes nothing queues no content job either.
    h.sync.check_now(source).await.unwrap();
    h.idle().await;
    assert_eq!(
        h.fetcher
            .requests_to("https://test.example/story/w/chapter/")
            .len(),
        1,
        "an unchanged poll fetches nothing"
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
        |e| e.kind == EventKind::JobChanged && e.data["kind"] == FETCH_CONTENT,
        3,
        Duration::from_secs(5),
    )
    .await;
    h.idle().await;
    assert_eq!(
        with_content(&h, source).await,
        3,
        "policy all fetched every chapter on the first run"
    );

    // A chapter that arrives later is fetched too.
    h.set_feed(
        "t",
        &[("1", "One"), ("2", "Two"), ("3", "Three"), ("4", "Four")],
        "\"v2\"",
    );
    h.sync.check_now(source).await.unwrap();
    h.idle().await;
    wait_matching(
        &mut events,
        |e| e.kind == EventKind::JobChanged && e.data["kind"] == FETCH_CONTENT,
        1,
        Duration::from_secs(5),
    )
    .await;
    h.idle().await;
    assert_eq!(with_content(&h, source).await, 4);
}

/// `fetch_content` sanitises once and stores text and images in the blob
/// store, then writes the chapter's content pointer.
#[tokio::test]
async fn fetch_content_stores_sanitised_text_and_images() {
    let h = harness(fast_config()).await;
    h.set_feed("s", &[("1", "One")], "\"v1\"");
    let (_work, source) = h.track("s", Kind::Text, ArchivePolicy::New).await;
    let mut events = h.sync.bus().subscribe(0);
    first_listing_then_arrival(
        &h,
        "s",
        source,
        &[("1", "One")],
        &[("1", "One"), ("2", "Two")],
    )
    .await;
    let ready = wait_kind(
        &mut events,
        EventKind::ChapterContentReady,
        1,
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(ready[0].data["ok"], true);

    let chapter = &chapter_by_key(&h, source, "2").await;
    let key = chapter.content_key.clone().expect("content stored");
    assert!(chapter.content_error.is_none());
    assert!(chapter.word_count.unwrap_or(0) > 0, "word count recorded");

    // The stored HTML is sanitised: no script, image rewritten locally.
    let bytes = h.sync.blob_bytes(&key).expect("blob readable");
    let html = String::from_utf8(bytes).unwrap();
    assert!(html.contains("<p>Chapter 2 text.</p>"), "text kept: {html}");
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
    // `All` covers the listing the work arrives with, so both chapters are
    // materialised.
    let (_work, source) = h.track("c", Kind::Comic, ArchivePolicy::All).await;
    let mut events = h.sync.bus().subscribe(0);
    h.start();
    h.sync.check_now(source).await.unwrap();
    h.idle().await;

    // Comics get fetch_pages jobs, not fetch_content.
    let jobs = wait_matching(
        &mut events,
        |e| e.kind == EventKind::JobChanged && e.data["kind"] == FETCH_PAGES,
        2,
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(jobs.len(), 2);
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
    first_listing_then_arrival(
        &h,
        "u",
        source,
        &[("1", "One")],
        &[("1", "One"), ("2", "Two")],
    )
    .await;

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
    let chapter = &chapter_by_key(&h, source, "2").await;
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

/// The `apply_archive_policy` job is the owner's explicit "download what is
/// missing": everything the work lacks is queued, backlog included, and
/// nothing is queued twice.
#[tokio::test]
async fn the_apply_policy_job_downloads_what_the_work_lacks() {
    let h = harness(fast_config()).await;
    h.set_feed("a", &[("1", "One"), ("2", "Two"), ("3", "Three")], "\"v1\"");
    let (work, source) = h.track("a", Kind::Text, ArchivePolicy::None).await;
    let mut events = h.sync.bus().subscribe(0);
    h.start();
    h.sync.check_now(source).await.unwrap();
    h.idle().await;
    assert_eq!(
        with_content(&h, source).await,
        0,
        "policy none stores nothing"
    );

    // The owner switches the work to `all` and asks for the copies now.
    h.store
        .library()
        .set_archive_policy(work, ArchivePolicy::All, Timestamp::now())
        .await
        .unwrap();
    let job = h
        .sync
        .enqueue_job(NewJob {
            kind: APPLY_POLICY.to_owned(),
            dedupe_key: Some(format!("policy:{}", work.0)),
            payload: serde_json::to_value(ApplyPolicyJob::new(work)).unwrap(),
            run_at: Timestamp::now(),
            priority: 50,
            max_attempts: 3,
        })
        .await
        .unwrap();
    wait_matching(
        &mut events,
        |e| e.kind == EventKind::JobChanged && e.data["kind"] == FETCH_CONTENT,
        3,
        Duration::from_secs(5),
    )
    .await;
    h.idle().await;
    assert_eq!(with_content(&h, source).await, 3, "everything was fetched");
    let done = h.store.jobs().get(job).await.unwrap().unwrap();
    assert_eq!(done.state, JobState::Done, "{:?}", done.last_error);

    // Asking again finds nothing left to do.
    let again = h
        .sync
        .enqueue_job(NewJob {
            kind: APPLY_POLICY.to_owned(),
            dedupe_key: None,
            payload: serde_json::to_value(ApplyPolicyJob::new(work)).unwrap(),
            run_at: Timestamp::now(),
            priority: 50,
            max_attempts: 3,
        })
        .await
        .unwrap();
    h.idle().await;
    assert_eq!(
        h.fetcher
            .requests_to("https://test.example/story/a/chapter/")
            .len(),
        3,
        "no chapter was fetched twice"
    );
    let done = h.store.jobs().get(again).await.unwrap().unwrap();
    assert_eq!(done.state, JobState::Done, "{:?}", done.last_error);
    h.token.cancel();
}

/// A failure no retry can fix (the chapter is gone) dead-letters the job at
/// once: one request, the reason kept on the chapter and in the activity
/// log, and on-demand readers told why.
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
    first_listing_then_arrival(
        &h,
        "f",
        source,
        &[("1", "One")],
        &[("1", "One"), ("2", "Two")],
    )
    .await;

    // The job gave up without walking the retry ladder.
    let dead = wait_matching(
        &mut events,
        |e| {
            e.kind == EventKind::JobChanged
                && e.data["kind"] == FETCH_CONTENT
                && e.data["state"] == "dead"
                && e.data["error"].is_string()
        },
        1,
        Duration::from_secs(5),
    )
    .await;
    assert!(
        dead[0].seq > 0,
        "a job that gave up is recorded, not only signalled"
    );
    assert_eq!(
        h.state.lock().unwrap().state("f").content_requests,
        1,
        "one attempt: the retry ladder was not walked"
    );
    let job_id = wf_core::ids::JobId(dead[0].data["job_id"].as_i64().unwrap());
    let job = h.store.jobs().get(job_id).await.unwrap().unwrap();
    assert_eq!(job.state, wf_store::JobState::Dead);
    assert_eq!(job.attempts, job.max_attempts);
    let chapter = &chapter_by_key(&h, source, "2").await;
    assert!(chapter.content_key.is_none());
    assert!(
        chapter
            .content_error
            .as_deref()
            .unwrap_or("")
            .contains("vanished"),
        "the error is recorded: {:?}",
        chapter.content_error
    );
    // On demand: bounded error, not a hang.
    let chapter_id = chapter.id;
    drop(events);
    let result = h
        .sync
        .ensure_content(chapter_id, Duration::from_secs(20))
        .await;
    assert!(result.is_err(), "the failure propagates to the reader");
}

/// A failure a retry can fix goes back into the queue with its reason (a
/// live signal: a retry is routine) and costs one attempt; the next attempt
/// or an on-demand reader can still succeed.
#[tokio::test]
async fn transient_content_failure_is_retried() {
    let h = harness(fast_config()).await;
    h.set_feed("r", &[("1", "One")], "\"v1\"");
    {
        let mut state = h.state.lock().unwrap();
        state
            .sources
            .entry("r".to_owned())
            .or_default()
            .content_transient_failures = 1;
    }
    let (_work, source) = h.track("r", Kind::Text, ArchivePolicy::New).await;
    let mut events = h.sync.bus().subscribe(0);
    first_listing_then_arrival(
        &h,
        "r",
        source,
        &[("1", "One")],
        &[("1", "One"), ("2", "Two")],
    )
    .await;

    let retry = wait_matching(
        &mut events,
        |e| {
            e.kind == EventKind::JobChanged
                && e.data["kind"] == FETCH_CONTENT
                && e.data["state"] == "queued"
                && e.data["error"].is_string()
        },
        1,
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(retry[0].seq, 0, "a retry is not kept in the activity log");
    let job_id = wf_core::ids::JobId(retry[0].data["job_id"].as_i64().unwrap());
    let job = h.store.jobs().get(job_id).await.unwrap().unwrap();
    assert_eq!(job.state, wf_store::JobState::Queued);
    assert_eq!(job.attempts, 1, "one attempt spent");
    assert!(job.attempts < job.max_attempts, "not dead yet");
    assert!(
        job.run_at > wf_core::time::Timestamp::now(),
        "waits for its backoff"
    );
    assert!(
        job.last_error.as_deref().unwrap_or("").contains("too long"),
        "the reason travels with the job"
    );
    let chapter = &chapter_by_key(&h, source, "2").await;
    assert!(chapter.content_key.is_none());
    assert!(
        chapter.content_error.is_some(),
        "the failure is visible meanwhile"
    );

    // The reader does not wait for the backoff: on demand the retry runs at
    // once, and the site answers this time.
    let chapter_id = chapter.id;
    drop(events);
    let result = h
        .sync
        .ensure_content(chapter_id, Duration::from_secs(20))
        .await
        .expect("the retry succeeds");
    assert!(matches!(result, ContentRef::Text { .. }));
    let chapter = &chapter_by_key(&h, source, "2").await;
    assert!(chapter.content_key.is_some());
    assert!(chapter.content_error.is_none(), "cleared on success");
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
    assert_eq!(with_content(&h, source).await, 2, "the backfill ran");
}
