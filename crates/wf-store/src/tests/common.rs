//! Shared harness: one isolated store per test. SQLite gets a temp file;
//! Postgres serialises tests with a mutex and wipes all rows up front.

use std::sync::atomic::{AtomicU32, Ordering};

use crate::{NewChapter, NewSource, NewWork, Store};
use wf_core::ids::{SourceId, WorkId};
use wf_core::kinds::Kind;
use wf_core::time::Timestamp;

/// Counter for unique ext ids so PG rows (wiped, but sequences monotonic)
/// and SQLite files never collide.
static SEQ: AtomicU32 = AtomicU32::new(1);

pub fn uniq(prefix: &str) -> String {
    format!("{prefix}{}", SEQ.fetch_add(1, Ordering::Relaxed))
}

/// 2026-01-01T00:00:00Z, in whole minutes from tests.
pub const BASE: Timestamp = Timestamp::from_secs(1_767_225_600);

pub fn ts(minutes: i64) -> Timestamp {
    Timestamp::from_secs(BASE.as_secs() + minutes * 60)
}

pub struct TestStore {
    pub store: Store,
    /// Keeps the SQLite temp file alive for the whole test.
    _sqlite_dir: Option<tempfile::TempDir>,
    _pg_guard: Option<tokio::sync::MutexGuard<'static, ()>>,
}

/// Opens an isolated, migrated store: SQLite temp file unless `WFP_TEST_PG`
/// is set (then Postgres, serialised and wiped between tests).
pub async fn test_store() -> TestStore {
    match std::env::var("WFP_TEST_PG") {
        Ok(url) if !url.trim().is_empty() => {
            static PG_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
            let guard = PG_LOCK.lock().await;
            let store = Store::open_postgres(url.trim()).await.unwrap();
            store.migrate().await.unwrap();
            wipe(&store).await;
            TestStore {
                store,
                _sqlite_dir: None,
                _pg_guard: Some(guard),
            }
        }
        _ => {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::open_sqlite(dir.path().join("wfp-test.db"))
                .await
                .unwrap();
            store.migrate().await.unwrap();
            TestStore {
                store,
                _sqlite_dir: Some(dir),
                _pg_guard: None,
            }
        }
    }
}

/// Deletes every row, children before parents (portable SQL).
pub async fn wipe(store: &Store) {
    const TABLES: &[&str] = &[
        "pages",
        "chapters",
        "covers",
        "blobs",
        "library",
        "sources",
        "works",
        "events",
        "jobs",
        "settings",
        "sessions",
        "api_tokens",
        "provider_configs",
        "sync_links",
        "sync_accounts",
        "users",
    ];
    for table in TABLES {
        match store {
            Store::Sqlite(pool) => {
                sqlx::query(sqlx::AssertSqlSafe(format!("DELETE FROM {table}")))
                    .execute(pool)
                    .await
                    .unwrap();
            }
            Store::Postgres(pool) => {
                sqlx::query(sqlx::AssertSqlSafe(format!("DELETE FROM {table}")))
                    .execute(pool)
                    .await
                    .unwrap();
            }
        }
    }
}

/// Inserts a work (with a default `title_sort`) and returns its id.
pub async fn work(store: &Store, title: &str, kind: Kind) -> WorkId {
    let mut new = NewWork::text(title);
    new.kind = kind;
    store.works().insert(&new, BASE).await.unwrap()
}

/// Inserts a work plus one enabled primary source; returns (work, source).
pub async fn tracked(store: &Store, title: &str, kind: Kind) -> (WorkId, SourceId) {
    let work_id = work(store, title, kind).await;
    let tag = uniq("src");
    let source = NewSource {
        work_id,
        provider: format!("prov-{tag}"),
        ext_id: tag.clone(),
        url: format!("https://example.org/{tag}"),
        title: Some(title.to_owned()),
        author: None,
        description: None,
        cover_url: String::new(),
        kind,
        publish_status: crate::PublishStatus::Ongoing,
        is_primary: true,
        priority: 100,
        enabled: true,
    };
    let source_id = store.sources().insert(&source, BASE).await.unwrap();
    store
        .library()
        .track(work_id, crate::LibraryStatus::Reading, ts(0))
        .await
        .unwrap();
    (work_id, source_id)
}

/// A chapter with the given ord and discovery time.
#[allow(clippy::too_many_arguments)]
pub fn chapter(
    _source_id: SourceId,
    ord: i64,
    ch_key: String,
    first_seen: Timestamp,
    backlog: bool,
) -> NewChapter {
    NewChapter {
        ch_key,
        url: Some(format!("https://example.org/ch/{ord}")),
        title: Some(format!("Chapter {ord}")),
        ch_number: Some(f64::from(i16::try_from(ord).unwrap())),
        volume: None,
        published_at: Some(ts(ord)),
        word_count: Some(1_500 + ord),
        page_count: None,
        ord,
        extras: serde_json::json!({}),
        first_seen_at: first_seen,
        is_backlog: backlog,
    }
}

/// Inserts `n` chapters (ord 0..n) in one batch; returns inserted keys.
pub async fn seed_chapters(
    store: &Store,
    source_id: SourceId,
    n: i64,
    first_seen: Timestamp,
    backlog: bool,
) -> Vec<String> {
    seed_chapters_with_prefix(store, source_id, "k", 0, n, first_seen, backlog).await
}

/// Inserts chapters with keys `{prefix}{ord}` for ords `[start, start + n)`.
#[allow(clippy::too_many_arguments)]
pub async fn seed_chapters_with_prefix(
    store: &Store,
    source_id: SourceId,
    prefix: &str,
    start: i64,
    n: i64,
    first_seen: Timestamp,
    backlog: bool,
) -> Vec<String> {
    let chapters: Vec<NewChapter> = (start..start + n)
        .map(|ord| {
            chapter(
                source_id,
                ord,
                format!("{prefix}{ord}"),
                first_seen,
                backlog,
            )
        })
        .collect();
    store
        .chapters()
        .upsert_batch(source_id, &chapters, first_seen)
        .await
        .unwrap()
}
