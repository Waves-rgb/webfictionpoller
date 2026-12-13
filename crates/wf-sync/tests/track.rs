//! Tracking a work by its location: the `track_source` job.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::time::Duration;

use common::*;
use wf_core::events::EventKind;
use wf_core::ids::{JobId, SourceId};
use wf_core::kinds::{ArchivePolicy, Kind, LibraryStatus};
use wf_core::time::Timestamp;
use wf_store::{Job, JobState, NewJob};
use wf_sync::job_kinds::TRACK_SOURCE;

/// Enqueues a `track_source` job for `url`.
async fn track(h: &Harness, url: &str, title: Option<&str>) -> JobId {
    h.sync
        .enqueue_job(NewJob {
            kind: TRACK_SOURCE.to_owned(),
            dedupe_key: None,
            payload: serde_json::json!({ "url": url, "title": title }),
            run_at: Timestamp::now(),
            priority: 0,
            max_attempts: 1,
        })
        .await
        .unwrap()
}

/// Waits until the job leaves the queue and the workers.
async fn settled(h: &Harness, id: JobId) -> Job {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let job = h.store.jobs().get(id).await.unwrap().unwrap();
        if matches!(job.state, JobState::Done | JobState::Dead) {
            h.idle().await;
            return job;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "job never settled ({:?})",
            job.state
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The source the test engine's provider keeps for `ext_id`.
async fn source_of(h: &Harness, ext_id: &str) -> Option<SourceId> {
    h.store
        .sources()
        .by_provider_ext(PROVIDER, ext_id)
        .await
        .unwrap()
        .map(|source| source.id)
}

#[tokio::test]
async fn tracking_a_location_creates_the_work_and_polls_it() {
    let h = harness(fast_config()).await;
    h.set_feed("t", &[("1", "One"), ("2", "Two")], "\"v1\"");
    let mut events = h.sync.bus().subscribe(0);
    h.start();

    // Any URL of the work's pages resolves to the work.
    let job = track(&h, "https://test.example/story/t/chapter/1", None).await;
    let job = settled(&h, job).await;
    assert_eq!(job.state, JobState::Done, "{:?}", job.last_error);

    assert_eq!(h.store.works().count().await.unwrap(), 1, "one work");
    let source_id = source_of(&h, "t").await.expect("the source");
    let source = h.source(source_id).await;
    assert_eq!(source.url, "https://test.example/story/t", "canonical URL");
    assert!(source.enabled && source.is_primary);
    assert_eq!(source.health, wf_core::kinds::SourceHealth::Ok);
    // The first poll ran at once and filled in what the listing knows.
    let work = h.store.works().get(source.work_id).await.unwrap().unwrap();
    assert_eq!(work.title, "Story t", "the listing's title");
    assert_eq!(work.kind, Kind::Text);
    assert_eq!(work.publish_status, wf_core::kinds::PublishStatus::Ongoing);
    assert_eq!(h.chapters(source_id).await.len(), 2);
    assert!(work.cover_key.is_some(), "the cover was fetched");
    // In the library, being read, with no offline copy asked for.
    let library = h.library(work.id).await;
    assert_eq!(library.status, LibraryStatus::Reading);
    assert_eq!(library.archive_policy, ArchivePolicy::None);
    assert_eq!(library.chapter_count, 2);
    // And announced.
    let tracked = wait_matching(
        &mut events,
        |e| e.kind == EventKind::LibraryChanged && e.data["reason"] == "tracked",
        1,
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(tracked[0].work_id, Some(work.id));
    assert!(tracked[0].seq > 0, "recording it is the point");
    h.token.cancel();
}

#[tokio::test]
async fn tracking_the_same_location_twice_adds_one_work() {
    let h = harness(fast_config()).await;
    h.set_feed("d", &[("1", "One")], "\"v1\"");
    let mut events = h.sync.bus().subscribe(0);
    h.start();

    let first = settled(
        &h,
        track(&h, "https://test.example/story/d", Some("Given")).await,
    )
    .await;
    assert_eq!(first.state, JobState::Done);
    let again = settled(
        &h,
        track(&h, "https://test.example/story/d/chapter/1?x=1", None).await,
    )
    .await;
    assert_eq!(
        again.state,
        JobState::Done,
        "an add that adds nothing succeeds"
    );

    assert_eq!(h.store.works().count().await.unwrap(), 1, "still one work");
    assert_eq!(
        h.store.sources().list_enabled(100).await.unwrap().len(),
        1,
        "still one source"
    );
    // Announced once: the second add changed nothing.
    let deadline = tokio::time::Instant::now() + Duration::from_millis(400);
    let mut tracked = 0;
    while let Some(left) = deadline.checked_duration_since(tokio::time::Instant::now()) {
        match tokio::time::timeout(left, tokio_stream::StreamExt::next(&mut events)).await {
            Ok(Some(event)) => {
                if event.kind == EventKind::LibraryChanged && event.data["reason"] == "tracked" {
                    tracked += 1;
                }
            }
            Ok(None) => panic!("event stream ended early"),
            Err(_) => break,
        }
    }
    assert_eq!(tracked, 1);
    h.token.cancel();
}

/// Two adds that race for one location: one work, one source, nothing left
/// behind, whichever way the claims interleave.
#[tokio::test]
async fn racing_adds_of_one_location_leave_one_work() {
    let h = harness(fast_config().workers(4)).await;
    h.set_feed("r", &[("1", "One")], "\"v1\"");
    h.start();
    let urls = [
        "https://test.example/story/r",
        "https://test.example/story/r/chapter/1",
        "https://test.example/story/r/chapter/2",
        "https://test.example/story/r/",
    ];
    let mut jobs = Vec::new();
    for url in urls {
        jobs.push(track(&h, url, None).await);
    }
    for job in jobs {
        let job = settled(&h, job).await;
        assert_eq!(job.state, JobState::Done, "{:?}", job.last_error);
    }
    h.idle().await;
    assert_eq!(h.store.works().count().await.unwrap(), 1, "one work");
    assert_eq!(h.store.sources().list_enabled(100).await.unwrap().len(), 1);
    h.token.cancel();
}

/// The given title shows until a listing succeeds. A site that asks for a
/// pause puts the poll off; "check now" runs it anyway instead of returning
/// the job that was waiting.
#[tokio::test]
async fn a_given_title_shows_until_the_listing_replaces_it() {
    let h = harness(fast_config()).await;
    {
        let mut state = h.state.lock().unwrap();
        state.sources.entry("w".to_owned()).or_default().list_429 = Some(120);
    }
    h.start();
    let job = settled(
        &h,
        track(&h, "https://test.example/story/w", Some("Working Title")).await,
    )
    .await;
    assert_eq!(job.state, JobState::Done, "{:?}", job.last_error);

    // The first poll was told to wait two minutes: the work is in the
    // library under the title it was given, and nothing else is known yet.
    let source_id = source_of(&h, "w").await.expect("the source");
    let source = h.source(source_id).await;
    assert_eq!(source.title.as_deref(), Some("Working Title"));
    assert_eq!(source.health, wf_core::kinds::SourceHealth::RateLimited);
    assert!(
        source.next_poll_at > Timestamp::now(),
        "the poll is waiting out the pause"
    );
    let work = h.store.works().get(source.work_id).await.unwrap().unwrap();
    assert_eq!(work.title, "Working Title");
    assert_eq!(h.chapters(source_id).await.len(), 0);

    // The user does not want to wait. (The site is in a better mood too.)
    {
        let mut state = h.state.lock().unwrap();
        state.sources.get_mut("w").unwrap().list_429 = None;
    }
    h.set_feed("w", &[("1", "One")], "\"v1\"");
    let started = std::time::Instant::now();
    h.sync.check_now(source_id).await.unwrap();
    h.idle().await;
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "check now did not wait out the pause ({:?})",
        started.elapsed()
    );
    let source = h.source(source_id).await;
    assert_eq!(source.health, wf_core::kinds::SourceHealth::Ok);
    let work = h.store.works().get(source.work_id).await.unwrap().unwrap();
    assert_eq!(work.title, "Story w", "the listing won");
    assert_eq!(h.chapters(source_id).await.len(), 1);
    h.token.cancel();
}

#[tokio::test]
async fn a_location_nothing_handles_fails_at_once_with_the_reason() {
    let h = harness(fast_config()).await;
    h.start();
    for url in [
        "https://elsewhere.example/story/9",
        "ftp://test.example/story/9",
        "not a url",
    ] {
        let job = settled(&h, track(&h, url, None).await).await;
        assert_eq!(job.state, JobState::Dead, "{url}");
        let error = job.last_error.as_deref().unwrap_or("");
        assert!(!error.is_empty(), "the reason is kept: {url}");
        assert_eq!(job.attempts, job.max_attempts, "no retry ladder: {url}");
    }
    assert_eq!(
        h.store.works().count().await.unwrap(),
        0,
        "nothing was added"
    );
    assert!(
        h.store
            .sources()
            .list_enabled(100)
            .await
            .unwrap()
            .is_empty()
    );
    h.token.cancel();
}

#[tokio::test]
async fn a_given_identity_needs_no_url_rule() {
    let h = harness(fast_config()).await;
    h.set_feed("k", &[("1", "One")], "\"v1\"");
    h.start();
    // A location the engine has no URL rule for, resolved by the caller.
    let job = h
        .sync
        .enqueue_job(NewJob {
            kind: TRACK_SOURCE.to_owned(),
            dedupe_key: None,
            payload: serde_json::json!({
                "url": "https://mirror.example/read/k",
                "provider": PROVIDER,
                "ext_id": "k",
            }),
            run_at: Timestamp::now(),
            priority: 0,
            max_attempts: 1,
        })
        .await
        .unwrap();
    let job = settled(&h, job).await;
    assert_eq!(job.state, JobState::Done, "{:?}", job.last_error);
    assert_eq!(h.store.works().count().await.unwrap(), 1);
    let source = h
        .store
        .sources()
        .by_provider_ext(PROVIDER, "k")
        .await
        .unwrap()
        .expect("the source");
    assert_eq!(source.url, "https://mirror.example/read/k");
    assert_eq!(h.chapters(source.id).await.len(), 1, "and it polls");
    h.token.cancel();
}

#[tokio::test]
async fn the_default_policy_comes_from_the_setting() {
    let h = harness(fast_config()).await;
    h.set_feed("s", &[("1", "One")], "\"v1\"");
    h.store
        .settings()
        .set("default_archive_policy", "new")
        .await
        .unwrap();
    h.start();
    let job = settled(&h, track(&h, "https://test.example/story/s", None).await).await;
    assert_eq!(job.state, JobState::Done, "{:?}", job.last_error);
    let source_id = source_of(&h, "s").await.expect("the source");
    let library = h.library(h.source(source_id).await.work_id).await;
    assert_eq!(library.archive_policy, ArchivePolicy::New);
    h.token.cancel();
}

#[tokio::test]
async fn tracking_a_dropped_work_again_brings_it_back_as_it_was() {
    let h = harness(fast_config()).await;
    h.set_feed("d", &[("1", "One")], "\"v1\"");
    h.start();
    let first = track(&h, "https://test.example/story/d", None).await;
    assert_eq!(settled(&h, first).await.state, JobState::Done);
    let source_id = source_of(&h, "d").await.expect("the source");
    let work_id = h.source(source_id).await.work_id;

    // On hold, with a note — and then dropped from the shelves.
    let now = Timestamp::now();
    h.store
        .library()
        .set_status(work_id, LibraryStatus::OnHold, now)
        .await
        .unwrap();
    h.store
        .library()
        .set_notes(work_id, "after book two", now)
        .await
        .unwrap();
    h.store.library().drop(work_id, now).await.unwrap();

    // A chapter arrives at the site meanwhile; asking for the location
    // again is asking for the work.
    h.set_feed("d", &[("1", "One"), ("2", "Two")], "\"v2\"");
    let mut events = h.sync.bus().subscribe(0);
    let again = track(&h, "https://test.example/story/d", None).await;
    assert_eq!(settled(&h, again).await.state, JobState::Done);
    assert_eq!(h.store.works().count().await.unwrap(), 1, "no second work");

    // It is back as it was, and was checked at once for what it missed.
    let library = h.library(work_id).await;
    assert_eq!(library.dropped_at, None);
    assert_eq!(library.status, LibraryStatus::OnHold);
    assert_eq!(library.notes, "after book two");
    assert_eq!(
        h.chapters(source_id).await.len(),
        2,
        "caught up on the first check"
    );
    let restored = wait_matching(
        &mut events,
        |e| e.kind == EventKind::LibraryChanged && e.data["reason"] == "restored",
        1,
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(restored[0].work_id, Some(work_id));
    h.token.cancel();
}
