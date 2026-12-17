//! Library listing: filters, every sort order, and keyset pagination
//! stability (no duplicates, no misses, stable under ties and NULLs).

use std::collections::BTreeSet;

use super::common::{seed_chapters, test_store, tracked, ts};
use crate::{InboxQuery, KeyVal, KeysetCursor, LibraryItem, LibraryQuery, LibrarySort};
use wf_core::kinds::{Kind, LibraryStatus};

/// Walks a full listing through keyset pages, asserting stability.
async fn walk(
    store: &crate::Store,
    mut query: LibraryQuery,
    key_of: impl Fn(&LibraryItem) -> KeyVal,
) -> Vec<LibraryItem> {
    let mut all = Vec::new();
    let mut seen = BTreeSet::new();
    loop {
        let page = store.library().list(&query).await.unwrap();
        if page.is_empty() {
            break;
        }
        query.cursor = Some(KeysetCursor {
            key: key_of(page.last().unwrap()),
            id: page.last().unwrap().work_id.0,
        });
        for item in &page {
            assert!(seen.insert(item.work_id.0), "duplicate work across pages");
        }
        all.extend(page);
    }
    all
}

#[tokio::test]
async fn keyset_pagination_is_stable_on_every_sort() {
    let t = test_store().await;
    // 25 works with distinct updated_at / unread counts / ratings, some read.
    for i in 0..25i64 {
        let title = format!("work {:02}", 24 - i); // insertion order != title order
        let kind = if i % 5 == 0 { Kind::Comic } else { Kind::Text };
        let (w, s) = tracked(&t.store, &title, kind).await;
        seed_chapters(&t.store, s, i % 7 + 1, ts(i), false).await;
        if i % 3 == 0 {
            let page = t.store.inbox().page(&InboxQuery::default()).await.unwrap();
            let mine: Vec<_> = page
                .iter()
                .filter(|c| c.work_id == w)
                .map(|c| c.chapter_id)
                .collect();
            if let Some(first) = mine.first() {
                t.store
                    .progress()
                    .mark_read(*first, ts(100 + i))
                    .await
                    .unwrap();
            }
        }
    }
    // Ratings, statuses and one pinned work.
    let rows = t
        .store
        .library()
        .list(&LibraryQuery {
            search: None,
            limit: 100,
            ..LibraryQuery::default()
        })
        .await
        .unwrap();
    assert_eq!(rows.len(), 25);
    for (n, item) in rows.iter().enumerate() {
        if n % 4 == 0 {
            t.store
                .library()
                .set_rating(
                    item.work_id,
                    f64::from(u8::try_from(n % 10).unwrap()),
                    ts(200),
                )
                .await
                .unwrap();
        }
        if n % 5 == 0 {
            t.store
                .library()
                .set_status(item.work_id, LibraryStatus::Completed, ts(201))
                .await
                .unwrap();
        }
        if n == 0 {
            t.store
                .library()
                .set_pinned(item.work_id, true, ts(202))
                .await
                .unwrap();
        }
    }

    // Updated sort: newest first, full walk.
    let updated = walk(
        &t.store,
        LibraryQuery {
            search: None,
            sort: LibrarySort::RecentlyUpdated,
            limit: 7,
            ..LibraryQuery::default()
        },
        |i| KeyVal::Int(i.library_updated_at.as_micros()),
    )
    .await;
    assert_eq!(updated.len(), 25);
    for pair in updated.windows(2) {
        assert!(
            pair[0].library_updated_at >= pair[1].library_updated_at,
            "updated order violated"
        );
    }

    // Read sort: NULL last_read_at sorts as 0 (never breaks the keyset).
    let read = walk(
        &t.store,
        LibraryQuery {
            search: None,
            sort: LibrarySort::RecentlyRead,
            limit: 6,
            ..LibraryQuery::default()
        },
        |i| {
            KeyVal::Int(
                i.last_read_at
                    .map_or(0, wf_core::time::Timestamp::as_micros),
            )
        },
    )
    .await;
    assert_eq!(
        read.len(),
        25,
        "NULL last_read_at must not break pagination"
    );

    // Unread sort: highest unread count first.
    let unread = walk(
        &t.store,
        LibraryQuery {
            search: None,
            sort: LibrarySort::Unread,
            limit: 8,
            ..LibraryQuery::default()
        },
        |i| KeyVal::Int(i.unread_count),
    )
    .await;
    assert_eq!(unread.len(), 25);
    for pair in unread.windows(2) {
        assert!(
            pair[0].unread_count >= pair[1].unread_count,
            "unread order violated"
        );
    }

    // Rating sort: highest first, unrated (-1) last.
    let rated = walk(
        &t.store,
        LibraryQuery {
            search: None,
            sort: LibrarySort::Rating,
            limit: 9,
            ..LibraryQuery::default()
        },
        |i| KeyVal::Float(i.rating),
    )
    .await;
    assert_eq!(rated.len(), 25);
    assert!(rated.windows(2).all(|p| p[0].rating >= p[1].rating));

    // Title sort: TEXT keyset keys.
    let titled = walk(
        &t.store,
        LibraryQuery {
            search: None,
            sort: LibrarySort::Title,
            limit: 6,
            ..LibraryQuery::default()
        },
        |i| KeyVal::Text(i.title_sort.clone()),
    )
    .await;
    assert_eq!(titled.len(), 25);
    assert!(
        titled
            .windows(2)
            .all(|p| p[0].title_sort <= p[1].title_sort),
        "title order"
    );
}

#[tokio::test]
async fn keyset_pagination_is_stable_under_ties() {
    let t = test_store().await;
    // Everything identical: same updated_at, same unread — the id tiebreaker
    // must keep the order total and the walk complete.
    for _ in 0..12 {
        let (_w, s) = tracked(&t.store, "tied", Kind::Text).await;
        seed_chapters(&t.store, s, 2, ts(0), false).await;
    }
    let seen = walk(
        &t.store,
        LibraryQuery {
            search: None,
            sort: LibrarySort::RecentlyUpdated,
            limit: 5,
            ..LibraryQuery::default()
        },
        |i| KeyVal::Int(i.library_updated_at.as_micros()),
    )
    .await;
    assert_eq!(seen.len(), 12, "ties resolved by id, walk still complete");
}

#[tokio::test]
async fn library_filters() {
    let t = test_store().await;
    let (comic, comic_src) = tracked(&t.store, "Comic One", Kind::Comic).await;
    let (text, _text_src) = tracked(&t.store, "Text One", Kind::Text).await;
    let (other, other_src) = tracked(&t.store, "Other", Kind::Text).await;
    seed_chapters(&t.store, comic_src, 3, ts(0), false).await;
    seed_chapters(&t.store, other_src, 1, ts(0), false).await;

    t.store
        .library()
        .set_status(comic, LibraryStatus::OnHold, ts(1))
        .await
        .unwrap();
    t.store
        .library()
        .set_rating(text, 7.5, ts(1))
        .await
        .unwrap();
    t.store
        .library()
        .set_pinned(other, true, ts(1))
        .await
        .unwrap();

    let only_comics = t
        .store
        .library()
        .list(&LibraryQuery {
            search: None,
            kind: Some(Kind::Comic),
            limit: 50,
            ..LibraryQuery::default()
        })
        .await
        .unwrap();
    assert_eq!(
        only_comics.iter().map(|i| i.work_id).collect::<Vec<_>>(),
        vec![comic]
    );

    let on_hold = t
        .store
        .library()
        .list(&LibraryQuery {
            search: None,
            status: Some(LibraryStatus::OnHold),
            limit: 50,
            ..LibraryQuery::default()
        })
        .await
        .unwrap();
    assert_eq!(
        on_hold.iter().map(|i| i.work_id).collect::<Vec<_>>(),
        vec![comic]
    );

    let pinned = t
        .store
        .library()
        .list(&LibraryQuery {
            search: None,
            pinned: Some(true),
            limit: 50,
            ..LibraryQuery::default()
        })
        .await
        .unwrap();
    assert_eq!(
        pinned.iter().map(|i| i.work_id).collect::<Vec<_>>(),
        vec![other]
    );

    // Provider filter via the source rows.
    let by_provider = t
        .store
        .library()
        .list(&LibraryQuery {
            search: None,
            provider: other_src_provider(&t.store, other).await,
            limit: 50,
            ..LibraryQuery::default()
        })
        .await
        .unwrap();
    assert_eq!(
        by_provider.iter().map(|i| i.work_id).collect::<Vec<_>>(),
        vec![other]
    );
}

async fn other_src_provider(store: &crate::Store, work: wf_core::ids::WorkId) -> Option<String> {
    let sources = store.sources().list_for_work(work).await.unwrap();
    sources.first().map(|s| s.provider.clone())
}

#[tokio::test]
async fn totals_and_status_counts() {
    let t = test_store().await;
    let (a, a_src) = tracked(&t.store, "a", Kind::Text).await;
    let (_b, b_src) = tracked(&t.store, "b", Kind::Comic).await;
    seed_chapters(&t.store, a_src, 4, ts(0), true).await; // backlog
    seed_chapters(&t.store, b_src, 6, ts(0), false).await; // new

    let page = t.store.inbox().page(&InboxQuery::default()).await.unwrap();
    let b_chapters: Vec<_> = page.iter().map(|c| c.chapter_id).collect();
    t.store
        .progress()
        .mark_read(b_chapters[0], ts(1))
        .await
        .unwrap();
    t.store
        .library()
        .set_status(a, LibraryStatus::CaughtUp, ts(2))
        .await
        .unwrap();

    let totals = t.store.library().totals().await.unwrap();
    assert_eq!(totals.works, 2);
    assert_eq!(totals.unread, 9, "4 backlog + 6 new minus 1 read");
    assert_eq!(totals.new_unread, 5);
    assert_eq!(totals.read, 1);
    let by: std::collections::HashMap<_, _> = totals.by_status.iter().copied().collect();
    assert_eq!(by.get(&LibraryStatus::Reading), Some(&1));
    assert_eq!(by.get(&LibraryStatus::CaughtUp), Some(&1));
}

#[tokio::test]
async fn track_is_idempotent() {
    let t = test_store().await;
    let work_id = super::common::work(&t.store, "tracked once", Kind::Text).await;
    assert!(
        t.store
            .library()
            .track(work_id, LibraryStatus::Reading, ts(0))
            .await
            .unwrap()
    );
    assert!(
        !t.store
            .library()
            .track(work_id, LibraryStatus::PlanToRead, ts(1))
            .await
            .unwrap()
    );
    let lib = t.store.library().get(work_id).await.unwrap().unwrap();
    assert_eq!(
        lib.status,
        LibraryStatus::Reading,
        "second track is a no-op"
    );
}

#[tokio::test]
async fn the_rows_of_many_works_come_in_one_answer() {
    let t = test_store().await;
    let (first, _) = tracked(&t.store, "together-a", Kind::Text).await;
    let (second, _) = tracked(&t.store, "together-b", Kind::Text).await;
    t.store
        .library()
        .set_status(second, LibraryStatus::Dropped, ts(1))
        .await
        .unwrap();

    // Works without a row are left out, a repeated work is answered once,
    // and the rows are the same ones the single lookup gives.
    let rows = t
        .store
        .library()
        .for_works(&[second, wf_core::ids::WorkId(999_999), first, second])
        .await
        .unwrap();
    assert_eq!(
        rows.iter().map(|row| row.work_id).collect::<Vec<_>>(),
        vec![first, second]
    );
    assert_eq!(rows[1].status, LibraryStatus::Dropped);
    assert_eq!(rows[0].work_id, first);
    assert!(
        t.store.library().for_works(&[]).await.unwrap().is_empty(),
        "nothing asked, nothing answered"
    );
}

#[tokio::test]
async fn the_unread_arrivals_come_newest_first_and_fold_by_work() {
    use crate::InboxItem;

    let t = test_store().await;
    let (first, first_source) = tracked(&t.store, "arrivals-a", Kind::Text).await;
    let (second, second_source) = tracked(&t.store, "arrivals-b", Kind::Text).await;
    // Backlog chapters are catch-up reading, never arrivals.
    seed_chapters(&t.store, first_source, 3, ts(0), true).await;
    for (source, key, at) in [
        (first_source, "a-old", 10),
        (first_source, "a-new", 11),
        (second_source, "b-new", 12),
    ] {
        let mut row = super::common::chapter(source, at, key.to_owned(), ts(at), false);
        row.published_at = Some(ts(at));
        t.store
            .chapters()
            .upsert_batch(source, &[row], ts(20))
            .await
            .unwrap();
    }
    let read = t
        .store
        .chapters()
        .list_for_source(first_source)
        .await
        .unwrap()
        .into_iter()
        .find(|chapter| chapter.ch_key == "a-old")
        .unwrap();
    t.store.progress().mark_read(read.id, ts(30)).await.unwrap();

    // The chapters the full feed lists, in its order, with the work of each.
    let page: Vec<InboxItem> = t
        .store
        .inbox()
        .page(&InboxQuery {
            unread_only: true,
            kind: None,
            cursor: None,
            limit: 50,
        })
        .await
        .unwrap();
    let arrivals = t.store.inbox().arrivals(50).await.unwrap();
    assert_eq!(
        arrivals
            .iter()
            .map(|arrival| arrival.chapter_id)
            .collect::<Vec<_>>(),
        page.iter().map(|item| item.chapter_id).collect::<Vec<_>>(),
    );
    assert_eq!(
        arrivals.len(),
        2,
        "the read one and the backlog ones are not waiting"
    );
    assert_eq!(arrivals[0].work_id, second, "newest first");
    assert_eq!(arrivals[1].work_id, first);
    assert_eq!(arrivals[0].ch_number, Some(12.0));
    assert_eq!(t.store.inbox().arrivals(1).await.unwrap().len(), 1);
}

#[tokio::test]
async fn a_search_is_the_shelf_narrowed_by_its_words_and_pages_like_it() {
    fn names(items: &[LibraryItem]) -> Vec<&str> {
        items.iter().map(|item| item.title.as_str()).collect()
    }
    let t = test_store().await;
    let titles = [
        "Worm",
        "Worm CYOA",
        "A Worm of a Different Colour",
        "Taylor's Guide",
        "Wormwood",
        "The Colour of Magic",
    ];
    for title in titles {
        tracked(&t.store, title, Kind::Text).await;
    }
    let query = |search: &str, cursor: Option<KeysetCursor>, limit: i64| LibraryQuery {
        search: Some(search.to_owned()),
        sort: LibrarySort::Title,
        cursor,
        limit,
        ..LibraryQuery::default()
    };

    // A whole word, the start of a longer one, and one cut in the middle.
    let whole = t
        .store
        .library()
        .list(&query("worm", None, 50))
        .await
        .unwrap();
    let expected = names(&whole);
    assert_eq!(
        expected,
        [
            "A Worm of a Different Colour",
            "Worm",
            "Worm CYOA",
            "Wormwood"
        ]
    );
    let start = t
        .store
        .library()
        .list(&query("colo", None, 50))
        .await
        .unwrap();
    assert_eq!(
        names(&start),
        ["A Worm of a Different Colour", "The Colour of Magic"]
    );
    let middle = t
        .store
        .library()
        .list(&query("olour", None, 50))
        .await
        .unwrap();
    assert_eq!(
        names(&middle),
        ["A Worm of a Different Colour", "The Colour of Magic"]
    );

    // Several words narrow further; none matching leaves nothing.
    let both = t
        .store
        .library()
        .list(&query("worm colour", None, 50))
        .await
        .unwrap();
    assert_eq!(names(&both), ["A Worm of a Different Colour"]);
    let neither = t
        .store
        .library()
        .list(&query("worm magic", None, 50))
        .await
        .unwrap();
    assert!(neither.is_empty());
    assert!(
        t.store
            .library()
            .list(&query("zzz", None, 50))
            .await
            .unwrap()
            .is_empty()
    );

    // It pages like the shelf does: the same four, once each, in pages of two.
    let walked = walk(&t.store, query("worm", None, 2), |item| {
        KeyVal::Text(item.title_sort.clone())
    })
    .await;
    assert_eq!(names(&walked), expected);
    let third = t
        .store
        .library()
        .list(&query(
            "worm",
            Some(KeysetCursor {
                key: KeyVal::Text(walked[1].title_sort.clone()),
                id: walked[1].work_id.0,
            }),
            2,
        ))
        .await
        .unwrap();
    assert_eq!(names(&third), expected[2..]);

    // The other filters still apply on top of it.
    t.store
        .library()
        .set_status(walked[2].work_id, LibraryStatus::Completed, ts(1))
        .await
        .unwrap();
    let reading = t
        .store
        .library()
        .list(&LibraryQuery {
            status: Some(LibraryStatus::Reading),
            ..query("worm", None, 50)
        })
        .await
        .unwrap();
    assert_eq!(reading.len(), 3);
    assert!(
        reading.iter().all(|item| item.work_id != walked[2].work_id),
        "the one moved off the shelf's default view is not in it"
    );

    // Characters that mean something to a matcher are only characters, and
    // are dropped: they cannot widen a match, and a query reads the same
    // with or without them. Text written for the matcher is just text.
    for odd in ["worm%", "worm_", "worm\\", "worm*"] {
        let found = t
            .store
            .library()
            .list(&query(odd, None, 50))
            .await
            .unwrap_or_else(|err| panic!("{odd:?}: {err}"));
        assert_eq!(names(&found), expected, "{odd:?}: read as the word alone");
    }
    for nothing in ["' OR 1=1 --", "\" OR \"\"=\"", "worm OR 1=1"] {
        let found = t
            .store
            .library()
            .list(&query(nothing, None, 50))
            .await
            .unwrap_or_else(|err| panic!("{nothing:?}: {err}"));
        assert!(found.is_empty(), "{nothing:?}: {:?}", names(&found));
    }

    // A query left with nothing to match narrows nothing.
    for bare in ["%", "_", "\\"] {
        let found = t
            .store
            .library()
            .list(&query(bare, None, 50))
            .await
            .unwrap_or_else(|err| panic!("{bare:?}: {err}"));
        assert_eq!(found.len(), titles.len(), "{bare:?}");
    }
}
