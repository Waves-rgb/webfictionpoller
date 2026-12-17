//! The hot-path benchmark, at production scale.
//!
//! Seeds a scratch SQLite store shaped like the owner's real library (700
//! works, ~32,000 chapters, nearly everything read), then measures p50/p95
//! of the paths the owner hits every day, and one unchanged `poll_source`
//! job through the real Royal Road engine against a recorded fixture —
//! nothing here touches the network.
//!
//! Targets from `docs/ARCHITECTURE.md` §14, with the Go numbers beside them:
//!
//! | path | target | Go |
//! |---|---|---|
//! | library first page | p50 < 2 ms | 41.9 ms |
//! | Inbox page (router, end to end) | p50 < 2 ms | 72–113 ms |
//! | unread count | p50 < 1 ms | — |
//! | bearer-token check | p50 < 0.1 ms | 50–100 ms per cache miss |
//!
//! Run: `cargo run -p wf-app --example bench --release --locked`

// A benchmark harness asserts and prints like a test.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]

use std::future::Future;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use http_body_util::BodyExt as _;
use tokio_stream::StreamExt as _;
use tower::ServiceExt as _;
use wf_app::app::App;
use wf_app::config::{Config, CookieSecure, Paths};
use wf_core::kinds::{Kind, LibraryStatus, PublishStatus};
use wf_core::time::Timestamp;
use wf_store::{LibraryQuery, NewChapter, NewSource, NewWork};
use wf_sync::{SyncConfig, job_kinds};

/// The owner's library, as counted on the production server.
const WORKS: i64 = 700;
const CHAPTERS_TOTAL: i64 = 32_000;
/// The share of works with unread arrivals (new parts waiting in the Inbox).
/// The rest of the library is read through: nearly everything read.
const WORKS_WITH_ARRIVALS: i64 = WORKS / 7; // ~100 works, 1–4 parts each

/// One provider per work, cycling through the builtin ids, so the page's
/// source plates and the per-provider paths both see the real mix.
const PROVIDERS: [&str; 8] = [
    "royalroad",
    "spacebattles",
    "sufficientvelocity",
    "questionablequesting",
    "fanfictionnet",
    "ao3",
    "mangadex",
    "atsu",
];

fn bench_config(dir: &Path) -> Config {
    let mut config = Config::default();
    config.server.addr = "127.0.0.1:0".into();
    config.server.cookie_secure = CookieSecure::Never;
    config.store.sqlite_path = dir.join("wfp.db");
    config.paths = Paths {
        data_dir: dir.to_path_buf(),
        blobs: dir.join("blobs"),
        http_cache: dir.join("http-cache"),
        providers: None,
        secret_key: dir.join("secret.key"),
        log_dir: None,
    };
    config
}

/// Seeds `WORKS` tracked works with `CHAPTERS_TOTAL` chapters between them,
/// nearly everything read; roughly one work in seven still has unread
/// arrivals (1–4 new parts), the rest is read through, including its
/// backlog. Returns the store closed over a finished seed.
/// One tracked work with `chapters` chapters, `arrivals` of them unread
/// new parts; everything else (backlog included) is read. Returns the
/// chapters written.
async fn seed_work(store: &wf_store::Store, w: i64, chapters: i64, arrivals: i64, now: Timestamp) {
    let title = format!("Bench serial {w:04}");
    let kind = if w % 5 == 0 { Kind::Comic } else { Kind::Text };
    let mut new = NewWork::text(title.clone());
    new.kind = kind;
    new.author = format!("author {}", w % 40);
    let work_id = store.works().insert(&new, now).await.unwrap();
    let provider = PROVIDERS[w.rem_euclid(i64::try_from(PROVIDERS.len()).unwrap()) as usize];
    let source_id = store
        .sources()
        .insert(
            &NewSource {
                work_id,
                provider: provider.to_owned(),
                ext_id: format!("b{w}"),
                url: format!("https://bench.example/{provider}/{w}"),
                title: Some(title),
                author: None,
                description: None,
                cover_url: String::new(),
                kind,
                publish_status: PublishStatus::Ongoing,
                is_primary: true,
                priority: 100,
                enabled: true,
            },
            now,
        )
        .await
        .unwrap();
    store
        .library()
        .track(work_id, LibraryStatus::Reading, now)
        .await
        .unwrap();

    let rows: Vec<NewChapter> = (0..chapters)
        .map(|ord| {
            let arrival = ord >= chapters - arrivals;
            NewChapter {
                ch_key: format!("b{w}-{ord}"),
                url: None,
                title: Some(format!("Part {}", ord + 1)),
                ch_number: Some(f64::from(i32::try_from(ord + 1).unwrap())),
                volume: None,
                published_at: Some(Timestamp::from_micros(
                    now.as_micros() - (chapters - ord) * 3 * 24 * 3600 * 1_000_000,
                )),
                word_count: Some(2_500),
                page_count: None,
                ord,
                extras: serde_json::Value::Null,
                first_seen_at: if arrival {
                    Timestamp::from_micros(now.as_micros() - 2 * 24 * 3600 * 1_000_000)
                } else {
                    now
                },
                is_backlog: !arrival,
            }
        })
        .collect();
    store
        .chapters()
        .upsert_batch(source_id, &rows, now)
        .await
        .unwrap();
    let ids: Vec<_> = store
        .chapters()
        .list_for_source(source_id)
        .await
        .unwrap()
        .into_iter()
        .map(|chapter| chapter.id)
        .collect();
    let read = ids.len() - usize::try_from(arrivals).unwrap();
    store
        .progress()
        .mark_read_many(&ids[..read], now)
        .await
        .unwrap();
}

async fn seed_library(path: &Path) {
    let store = wf_store::Store::open_sqlite(path).await.unwrap();
    store.migrate().await.unwrap();
    let now = Timestamp::now();
    let per_work = CHAPTERS_TOTAL / WORKS; // ~45
    for w in 0..WORKS {
        let arrivals: i64 = if w < WORKS_WITH_ARRIVALS {
            1 + w % 4
        } else {
            0
        };
        let chapters = per_work + w % 3; // 45–47, landing near 32k total
        seed_work(&store, w, chapters, arrivals, now).await;
    }
    let totals = store.library().totals().await.unwrap();
    println!(
        "seeded {CHAPTERS_TOTAL}± chapters on {} works ({} read, {} unread, {} new unread)",
        totals.works, totals.read, totals.unread, totals.new_unread
    );
    store.close().await;
}

/// Warm-up then `iters` timed calls, durations in microseconds.
async fn bench<F, Fut>(warmup: usize, iters: usize, mut f: F) -> Vec<u128>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = ()>,
{
    for _ in 0..warmup {
        f().await;
    }
    let mut samples = Vec::with_capacity(iters);
    for _ in 0..iters {
        let started = Instant::now();
        f().await;
        samples.push(started.elapsed().as_micros());
    }
    samples
}

fn percentile(samples: &[u128], q: f64) -> f64 {
    let mut sorted = samples.to_vec();
    sorted.sort_unstable();
    let n = sorted.len();
    let index = ((q * n.saturating_sub(1) as f64) as usize).min(n.saturating_sub(1));
    f64::from(u32::try_from(sorted[index]).unwrap()) / 1000.0
}

fn report(name: &str, target: &str, go: &str, samples: &[u128]) {
    println!(
        "{name:<34} p50 {:7.3} ms   p95 {:7.3} ms   target {:<14} ({go})",
        percentile(samples, 0.50),
        percentile(samples, 0.95),
        target
    );
}

async fn answer(app: &App, request: Request<Body>) -> (StatusCode, HeaderMap, String) {
    let response = app
        .router
        .clone()
        .oneshot(request)
        .await
        .expect("the router answers");
    let status = response.status();
    let headers = response.headers().clone();
    let body = response
        .into_body()
        .collect()
        .await
        .expect("a body")
        .to_bytes();
    (status, headers, String::from_utf8_lossy(&body).into_owned())
}

fn cookie_of(headers: &HeaderMap) -> String {
    let set = headers
        .get(header::SET_COOKIE)
        .and_then(|value| value.to_str().ok())
        .expect("a session cookie");
    set.split(';').next().unwrap_or_default().to_owned()
}

/// Waits for the poll of `source_id` to be recorded, refusing errors.
async fn wait_polled(events: &mut wf_sync::EventStream, source_id: wf_core::ids::SourceId) {
    loop {
        let event = tokio::time::timeout(Duration::from_secs(30), events.next())
            .await
            .expect("a poll event arrives")
            .expect("the bus stays open");
        if event.kind == wf_core::events::EventKind::SourcePolled
            && event.source_id == Some(source_id)
        {
            assert!(
                event.data["error"].is_null(),
                "poll failed: {}",
                event.data["error"]
            );
            return;
        }
    }
}

/// Enqueues one `poll_source` job to run ahead of the queue.
async fn enqueue_poll(sync: &wf_sync::Sync, source_id: wf_core::ids::SourceId) {
    let mut job = wf_store::NewJob::new(job_kinds::POLL_SOURCE, Timestamp::now());
    job.dedupe_key = Some(wf_sync::poll_key(source_id));
    job.payload = serde_json::to_value(wf_sync::PollJob::new(source_id)).unwrap();
    sync.run_job_now(job).await.unwrap();
}

/// One unchanged `poll_source` job, measured from enqueue to the
/// `SourcePolled` event, through a real engine reading a recorded fixture.
async fn bench_poll(dir: &Path, iters: usize) -> Vec<u128> {
    let store = wf_store::Store::open_sqlite(dir.join("poll.db"))
        .await
        .unwrap();
    store.migrate().await.unwrap();
    let now = Timestamp::now();
    let work_id = store
        .works()
        .insert(&NewWork::text("Mother of Learning"), now)
        .await
        .unwrap();
    let source_id = store
        .sources()
        .insert(
            &NewSource {
                work_id,
                provider: "royalroad".to_owned(),
                ext_id: "21220".to_owned(),
                url: "https://www.royalroad.com/fiction/21220".to_owned(),
                title: None,
                author: None,
                description: None,
                cover_url: String::new(),
                kind: Kind::Text,
                publish_status: PublishStatus::Ongoing,
                is_primary: true,
                priority: 100,
                enabled: true,
            },
            now,
        )
        .await
        .unwrap();
    store
        .library()
        .track(work_id, LibraryStatus::Reading, now)
        .await
        .unwrap();

    let mut registry = wf_engine::Registry::empty();
    registry.register(wf_engines::royalroad::engine());
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../wf-engines/fixtures/royalroad");
    let mut fetcher = wf_engine::testing::FixtureFetcher::new();
    for name in ["feed", "fiction"] {
        fetcher = fetcher.with_fixture(wf_engine::testing::load_fixture(&fixtures, name).unwrap());
    }
    let blobs = Arc::new(wf_content::BlobStore::open(dir.join("blobs")).unwrap());
    let sync = wf_sync::Sync::builder(store.clone(), registry, Arc::new(fetcher), blobs)
        .credentials_source(Arc::new(wf_sync::StoreCredentialsSource {
            store: store.clone(),
        }))
        .config(SyncConfig::new().workers(1))
        .build();

    let mut events = sync.bus().subscribe(0);
    let token = tokio_util::sync::CancellationToken::new();
    let runner = {
        let sync = sync.clone();
        let token = token.clone();
        tokio::spawn(async move { sync.run(token).await.unwrap() })
    };

    // The first poll is the full listing (the work was just tracked); it
    // leaves the list state that makes every later poll an unchanged one.
    enqueue_poll(&sync, source_id).await;
    wait_polled(&mut events, source_id).await;

    let mut samples = Vec::new();
    for _ in 0..iters {
        let started = Instant::now();
        enqueue_poll(&sync, source_id).await;
        wait_polled(&mut events, source_id).await;
        samples.push(started.elapsed().as_micros());
    }

    token.cancel();
    runner.await.unwrap();
    store.close().await;
    samples
}

/// The owner's browser: the application, a session cookie and a real
/// bearer-token row, ready for the timed requests.
async fn open_owners_browser(dir: &Path) -> (App, String, HeaderMap) {
    let app = App::open_with(bench_config(dir), &|_| None).await.unwrap();

    // The first account is created and signed in at once.
    let (_, headers, _) = answer(
        &app,
        Request::builder()
            .method("POST")
            .uri("/setup")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from("username=owner&password=bench-bench-bench"))
            .unwrap(),
    )
    .await;
    assert_eq!(headers.get(header::LOCATION).unwrap(), "/");
    let cookie = cookie_of(&headers);
    let owner = app.store.users().by_name("owner").await.unwrap().unwrap();

    // A real bearer token row, issued the way the Tokens page issues one.
    let (token, _) = wf_web::auth::token::issue(
        &app.store,
        owner.id,
        "bench",
        "",
        &app.web.config,
        Timestamp::now(),
    )
    .await
    .unwrap();
    let mut bearer = HeaderMap::new();
    bearer.insert(
        header::AUTHORIZATION,
        format!("Bearer {token}").parse().expect("a header value"),
    );
    (app, cookie, bearer)
}

#[tokio::main(flavor = "multi_thread")]
async fn main() {
    let dir = tempfile::tempdir().unwrap();
    let started = Instant::now();
    seed_library(&dir.path().join("wfp.db")).await;
    let seed_secs = started.elapsed().as_secs_f64();

    let (app, cookie, bearer) = open_owners_browser(dir.path()).await;
    let page_request = || {
        Request::builder()
            .uri("/")
            .header(header::ACCEPT, "text/html")
            .header(header::COOKIE, cookie.clone())
            .body(Body::empty())
            .unwrap()
    };

    let library = bench(20, 300, || async {
        let page = app
            .store
            .library()
            .list(&LibraryQuery::default())
            .await
            .unwrap();
        assert_eq!(page.len(), 50);
    })
    .await;

    let inbox_vm = bench(10, 300, || async {
        let vm = wf_app::inbox::load(&app.store, &app.registry, Timestamp::now().as_secs())
            .await
            .unwrap();
        assert!(vm.unread_total > 0, "the seed has arrivals");
    })
    .await;

    let unread = bench(100, 500, || async {
        let totals = app.store.library().totals().await.unwrap();
        assert!(totals.unread > 0);
    })
    .await;

    let token_check = bench(50, 1_000, || async {
        let resolved = wf_web::auth::resolve_principal(
            &app.store,
            &bearer,
            &app.web.config,
            &app.web.auth,
            "127.0.0.1:9",
            Timestamp::now(),
            false,
        )
        .await
        .unwrap();
        assert!(matches!(
            resolved.map(|r| r.principal),
            Some(wf_web::auth::Principal::Token { .. })
        ));
    })
    .await;

    let page = bench(5, 100, || async {
        let (status, _, body) = answer(&app, page_request()).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.len() > 1_000);
    })
    .await;

    let poll = bench_poll(dir.path(), 30).await;

    println!(
        "\nlibrary: {WORKS} works, {CHAPTERS_TOTAL} chapters, nearly all read; seed {seed_secs:.1} s\n"
    );
    println!(
        "hot path                                  p50        p95   target                (Go baseline)"
    );
    report("library first page", "p50 < 2 ms", "41.9 ms", &library);
    report("inbox view-model", "-", "-", &inbox_vm);
    report("unread count", "p50 < 1 ms", "-", &unread);
    report(
        "bearer token check",
        "p50 < 0.1 ms",
        "50-100 ms",
        &token_check,
    );
    report(
        "inbox page, router end to end",
        "p50 < 2 ms",
        "72-113 ms",
        &page,
    );
    report("poll_source, unchanged listing", "-", "-", &poll);

    app.store.close().await;
}
