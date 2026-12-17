//! Poll ingestion: the unchanged fast path, the changed-diff path, the
//! tail-gap backfill, first-run behaviour and health recording.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::*;
use wf_core::events::EventKind;
use wf_core::ids::SourceId;
use wf_core::kinds::{ArchivePolicy, Kind, PublishStatus, SourceHealth};
use wf_core::time::Timestamp;
use wf_sync::job_kinds::{FETCH_CONTENT, REFRESH_COVER};

/// How many rows the activity log holds.
async fn recorded(h: &Harness) -> usize {
    h.store.events().after(0, 1_000_000).await.unwrap().len()
}

/// Polls `source` and lets everything the poll queued finish.
async fn poll(h: &Harness, source: SourceId) {
    h.sync.check_now(source).await.unwrap();
    h.idle().await;
}

#[tokio::test]
async fn unchanged_poll_writes_zero_chapters_and_emits_no_event() {
    let h = harness(fast_config()).await;
    h.set_feed("a", &[("1", "One"), ("2", "Two"), ("3", "Three")], "\"v1\"");
    let (_work, source) = h.track("a", Kind::Text, ArchivePolicy::None).await;
    let mut events = h.sync.bus().subscribe(0);
    h.start();

    // First poll: full listing (Auto on a fresh source), 3 chapters.
    poll(&h, source).await;
    let chapters = h.chapters(source).await;
    assert_eq!(chapters.len(), 3, "first poll lists everything");
    assert!(
        chapters.iter().all(|c| c.is_backlog),
        "first poll is backlog"
    );
    let first = wait_kind(
        &mut events,
        EventKind::SourcePolled,
        1,
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(first[0].data["changed"], true, "the listing was new");
    assert!(first[0].seq > 0, "a changed poll is recorded");
    // Backlog is not news: the work's first listing announces nothing.
    assert_none_within(
        &mut events,
        EventKind::ChaptersAdded,
        Duration::from_millis(400),
    )
    .await;
    let chapter_count_after_first = chapters.len();
    let recorded_after_first = recorded(&h).await;

    // Second poll with the same etag: the origin answers 304.
    let feed_requests_before = h
        .fetcher
        .requests_to("https://test.example/story/a/feed")
        .len();
    poll(&h, source).await;

    let after = h.chapters(source).await;
    assert_eq!(
        after.len(),
        chapter_count_after_first,
        "zero chapter writes"
    );
    let src = h.source(source).await;
    assert!(src.last_polled_at.unwrap() >= Timestamp::now().minus(Duration::from_secs(60)));
    assert_eq!(src.health, SourceHealth::Ok);
    assert_eq!(src.consecutive_empty, 1, "the 304 was an empty re-check");
    assert!(src.next_poll_at > Timestamp::now(), "next poll scheduled");

    // Requests: the second listing was a conditional GET.
    let feed_requests = h.fetcher.requests_to("https://test.example/story/a/feed");
    assert_eq!(feed_requests.len(), feed_requests_before + 1);
    let last = feed_requests.last().unwrap();
    assert_eq!(
        last.validators.as_ref().and_then(|v| v.etag.as_deref()),
        Some("\"v1\""),
        "validators were sent"
    );

    // Events: the second poll is heard live as a signal (not recorded: an
    // unchanged poll leaves no row anywhere) and nothing else arrives.
    let second = wait_kind(
        &mut events,
        EventKind::SourcePolled,
        1,
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(second[0].data["changed"], false);
    assert_eq!(second[0].seq, 0, "an unchanged poll is a live signal");
    assert_none_within(
        &mut events,
        EventKind::ChaptersAdded,
        Duration::from_millis(400),
    )
    .await;
    assert_eq!(
        recorded(&h).await,
        recorded_after_first,
        "an unchanged poll writes nothing to the activity log"
    );
}

#[tokio::test]
async fn changed_feed_inserts_only_new_keys_and_one_event() {
    let h = harness(fast_config()).await;
    h.set_feed("b", &[("1", "One"), ("2", "Two"), ("3", "Three")], "\"v1\"");
    let (work, source) = h.track("b", Kind::Text, ArchivePolicy::None).await;
    let mut events = h.sync.bus().subscribe(0);
    h.start();

    poll(&h, source).await;
    assert_eq!(h.chapters(source).await.len(), 3);
    assert_none_within(
        &mut events,
        EventKind::ChaptersAdded,
        Duration::from_millis(400),
    )
    .await;
    let library = h.library(work).await;
    assert_eq!(library.unread_count, 3, "the backlog is unread…");
    assert_eq!(library.new_unread_count, 0, "…but none of it is news");

    // The feed gains two chapters and bumps its etag.
    h.set_feed(
        "b",
        &[
            ("1", "One"),
            ("2", "Two"),
            ("3", "Three"),
            ("4", "Four"),
            ("5", "Five"),
        ],
        "\"v2\"",
    );
    poll(&h, source).await;

    let chapters = h.chapters(source).await;
    assert_eq!(chapters.len(), 5, "only the new keys were inserted");
    let keys: Vec<&str> = chapters.iter().map(|c| c.ch_key.as_str()).collect();
    assert_eq!(keys, vec!["1", "2", "3", "4", "5"]);
    assert!(
        !chapters.iter().any(|c| c.ch_key == "4" && c.is_backlog),
        "new chapters are not backlog"
    );
    assert!(
        chapters.iter().any(|c| c.ch_key == "1" && c.is_backlog),
        "old chapters stay backlog"
    );

    // Counters maintained in the same transaction.
    let library = h.library(work).await;
    assert_eq!(library.chapter_count, 5);
    assert_eq!(library.unread_count, 5);
    assert_eq!(library.new_unread_count, 2, "only non-backlog unread");
    assert!(library.last_update_at.is_some());

    // Source bookkeeping.
    let src = h.source(source).await;
    assert_eq!(src.health, SourceHealth::Ok);
    assert_eq!(
        src.consecutive_empty, 0,
        "the change reset the empty streak"
    );
    assert_eq!(
        src.last_change_at
            .map(|t| t >= Timestamp::now().minus(Duration::from_secs(60))),
        Some(true)
    );

    // Exactly one ChaptersAdded, carrying the new keys.
    let batch = wait_kind(
        &mut events,
        EventKind::ChaptersAdded,
        1,
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(batch.len(), 1);
    assert_eq!(batch[0].work_id, Some(work));
    assert_eq!(batch[0].source_id, Some(source));
    assert_eq!(batch[0].data["count"], 2);
    let keys: Vec<String> = batch[0].data["keys"]
        .as_array()
        .unwrap()
        .iter()
        .map(|k| k.as_str().unwrap().to_owned())
        .collect();
    assert_eq!(keys, vec!["4", "5"], "the event carries the new keys");
    let titles: Vec<String> = batch[0].data["titles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t.as_str().unwrap().to_owned())
        .collect();
    assert_eq!(titles, vec!["Four", "Five"]);
}

#[tokio::test]
async fn tail_gap_triggers_the_full_backfill() {
    let h = harness(fast_config()).await;
    h.set_feed("g", &[("1", "One"), ("2", "Two"), ("3", "Three")], "\"v1\"");
    h.set_full("g", &[("1", "One"), ("2", "Two"), ("3", "Three")], "\"v1\"");
    let (_work, source) = h.track("g", Kind::Text, ArchivePolicy::None).await;
    let mut events = h.sync.bus().subscribe(0);
    h.start();

    poll(&h, source).await;
    assert_eq!(h.chapters(source).await.len(), 3);
    let _ = wait_kind(
        &mut events,
        EventKind::SourcePolled,
        1,
        Duration::from_secs(5),
    )
    .await;
    let full_before = h
        .fetcher
        .requests_to("https://test.example/story/g/full")
        .len();
    assert!(full_before >= 1, "the first (Auto) poll listed in full");

    // The feed rotated completely: ten brand-new chapter keys, no overlap
    // with what we know. The tail poll must schedule a full listing.
    let fresh: Vec<(String, String)> = (10..=19)
        .map(|i| (i.to_string(), "New".to_owned()))
        .collect();
    h.set_feed("g", &fresh, "\"v9\"");
    poll(&h, source).await;

    // The gap poll still upserted the tail chapters…
    let mid = h.chapters(source).await.len();
    assert!(mid > 3, "tail chapters were ingested ({mid})");
    // …and the backfill ran a full listing.
    let full_requests = h.fetcher.requests_to("https://test.example/story/g/full");
    assert!(
        full_requests.len() > full_before,
        "the backfill ran a full listing"
    );
    // After the backfill the source's list state is complete.
    let src = h.source(source).await;
    let state: wf_engine::types::ListState = serde_json::from_str(&src.list_state).unwrap();
    assert!(state.complete, "backfill stored a complete state");
    // A poll job with the :full dedupe key was enqueued (heard live only:
    // queue traffic is a signal).
    let dedupe = format!("poll:{}:full", source.0);
    let queued = wait_matching(
        &mut events,
        |e| e.kind == EventKind::JobChanged && e.data["dedupe"] == dedupe,
        1,
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(queued[0].seq, 0, "queue traffic is not recorded");
    // The ten tail chapters arrived after tracking: they are news.
    let news = wait_kind(
        &mut events,
        EventKind::ChaptersAdded,
        1,
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(news[0].data["count"], 10);
    assert!(news[0].seq > 0);
    // The backfill's poll completed with a change (10 new chapters).
    wait_matching(
        &mut events,
        |e| e.kind == EventKind::SourcePolled && e.data["changed"] == true,
        1,
        Duration::from_secs(5),
    )
    .await;
}

#[tokio::test]
async fn first_run_enqueues_cover_and_policy_jobs() {
    let h = harness(fast_config()).await;
    h.set_feed("p", &[("1", "One"), ("2", "Two")], "\"v1\"");
    let (_work, source) = h.track("p", Kind::Text, ArchivePolicy::All).await;
    let mut events = h.sync.bus().subscribe(0);
    h.start();

    poll(&h, source).await;

    let chapters = h.chapters(source).await;
    assert_eq!(chapters.len(), 2);

    // Cover job enqueued with the listing's cover URL.
    wait_matching(
        &mut events,
        |e| e.kind == EventKind::JobChanged && e.data["kind"] == REFRESH_COVER,
        1,
        Duration::from_secs(5),
    )
    .await;
    // One content job per discovered chapter (policy all on the work's
    // first listing covers the backlog).
    let content_jobs = wait_matching(
        &mut events,
        |e| e.kind == EventKind::JobChanged && e.data["kind"] == FETCH_CONTENT,
        2,
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(content_jobs.len(), 2);
    // Queue traffic is heard live and not kept.
    assert!(
        content_jobs.iter().all(|e| e.seq == 0),
        "a queued job is a signal"
    );

    // The jobs run: both chapters end up with stored content, and the cover
    // was fetched.
    h.idle().await;
    for chapter in h.chapters(source).await {
        assert!(
            chapter.content_key.is_some(),
            "chapter {} fetched",
            chapter.ch_key
        );
    }
    let cover_requests = h.fetcher.requests_to("https://img.test/cover");
    assert_eq!(cover_requests.len(), 1, "the cover was fetched once");
    // The work points at the cover.
    let work_id = h.source(source).await.work_id;
    let updated_work = h.store.works().get(work_id).await.unwrap().unwrap();
    assert!(updated_work.cover_key.is_some(), "work points at the cover");
}

#[tokio::test]
async fn a_cover_is_fetched_once_and_a_revalidated_answer_is_the_cover() {
    const COVER: &str = "https://img.test/cover.png";
    let h = harness(fast_config()).await;
    // The first request for the image is answered with it; every later one
    // the way the fetch pipeline answers a revalidation: "304" with the
    // bytes it already holds. (A cover job that refused that answer died
    // after its retries in production, once per poll with a changed listing.)
    let served = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = Arc::clone(&served);
    h.fetcher.route(COVER, move |_req| {
        let first = counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0;
        let body = png_bytes(200, 300);
        Ok(if first {
            resp(200, &[("content-type", "image/png".to_owned())], body)
        } else {
            resp(304, &[("etag", "\"png-1\"".to_owned())], body)
        })
    });
    h.set_feed("q1", &[("1", "One"), ("2", "Two")], "\"v1\"");
    let (work, first) = h.track("q1", Kind::Text, ArchivePolicy::None).await;
    h.start();

    // The first listing offers a cover the source row does not have.
    poll(&h, first).await;
    assert_eq!(h.fetcher.requests_to(COVER).len(), 1, "fetched once");
    assert_eq!(
        h.source(first).await.cover_url,
        COVER,
        "the row records the address whose image is on hand"
    );
    assert!(
        h.store
            .works()
            .get(work)
            .await
            .unwrap()
            .unwrap()
            .cover_key
            .is_some(),
        "the work points at the cover"
    );

    // A later poll whose listing changed offers the same cover: the row has
    // that address, so there is nothing to fetch.
    h.set_feed(
        "q1",
        &[("1", "One"), ("2", "Two"), ("3", "Three")],
        "\"v2\"",
    );
    poll(&h, first).await;
    assert_eq!(h.chapters(first).await.len(), 3, "the listing did change");
    assert_eq!(
        h.fetcher.requests_to(COVER).len(),
        1,
        "the same cover is not asked for again"
    );

    // Another story's cover is answered "304" with the cached bytes: that is
    // the image, not a status that exhausts the job.
    h.set_feed("q2", &[("1", "One")], "\"v1\"");
    let (second_work, second) = h.track("q2", Kind::Text, ArchivePolicy::None).await;
    poll(&h, second).await;
    assert_eq!(h.fetcher.requests_to(COVER).len(), 2);
    assert_eq!(h.source(second).await.cover_url, COVER);
    assert!(
        h.store
            .works()
            .get(second_work)
            .await
            .unwrap()
            .unwrap()
            .cover_key
            .is_some(),
        "the revalidated bytes are stored as the cover"
    );

    let covers: Vec<_> = h
        .store
        .jobs()
        .recent(100)
        .await
        .unwrap()
        .into_iter()
        .filter(|job| job.kind == REFRESH_COVER)
        .collect();
    assert_eq!(covers.len(), 2, "one cover job per story, none repeated");
    assert!(
        covers
            .iter()
            .all(|job| job.state == wf_store::JobState::Done),
        "{:?}",
        covers
            .iter()
            .map(|job| (job.state, job.attempts))
            .collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn rate_limited_poll_is_rescheduled_from_retry_after() {
    let h = harness(fast_config()).await;
    {
        let mut state = h.state.lock().unwrap();
        let s = state.sources.entry("r".to_owned()).or_default();
        s.list_429 = Some(120);
        s.feed_body = feed_lines(&[("1", "One")]);
        s.etag = "\"v1\"".to_owned();
    }
    let (_work, source) = h.track("r", Kind::Text, ArchivePolicy::None).await;
    let mut events = h.sync.bus().subscribe(0);
    h.start();

    let started = std::time::Instant::now();
    h.sync.check_now(source).await.unwrap();
    h.idle().await;
    let elapsed = started.elapsed();

    let src = h.source(source).await;
    assert_eq!(src.health, SourceHealth::RateLimited);
    let wait = src.next_poll_at.duration_since(Timestamp::now());
    // Retry-After 120 s (minus elapsed test time).
    assert!(
        wait > Duration::from_secs(100) && wait <= Duration::from_secs(120),
        "next poll in {wait:?}"
    );
    // The worker never slept: the whole poll finished fast.
    assert!(
        elapsed < Duration::from_secs(5),
        "worker not blocked ({elapsed:?})"
    );
    // SourcePolled carries the classified health.
    wait_matching(
        &mut events,
        |e| e.kind == EventKind::SourcePolled && e.data["health"] == "rate_limited",
        1,
        Duration::from_secs(2),
    )
    .await;
}

#[tokio::test]
async fn restricted_sources_wait_the_engine_max_not_the_flaky_ladder() {
    let h = harness(fast_config()).await;
    {
        let mut state = h.state.lock().unwrap();
        let s = state.sources.entry("q".to_owned()).or_default();
        s.list_restricted = true;
        s.feed_body = feed_lines(&[("1", "One")]);
        s.etag = "\"v1\"".to_owned();
    }
    let (_work, source) = h.track("q", Kind::Text, ArchivePolicy::None).await;
    h.start();

    h.sync.check_now(source).await.unwrap();
    h.idle().await;

    let src = h.source(source).await;
    assert_eq!(src.health, SourceHealth::Restricted);
    assert_eq!(src.consecutive_failures, 1);
    // Cadence::around(15 min).max = 4 h: needs login, not a retry.
    let wait = src.next_poll_at.duration_since(Timestamp::now());
    assert!(
        wait > Duration::from_secs(60) && wait <= Duration::from_hours(4),
        "restricted source waits hours, not minutes ({wait:?})"
    );
}

#[tokio::test]
async fn primary_source_metadata_updates_the_work() {
    let h = harness(fast_config()).await;
    h.set_feed("m", &[("1", "One")], "\"v1\"");
    let (work, source) = h.track("m", Kind::Text, ArchivePolicy::None).await;
    let mut events = h.sync.bus().subscribe(0);
    h.start();

    poll(&h, source).await;
    let _ = wait_kind(
        &mut events,
        EventKind::SourcePolled,
        1,
        Duration::from_secs(5),
    )
    .await;

    // Rename the work row away from what the listing reports.
    let now = Timestamp::now();
    let update = wf_store::WorkUpdate {
        title: Some("Different Title".to_owned()),
        title_sort: Some("different title".to_owned()),
        ..wf_store::WorkUpdate::default()
    };
    h.store
        .works()
        .update_metadata(work, &update, now)
        .await
        .unwrap();

    // Metadata is refreshed only when the listing is re-parsed: an
    // identical body is skipped by the body-hash short-circuit, so make the
    // listing genuinely change (new chapter + new etag).
    h.set_feed("m", &[("1", "One"), ("2", "Two")], "\"v2\"");
    poll(&h, source).await;

    let updated = h.store.works().get(work).await.unwrap().unwrap();
    assert_eq!(updated.title, "Story m", "listing title restored");
    assert_eq!(updated.publish_status, PublishStatus::Ongoing);
    // A LibraryChanged event was published.
    wait_kind(
        &mut events,
        EventKind::LibraryChanged,
        1,
        Duration::from_secs(5),
    )
    .await;
}

#[tokio::test]
async fn check_now_jumps_the_queue_with_priority_zero() {
    let h = harness(fast_config()).await;
    h.set_feed("c", &[("1", "One")], "\"v1\"");
    let (_work, source) = h.track("c", Kind::Text, ArchivePolicy::None).await;
    let mut events = h.sync.bus().subscribe(0);
    h.start();

    // Check now while the scheduler has not ticked yet: it must enqueue and
    // the poll must run even though the source was never scheduled.
    let queued = wait_matching(
        &mut events,
        |e| {
            e.kind == EventKind::JobChanged
                && e.data["kind"] == wf_sync::job_kinds::POLL_SOURCE
                && e.data["state"] == "queued"
        },
        1,
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(queued[0].seq, 0, "queue traffic is a signal");
    let _ = wait_kind(
        &mut events,
        EventKind::SourcePolled,
        1,
        Duration::from_secs(5),
    )
    .await;
    h.idle().await;
    assert_eq!(h.chapters(source).await.len(), 1);
}

// ---------------------------------------------------------------------------
// Carried sources, history, and requests this instance never sent.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_carried_source_is_polled_like_one_listed_here() {
    // The legacy app listed this story and has polled it since; its three
    // newest chapters were carried over. The site's full list also holds an
    // older chapter this instance never had.
    let h = harness(fast_config()).await;
    h.set_feed(
        "c1",
        &[("1", "One"), ("2", "Two"), ("3", "Three")],
        "\"v1\"",
    );
    h.set_full(
        "c1",
        &[("0", "Zero"), ("1", "One"), ("2", "Two"), ("3", "Three")],
        "\"v1\"",
    );
    let (_work, source) = h
        .carry("c1", &[("1", "One"), ("2", "Two"), ("3", "Three")], true)
        .await;
    let mut events = h.sync.bus().subscribe(0);
    h.start();

    poll(&h, source).await;

    assert!(
        h.fetcher
            .requests_to("https://test.example/story/c1/full")
            .is_empty(),
        "a source listed before is never asked for its full list"
    );
    assert_eq!(
        h.fetcher
            .requests_to("https://test.example/story/c1/feed")
            .len(),
        1,
        "its first poll here is the steady-state one"
    );
    assert_eq!(h.chapters(source).await.len(), 3, "nothing was added");
    let src = h.source(source).await;
    assert_eq!(src.health, SourceHealth::Ok);
    assert_eq!(src.consecutive_failures, 0);
    assert_none_within(
        &mut events,
        EventKind::ChaptersAdded,
        Duration::from_millis(400),
    )
    .await;
}

#[tokio::test]
async fn a_full_listing_never_announces_the_storys_own_past() {
    // The state the first switch was made in: a carried source with no
    // listing state, so its first poll is the full list. The legacy app kept
    // a Royal Road story's ten newest; every other chapter is history.
    let h = harness(fast_config()).await;
    h.set_feed(
        "c2",
        &[("1", "One"), ("2", "Two"), ("3", "Three")],
        "\"v1\"",
    );
    h.set_full(
        "c2",
        &[("0", "Zero"), ("1", "One"), ("2", "Two"), ("3", "Three")],
        "\"v1\"",
    );
    let (work, source) = h
        .carry("c2", &[("1", "One"), ("2", "Two"), ("3", "Three")], false)
        .await;
    let mut events = h.sync.bus().subscribe(0);
    h.start();

    poll(&h, source).await;

    let chapters = h.chapters(source).await;
    assert_eq!(chapters.len(), 4, "the full listing filled the gap");
    let older = &chapters[0];
    assert_eq!(older.ch_key, "0");
    assert_eq!(older.ord, 0, "positions follow the full listing");
    assert!(
        older.is_backlog,
        "a chapter older than those on hand is history"
    );
    let library = h.library(work).await;
    assert_eq!(library.unread_count, 4, "history is unread…");
    assert_eq!(library.new_unread_count, 0, "…but none of it is news");
    assert_none_within(
        &mut events,
        EventKind::ChaptersAdded,
        Duration::from_millis(400),
    )
    .await;
    // Filing history is not a change in the story: no burst of re-checks.
    let src = h.source(source).await;
    assert_ne!(src.poll_interval_ms, 120_000, "no two-minute re-check");
    assert_eq!(src.health, SourceHealth::Ok);
}

#[tokio::test]
async fn a_request_this_instance_did_not_send_is_not_a_failed_poll() {
    let h = harness(fast_config()).await;
    h.set_feed("c3", &[("1", "One")], "\"v1\"");
    let (_work, source) = h.track("c3", Kind::Text, ArchivePolicy::None).await;
    let mut events = h.sync.bus().subscribe(0);
    h.start();
    // A poll that reaches the site, so the source has a record to keep.
    poll(&h, source).await;
    let before = h.source(source).await;
    assert_eq!(before.health, SourceHealth::Ok);
    assert!(before.last_polled_at.is_some());

    // Then our own pacing refuses every listing of this host (what the
    // fetch pipeline answers when its rate bucket is empty, a pause is on,
    // or the solver is busy).
    h.fetcher.route("https://test.example/story/c3/feed", |_| {
        Err(wf_core::Error::Deferred {
            reason: "host rate bucket empty".into(),
            retry_after: Some(Duration::from_secs(20)),
        })
    });
    h.sync.check_now(source).await.unwrap();
    let rescheduled = wait_matching(
        &mut events,
        |e| e.kind == EventKind::JobChanged && e.data["rescheduled"] == serde_json::json!(true),
        1,
        Duration::from_secs(5),
    )
    .await
    .remove(0);

    let after = h.source(source).await;
    assert_eq!(
        after.health,
        SourceHealth::Ok,
        "nothing was learned about the site"
    );
    assert_eq!(
        after.last_polled_at, before.last_polled_at,
        "no poll was recorded"
    );
    assert_eq!(after.consecutive_failures, 0);
    assert_eq!(after.last_error, before.last_error);
    assert_eq!(
        after.next_poll_at, before.next_poll_at,
        "its schedule is its own"
    );
    assert_none_within(
        &mut events,
        EventKind::SourcePolled,
        Duration::from_millis(400),
    )
    .await;

    // The job waits out the pause, and the wait is not an attempt.
    let job_id = wf_core::ids::JobId(rescheduled.data["job_id"].as_i64().unwrap_or_default());
    let job = h
        .store
        .jobs()
        .get(job_id)
        .await
        .unwrap()
        .expect("the job is there");
    assert_eq!(job.kind, wf_sync::job_kinds::POLL_SOURCE);
    assert_eq!(job.state, wf_store::JobState::Queued);
    assert_eq!(job.attempts, 0);
    assert!(job.run_at > Timestamp::now().minus(Duration::from_secs(1)));
    assert!(job.last_error.is_none(), "{:?}", job.last_error);
}

#[tokio::test]
async fn a_provider_secret_that_does_not_open_fails_the_source_not_the_job() {
    let h = harness_with(fast_config(), Arc::new(SealedSecretBroken)).await;
    h.set_feed("c9", &[("1", "One")], "\"v1\"");
    let (_work, source) = h.track("c9", Kind::Text, ArchivePolicy::None).await;
    h.start();

    poll(&h, source).await;

    // The owner is told, on the source where the error is read and the
    // password can be entered again.
    let src = h.source(source).await;
    assert_eq!(src.health, SourceHealth::Error);
    assert!(
        src.last_error.contains("did not open"),
        "{}",
        src.last_error
    );
    assert_eq!(src.consecutive_failures, 1);
    assert!(
        src.next_poll_at > Timestamp::now(),
        "it backs off like a failing source instead of being due at once"
    );

    // And the job is settled: there is no dead letter to retry by hand and
    // nothing for the scheduler to queue again.
    let mut counts: Vec<(String, i64)> = h.store.jobs().counts().await.unwrap();
    counts.retain(|(state, _)| state != "done");
    assert!(
        counts.is_empty(),
        "jobs left behind by a secret that cannot open: {counts:?}"
    );
}
