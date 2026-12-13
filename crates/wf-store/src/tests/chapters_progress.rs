//! Chapter upserts, counter maintenance, progress mutations and the inbox.

use super::common::{chapter, seed_chapters, seed_chapters_with_prefix, test_store, tracked, ts};
use crate::LibraryStatus;
use wf_core::kinds::Kind;

#[tokio::test]
async fn upsert_batch_is_idempotent_and_reports_inserts() {
    let t = test_store().await;
    let (_w, source_id) = tracked(&t.store, "idempotent", Kind::Text).await;

    let batch: Vec<_> = (0..5)
        .map(|i| chapter(source_id, i, format!("k{i}"), ts(0), false))
        .collect();
    let inserted = t
        .store
        .chapters()
        .upsert_batch(source_id, &batch, ts(1))
        .await
        .unwrap();
    assert_eq!(inserted, vec!["k0", "k1", "k2", "k3", "k4"]);

    // Re-upserting the exact same chapters inserts nothing.
    let again = t
        .store
        .chapters()
        .upsert_batch(source_id, &batch, ts(2))
        .await
        .unwrap();
    assert!(again.is_empty(), "re-upsert must be a no-op");

    // Duplicate keys inside one batch deduplicate (Postgres would abort).
    let mut dup = vec![chapter(source_id, 9, "kd".to_owned(), ts(3), false)];
    dup.push(chapter(source_id, 9, "kd".to_owned(), ts(3), false));
    let inserted = t
        .store
        .chapters()
        .upsert_batch(source_id, &dup, ts(4))
        .await
        .unwrap();
    assert_eq!(inserted, vec!["kd"]);

    // Known keys only refresh ord.
    let mut moved: Vec<_> = (0..5)
        .map(|i| chapter(source_id, 100 + i, format!("k{i}"), ts(0), false))
        .collect();
    moved.push(chapter(source_id, 50, "kd".to_owned(), ts(0), false));
    let inserted = t
        .store
        .chapters()
        .upsert_batch(source_id, &moved, ts(5))
        .await
        .unwrap();
    assert!(inserted.is_empty());
    let rows = t.store.chapters().list_for_source(source_id).await.unwrap();
    assert_eq!(
        rows.iter().map(|c| c.ord).collect::<Vec<_>>(),
        vec![50, 100, 101, 102, 103, 104]
    );
}

#[tokio::test]
async fn counters_follow_discovery_and_reading() {
    let t = test_store().await;
    let (work_id, source_id) = tracked(&t.store, "counters", Kind::Text).await;

    // Track creates the library row with zero chapters.
    let lib = t.store.library().get(work_id).await.unwrap().unwrap();
    assert_eq!(
        (
            lib.chapter_count,
            lib.unread_count,
            lib.new_unread_count,
            lib.read_count
        ),
        (0, 0, 0, 0)
    );

    // Backlog chapters count toward unread but not new_unread.
    seed_chapters(&t.store, source_id, 10, ts(0), true).await;
    let lib = t.store.library().get(work_id).await.unwrap().unwrap();
    assert_eq!(
        (
            lib.chapter_count,
            lib.unread_count,
            lib.new_unread_count,
            lib.read_count
        ),
        (10, 10, 0, 0),
        "backlog: unread yes, new-unread no"
    );

    // New chapters bump all three.
    seed_chapters_with_prefix(&t.store, source_id, "n", 10, 3, ts(10), false).await;
    let lib = t.store.library().get(work_id).await.unwrap().unwrap();
    assert_eq!(
        (
            lib.chapter_count,
            lib.unread_count,
            lib.new_unread_count,
            lib.read_count
        ),
        (13, 13, 3, 0)
    );
    assert_eq!(
        lib.last_update_at,
        Some(ts(10)),
        "last_update_at stamped on discovery"
    );

    // Repairing recounts to the same values.
    t.store.library().recount(work_id, ts(11)).await.unwrap();
    let lib = t.store.library().get(work_id).await.unwrap().unwrap();
    assert_eq!((lib.chapter_count, lib.unread_count), (13, 13));
}

#[tokio::test]
async fn mark_read_updates_counters_current_and_last_read() {
    let t = test_store().await;
    let (work_id, source_id) = tracked(&t.store, "read state", Kind::Text).await;
    seed_chapters(&t.store, source_id, 6, ts(0), true).await;

    let rows = t.store.chapters().list_for_source(source_id).await.unwrap();
    let third = rows[2].id;

    t.store.progress().mark_read(third, ts(20)).await.unwrap();
    let lib = t.store.library().get(work_id).await.unwrap().unwrap();
    assert_eq!(
        (
            lib.chapter_count,
            lib.unread_count,
            lib.new_unread_count,
            lib.read_count
        ),
        (6, 5, 0, 1)
    );
    assert_eq!(
        lib.current_chapter_id,
        Some(third),
        "current advances on read"
    );
    assert_eq!(lib.current_progress, 1.0);
    assert_eq!(lib.last_read_at, Some(ts(20)));

    let ch = t.store.chapters().get(third).await.unwrap().unwrap();
    assert!(ch.read_at.is_some());
    assert_eq!(ch.progress, 1.0);
    assert_eq!(ch.progress_origin, Some(crate::ProgressOrigin::Local));

    // Marking unread restores.
    t.store.progress().mark_unread(third, ts(21)).await.unwrap();
    let lib = t.store.library().get(work_id).await.unwrap().unwrap();
    assert_eq!((lib.unread_count, lib.read_count), (6, 0));
    let ch = t.store.chapters().get(third).await.unwrap().unwrap();
    assert!(ch.read_at.is_none());
    assert_eq!(ch.progress, 0.0);
}

#[tokio::test]
async fn mark_read_many_and_through() {
    let t = test_store().await;
    let (work_id, source_id) = tracked(&t.store, "bulk read", Kind::Text).await;
    seed_chapters(&t.store, source_id, 10, ts(0), false).await;
    let rows = t.store.chapters().list_for_source(source_id).await.unwrap();

    // Many: chapters 2, 4, 6.
    t.store
        .progress()
        .mark_read_many(&[rows[2].id, rows[4].id, rows[6].id], ts(1))
        .await
        .unwrap();
    let lib = t.store.library().get(work_id).await.unwrap().unwrap();
    assert_eq!((lib.unread_count, lib.read_count), (7, 3));

    // Through: everything up to chapter 8 (ords 0..=8), some already read.
    t.store
        .progress()
        .mark_read_through(source_id, rows[8].id, ts(2))
        .await
        .unwrap();
    let lib = t.store.library().get(work_id).await.unwrap().unwrap();
    assert_eq!(
        (lib.unread_count, lib.read_count),
        (1, 9),
        "ords 0..=8 read"
    );
    assert_eq!(lib.current_chapter_id, Some(rows[8].id));
    assert_eq!(lib.current_progress, 1.0);

    // Unread through rewinds.
    t.store
        .progress()
        .mark_unread_through(source_id, rows[4].id, ts(3))
        .await
        .unwrap();
    let lib = t.store.library().get(work_id).await.unwrap().unwrap();
    assert_eq!(
        (lib.unread_count, lib.read_count),
        (6, 4),
        "ords 5..=8 stay read"
    );
    let rows_after = t.store.chapters().list_for_source(source_id).await.unwrap();
    assert!(rows_after[5].read_at.is_some());
    assert!(rows_after[4].read_at.is_none());
}

#[tokio::test]
async fn many_chapters_are_marked_read_a_few_hundred_at_a_time() {
    // A carry-over or a restored backup names thousands of chapters: they go
    // in batched statements, and the furthest one is still the pointer.
    let t = test_store().await;
    let (work_id, source_id) = tracked(&t.store, "by the hundred", Kind::Text).await;
    seed_chapters(&t.store, source_id, 700, ts(0), false).await;
    let rows = t.store.chapters().list_for_source(source_id).await.unwrap();

    // Named in no order, with the last one lost in the middle of the list.
    let mut ids: Vec<_> = rows.iter().map(|row| row.id).collect();
    ids.rotate_left(350);
    t.store
        .progress()
        .mark_read_many(&ids, ts(1))
        .await
        .unwrap();

    let lib = t.store.library().get(work_id).await.unwrap().unwrap();
    assert_eq!((lib.unread_count, lib.read_count), (0, 700));
    assert_eq!(lib.current_chapter_id, Some(rows[699].id));
    assert_eq!(lib.current_progress, 1.0);
    let after = t.store.chapters().list_for_source(source_id).await.unwrap();
    assert!(after.iter().all(|row| row.read_at.is_some()));
}

#[tokio::test]
async fn the_anchor_is_kept_with_the_fraction_the_reader_wrote_beside_it() {
    let t = test_store().await;
    let (_work_id, source_id) = tracked(&t.store, "anchored", Kind::Text).await;
    let mut carried = vec![
        chapter(source_id, 0, "k0".to_owned(), ts(0), false),
        chapter(source_id, 1, "k1".to_owned(), ts(0), false),
    ];
    // An import left the legacy reader's pixel offset on the first chapter.
    carried[0].extras = serde_json::json!({ "legacy_scroll_px": 640.0, "premium": true });
    t.store
        .chapters()
        .upsert_batch(source_id, &carried, ts(1))
        .await
        .unwrap();
    let rows = t.store.chapters().list_for_source(source_id).await.unwrap();

    // The reader reports where it is: both are kept, and the offset is not.
    t.store
        .progress()
        .set_position(rows[0].id, 0.4, Some("It was a bright cold day"), ts(1))
        .await
        .unwrap();
    let row = t.store.chapters().get(rows[0].id).await.unwrap().unwrap();
    assert_eq!(
        row.progress_anchor.as_deref(),
        Some("It was a bright cold day")
    );
    assert_eq!(row.extras, serde_json::json!({ "premium": true }));

    // Anything else that writes the fraction lets the anchor go with the
    // one it belonged to.
    t.store
        .progress()
        .set_progress(&[rows[0].id], 0.7, None, crate::ProgressOrigin::Atsu, ts(2))
        .await
        .unwrap();
    let row = t.store.chapters().get(rows[0].id).await.unwrap().unwrap();
    assert_eq!(row.progress_anchor, None);

    t.store
        .progress()
        .set_position(
            rows[1].id,
            0.5,
            Some("A chapter that is marked read"),
            ts(3),
        )
        .await
        .unwrap();
    t.store
        .progress()
        .mark_unread(rows[1].id, ts(4))
        .await
        .unwrap();
    let row = t.store.chapters().get(rows[1].id).await.unwrap().unwrap();
    assert_eq!(
        row.progress_anchor, None,
        "an unread chapter keeps no place"
    );
}

#[tokio::test]
async fn set_progress_marks_read_at_the_end() {
    let t = test_store().await;
    let (work_id, source_id) = tracked(&t.store, "progress", Kind::Comic).await;
    seed_chapters(&t.store, source_id, 4, ts(0), false).await;
    let rows = t.store.chapters().list_for_source(source_id).await.unwrap();
    let ch = rows[1].id;

    // Mid-chapter progress: not read yet.
    t.store
        .progress()
        .set_progress(&[ch], 0.5, None, crate::ProgressOrigin::Local, ts(1))
        .await
        .unwrap();
    let c = t.store.chapters().get(ch).await.unwrap().unwrap();
    assert_eq!(c.progress, 0.5);
    assert!(c.read_at.is_none());
    assert_eq!(c.progress_origin, Some(crate::ProgressOrigin::Local));

    // Reaching the end marks read.
    t.store
        .progress()
        .set_progress(&[ch], 1.0, None, crate::ProgressOrigin::Atsu, ts(2))
        .await
        .unwrap();
    let c = t.store.chapters().get(ch).await.unwrap().unwrap();
    assert_eq!(c.progress, 1.0);
    assert_eq!(c.read_at, Some(ts(2)));
    assert_eq!(c.progress_origin, Some(crate::ProgressOrigin::Atsu));

    let lib = t.store.library().get(work_id).await.unwrap().unwrap();
    assert_eq!((lib.unread_count, lib.read_count), (3, 1));
    assert_eq!(lib.current_chapter_id, Some(ch));
    assert_eq!(lib.current_progress, 1.0);
    assert_eq!(lib.last_read_at, Some(ts(2)));
}

#[tokio::test]
async fn apply_remote_records_reads_without_moving_the_pointer() {
    let t = test_store().await;
    let (work_id, source_id) = tracked(&t.store, "remote", Kind::Comic).await;
    seed_chapters(&t.store, source_id, 4, ts(0), false).await;
    let rows = t.store.chapters().list_for_source(source_id).await.unwrap();

    // The owner read chapter 1 here at minute 10; that is where they are.
    t.store
        .progress()
        .mark_read(rows[0].id, ts(10))
        .await
        .unwrap();

    // Elsewhere they finished chapter 2 at 30, chapter 1 again at 40, and
    // stopped halfway through chapter 3 at 50.
    let atsu = crate::ProgressOrigin::Atsu;
    t.store
        .progress()
        .apply_remote(
            &[
                crate::RemoteProgress {
                    id: rows[0].id,
                    progress: 1.0,
                    read_at: Some(ts(40)),
                    at: ts(40),
                },
                crate::RemoteProgress {
                    id: rows[1].id,
                    progress: 1.0,
                    read_at: Some(ts(30)),
                    at: ts(30),
                },
                crate::RemoteProgress {
                    id: rows[2].id,
                    progress: 0.5,
                    read_at: None,
                    at: ts(50),
                },
            ],
            atsu,
            ts(60),
        )
        .await
        .unwrap();

    let after = t.store.chapters().list_for_source(source_id).await.unwrap();
    // A chapter already read keeps the date it was first read.
    assert_eq!(after[0].read_at, Some(ts(10)));
    assert_eq!(after[0].progress_at, Some(ts(40)));
    // A newly read chapter takes the remote reading time, not the sync time.
    assert_eq!(after[1].read_at, Some(ts(30)));
    assert_eq!(after[1].progress_at, Some(ts(30)));
    assert_eq!(after[1].progress_origin, Some(atsu));
    // An unfinished chapter stays unread, at its remote position.
    assert_eq!(after[2].read_at, None);
    assert_eq!(after[2].progress, 0.5);
    assert_eq!(after[2].progress_at, Some(ts(50)));
    assert_eq!(after[2].progress_origin, Some(atsu));
    assert_eq!(after[3].read_at, None);
    assert_eq!(after[3].progress_origin, None);

    // Counters and last-read follow; the continue-reading pointer does not.
    let lib = t.store.library().get(work_id).await.unwrap().unwrap();
    assert_eq!((lib.unread_count, lib.read_count), (2, 2));
    assert_eq!(lib.last_read_at, Some(ts(40)));
    assert_eq!(lib.current_chapter_id, Some(rows[0].id));
    assert_eq!(lib.current_progress, 1.0);
    assert_eq!(lib.updated_at, ts(60));
}

#[tokio::test]
async fn first_seen_after_and_lacking_content_select_what_they_name() {
    let t = test_store().await;
    let (work_id, source_id) = tracked(&t.store, "lacking", Kind::Text).await;
    seed_chapters(&t.store, source_id, 4, ts(0), false).await;
    let rows = t.store.chapters().list_for_source(source_id).await.unwrap();

    // Two chapters carry content, one of them failed before it succeeded.
    t.store
        .chapters()
        .set_content(rows[0].id, "blob/a", "hash-a", None, ts(10))
        .await
        .unwrap();
    t.store
        .chapters()
        .set_content_error(rows[1].id, "blocked", ts(11))
        .await
        .unwrap();

    // Without failed chapters: only the two that were never tried.
    let pending: Vec<_> = t
        .store
        .chapters()
        .lacking_content(work_id, false)
        .await
        .unwrap();
    assert_eq!(pending, vec![(rows[2].id, false), (rows[3].id, false)]);
    // With them: the failed one is offered for a retry too, in reading order.
    let all: Vec<_> = t
        .store
        .chapters()
        .lacking_content(work_id, true)
        .await
        .unwrap();
    assert_eq!(all.len(), 3);
    assert_eq!(all[0].0, rows[1].id);

    // Discovery-time selection: chapters first seen after an instant.
    let seen = t
        .store
        .chapters()
        .first_seen_after(source_id, ts(0))
        .await
        .unwrap();
    assert!(seen.is_empty(), "nothing was discovered after tracking");
    t.store
        .chapters()
        .upsert_batch(
            source_id,
            &[chapter(source_id, 9, "late".to_owned(), ts(30), false)],
            ts(30),
        )
        .await
        .unwrap();
    let seen = t
        .store
        .chapters()
        .first_seen_after(source_id, ts(0))
        .await
        .unwrap();
    assert_eq!(
        seen.iter().map(|c| c.ch_key.as_str()).collect::<Vec<_>>(),
        vec!["late"]
    );
}

#[tokio::test]
async fn inbox_excludes_backlog_and_orders_newest_first() {
    let t = test_store().await;
    let (work_id, source_id) = tracked(&t.store, "inbox", Kind::Text).await;
    seed_chapters(&t.store, source_id, 8, ts(0), true).await; // backlog: k0..k7
    seed_chapters_with_prefix(&t.store, source_id, "n", 8, 4, ts(10), false).await; // new: n8..n11

    let page = t
        .store
        .inbox()
        .page(&crate::InboxQuery::default())
        .await
        .unwrap();
    assert_eq!(page.len(), 4, "backlog excluded");
    assert!(page.iter().all(|i| i.work_id == work_id));
    assert_eq!(
        page.iter().map(|i| i.ord).collect::<Vec<_>>(),
        vec![11, 10, 9, 8]
    );
    assert_eq!(page[0].work_title, "inbox");

    // Keyset pagination over the inbox.
    let page1 = t
        .store
        .inbox()
        .page(&crate::InboxQuery {
            limit: 2,
            ..crate::InboxQuery::default()
        })
        .await
        .unwrap();
    assert_eq!(page1.len(), 2);
    let cursor = crate::KeysetCursor {
        key: crate::KeyVal::Int(page1[1].first_seen_at.as_micros()),
        id: page1[1].chapter_id.0,
    };
    let page2 = t
        .store
        .inbox()
        .page(&crate::InboxQuery {
            cursor: Some(cursor),
            limit: 10,
            ..crate::InboxQuery::default()
        })
        .await
        .unwrap();
    assert_eq!(page2.len(), 2);
    assert_eq!(page2[0].ord, page[2].ord, "cursor resumes without overlap");

    // unread_only filters read chapters.
    let new_ids: Vec<_> = page.iter().map(|i| i.chapter_id).collect();
    t.store
        .progress()
        .mark_read(new_ids[3], ts(20))
        .await
        .unwrap();
    let unread = t
        .store
        .inbox()
        .page(&crate::InboxQuery {
            unread_only: true,
            ..crate::InboxQuery::default()
        })
        .await
        .unwrap();
    assert_eq!(unread.len(), 3);
}

#[tokio::test]
async fn chapter_prev_next_within_source() {
    let t = test_store().await;
    let (_w, source_id) = tracked(&t.store, "neighbors", Kind::Text).await;
    seed_chapters(&t.store, source_id, 5, ts(0), false).await;
    let rows = t.store.chapters().list_for_source(source_id).await.unwrap();

    let prev = t.store.chapters().prev(rows[2].id).await.unwrap().unwrap();
    let next = t.store.chapters().next(rows[2].id).await.unwrap().unwrap();
    assert_eq!(prev.id, rows[1].id);
    assert_eq!(next.id, rows[3].id);
    assert!(t.store.chapters().prev(rows[0].id).await.unwrap().is_none());
    assert!(t.store.chapters().next(rows[4].id).await.unwrap().is_none());
}

#[tokio::test]
async fn chapter_content_and_metadata() {
    let t = test_store().await;
    let (_w, source_id) = tracked(&t.store, "content", Kind::Text).await;
    seed_chapters(&t.store, source_id, 2, ts(0), false).await;
    let rows = t.store.chapters().list_for_source(source_id).await.unwrap();
    let id = rows[0].id;

    t.store
        .chapters()
        .set_content(id, "blob-1", "hash1", Some(4200), ts(5))
        .await
        .unwrap();
    let c = t.store.chapters().get(id).await.unwrap().unwrap();
    assert_eq!(c.content_key.as_deref(), Some("blob-1"));
    assert_eq!(c.content_hash.as_deref(), Some("hash1"));
    assert_eq!(c.content_at, Some(ts(5)));
    assert_eq!(c.word_count, Some(4200));
    assert!(c.content_error.is_none());

    t.store
        .chapters()
        .set_content_error(id, "upstream 500", ts(6))
        .await
        .unwrap();
    let c = t.store.chapters().get(id).await.unwrap().unwrap();
    assert_eq!(c.content_error.as_deref(), Some("upstream 500"));

    let update = crate::ChapterUpdate {
        title: Some("Chapter One (fixed)".into()),
        published_at: Some(Some(ts(-100))),
        ..crate::ChapterUpdate::default()
    };
    t.store.chapters().update(id, &update, ts(7)).await.unwrap();
    let c = t.store.chapters().get(id).await.unwrap().unwrap();
    assert_eq!(c.title.as_deref(), Some("Chapter One (fixed)"));
    assert_eq!(c.published_at, Some(ts(-100)));

    let by_ids = t.store.chapters().by_ids(&[rows[1].id, id]).await.unwrap();
    assert_eq!(
        by_ids.iter().map(|c| c.id).collect::<Vec<_>>(),
        vec![rows[1].id, id]
    );

    let known = t.store.chapters().known_keys(source_id).await.unwrap();
    assert_eq!(known.len(), 2);
    assert_eq!(known.get("k0").map(|k| k.id), Some(id));
}

#[tokio::test]
async fn mark_backlog_turns_existing_chapters_into_backlog() {
    let t = test_store().await;
    let work_id = super::common::work(&t.store, "late tracker", Kind::Text).await;
    let tag = super::common::uniq("late-src");
    let source = crate::NewSource {
        work_id,
        provider: "p".into(),
        ext_id: tag,
        url: "https://example.org/late".into(),
        title: None,
        author: None,
        description: None,
        cover_url: String::new(),
        kind: Kind::Text,
        publish_status: crate::PublishStatus::Unknown,
        is_primary: true,
        priority: 100,
        enabled: true,
    };
    let source_id = t.store.sources().insert(&source, ts(0)).await.unwrap();
    seed_chapters(&t.store, source_id, 20, ts(0), false).await;

    // Now start tracking: existing chapters become backlog in one step.
    t.store
        .library()
        .track(work_id, LibraryStatus::Reading, ts(5))
        .await
        .unwrap();
    let lib = t.store.library().get(work_id).await.unwrap().unwrap();
    assert_eq!(
        (lib.chapter_count, lib.unread_count, lib.new_unread_count),
        (20, 20, 0),
        "existing chapters are backlog, not new-unread"
    );
    let page = t
        .store
        .inbox()
        .page(&crate::InboxQuery::default())
        .await
        .unwrap();
    assert!(
        page.is_empty(),
        "adding a 20-chapter story must not flood the inbox"
    );
}

#[tokio::test]
async fn waiting_arrivals_are_the_newest_unread_and_only_so_many() {
    let t = test_store().await;
    let (work_id, source_id) = tracked(&t.store, "waiting", Kind::Text).await;
    // Eight chapters that predate tracking: backlog, none read.
    seed_chapters(&t.store, source_id, 8, ts(0), true).await;
    let chapters = t.store.chapters().list_for_source(source_id).await.unwrap();
    assert!(chapters.iter().all(|chapter| chapter.is_backlog));

    // The newest three become arrivals; the rest stay catch-up reading, and
    // the counters follow.
    assert_eq!(
        t.store
            .chapters()
            .waiting_arrivals(work_id, 3, ts(1))
            .await
            .unwrap(),
        3
    );
    let lib = t.store.library().get(work_id).await.unwrap().unwrap();
    assert_eq!(
        (lib.chapter_count, lib.unread_count, lib.new_unread_count),
        (8, 8, 3)
    );
    let arrivals = t.store.inbox().arrivals(50).await.unwrap();
    let arrived: Vec<_> = arrivals.iter().map(|arrival| arrival.chapter_id).collect();
    let newest: Vec<_> = chapters
        .iter()
        .rev()
        .take(3)
        .map(|chapter| chapter.id)
        .collect();
    assert_eq!(arrived.len(), 3);
    for id in &newest {
        assert!(arrived.contains(id), "the newest chapters are the arrivals");
    }

    // Asked again, nothing more changes; nothing asked, nothing changes.
    assert_eq!(
        t.store
            .chapters()
            .waiting_arrivals(work_id, 3, ts(2))
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        t.store
            .chapters()
            .waiting_arrivals(work_id, 0, ts(3))
            .await
            .unwrap(),
        0
    );
}
