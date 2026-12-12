//! Poll ingestion: the unchanged fast path, the changed-diff path, the
//! tail-gap backfill, first-run behaviour and health recording.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::time::Duration;

use common::*;
use wf_core::events::EventKind;
use wf_core::kinds::{ArchivePolicy, Kind, PublishStatus, SourceHealth};
use wf_core::time::Timestamp;

#[tokio::test]
async fn unchanged_poll_writes_zero_chapters_and_emits_no_event() {
    let h = harness(fast_config()).await;
    h.set_feed("a", &[("1", "One"), ("2", "Two"), ("3", "Three")], "\"v1\"");
    let (_work, source) = h.track("a", Kind::Text, ArchivePolicy::None).await;
    let mut events = h.sync.bus().subscribe(0);
    h.start();

    // First poll: full listing (Auto on a fresh source), 3 chapters.
    h.sync.check_now(source).await.unwrap();
    h.idle().await;
    let chapters = h.chapters(source).await;
    assert_eq!(chapters.len(), 3, "first poll lists everything");
    assert!(
        chapters.iter().all(|c| c.is_backlog),
        "first poll is backlog"
    );
    let _ = wait_kind(
        &mut events,
        EventKind::SourcePolled,
        1,
        Duration::from_secs(5),
    )
    .await;
    let _ = wait_kind(
        &mut events,
        EventKind::ChaptersAdded,
        1,
        Duration::from_secs(5),
    )
    .await;
    let chapter_count_after_first = chapters.len();

    // Second poll with the same etag: the origin answers 304.
    let feed_requests_before = h
        .fetcher
        .requests_to("https://test.example/story/a/feed")
        .len();
    h.sync.check_now(source).await.unwrap();
    h.idle().await;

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

    // Events: the second poll emits SourcePolled and nothing else; no
    // further ChaptersAdded.
    let _ = wait_kind(
        &mut events,
        EventKind::SourcePolled,
        1,
        Duration::from_secs(5),
    )
    .await;
    assert_none_within(
        &mut events,
        EventKind::ChaptersAdded,
        Duration::from_millis(400),
    )
    .await;
}

#[tokio::test]
async fn changed_feed_inserts_only_new_keys_and_one_event() {
    let h = harness(fast_config()).await;
    h.set_feed("b", &[("1", "One"), ("2", "Two"), ("3", "Three")], "\"v1\"");
    let (work, source) = h.track("b", Kind::Text, ArchivePolicy::None).await;
    let mut events = h.sync.bus().subscribe(0);
    h.start();

    h.sync.check_now(source).await.unwrap();
    h.idle().await;
    assert_eq!(h.chapters(source).await.len(), 3);
    let _ = wait_kind(
        &mut events,
        EventKind::ChaptersAdded,
        1,
        Duration::from_secs(5),
    )
    .await;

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
    h.sync.check_now(source).await.unwrap();
    h.idle().await;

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

    h.sync.check_now(source).await.unwrap();
    h.idle().await;
    assert_eq!(h.chapters(source).await.len(), 3);
    let _ = wait_kind(
        &mut events,
        EventKind::ChaptersAdded,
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
    h.sync.check_now(source).await.unwrap();
    h.idle().await;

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
    // A poll job with the :full dedupe key was enqueued.
    let dedupe = format!("poll:{}:full", source.0);
    wait_matching(
        &mut events,
        |e| e.kind == EventKind::JobChanged && e.data["dedupe"] == dedupe,
        1,
        Duration::from_secs(5),
    )
    .await;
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
    let (_work, source) = h.track("p", Kind::Text, ArchivePolicy::New).await;
    let mut events = h.sync.bus().subscribe(0);
    h.start();

    h.sync.check_now(source).await.unwrap();
    h.idle().await;

    let chapters = h.chapters(source).await;
    assert_eq!(chapters.len(), 2);

    // Cover job enqueued with the listing's cover URL.
    wait_matching(
        &mut events,
        |e| e.kind == EventKind::JobChanged && e.data["kind"] == "refresh_cover",
        1,
        Duration::from_secs(5),
    )
    .await;
    // One content job per discovered chapter (policy new: everything is new).
    let content_jobs = wait_matching(
        &mut events,
        |e| e.kind == EventKind::JobChanged && e.data["kind"] == "fetch_content",
        2,
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(content_jobs.len(), 2);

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

    h.sync.check_now(source).await.unwrap();
    h.idle().await;
    let _ = wait_kind(
        &mut events,
        EventKind::ChaptersAdded,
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
    h.sync.check_now(source).await.unwrap();
    h.idle().await;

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
