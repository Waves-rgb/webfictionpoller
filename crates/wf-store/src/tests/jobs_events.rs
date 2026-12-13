//! Job queue: dedupe, atomic claims, retries, stale recovery; events;
//! settings; data versions.

use std::collections::HashSet;

use super::common::{BASE, test_store, ts, uniq};
use crate::NewJob;
use wf_core::events::{Event, EventKind};

fn job(kind: &str, dedupe: Option<String>, run_at: i64, priority: i64) -> NewJob {
    let mut j = NewJob::new(kind, ts(run_at));
    j.dedupe_key = dedupe;
    j.priority = priority;
    j.payload = serde_json::json!({"target": "x"});
    j
}

#[tokio::test]
async fn enqueue_dedupes_on_kind_and_key() {
    let t = test_store().await;
    let key = uniq("dedupe");
    let first = t
        .store
        .jobs()
        .enqueue(&job("poll_source", Some(key.clone()), 0, 100), BASE)
        .await
        .unwrap();
    let second = t
        .store
        .jobs()
        .enqueue(&job("poll_source", Some(key.clone()), 0, 100), ts(1))
        .await
        .unwrap();
    assert_eq!(
        first, second,
        "same (kind, dedupe_key) returns the existing job"
    );

    let other = t
        .store
        .jobs()
        .enqueue(&job("poll_source", Some(uniq("dedupe")), 0, 100), BASE)
        .await
        .unwrap();
    assert_ne!(other, first);

    // No dedupe key: every enqueue creates a new job.
    let a = t
        .store
        .jobs()
        .enqueue(&job("gc", None, 0, 100), BASE)
        .await
        .unwrap();
    let b = t
        .store
        .jobs()
        .enqueue(&job("gc", None, 0, 100), BASE)
        .await
        .unwrap();
    assert_ne!(a, b);
}

#[tokio::test]
async fn enqueue_new_reports_insertion_and_reschedule_keeps_attempts() {
    let t = test_store().await;
    let key = uniq("rate");
    let first = t
        .store
        .jobs()
        .enqueue_new(&job("poll_source", Some(key.clone()), 0, 100), BASE)
        .await
        .unwrap()
        .expect("the first job is inserted");

    // An equivalent job is pending: nothing is inserted, so there is nothing
    // to announce.
    let again = t
        .store
        .jobs()
        .enqueue_new(&job("poll_source", Some(key), 0, 100), ts(1))
        .await
        .unwrap();
    assert!(again.is_none());

    // Claimed, then put back for the server's Retry-After in one statement.
    let claimed = t.store.jobs().claim("w1", ts(2)).await.unwrap().unwrap();
    assert_eq!(claimed.id, first);
    assert!(
        t.store
            .jobs()
            .reschedule(first, ts(120), ts(2))
            .await
            .unwrap()
    );
    assert!(
        t.store.jobs().claim("w1", ts(3)).await.unwrap().is_none(),
        "not due before the pause ends"
    );
    let due = t.store.jobs().claim("w1", ts(120)).await.unwrap().unwrap();
    assert_eq!(due.id, first, "the same job runs later");
    assert_eq!(due.attempts, 0, "a rate limit is not a failed attempt");

    // Once it is finished, it is no longer the runner's to reschedule.
    t.store.jobs().complete(first, ts(121)).await.unwrap();
    assert!(
        !t.store
            .jobs()
            .reschedule(first, ts(300), ts(122))
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn give_up_dead_letters_a_running_job_at_once() {
    let t = test_store().await;
    let id = t
        .store
        .jobs()
        .enqueue(&job("fetch_content", Some(uniq("dead")), 0, 100), ts(122))
        .await
        .unwrap();
    let claimed = t.store.jobs().claim("w1", ts(123)).await.unwrap().unwrap();
    assert_eq!(claimed.id, id);

    // A failure no retry can fix skips the ladder entirely.
    assert!(
        t.store
            .jobs()
            .give_up(id, "chapter is gone", ts(123))
            .await
            .unwrap()
    );
    let dead = t.store.jobs().get(id).await.unwrap().unwrap();
    assert_eq!(dead.state, crate::JobState::Dead);
    assert_eq!(dead.attempts, dead.max_attempts);
    assert_eq!(dead.last_error.as_deref(), Some("chapter is gone"));
    assert!(
        !t.store.jobs().give_up(id, "again", ts(124)).await.unwrap(),
        "a dead job is no longer running"
    );
}

#[tokio::test]
async fn bring_forward_makes_a_waiting_job_due_now() {
    let t = test_store().await;
    // Waiting out a rate-limit pause, behind everything else.
    let waiting = t
        .store
        .jobs()
        .enqueue(
            &job("poll_source", Some(uniq("wait")), 100, 1_000_000),
            BASE,
        )
        .await
        .unwrap();
    assert!(
        t.store
            .jobs()
            .bring_forward(waiting, BASE, BASE)
            .await
            .unwrap(),
        "the waiting job is brought forward"
    );
    let job = t.store.jobs().get(waiting).await.unwrap().unwrap();
    assert_eq!(job.run_at, BASE);
    assert_eq!(job.priority, 0, "ahead of the queue");
    assert_eq!(job.state, crate::JobState::Queued);
    assert!(
        !t.store
            .jobs()
            .bring_forward(waiting, BASE, BASE)
            .await
            .unwrap(),
        "already due and already first: nothing changes"
    );

    // A running job is not touched: the worker owns it.
    let claimed = t.store.jobs().claim("w1", BASE).await.unwrap().unwrap();
    assert_eq!(claimed.id, waiting);
    assert!(
        !t.store
            .jobs()
            .bring_forward(waiting, BASE.plus(std::time::Duration::from_secs(60)), BASE)
            .await
            .unwrap()
    );
    let job = t.store.jobs().get(waiting).await.unwrap().unwrap();
    assert_eq!(job.state, crate::JobState::Running);
    assert_eq!(job.run_at, BASE, "and its due time was not moved");
}

#[tokio::test]
async fn claim_respects_priority_due_time_and_completion() {
    let t = test_store().await;
    let _late = t
        .store
        .jobs()
        .enqueue(&job("fetch_content", None, 100, 50), BASE)
        .await
        .unwrap();
    let high = t
        .store
        .jobs()
        .enqueue(&job("fetch_content", None, 10, 1), BASE)
        .await
        .unwrap();
    let low = t
        .store
        .jobs()
        .enqueue(&job("fetch_content", None, -10, 100), BASE)
        .await
        .unwrap();

    // run_at <= now gates: at now=BASE only low is due.
    let first = t
        .store
        .jobs()
        .claim("worker-a", BASE)
        .await
        .unwrap()
        .expect("one due job");
    assert_eq!(first.id, low, "earliest due wins even with worst priority");
    t.store.jobs().complete(low, ts(1)).await.unwrap();
    assert!(
        t.store
            .jobs()
            .claim("worker-a", ts(1))
            .await
            .unwrap()
            .is_none(),
        "nothing due yet"
    );

    // Later, the others come due in priority order.
    let second = t
        .store
        .jobs()
        .claim("worker-b", ts(50))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(second.id, high, "lower priority value first");
    let third = t
        .store
        .jobs()
        .claim("worker-c", ts(101))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(third.state, crate::JobState::Running);
    assert_eq!(third.locked_by.as_deref(), Some("worker-c"));
    assert!(
        t.store
            .jobs()
            .claim("worker-d", ts(200))
            .await
            .unwrap()
            .is_none(),
        "queue drained"
    );
}

#[tokio::test]
async fn two_concurrent_workers_never_share_a_job() {
    let t = test_store().await;
    let total = 40;
    for i in 0..total {
        t.store
            .jobs()
            .enqueue(
                &job(
                    "poll_source",
                    Some(uniq("job")),
                    0,
                    100 - i64::try_from(i).unwrap(),
                ),
                BASE,
            )
            .await
            .unwrap();
    }

    let store = t.store.clone();
    let w1 = tokio::spawn(async move {
        let mut got = Vec::new();
        while let Some(j) = store.jobs().claim("w1", BASE).await.unwrap() {
            got.push(j.id.0);
            store.jobs().complete(j.id, BASE).await.unwrap();
        }
        got
    });
    let store = t.store.clone();
    let w2 = tokio::spawn(async move {
        let mut got = Vec::new();
        while let Some(j) = store.jobs().claim("w2", BASE).await.unwrap() {
            got.push(j.id.0);
            store.jobs().complete(j.id, BASE).await.unwrap();
        }
        got
    });

    let (a, b) = tokio::join!(w1, w2);
    let (a, b) = (a.unwrap(), b.unwrap());
    let mut all = a.clone();
    all.extend(b);
    let set: HashSet<_> = all.iter().copied().collect();
    assert_eq!(set.len(), all.len(), "no job claimed twice");
    assert_eq!(all.len(), total, "every job claimed exactly once");
}

#[tokio::test]
async fn fail_reschedules_with_backoff_then_dead() {
    let t = test_store().await;
    let mut j = NewJob::new("fetch_content", BASE);
    j.max_attempts = 3;
    let id = t.store.jobs().enqueue(&j, BASE).await.unwrap();

    let claimed = t.store.jobs().claim("w", BASE).await.unwrap().unwrap();
    assert_eq!(claimed.attempts, 0, "attempts count failures, not claims");

    t.store.jobs().fail(id, "boom 1", ts(1)).await.unwrap();
    let after1 = t.store.jobs().get(id).await.unwrap().unwrap();
    assert_eq!(after1.state, crate::JobState::Queued);
    assert_eq!(after1.attempts, 1);
    assert_eq!(after1.last_error, Some("boom 1".to_owned()));
    // First backoff: 60 s.
    assert_eq!(
        after1.run_at,
        ts(1).plus(std::time::Duration::from_secs(60))
    );
    assert_eq!(after1.locked_by, None);

    let _claimed = t.store.jobs().claim("w", ts(62)).await.unwrap().unwrap();
    t.store.jobs().fail(id, "boom 2", ts(63)).await.unwrap();
    let after2 = t.store.jobs().get(id).await.unwrap().unwrap();
    assert_eq!(after2.attempts, 2);
    assert_eq!(
        after2.run_at,
        ts(63).plus(std::time::Duration::from_secs(120)),
        "doubling"
    );

    let _claimed = t.store.jobs().claim("w", ts(184)).await.unwrap().unwrap();
    t.store.jobs().fail(id, "boom 3", ts(185)).await.unwrap();
    let dead = t.store.jobs().get(id).await.unwrap().unwrap();
    assert_eq!(dead.state, crate::JobState::Dead, "max_attempts exhausted");
    assert_eq!(dead.last_error, Some("boom 3".to_owned()));
}

#[tokio::test]
async fn release_stale_claims() {
    let t = test_store().await;
    let id = t
        .store
        .jobs()
        .enqueue(&job("gc", None, 0, 100), BASE)
        .await
        .unwrap();
    let claimed = t
        .store
        .jobs()
        .claim("crashed-worker", BASE)
        .await
        .unwrap()
        .unwrap();

    // Not stale yet: the claim was taken at ts(0).
    assert_eq!(t.store.jobs().release_stale(ts(0), ts(0)).await.unwrap(), 0);
    let still = t.store.jobs().get(claimed.id).await.unwrap().unwrap();
    assert_eq!(still.state, crate::JobState::Running);

    // Stale after the cutoff passes the lock time.
    let released = t.store.jobs().release_stale(ts(6), ts(6)).await.unwrap();
    assert_eq!(released, 1);
    let back = t.store.jobs().get(id).await.unwrap().unwrap();
    assert_eq!(back.state, crate::JobState::Queued);
    assert_eq!(back.locked_by, None);
    let reclaimed = t
        .store
        .jobs()
        .claim("new-worker", ts(7))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reclaimed.id, id);
}

#[tokio::test]
async fn events_append_replay_and_prune() {
    let t = test_store().await;
    assert_eq!(t.store.events().latest_seq().await.unwrap(), 0);
    let mut e1 = Event::new(EventKind::ChaptersAdded, serde_json::json!({"count": 2}));
    let e1_at = ts(1);
    e1.at = e1_at;
    let mut e2 = Event::new(
        EventKind::ProgressChanged,
        serde_json::json!({"chapter": 7}),
    );
    e2.at = ts(2);

    let seq1 = t.store.events().append(&e1).await.unwrap();
    let seq2 = t.store.events().append(&e2).await.unwrap();
    assert!(seq1 < seq2, "ids double as the SSE sequence");
    assert_eq!(t.store.events().latest_seq().await.unwrap(), seq2);

    let replay = t.store.events().after(seq1, 10).await.unwrap();
    assert_eq!(replay.len(), 1);
    assert_eq!(replay[0].seq, seq2);
    assert_eq!(replay[0].kind, EventKind::ProgressChanged);
    assert_eq!(replay[0].data["chapter"], 7);

    let limited = t.store.events().after(0, 1).await.unwrap();
    assert_eq!(limited.len(), 1);
    assert_eq!(limited[0].seq, seq1);

    let pruned = t.store.events().prune(ts(2)).await.unwrap();
    assert_eq!(pruned, 1, "e1 was older than the cutoff");
    assert_eq!(t.store.events().after(0, 10).await.unwrap().len(), 1);
    // Pruning old rows never moves the sequence backwards.
    assert_eq!(t.store.events().latest_seq().await.unwrap(), seq2);
}

#[tokio::test]
async fn settings_hold_settings_only() {
    let t = test_store().await;
    assert!(t.store.settings().get("missing").await.unwrap().is_none());

    t.store
        .settings()
        .set("reader", r#"{"font":"sans"}"#)
        .await
        .unwrap();
    t.store
        .settings()
        .set("reader", r#"{"font":"serif"}"#)
        .await
        .unwrap();
    assert_eq!(
        t.store.settings().get("reader").await.unwrap().as_deref(),
        Some(r#"{"font":"serif"}"#)
    );

    // Versions are not settings: the settings table holds settings only.
    let all = t.store.settings().list().await.unwrap();
    let keys: Vec<_> = all.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(keys, vec!["reader"]);
    assert!(t.store.settings().delete("reader").await.unwrap());
    assert!(!t.store.settings().delete("reader").await.unwrap());
    assert!(t.store.settings().get("reader").await.unwrap().is_none());
}

#[tokio::test]
async fn every_write_a_client_can_see_bumps_its_scopes() {
    // The shared Postgres database is written to by other tests while this
    // one runs, so only the work's own scope (unique to this work) is
    // checked for exact counts; `library` and `inbox` are checked to grow.
    use crate::{INBOX, Kind, LIBRARY, PollOutcome, SourceHealth, work_scope};
    let t = test_store().await;
    let versions = t.store.versions();
    assert_eq!(versions.get("never-touched").await.unwrap(), 0);
    assert_eq!(
        versions.get_many(&["never-a", "never-b"]).await.unwrap(),
        vec![0, 0]
    );

    // The work, its library row and its source: tracking is three writes.
    let (work_id, source_id) = super::common::tracked(&t.store, "versioned", Kind::Text).await;
    let scope = work_scope(work_id.0);
    let work = || versions.get(&scope);
    let feeds = || versions.get_many(&[LIBRARY, INBOX]);
    assert!(
        work().await.unwrap() >= 3,
        "every write to the work counted"
    );

    // Chapters arrive: the work and the feeds change with them.
    let feeds_before = feeds().await.unwrap();
    let work_before = work().await.unwrap();
    super::common::seed_chapters(&t.store, source_id, 2, ts(0), false).await;
    assert!(work().await.unwrap() >= work_before + 2, "once per chapter");
    let feeds_after = feeds().await.unwrap();
    assert!(feeds_after[0] >= feeds_before[0] + 2);
    assert!(feeds_after[1] >= feeds_before[1] + 2);

    // Reading: every client of the chapter row hears of it.
    let chapters = t.store.chapters().list_for_source(source_id).await.unwrap();
    t.store
        .progress()
        .mark_read(chapters[0].id, ts(10))
        .await
        .unwrap();
    assert!(work().await.unwrap() > work_before + 2);
    let feeds_read = feeds().await.unwrap();
    assert!(feeds_read[0] > feeds_after[0]);
    assert!(feeds_read[1] > feeds_after[1]);

    // A poll that only moves the bookkeeping bumps nothing.
    let before = work().await.unwrap();
    t.store
        .sources()
        .record_poll(
            source_id,
            &PollOutcome {
                health: SourceHealth::Ok,
                changed: false,
                error: None,
                next_poll_at: ts(60),
                poll_interval_ms: 3_600_000,
            },
            ts(1),
        )
        .await
        .unwrap();
    assert_eq!(
        work().await.unwrap(),
        before,
        "an unchanged poll keeps every ETag valid"
    );
    // A source that falls over is news: once.
    t.store
        .sources()
        .record_poll(
            source_id,
            &PollOutcome {
                health: SourceHealth::Error,
                changed: false,
                error: Some("boom".to_owned()),
                next_poll_at: ts(120),
                poll_interval_ms: 3_600_000,
            },
            ts(2),
        )
        .await
        .unwrap();
    assert_eq!(work().await.unwrap(), before + 1);

    // Removing the work takes its scope along.
    let library_before = versions.get(LIBRARY).await.unwrap();
    t.store.works().delete(work_id).await.unwrap();
    assert!(versions.get(LIBRARY).await.unwrap() > library_before);
    assert_eq!(work().await.unwrap(), 0, "the scope is gone");

    // An explicit bump, for changes that live outside the versioned tables.
    let custom = format!("custom:{work_id:?}");
    assert_eq!(versions.bump(&custom).await.unwrap(), 1);
    assert_eq!(versions.bump(&custom).await.unwrap(), 2);
    assert_eq!(versions.get(&custom).await.unwrap(), 2);
}

#[tokio::test]
async fn a_dead_job_is_tried_again_from_the_start_and_a_waiting_one_is_withdrawn() {
    let t = test_store().await;
    let mut j = NewJob::new("fetch_content", BASE);
    j.max_attempts = 1;
    let dead = t.store.jobs().enqueue(&j, BASE).await.unwrap();
    let claimed = t.store.jobs().claim("w1", BASE).await.unwrap().unwrap();
    assert_eq!(claimed.id, dead);
    t.store
        .jobs()
        .fail(dead, "the site was down", ts(1))
        .await
        .unwrap();
    let gone = t.store.jobs().get(dead).await.unwrap().unwrap();
    assert_eq!(gone.state, crate::JobState::Dead);
    assert_eq!(gone.attempts, 1);
    assert!(gone.locked_by.is_none(), "a dead job holds no worker");

    // A dead job is not waiting, so it cannot be withdrawn…
    assert!(!t.store.jobs().cancel(dead).await.unwrap());

    // …and a waiting one is going to run, so there is nothing to retry.
    let waiting = t
        .store
        .jobs()
        .enqueue(&job("poll_source", Some(uniq("cancel")), 100, 100), BASE)
        .await
        .unwrap();
    assert!(!t.store.jobs().retry(waiting, ts(2)).await.unwrap());

    // Tried again: due when asked, counted from the start, holding nothing.
    assert!(t.store.jobs().retry(dead, ts(2)).await.unwrap());
    let back = t.store.jobs().get(dead).await.unwrap().unwrap();
    assert_eq!(back.state, crate::JobState::Queued);
    assert_eq!(back.run_at, ts(2));
    assert_eq!(back.attempts, 0);
    assert_eq!(back.max_attempts, 1, "its limit is what it was");
    assert!(back.last_error.is_none());
    assert!(back.locked_by.is_none() && back.locked_at.is_none());
    assert!(
        !t.store.jobs().retry(dead, ts(3)).await.unwrap(),
        "no longer dead: a second try changes nothing"
    );

    // Withdrawn: gone from the queue, and not brought back by a claim.
    assert!(t.store.jobs().cancel(waiting).await.unwrap());
    assert!(t.store.jobs().get(waiting).await.unwrap().is_none());
    assert!(!t.store.jobs().cancel(waiting).await.unwrap());
    assert_eq!(t.store.jobs().counts().await.unwrap().len(), 1);

    // One that is running belongs to its worker: it cannot be withdrawn.
    let running = t
        .store
        .jobs()
        .enqueue(&job("fetch_content", None, 0, 0), BASE)
        .await
        .unwrap();
    let claimed = t.store.jobs().claim("w2", ts(2)).await.unwrap().unwrap();
    assert_eq!(claimed.id, running, "the lowest priority value goes first");
    assert!(!t.store.jobs().cancel(running).await.unwrap());
    assert!(t.store.jobs().get(running).await.unwrap().is_some());

    // The one tried again is picked up like any other job.
    let again = t.store.jobs().claim("w3", ts(2)).await.unwrap().unwrap();
    assert_eq!(again.id, dead);
    assert_eq!(again.attempts, 0);
}
