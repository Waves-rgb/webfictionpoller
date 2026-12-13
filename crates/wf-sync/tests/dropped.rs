//! A work dropped from the shelves is asked of nothing — not polled, not
//! fetched for in the background, its cover left alone — however the job
//! that would have asked was queued; and after it is restored the same
//! asks go through.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::time::Duration;

use common::*;
use wf_core::ids::SourceId;
use wf_core::kinds::ArchivePolicy;
use wf_core::time::Timestamp;
use wf_store::NewJob;
use wf_sync::job_kinds::REFRESH_COVER;

/// Checks `source` now and lets everything the check queued finish.
async fn poll(h: &Harness, source: SourceId) {
    h.sync.check_now(source).await.unwrap();
    h.idle().await;
}

/// How many jobs are in each state, by name.
async fn states(h: &Harness) -> Vec<(String, i64)> {
    let mut counts = h.store.jobs().counts().await.unwrap();
    counts.sort();
    counts
}

/// A `refresh_cover` job for `source`, as the poller queues one.
async fn queue_cover(h: &Harness, source: SourceId) -> wf_core::ids::JobId {
    h.sync
        .enqueue_job(NewJob {
            kind: REFRESH_COVER.to_owned(),
            dedupe_key: None,
            payload: serde_json::json!({
                "source_id": source.0,
                "url": "https://img.test/cover-a.png",
            }),
            run_at: Timestamp::now(),
            priority: 0,
            max_attempts: 1,
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn jobs_queued_before_a_work_was_dropped_ask_nothing_once_it_runs() {
    let h = harness(fast_config()).await;
    h.set_feed("a", &[("1", "One"), ("2", "Two")], "\"v1\"");
    let (work, source) = h.carry("a", &[("1", "One"), ("2", "Two")], true).await;
    h.store
        .library()
        .set_archive_policy(work, ArchivePolicy::All, Timestamp::now())
        .await
        .unwrap();

    // Queued while no worker is running: a check, a copy of each chapter,
    // and the cover.
    h.sync.check_now(source).await.unwrap();
    let copies = h.sync.apply_archive_policy(work).await.unwrap();
    assert_eq!(copies, 2, "one copy per chapter");
    queue_cover(&h, source).await;

    // The work is dropped before any of them runs.
    h.store
        .library()
        .drop(work, Timestamp::now())
        .await
        .unwrap();
    h.start();
    h.idle().await;
    tokio::time::sleep(Duration::from_millis(300)).await;

    assert_eq!(
        h.fetcher.request_count(),
        0,
        "nothing was asked of the site: {:?}",
        h.fetcher.requests()
    );
    assert_eq!(h.chapters(source).await.len(), 2, "nothing arrived");
    assert_eq!(
        states(&h).await,
        vec![("done".to_owned(), 4)],
        "each job finished without a failure counted against anything"
    );
    let source_row = h.source(source).await;
    assert_eq!(source_row.health, wf_core::kinds::SourceHealth::Ok);
    assert_eq!(source_row.consecutive_failures, 0);

    // Asked for by hand, a dropped work's job is still not a request.
    poll(&h, source).await;
    assert_eq!(h.sync.apply_archive_policy(work).await.unwrap(), 0);
    queue_cover(&h, source).await;
    h.idle().await;
    assert_eq!(h.fetcher.request_count(), 0, "still nothing");

    // Restored: the same asks go through, and it catches up.
    h.set_feed("a", &[("1", "One"), ("2", "Two"), ("3", "Three")], "\"v2\"");
    h.store
        .library()
        .restore(work, Timestamp::now())
        .await
        .unwrap();
    poll(&h, source).await;
    assert_eq!(
        h.fetcher
            .requests_to("https://test.example/story/a/feed")
            .len(),
        1,
        "the check reached the site"
    );
    assert_eq!(
        h.chapters(source).await.len(),
        3,
        "and found what it missed"
    );
    // The third's copy was queued as it arrived; the policy queues the rest.
    assert_eq!(h.sync.apply_archive_policy(work).await.unwrap(), 2);
    h.idle().await;
    let fetched = h
        .fetcher
        .requests_to("https://test.example/story/a/chapter/")
        .len();
    assert!(fetched >= 2, "the chapters are fetched for: {fetched}");
    assert!(
        h.chapters(source)
            .await
            .iter()
            .any(|chapter| chapter.content_key.is_some()),
        "and stored"
    );
    h.token.cancel();
}
