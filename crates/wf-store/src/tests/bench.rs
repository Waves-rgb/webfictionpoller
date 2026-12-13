//! Benchmarks (run explicitly: `cargo test -p wf-store --release -- --ignored
//! --nocapture`). Seed ~50k chapters, then measure p50/p95 for the hot read
//! paths and a 1,000-row chapter upsert.

#![allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]

use std::time::Instant;

use super::common::{test_store, ts};
use crate::{InboxQuery, KeyVal, KeysetCursor, LibraryQuery, LibrarySort, NewChapter};

const WORKS: i64 = 500;
const CHAPTERS_PER_WORK: i64 = 100; // 50k chapters
const BENCH_ITERS: usize = 200;

#[allow(
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::cast_possible_truncation
)]
fn percentile(samples_us: &mut [u128], q: f64) -> f64 {
    samples_us.sort_unstable();
    let n = samples_us.len();
    samples_us[((q * (n - 1) as f64) as usize).min(n - 1)] as f64
}

fn report(name: &str, samples_us: &mut [u128], unit: &str) {
    let p50 = percentile(samples_us, 0.50);
    let p95 = percentile(samples_us, 0.95);
    println!(
        "BENCH {name:<28} p50 {p50:9.0} {unit}   p95 {p95:9.0} {unit}   n={}",
        samples_us.len()
    );
}

/// Seeds 500 works x 100 chapters (one source each, half with backlog).
async fn seed(store: &crate::Store) {
    for w in 0..WORKS {
        let title = format!("bench work {w:04}");
        let kind = if w % 5 == 0 {
            crate::Kind::Comic
        } else {
            crate::Kind::Text
        };
        let mut new = crate::NewWork::text(title.clone());
        new.kind = kind;
        new.author = format!("author {}", w % 40);
        new.title_sort = Some(title.to_lowercase());
        let work_id = store.works().insert(&new, ts(0)).await.unwrap();
        let source = crate::NewSource {
            work_id,
            provider: "bench".into(),
            ext_id: format!("b{w}"),
            url: format!("https://bench.example/{w}"),
            title: Some(title),
            author: None,
            description: None,
            cover_url: String::new(),
            kind,
            publish_status: crate::PublishStatus::Ongoing,
            is_primary: true,
            priority: 100,
            enabled: true,
        };
        let source_id = store.sources().insert(&source, ts(0)).await.unwrap();
        store
            .library()
            .track(work_id, crate::LibraryStatus::Reading, ts(0))
            .await
            .unwrap();

        let backlog = w % 2 == 0;
        let mut batch = Vec::with_capacity(CHAPTERS_PER_WORK as usize);
        for c in 0..CHAPTERS_PER_WORK {
            batch.push(NewChapter {
                ch_key: format!("b{w}-{c}"),
                url: Some(format!("https://bench.example/{w}/{c}")),
                title: Some(format!("Chapter {c:03}")),
                ch_number: Some(c as f64),
                volume: None,
                published_at: Some(ts(c)),
                word_count: Some(2_000),
                page_count: None,
                ord: c,
                extras: serde_json::json!({}),
                first_seen_at: ts(0),
                is_backlog: backlog,
            });
        }
        store
            .chapters()
            .upsert_batch(source_id, &batch, ts(0))
            .await
            .unwrap();
    }
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "benchmark: cargo test -p wf-store --release --ignored -- --nocapture"]
async fn bench_hot_paths() {
    let t = test_store().await;
    let t0 = Instant::now();
    seed(&t.store).await;
    println!(
        "SEED  {WORKS} works x {CHAPTERS_PER_WORK} chapters in {:.1?}",
        t0.elapsed()
    );

    // Library list: 50 rows, keyset walk, updated sort.
    let mut library = Vec::new();
    let mut cursor = None;
    for _ in 0..BENCH_ITERS {
        let q = LibraryQuery {
            search: None,
            sort: LibrarySort::RecentlyUpdated,
            limit: 50,
            cursor,
            ..LibraryQuery::default()
        };
        let start = Instant::now();
        let page = t.store.library().list(&q).await.unwrap();
        library.push(start.elapsed().as_micros());
        cursor = page.last().map(|last| KeysetCursor {
            key: KeyVal::Int(last.library_updated_at.as_micros()),
            id: last.work_id.0,
        });
        if page.len() < 50 {
            break;
        }
    }
    report("library_list_50", &mut library, "us");

    // Inbox page, unread-only, newest first.
    let mut inbox = Vec::new();
    let mut cursor = None;
    for _ in 0..BENCH_ITERS {
        let q = InboxQuery {
            unread_only: true,
            cursor,
            limit: 50,
            ..InboxQuery::default()
        };
        let start = Instant::now();
        let page = t.store.inbox().page(&q).await.unwrap();
        inbox.push(start.elapsed().as_micros());
        cursor = page.last().map(|last| KeysetCursor {
            key: KeyVal::Int(last.first_seen_at.as_micros()),
            id: last.chapter_id.0,
        });
        if page.len() < 50 {
            break;
        }
    }
    report("inbox_page_50", &mut inbox, "us");

    // Totals (sum of maintained counters).
    let mut totals = Vec::new();
    let mut sum = 0i64;
    for _ in 0..BENCH_ITERS {
        let start = Instant::now();
        let all = t.store.library().totals().await.unwrap();
        totals.push(start.elapsed().as_micros());
        sum = all.unread;
    }
    println!("CHECK totals unread={sum}");
    report("totals", &mut totals, "us");

    // 1,000-row upsert against a fresh source (500 new keys, 500 known).
    let (work_id, source_id) = {
        let new = crate::NewWork::text("bench upsert target");
        let work_id = t.store.works().insert(&new, ts(0)).await.unwrap();
        let source = crate::NewSource {
            work_id,
            provider: "bench".into(),
            ext_id: "upsert-target".into(),
            url: "https://bench.example/upsert".into(),
            title: None,
            author: None,
            description: None,
            cover_url: String::new(),
            kind: crate::Kind::Text,
            publish_status: crate::PublishStatus::Ongoing,
            is_primary: true,
            priority: 100,
            enabled: true,
        };
        let source_id = t.store.sources().insert(&source, ts(0)).await.unwrap();
        t.store
            .library()
            .track(work_id, crate::LibraryStatus::Reading, ts(0))
            .await
            .unwrap();
        (work_id, source_id)
    };

    let mut first_pass = Vec::new();
    let mut second_pass = Vec::new();
    for iter in 0..20i64 {
        let batch: Vec<NewChapter> = (0..1_000)
            .map(|i| NewChapter {
                ch_key: format!("u{}-{i}", iter / 2), // even iters: new keys; odd: same keys
                url: None,
                title: Some(format!("Upsert {i}")),
                ch_number: Some(i as f64),
                volume: None,
                published_at: None,
                word_count: None,
                page_count: None,
                ord: i,
                extras: serde_json::json!({}),
                first_seen_at: ts(iter),
                is_backlog: false,
            })
            .collect();
        let start = Instant::now();
        let inserted = t
            .store
            .chapters()
            .upsert_batch(source_id, &batch, ts(iter))
            .await
            .unwrap();
        let us = start.elapsed().as_micros();
        if iter % 2 == 0 {
            first_pass.push(us);
            assert_eq!(inserted.len(), 1_000, "all new");
        } else {
            second_pass.push(us);
            assert!(inserted.is_empty(), "re-upsert inserts nothing");
        }
    }
    report("upsert_1000_new", &mut first_pass, "us");
    report("upsert_1000_known", &mut second_pass, "us");

    let _ = work_id;
}
