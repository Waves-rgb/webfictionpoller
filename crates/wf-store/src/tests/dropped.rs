//! A work dropped from the shelves: everything it has is kept, it is on no
//! listing that does not ask for dropped works, its sources are never due,
//! and restoring it brings back exactly what was there.

use super::common::{seed_chapters, seed_chapters_with_prefix, test_store, tracked, ts};
use crate::{InboxQuery, LibraryQuery, PollOutcome, ProgressOrigin, Store};
use wf_core::ids::WorkId;
use wf_core::kinds::{Kind, LibraryStatus, SourceHealth};
use wf_core::time::Timestamp;

const INBOX: InboxQuery = InboxQuery {
    unread_only: false,
    kind: None,
    cursor: None,
    limit: 100,
};

/// The shelf, as the pages read it by default.
fn shelf() -> LibraryQuery {
    LibraryQuery {
        limit: 100,
        ..LibraryQuery::default()
    }
}

/// The dropped works, as the shelf's "Dropped" view reads them.
fn dropped_view() -> LibraryQuery {
    LibraryQuery {
        dropped: Some(true),
        limit: 100,
        ..LibraryQuery::default()
    }
}

async fn listed(store: &Store, query: &LibraryQuery) -> Vec<WorkId> {
    store
        .library()
        .list(query)
        .await
        .expect("the listing")
        .into_iter()
        .map(|item| item.work_id)
        .collect()
}

#[tokio::test]
async fn a_dropped_work_keeps_everything_and_leaves_every_listing() {
    let t = test_store().await;
    let (work, source) = tracked(&t.store, "Worm", Kind::Text).await;
    let (other, other_source) = tracked(&t.store, "Taylor's Guide", Kind::Text).await;
    // Reading, half-way, with a place, a note and a pin: what must survive.
    seed_chapters(&t.store, source, 6, ts(10), true).await;
    seed_chapters(&t.store, other_source, 2, ts(10), true).await;
    let chapters = t.store.chapters().list_for_source(source).await.unwrap();
    for chapter in chapters.iter().take(2) {
        t.store
            .progress()
            .mark_read(chapter.id, ts(20))
            .await
            .unwrap();
    }
    t.store
        .progress()
        .set_progress(&[chapters[2].id], 0.4, None, ProgressOrigin::Local, ts(21))
        .await
        .unwrap();
    t.store
        .library()
        .set_status(work, LibraryStatus::OnHold, ts(22))
        .await
        .unwrap();
    t.store
        .library()
        .set_notes(work, "back after book three", ts(22))
        .await
        .unwrap();
    t.store
        .library()
        .set_pinned(work, true, ts(22))
        .await
        .unwrap();
    // A chapter that arrived after tracking: waiting in the Inbox.
    seed_chapters_with_prefix(&t.store, source, "late", 0, 1, ts(30), false).await;
    // The dropped work's copy is the one due first of all.
    for (id, at) in [(source, 1), (other_source, 60)] {
        t.store
            .sources()
            .record_poll(
                id,
                &PollOutcome {
                    health: SourceHealth::Ok,
                    changed: false,
                    error: None,
                    next_poll_at: ts(at),
                    poll_interval_ms: 900_000,
                },
                ts(0),
            )
            .await
            .unwrap();
    }
    let before = t.store.library().get(work).await.unwrap().unwrap();
    assert_eq!(before.dropped_at, None);
    assert_eq!(listed(&t.store, &shelf()).await, vec![work, other]);
    assert_eq!(
        t.store.sources().next_poll().await.unwrap(),
        Some(ts(1)),
        "before the drop, its copy is the first due"
    );
    assert_eq!(t.store.inbox().page(&INBOX).await.unwrap().len(), 1);
    assert_eq!(t.store.inbox().arrivals(100).await.unwrap().len(), 1);

    // Only a work on the shelves can be dropped.
    assert!(!t.store.library().restore(work, ts(40)).await.unwrap());
    assert!(t.store.library().drop(work, ts(40)).await.unwrap());
    assert!(!t.store.library().drop(work, ts(50)).await.unwrap(), "once");

    // Everything it had, exactly; and a moment it was dropped.
    let after = t.store.library().get(work).await.unwrap().unwrap();
    assert_eq!(
        after.dropped_at,
        Some(ts(40)),
        "the moment of the first drop is the one kept"
    );
    for (what, same) in [
        ("status", after.status == before.status),
        ("notes", after.notes == before.notes),
        ("pinned", after.pinned == before.pinned),
        (
            "the place",
            after.current_chapter_id == before.current_chapter_id,
        ),
        (
            "how far in",
            after.current_progress == before.current_progress,
        ),
        ("chapters", after.chapter_count == before.chapter_count),
        ("unread", after.unread_count == before.unread_count),
        ("read", after.read_count == before.read_count),
        ("when last read", after.last_read_at == before.last_read_at),
    ] {
        assert!(same, "{what} changed: {before:?} -> {after:?}");
    }
    assert_eq!(after.status, LibraryStatus::OnHold);
    assert_eq!(after.notes, "back after book three");
    let kept = t.store.chapters().list_for_source(source).await.unwrap();
    assert_eq!(kept.len(), 7, "no chapter went anywhere");

    // On no listing that does not ask for dropped works…
    assert_eq!(listed(&t.store, &shelf()).await, vec![other]);
    assert_eq!(
        listed(
            &t.store,
            &LibraryQuery {
                dropped: Some(false),
                ..shelf()
            }
        )
        .await,
        vec![other],
        "`Some(false)` reads as the default"
    );
    for narrowed in [
        LibraryQuery {
            status: Some(LibraryStatus::OnHold),
            ..shelf()
        },
        LibraryQuery {
            pinned: Some(true),
            ..shelf()
        },
        LibraryQuery {
            search: Some("worm".to_owned()),
            ..shelf()
        },
    ] {
        assert!(listed(&t.store, &narrowed).await.is_empty());
    }
    // …and on the one that does, alone. The other filters still apply there.
    assert_eq!(listed(&t.store, &dropped_view()).await, vec![work]);
    assert_eq!(
        listed(
            &t.store,
            &LibraryQuery {
                status: Some(LibraryStatus::OnHold),
                ..dropped_view()
            }
        )
        .await,
        vec![work]
    );
    assert!(
        listed(
            &t.store,
            &LibraryQuery {
                search: Some("guide".to_owned()),
                ..dropped_view()
            }
        )
        .await
        .is_empty()
    );

    // The counts are the shelves', and the dropped are counted apart.
    let totals = t.store.library().totals().await.unwrap();
    assert_eq!(totals.works, 1);
    assert_eq!(totals.unread, 2, "only the other work's");
    assert!(
        !totals
            .by_status
            .iter()
            .any(|(s, _)| *s == LibraryStatus::OnHold)
    );
    assert_eq!(t.store.library().dropped_count().await.unwrap(), 1);

    // Nothing of it is waiting in the Inbox…
    assert!(t.store.inbox().page(&INBOX).await.unwrap().is_empty());
    assert!(t.store.inbox().arrivals(100).await.unwrap().is_empty());

    // …and none of its copies is ever due, switched on or not.
    let far_future = Timestamp::from_micros(i64::MAX);
    let due: Vec<_> = t
        .store
        .sources()
        .due(far_future, 1_000)
        .await
        .unwrap()
        .into_iter()
        .map(|s| s.id)
        .collect();
    assert_eq!(due, vec![other_source]);
    let enabled: Vec<_> = t
        .store
        .sources()
        .list_enabled(1_000)
        .await
        .unwrap()
        .into_iter()
        .map(|s| s.id)
        .collect();
    assert_eq!(enabled, vec![other_source]);
    assert_eq!(
        t.store.sources().next_poll().await.unwrap(),
        Some(ts(60)),
        "the first copy due is the other work's"
    );
    let still_on = t.store.sources().get(source).await.unwrap().unwrap();
    assert!(
        still_on.enabled,
        "the copy is switched on; its work is dropped"
    );

    // Restored: back exactly as it was, and on every listing again.
    assert!(t.store.library().restore(work, ts(60)).await.unwrap());
    assert!(
        !t.store.library().restore(work, ts(61)).await.unwrap(),
        "once"
    );
    let back = t.store.library().get(work).await.unwrap().unwrap();
    assert_eq!(back.dropped_at, None);
    assert_eq!(back.status, LibraryStatus::OnHold);
    assert_eq!(back.notes, "back after book three");
    assert_eq!(back.unread_count, before.unread_count);
    assert_eq!(back.current_chapter_id, before.current_chapter_id);
    assert_eq!(listed(&t.store, &shelf()).await, vec![work, other]);
    assert!(listed(&t.store, &dropped_view()).await.is_empty());
    let totals = t.store.library().totals().await.unwrap();
    assert_eq!(totals.works, 2);
    assert_eq!(t.store.library().dropped_count().await.unwrap(), 0);
    assert_eq!(t.store.inbox().page(&INBOX).await.unwrap().len(), 1);
    assert_eq!(t.store.inbox().arrivals(100).await.unwrap().len(), 1);
    assert_eq!(
        t.store.sources().next_poll().await.unwrap(),
        Some(ts(1)),
        "polled again, on the schedule it had"
    );
    let due: Vec<_> = t
        .store
        .sources()
        .due(far_future, 1_000)
        .await
        .unwrap()
        .into_iter()
        .map(|s| s.id)
        .collect();
    assert_eq!(due, vec![source, other_source]);

    // A work that is not tracked cannot be dropped.
    assert!(!t.store.library().drop(WorkId(9_999), ts(70)).await.unwrap());
}
