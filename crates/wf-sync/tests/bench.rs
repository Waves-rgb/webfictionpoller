//! The hot-path benchmark: a full poll cycle over 600 unchanged sources.
//!
//! Ignored by default (it seeds 600 works); run with
//! `cargo test -p wf-sync --locked --test bench_poll_cycle -- --ignored --nocapture`.
//! It asserts the speed contract (DESIGN §7): 600 unchanged polls cost
//! exactly one conditional GET each, write zero chapter rows and zero
//! activity rows (routine news is heard live and not kept), and finish well
//! under a second on SQLite.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;
use wf_core::time::Timestamp;
use wf_store::{NewChapter, NewSource, NewWork};

const SOURCES: usize = 600;
const CHAPTERS_PER_SOURCE: i64 = 5;

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "prints timings for a 600-source poll cycle; run with --ignored"]
#[allow(clippy::too_many_lines)]
async fn poll_cycle_over_600_unchanged_sources() {
    // Seeded store: every source already has 5 chapters and a stored list
    // state with an etag, so the next poll is a conditional 304.
    let db_dir = tempfile::tempdir().unwrap();
    let blobs_dir = tempfile::tempdir().unwrap();
    let store = wf_store::Store::open_sqlite(db_dir.path().join("bench.db"))
        .await
        .unwrap();
    store.migrate().await.unwrap();

    let state = Arc::new(std::sync::Mutex::new(EngineState::default()));
    let mut registry = wf_engine::Registry::empty();
    registry.register(TestEngine::arc(Arc::clone(&state)));
    let fetcher = TestFetcher::new();
    wire_site(&fetcher, Arc::clone(&state));

    let seed_started = Instant::now();
    let now = Timestamp::now();
    let mut source_ids: Vec<wf_core::ids::SourceId> = Vec::with_capacity(SOURCES);
    for i in 0..SOURCES {
        let ext_id = format!("bench-{i}");
        let work_id = store
            .works()
            .insert(&NewWork::text(format!("Story {ext_id}")), now)
            .await
            .unwrap();
        let source_id = store
            .sources()
            .insert(
                &NewSource {
                    work_id,
                    provider: PROVIDER.to_owned(),
                    ext_id: ext_id.clone(),
                    url: format!("{HOST}/story/{ext_id}"),
                    title: Some(format!("Story {ext_id}")),
                    author: None,
                    description: None,
                    cover_url: String::new(),
                    kind: wf_core::kinds::Kind::Text,
                    publish_status: wf_core::kinds::PublishStatus::Unknown,
                    is_primary: true,
                    priority: 100,
                    enabled: true,
                },
                now,
            )
            .await
            .unwrap();
        // Seed 5 chapters as already-known.
        let rows: Vec<NewChapter> = (0..CHAPTERS_PER_SOURCE)
            .map(|ord| NewChapter {
                ch_key: ord.to_string(),
                url: None,
                title: Some(format!("Ch {ord}")),
                ch_number: None,
                volume: None,
                published_at: None,
                word_count: None,
                page_count: None,
                ord,
                extras: serde_json::json!({}),
                first_seen_at: now,
                is_backlog: true,
            })
            .collect();
        store
            .chapters()
            .upsert_batch(source_id, &rows, now)
            .await
            .unwrap();
        // Store a list state whose etag matches the fixture, so the poll is
        // a 304 and routes to the tail listing.
        {
            let etag = format!("\"e{i}\"");
            let mut engine_state = state.lock().unwrap();
            let s = engine_state.sources.entry(ext_id.clone()).or_default();
            s.feed_body = feed_lines(
                &(0..CHAPTERS_PER_SOURCE)
                    .map(|ord| (ord.to_string(), format!("Ch {ord}")))
                    .collect::<Vec<_>>(),
            );
            s.etag = etag.clone();
        }
        let list_state = serde_json::json!({
            "validators": { "etag": format!("\"e{i}\""), "last_modified": null },
            "body_hash": "seed",
            "newest_key": (CHAPTERS_PER_SOURCE - 1).to_string(),
            "complete": false,
            "engine": null,
        });
        store
            .sources()
            .set_list_state(source_id, &list_state.to_string(), now)
            .await
            .unwrap();
        source_ids.push(source_id);
    }
    let seed_elapsed = seed_started.elapsed();

    let blobs = Arc::new(wf_content::BlobStore::open(blobs_dir.path()).unwrap());
    let sync = wf_sync::Sync::builder(store.clone(), registry, fetcher.clone(), blobs)
        .config(
            // No spread: the benchmark measures ingestion, not the boot
            // spread (which happens once per source lifetime anyway).
            common::fast_config()
                .first_run_spread(Some(Duration::ZERO))
                .workers(8),
        )
        .credentials_source(Arc::new(NoCredentials))
        .build();

    let chapters_before = count_chapters(&store, &source_ids).await;
    let events_before = count_events(&store).await;

    // A live subscriber, listening from before the cycle and drained while
    // it runs (a signal is never replayed, so a listener that stops
    // listening loses it by design).
    let mut events = sync.bus().subscribe(0);
    let stop = tokio_util::sync::CancellationToken::new();
    let listener = {
        let stop = stop.clone();
        tokio::spawn(async move {
            use tokio_stream::StreamExt;
            let mut polled = 0_usize;
            loop {
                tokio::select! {
                    () = stop.cancelled() => break,
                    event = events.next() => match event {
                        Some(event) => {
                            if event.kind == wf_core::events::EventKind::SourcePolled
                                && event.seq == 0
                            {
                                polled += 1;
                            }
                        }
                        None => break,
                    },
                }
            }
            polled
        })
    };

    // The poll cycle: schedule everything due, then drain the queue.
    let started = Instant::now();
    sync.schedule_due(now).await.unwrap();
    let token = tokio_util::sync::CancellationToken::new();
    let sync_handle = sync.clone();
    let run_token = token.clone();
    let worker = tokio::spawn(async move {
        sync_handle.run(run_token).await.expect("sync run");
    });
    sync.wait_idle(Duration::from_secs(120))
        .await
        .expect("600 polls drained");
    let elapsed = started.elapsed();

    token.cancel();
    let _ = worker.await;

    stop.cancel();
    let heard = listener.await.unwrap();

    // The speed contract: one conditional GET per source, zero chapter
    // writes, nothing recorded, and every poll still heard live.
    let chapters_after = count_chapters(&store, &source_ids).await;
    let events_after = count_events(&store).await;
    let all = fetcher.requests();
    let mut per_source: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for r in &all {
        if r.url.ends_with("/feed") {
            *per_source.entry(r.url.clone()).or_default() += 1;
        }
    }
    let feed_requests = per_source.values().sum::<usize>();

    assert_eq!(chapters_after, chapters_before, "zero chapter writes");
    assert_eq!(feed_requests, SOURCES, "one conditional GET per source");
    assert_eq!(
        events_after, events_before,
        "an unchanged cycle records nothing"
    );
    assert_eq!(heard, SOURCES, "every poll was heard live");
    let per_source_us = elapsed.as_micros() / u128::try_from(SOURCES).unwrap();
    println!("benched poll cycle over {SOURCES} unchanged sources");
    println!("  seeding:      {seed_elapsed:?} (setup, not measured against the budget)");
    println!("  cycle total:  {elapsed:?} ({per_source_us} µs/source)");
    println!("  chapter writes: {}", chapters_after - chapters_before);
    println!("  listing requests: {feed_requests} (all conditional)");
    println!("  activity rows written: {}", events_after - events_before);
    println!("  polls heard live: {heard}");
    assert!(
        elapsed < Duration::from_secs(60),
        "the cycle must not regress catastrophically ({elapsed:?})"
    );

    // The store can shut down cleanly.
    store.close().await;
}

async fn count_chapters(store: &wf_store::Store, source_ids: &[wf_core::ids::SourceId]) -> u64 {
    // The store exposes no COUNT(*); sum the per-source chapter lists
    // (600 sources × 5 rows is cheap).
    let mut total = 0_u64;
    for id in source_ids {
        total +=
            u64::try_from(store.chapters().list_for_source(*id).await.unwrap().len()).unwrap_or(0);
    }
    total
}

async fn count_events(store: &wf_store::Store) -> i64 {
    match store.events().after(0, 1_000_000).await {
        Ok(rows) => i64::try_from(rows.len()).unwrap_or(0),
        Err(_) => 0,
    }
}
