//! The legacy import test suite.
//!
//! Each test builds a legacy SQLite database from a committed schema fixture
//! (captured from a database the Go program created), seeds it with raw SQL
//! in the legacy shape, imports into a temporary SQLite target (Postgres when
//! `WFP_TEST_PG` is set, following `wf-store`'s harness), and proves one
//! thing. Failure messages never contain password hashes, token hashes or
//! cookies.
//!
//! `legacy_schema_matches_go_binary` (ignored, `WFP_IMPORT_GO_BIN`) re-checks
//! the committed schema fixture against a fresh database created by the Go
//! binary in a network-less sandbox.

// Tests assert freely and panic on failure.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use flate2::Compression;
use flate2::write::GzEncoder;
use tempfile::TempDir;
use wf_content::blob::BlobStore;
use wf_content::image_key;
use wf_core::time::Timestamp;
use wf_engine::Registry;
use wf_import::{LegacyDb, Options, import, verify};
use wf_store::{Kind, LibraryQuery, ProgressOrigin, Store};

/// 2026-01-01T00:00:00Z, the anchor for timestamp assertions.
const BASE_SECS: i64 = 1_767_225_600;

// ---------------------------------------------------------------------------
// harness
// ---------------------------------------------------------------------------

/// Opens an isolated, migrated target store: SQLite temp file unless
/// `WFP_TEST_PG` is set (then Postgres, serialised and wiped between tests).
async fn target_store() -> (
    Store,
    Option<TempDir>,
    Option<tokio::sync::MutexGuard<'static, ()>>,
) {
    match std::env::var("WFP_TEST_PG") {
        Ok(url) if !url.trim().is_empty() => {
            static PG_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
            let guard = PG_LOCK.lock().await;
            let store = Store::open_postgres(url.trim()).await.unwrap();
            store.migrate().await.unwrap();
            wipe(&store).await;
            (store, None, Some(guard))
        }
        _ => {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::open_sqlite(dir.path().join("wfp-target.db"))
                .await
                .unwrap();
            store.migrate().await.unwrap();
            (store, Some(dir), None)
        }
    }
}

/// Deletes every target row (children first; portable SQL).
async fn wipe(store: &Store) {
    for table in [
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
        "users",
    ] {
        let sql = format!("DELETE FROM {table}");
        match store {
            Store::Sqlite(pool) => {
                sqlx::query(sqlx::AssertSqlSafe(sql.clone()))
                    .execute(pool)
                    .await
                    .unwrap();
            }
            Store::Postgres(pool) => {
                sqlx::query(sqlx::AssertSqlSafe(sql))
                    .execute(pool)
                    .await
                    .unwrap();
            }
        }
    }
}

/// `SELECT COUNT(*) FROM table`, per backend.
async fn row_count(store: &Store, table: &str) -> i64 {
    let sql = format!("SELECT COUNT(*) FROM {table}");
    match store {
        Store::Sqlite(pool) => {
            sqlx::query_as::<_, (i64,)>(sqlx::AssertSqlSafe(sql.clone()))
                .fetch_one(pool)
                .await
                .unwrap()
                .0
        }
        Store::Postgres(pool) => {
            sqlx::query_as::<_, (i64,)>(sqlx::AssertSqlSafe(sql))
                .fetch_one(pool)
                .await
                .unwrap()
                .0
        }
    }
}

/// Splits a fixture script into statements (separators are `;` at end of
/// line, so semicolons inside string literals like cookie data survive).
fn statements(script: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    for line in script.lines() {
        // Standalone comment lines are fixture prose, not SQL.
        if line.trim_start().starts_with("--") {
            continue;
        }
        current.push_str(line);
        current.push('\n');
        if line.trim_end().ends_with(';') {
            let statement = std::mem::take(&mut current).trim().to_owned();
            if !statement.is_empty() {
                out.push(statement);
            }
        }
    }
    out
}

/// A legacy SQLite file with `fixture` as its schema and `seed` applied.
async fn legacy_db(fixture: &str, seed: &str) -> (LegacyDb, TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("legacy.db");
    let opts = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(true);
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(opts)
        .await
        .unwrap();
    for statement in statements(fixture).into_iter().chain(statements(seed)) {
        sqlx::query(sqlx::AssertSqlSafe(statement))
            .execute(&pool)
            .await
            .unwrap();
    }
    pool.close().await;
    (LegacyDb::Sqlite(path), dir)
}

fn builtin_registry() -> Arc<Registry> {
    Arc::new(wf_engines::RegistryBuild::builtin().registry)
}

fn import_options() -> Options {
    Options::default()
}

/// SQLite blob literal (hex) of `bytes`, for seeding BLOB columns through
/// raw SQL without bind parameters.
fn hex_blob(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02X}");
    }
    out
}

/// The compressed form of a legacy `content_html` body.
fn gzip(text: &str) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    std::io::Write::write_all(&mut encoder, text.as_bytes()).unwrap();
    encoder.finish().unwrap()
}

/// Minimal PNG bytes with a parseable IHDR of the given size.
fn png_bytes(width: u32, height: u32) -> Vec<u8> {
    let mut v = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    v.extend_from_slice(&13_u32.to_be_bytes());
    v.extend_from_slice(b"IHDR");
    v.extend_from_slice(&width.to_be_bytes());
    v.extend_from_slice(&height.to_be_bytes());
    v.extend_from_slice(&[8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    v
}

/// The work id of the (only) work in the target library, asserted unique.
async fn only_work(store: &Store) -> wf_core::ids::WorkId {
    let items = store
        .library()
        .list(&LibraryQuery::default())
        .await
        .unwrap();
    assert_eq!(items.len(), 1, "expected exactly one tracked work");
    items[0].work_id
}

// ---------------------------------------------------------------------------
// shared seeds
// ---------------------------------------------------------------------------

const SCHEMA: &str = include_str!("fixtures/legacy/schema.sql");
const SCHEMA_OLD: &str = include_str!("fixtures/legacy/schema_old.sql");

/// Two text series with sources, chapters, images, progress, provider
/// credentials, a user, a token and settings — the full current layout.
const FULL_SEED: &str = "
INSERT INTO users (id, username, password_hash) VALUES
    (1, 'owner', '$2b$10$abcdefghijklmnopqrstuv');

INSERT INTO series (id, title, author, source_url, provider_name, rating, status,
                    summary, image_url, archive, created_at) VALUES
    (1, 'Overlord', 'Author A',
     'https://forums.spacebattles.com/threads/overlord.456789/', 'spacebattles',
     7.5, 'binge', 'A summary', 'https://img.example/cover.jpg', 1,
     '2023-01-02 09:00:00'),
    (2, 'Branwen', 'Author B',
     'https://www.royalroad.com/fiction/21220', 'royalroad',
     -1, 'dropped', '', '', 0,
     '2023-02-03 10:00:00');

INSERT INTO series_sources (id, series_id, provider_name, source_url, priority,
                            is_primary, last_ok, last_fail, last_error,
                            consecutive_fails, disabled, created_at) VALUES
    (1, 1, 'spacebattles',
     'https://forums.spacebattles.com/threads/overlord.456789/', 0, 1,
     '2026-01-01 00:00:00', NULL, '', 0, 0, '2023-01-02 09:00:00'),
    (2, 1, 'sufficientvelocity',
     'https://forums.sufficientvelocity.com/threads/mirror.777/', 100, 0,
     NULL, '2026-01-02 00:00:00', 'boom', 3, 1, '2023-05-05 05:00:00');

INSERT INTO chapters (id, series_id, title, url, published_at, is_read, created_at,
                      preview_html, word_count, premium) VALUES
    (10, 1, 'One',  'https://forums.spacebattles.com/threads/overlord.456789/#post-111111',
     '2023-01-01 10:00:00', 0, '2023-01-02 09:05:00', '', 1500, 0),
    (11, 1, 'Two',  'https://forums.spacebattles.com/threads/overlord.456789/#post-222222',
     '2023-01-03 10:00:00', 1, '2023-01-02 09:06:00', '<p>pv</p>', 2200, 1),
    (12, 1, 'Three','https://forums.spacebattles.com/threads/overlord.456789/#post-333333',
     '2023-01-05 10:00:00', 1, '2023-01-02 09:07:00', '', 0, 0),
    (13, 2, 'R1',   'https://www.royalroad.com/fiction/21220/chapter/301',
     '2023-02-04 10:00:00', 0, '2023-02-03 10:01:00', '', 900, 0);

INSERT INTO chapter_images (id, chapter_id, url, data, content_type) VALUES
    (1, 10, 'https://img.example/pic-a.png', x'89504E470D0A1A0A', 'image/png'),
    (2, 10, 'https://img.example/pic-b.png', x'89504E470D0A1A0A', 'image/png');

INSERT INTO reading_progress (series_id, chapter_id, scroll_position, updated_at) VALUES
    (1, 11, 318.5, '2024-06-01 12:00:00');

INSERT INTO provider_configs (provider_name, cookie_data, username,
                              encrypted_password, login_tested, last_polled) VALUES
    ('questionablequesting', 'k=v; k2=v2', 'reader',
     'a104a104a104a104a104a104a104a104a104a104a104a104a104a104a104a104a104a104a104a104a104a104a104a104a104a104', 1,
     '2026-02-02 02:02:02');

INSERT INTO settings (key, value) VALUES
    ('archive_all', 'true'),
    ('reader_settings', '{\"font\":12}'),
    ('poll_interval:spacebattles', '10m'),
    ('mystery_key', 'mystery-value');

INSERT INTO api_tokens (id, user_id, token_hash, label, device_id,
                        created_at, last_used_at, expires_at, revoked_at) VALUES
    (1, 1, '$2b$10$tokentokentokentokentokentokentokentokentokentoken12',
     'phone', 'iPhone', '2025-01-01 00:00:00', '2025-06-01 00:00:00', NULL, NULL);
";

/// Asserts two secret strings are identical without printing either value.
fn assert_secret_eq(what: &str, target: &str, legacy: &str) {
    assert!(target == legacy, "{what} was not carried verbatim");
}

// ---------------------------------------------------------------------------
// the tests
// ---------------------------------------------------------------------------

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn every_table_carries_over_with_the_right_values() {
    let (store, _dir, _pg) = target_store().await;
    let blobs_dir = tempfile::tempdir().unwrap();
    let blobs = BlobStore::open(blobs_dir.path()).unwrap();
    let (legacy, _legacy_dir) = legacy_db(SCHEMA, FULL_SEED).await;
    let registry = builtin_registry();

    let report = import(&store, &blobs, &legacy, &import_options(), &registry)
        .await
        .unwrap();
    // Series, sources, chapters all counted. Sources: two stored rows plus
    // the synthesised primary for series 2 (it has no series_sources row).
    assert_eq!(report.entities["series"].rows_read, 2);
    assert_eq!(report.entities["chapters"].rows_read, 4);
    assert_eq!(report.entities["series_sources"].rows_read, 3);
    assert_eq!(report.entities["series_sources"].written, 3);

    // Works: kind, legacy ids, titles, author, summary.
    let work1 = store
        .sources()
        .by_provider_ext("spacebattles", "456789")
        .await
        .unwrap()
        .expect("primary source imported");
    let wid1 = wf_core::ids::WorkId(store.sources().work_of(work1.id).await.unwrap());
    let work = store.works().get(wid1).await.unwrap().unwrap();
    assert_eq!(work.kind, Kind::Text);
    assert_eq!(work.title, "Overlord");
    assert_eq!(work.author, "Author A");
    assert_eq!(work.description, "A summary");
    assert_eq!(work.legacy_kind.as_deref(), Some("series"));
    assert_eq!(work.legacy_id, Some(1));
    // created_at == legacy '2023-01-02 09:00:00' UTC.
    assert_eq!(
        work.created_at,
        Timestamp::parse_rfc3339("2023-01-02T09:00:00Z").unwrap()
    );

    // Library: status mapping, rating, archive policy, added_at.
    let lib = store.library().get(wid1).await.unwrap().unwrap();
    assert_eq!(lib.status.as_str(), "reading"); // legacy 'binge'
    assert!((lib.rating - 7.5).abs() < 1e-12);
    assert_eq!(lib.archive_policy.as_str(), "all"); // legacy archive flag
    assert_eq!(
        lib.added_at,
        Timestamp::parse_rfc3339("2023-01-02T09:00:00Z").unwrap()
    );
    // The legacy status is carried verbatim under a legacy settings key.
    assert_eq!(
        store
            .settings()
            .get("legacy:series:1:status")
            .await
            .unwrap()
            .as_deref(),
        Some("binge")
    );

    // Sources: primary and alternate with carried health state.
    let alt = store
        .sources()
        .by_provider_ext("sufficientvelocity", "777")
        .await
        .unwrap()
        .expect("alternate source imported");
    assert!(!alt.enabled, "disabled legacy source stays disabled");
    assert_eq!(alt.priority, 100);
    assert_eq!(alt.health.as_str(), "error"); // consecutive_fails > 0
    assert_eq!(alt.last_error, "boom");
    assert_eq!(alt.consecutive_failures, 3);
    // The alternate only ever failed: last_ok stays unset, the last attempt
    // is its last_fail.
    assert_eq!(alt.last_ok_at, None);
    assert_eq!(
        alt.last_polled_at,
        Some(Timestamp::parse_rfc3339("2026-01-02T00:00:00Z").unwrap())
    );
    assert_eq!(work1.priority, 0, "legacy primary priority carried");
    // The primary succeeded last: its last_ok is carried.
    assert_eq!(
        work1.last_ok_at,
        Some(Timestamp::parse_rfc3339("2026-01-01T00:00:00Z").unwrap())
    );
    assert_eq!(
        work1.last_polled_at,
        Some(Timestamp::parse_rfc3339("2026-01-01T00:00:00Z").unwrap())
    );
    assert_eq!(work1.health.as_str(), "ok");
    // The primary's listing last changed when the newest chapter the legacy
    // app recorded arrived (so the scheduler does not poll an active serial
    // as if it had been quiet since its source was created); an alternate
    // carries no chapters and has no change of its own.
    assert_eq!(
        work1.last_change_at,
        Some(Timestamp::parse_rfc3339("2023-01-02T09:07:00Z").unwrap())
    );
    assert_eq!(alt.last_change_at, None);

    // Chapters: identity, values, order, read flags, first_seen.
    let chapters = store.chapters().list_for_source(work1.id).await.unwrap();
    assert_eq!(chapters.len(), 3);
    assert_eq!(
        chapters[0].url.as_deref(),
        Some("https://forums.spacebattles.com/threads/overlord.456789/#post-111111")
    );
    assert_eq!(
        chapters[0].published_at,
        Some(Timestamp::parse_rfc3339("2023-01-01T10:00:00Z").unwrap())
    );
    assert_eq!(
        chapters[0].first_seen_at,
        Timestamp::parse_rfc3339("2023-01-02T09:05:00Z").unwrap()
    );
    assert_eq!(chapters[0].word_count, Some(1500));
    assert!(chapters[0].read_at.is_none());
    assert!(chapters[1].read_at.is_some());
    assert!(chapters[2].read_at.is_some());
    // Premium flag and preview carried in extras.
    assert_eq!(chapters[1].extras["premium"], serde_json::json!(true));
    assert_eq!(
        chapters[1].extras["preview_html"],
        serde_json::json!("<p>pv</p>")
    );
    // ords follow the legacy reading order (published_at ASC).
    assert!(chapters[0].ord < chapters[1].ord && chapters[1].ord < chapters[2].ord);
    // What the owner had not read is the serial's waiting arrival; the
    // chapters they read are backlog, like every chapter that predates a
    // carry-over.
    assert!(!chapters[0].is_backlog, "the unread one waits in the issue");
    assert!(chapters[1].is_backlog && chapters[2].is_backlog);
    assert_eq!(
        store.inbox().arrivals(50).await.unwrap().len(),
        1,
        "it is the serial's one arrival"
    );

    // Read-state counters: 2 read of 3 on series 1, the one unread an arrival.
    let lib = store.library().get(wid1).await.unwrap().unwrap();
    assert_eq!(lib.chapter_count, 3);
    assert_eq!(lib.new_unread_count, 1);
    assert_eq!(lib.unread_count, 1);
    assert_eq!(lib.read_count, 2);

    // Reading progress: the chapter the owner was in becomes the
    // continue-reading pointer. The legacy 318.5 was a pixel offset, so it
    // sets no fraction: it rides in extras, and the legacy timestamp is
    // when the (read) chapter was read.
    let progress_chapter = &chapters[1];
    assert!((progress_chapter.progress - 0.0).abs() < 1e-9);
    assert_eq!(
        progress_chapter.extras["legacy_scroll_px"],
        serde_json::json!(318.5)
    );
    assert_eq!(
        progress_chapter.progress_origin,
        Some(ProgressOrigin::Legacy)
    );
    assert_eq!(
        progress_chapter.progress_at,
        Some(Timestamp::parse_rfc3339("2024-06-01T12:00:00Z").unwrap())
    );
    assert_eq!(
        progress_chapter.read_at,
        Some(Timestamp::parse_rfc3339("2024-06-01T12:00:00Z").unwrap()),
        "a read progress chapter carries the legacy timestamp"
    );
    let lib = store.library().get(wid1).await.unwrap().unwrap();
    assert_eq!(lib.current_chapter_id, Some(progress_chapter.id));
    assert!((lib.current_progress - 0.0).abs() < 1e-9);
    assert_eq!(
        lib.last_read_at,
        Some(Timestamp::parse_rfc3339("2024-06-01T12:00:00Z").unwrap())
    );

    // Inline images went to the blob store, pointed at from pages rows.
    let pages = store.pages().list(chapters[0].id).await.unwrap();
    assert_eq!(pages.len(), 2);
    let legacy_image_key = image_key(&url::Url::parse("https://img.example/pic-a.png").unwrap());
    assert_eq!(
        pages[0].blob_key.as_deref(),
        Some(legacy_image_key.as_str())
    );
    assert_eq!(pages[0].content_type, "image/png");
    let stored = blobs
        .get(pages[0].blob_key.as_deref().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(stored, vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]);

    // Provider credentials carried verbatim.
    let config = store
        .providers()
        .get("questionablequesting")
        .await
        .unwrap()
        .unwrap();
    assert_secret_eq("cookie data", &config.cookies, "k=v; k2=v2");
    assert_eq!(config.username, "reader");
    assert_secret_eq(
        "encrypted password",
        &config.secret,
        "a104a104a104a104a104a104a104a104a104a104a104a104a104a104a104a104a104a104a104a104a104a104a104a104a104a104",
    );
    assert_eq!(config.options["login_tested"], serde_json::json!(true));

    // Second series: rating -1 stays unrated, dropped stays dropped.
    let rr = store
        .sources()
        .by_provider_ext("royalroad", "21220")
        .await
        .unwrap()
        .expect("royalroad source");
    let wid2 = wf_core::ids::WorkId(store.sources().work_of(rr.id).await.unwrap());
    let lib2 = store.library().get(wid2).await.unwrap().unwrap();
    assert!((lib2.rating - (-1.0)).abs() < 1e-12);
    assert_eq!(lib2.status.as_str(), "dropped");
    assert_eq!(lib2.archive_policy.as_str(), "none");

    let _ = BASE_SECS; // anchor documented for readers of this test
}

#[tokio::test]
async fn user_and_token_hashes_are_verbatim() {
    let (store, _dir, _pg) = target_store().await;
    let blobs_dir = tempfile::tempdir().unwrap();
    let blobs = BlobStore::open(blobs_dir.path()).unwrap();
    let (legacy, _legacy_dir) = legacy_db(SCHEMA, FULL_SEED).await;

    import(
        &store,
        &blobs,
        &legacy,
        &import_options(),
        &builtin_registry(),
    )
    .await
    .unwrap();

    let user = store.users().by_name("owner").await.unwrap().unwrap();
    assert_secret_eq(
        "password hash",
        &user.password_hash,
        "$2b$10$abcdefghijklmnopqrstuv",
    );

    let token = store
        .tokens()
        .by_hash("$2b$10$tokentokentokentokentokentokentokentokentokentoken12")
        .await
        .unwrap()
        .expect("token imported");
    assert_secret_eq(
        "token hash",
        &token.token_hash,
        "$2b$10$tokentokentokentokentokentokentokentokentokentoken12",
    );
    assert!(
        token.legacy_bcrypt.as_deref() == Some(token.token_hash.as_str()),
        "legacy_bcrypt must repeat the copied hash"
    );
    assert_eq!(token.label, "phone");
    assert_eq!(token.device_id, "iPhone");
    assert_eq!(
        token.created_at,
        Timestamp::parse_rfc3339("2025-01-01T00:00:00Z").unwrap()
    );
    assert_eq!(
        token.last_used_at,
        Some(Timestamp::parse_rfc3339("2025-06-01T00:00:00Z").unwrap())
    );
}

#[tokio::test]
async fn every_setting_survives() {
    let (store, _dir, _pg) = target_store().await;
    let blobs_dir = tempfile::tempdir().unwrap();
    let blobs = BlobStore::open(blobs_dir.path()).unwrap();
    let (legacy, _legacy_dir) = legacy_db(SCHEMA, FULL_SEED).await;

    import(
        &store,
        &blobs,
        &legacy,
        &import_options(),
        &builtin_registry(),
    )
    .await
    .unwrap();

    // Known keys keep their names; unknown keys land under the legacy prefix.
    let expected: Vec<(String, String)> = vec![
        ("archive_all".to_owned(), "true".to_owned()),
        ("reader_settings".to_owned(), "{\"font\":12}".to_owned()),
        (
            "poll_target_ms:spacebattles".to_owned(),
            "600000".to_owned(),
        ),
        ("legacy:mystery_key".to_owned(), "mystery-value".to_owned()),
        ("legacy:series:1:status".to_owned(), "binge".to_owned()),
        ("legacy:series:2:status".to_owned(), "dropped".to_owned()),
    ];
    let all = store.settings().list().await.unwrap();
    for (key, value) in &expected {
        assert!(
            all.iter().any(|(k, v)| k == key && v == value),
            "setting {key} missing or changed; target has {all:?}"
        );
    }
}

#[tokio::test]
async fn gzipped_content_is_decompressed_sanitised_and_stored() {
    let (store, _dir, _pg) = target_store().await;
    let blobs_dir = tempfile::tempdir().unwrap();
    let blobs = BlobStore::open(blobs_dir.path()).unwrap();
    let image_url = "https://img.example/inline.png";
    let html = format!(
        "<p>Hello <script>evil()</script>brave world <img src=\"{image_url}\" alt=\"x\"></p>"
    );
    // Bytes go in as hex blob literals: the legacy shape stores them inline.
    let gzipped = hex_blob(&gzip(&html));
    let seed = format!(
        "
        INSERT INTO users (id, username, password_hash) VALUES (1, 'owner', '$2b$10$x');
        INSERT INTO series (id, title, source_url, provider_name, created_at) VALUES
            (1, 'T', 'https://forums.spacebattles.com/threads/t.42/', 'spacebattles',
             '2023-01-02 09:00:00');
        INSERT INTO series_sources (series_id, provider_name, source_url, priority, is_primary)
            VALUES (1, 'spacebattles', 'https://forums.spacebattles.com/threads/t.42/', 0, 1);
        INSERT INTO chapters (id, series_id, title, url, created_at, content_html, content_compressed)
            VALUES (5, 1, 'C', 'https://forums.spacebattles.com/threads/t.42/#post-99',
                    '2023-01-02 09:00:00', x'{gzipped}', 1);
        INSERT INTO chapter_images (id, chapter_id, url, data, content_type)
            VALUES (1, 5, '{image_url}', x'89504E470D0A1A0A0000000D49484452', 'image/png');
        "
    );
    let (legacy, _dir2) = legacy_db(SCHEMA, &seed).await;

    let report = import(
        &store,
        &blobs,
        &legacy,
        &import_options(),
        &builtin_registry(),
    )
    .await
    .unwrap();
    assert!(report.total_unmapped() == 0, "{report:?}");
    assert_eq!(report.entities["chapter_content"].rows_read, 1);

    let source = store
        .sources()
        .by_provider_ext("spacebattles", "42")
        .await
        .unwrap()
        .unwrap();
    let chapters = store.chapters().list_for_source(source.id).await.unwrap();
    let chapter = &chapters[0];
    let key = chapter.content_key.as_deref().expect("content attached");
    let stored = blobs.get(key).unwrap().unwrap();
    let stored = String::from_utf8(stored).unwrap();
    // The sanitiser ran: script gone, text kept, image rewritten to /img/{key}.
    assert!(stored.contains("Hello"), "sanitised html: {stored}");
    assert!(stored.contains("brave world"), "sanitised html: {stored}");
    assert!(!stored.contains("script"), "sanitised html: {stored}");
    let expected_key = image_key(&url::Url::parse(image_url).unwrap());
    assert!(
        stored.contains(&format!("/img/{expected_key}")),
        "sanitised html: {stored}"
    );
    // The inline image bytes are stored under the same key the html points at.
    let image_bytes = blobs
        .get(&expected_key)
        .unwrap()
        .expect("image blob stored");
    assert_eq!(&image_bytes[..4], &[0x89, b'P', b'N', b'G']);
    // Word count derived from the sanitised body.
    assert!(chapter.word_count.is_some());
    // Verification agrees.
    let verification = verify(
        &store,
        Some(&blobs),
        &legacy,
        &import_options(),
        &builtin_registry(),
    )
    .await
    .unwrap();
    assert!(verification.is_clean(), "{:?}", verification.mismatches);
}

#[tokio::test]
async fn very_old_layout_imports() {
    let (store, _dir, _pg) = target_store().await;
    let blobs_dir = tempfile::tempdir().unwrap();
    let blobs = BlobStore::open(blobs_dir.path()).unwrap();
    // Old layout: no summary/image_url/archive/content/settings/comics/
    // tokens/sources; old 0..10 rating scheme with 0 = unrated.
    let seed = "
        INSERT INTO users (id, username, password_hash) VALUES (1, 'owner', '$2b$10$old');
        INSERT INTO series (id, title, author, source_url, provider_name, rating, status, created_at)
            VALUES (1, 'Ancient', 'A', 'https://forums.spacebattles.com/threads/ancient.1234/',
                    'spacebattles', 0, 'active', '2020-01-01 00:00:00');
        INSERT INTO chapters (id, series_id, title, url, published_at, is_read, created_at)
            VALUES (1, 1, 'Ch1', 'https://forums.spacebattles.com/threads/ancient.1234/#post-7',
                    '2020-01-02 00:00:00', 1, '2020-01-01 00:01:00');
        INSERT INTO provider_configs (provider_name, cookie_data, last_polled)
            VALUES ('spacebattles', 'old=1', '2021-01-01 00:00:00');
    ";
    let (legacy, _legacy_dir) = legacy_db(SCHEMA_OLD, seed).await;

    let report = import(
        &store,
        &blobs,
        &legacy,
        &import_options(),
        &builtin_registry(),
    )
    .await
    .unwrap();
    assert!(report.total_unmapped() == 0, "{report:?}");

    let source = store
        .sources()
        .by_provider_ext("spacebattles", "1234")
        .await
        .unwrap()
        .expect("primary source synthesised from series columns");
    let wid = wf_core::ids::WorkId(store.sources().work_of(source.id).await.unwrap());
    let work = store.works().get(wid).await.unwrap().unwrap();
    assert_eq!(work.description, "", "old layouts have no summary column");
    let lib = store.library().get(wid).await.unwrap().unwrap();
    assert!(
        (lib.rating - (-1.0)).abs() < 1e-12,
        "old rating 0 means unrated"
    );
    assert_eq!(lib.archive_policy.as_str(), "none", "no archive column");
    let chapters = store.chapters().list_for_source(source.id).await.unwrap();
    assert_eq!(chapters.len(), 1);
    assert!(chapters[0].read_at.is_some());
    assert_eq!(chapters[0].word_count, None, "no word_count column");

    // Provider config carried with the columns that exist.
    let config = store
        .providers()
        .get("spacebattles")
        .await
        .unwrap()
        .unwrap();
    assert_secret_eq("cookie data", &config.cookies, "old=1");
    assert_eq!(config.username, "", "no username column in the old layout");

    let verification = verify(
        &store,
        None,
        &legacy,
        &import_options(),
        &builtin_registry(),
    )
    .await
    .unwrap();
    assert!(verification.is_clean(), "{:?}", verification.mismatches);
}

#[tokio::test]
async fn unknown_provider_url_is_carried_and_reported() {
    let (store, _dir, _pg) = target_store().await;
    let blobs_dir = tempfile::tempdir().unwrap();
    let blobs = BlobStore::open(blobs_dir.path()).unwrap();
    let seed = "
        INSERT INTO users (id, username, password_hash) VALUES (1, 'owner', '$2b$10$x');
        INSERT INTO series (id, title, source_url, provider_name, created_at) VALUES
            (1, 'Obscure', 'https://obscure.example/story/9', 'obscuresite',
             '2023-01-02 09:00:00');
        INSERT INTO series_sources (series_id, provider_name, source_url, priority, is_primary)
            VALUES (1, 'obscuresite', 'https://obscure.example/story/9', 0, 1);
        INSERT INTO chapters (id, series_id, title, url, created_at)
            VALUES (1, 1, 'C', 'https://obscure.example/story/9/part-1', '2023-01-02 09:00:00');
    ";
    let (legacy, _legacy_dir) = legacy_db(SCHEMA, seed).await;

    let report = import(
        &store,
        &blobs,
        &legacy,
        &import_options(),
        &builtin_registry(),
    )
    .await
    .unwrap();

    // Carried: the legacy provider name and the raw URLs become identity.
    let source = store
        .sources()
        .by_provider_ext("obscuresite", "https://obscure.example/story/9")
        .await
        .unwrap()
        .expect("unknown provider source is carried, not dropped");
    let chapters = store.chapters().list_for_source(source.id).await.unwrap();
    assert_eq!(
        chapters.len(),
        1,
        "chapter carried under its raw URL as key"
    );
    assert_eq!(chapters[0].ch_key, "https://obscure.example/story/9/part-1");

    // Reported: a warning per unrecognised URL kind.
    let url_warnings = report
        .warnings
        .iter()
        .filter(|w| w.kind == wf_import::WarningKind::UnrecognisedUrl)
        .count();
    assert!(
        url_warnings >= 2,
        "expected source and chapter warnings, got {url_warnings}"
    );
}

/// A carried source was listed by the legacy app before this instance knew
/// it, and starts with the state that says so. Without it every engine's
/// first poll is a full listing: on the first switch, six hundred
/// `SpaceBattles` sources asked for their threadmarks pages inside a minute,
/// and each of those is a Cloudflare challenge.
#[tokio::test]
async fn a_carried_source_starts_as_already_listed() {
    let (store, _dir, _pg) = target_store().await;
    let blobs_dir = tempfile::tempdir().unwrap();
    let blobs = BlobStore::open(blobs_dir.path()).unwrap();
    let (legacy, _legacy_dir) = legacy_db(SCHEMA, FULL_SEED).await;
    import(
        &store,
        &blobs,
        &legacy,
        &import_options(),
        &builtin_registry(),
    )
    .await
    .unwrap();

    let works = store
        .library()
        .list(&LibraryQuery::default())
        .await
        .unwrap();
    assert_eq!(works.len(), 2);
    let mut seen = 0;
    for work in &works {
        let sources = store.sources().list_for_work(work.work_id).await.unwrap();
        assert!(!sources.is_empty(), "work {} has sources", work.work_id.0);
        for source in &sources {
            assert_eq!(
                source.list_state,
                wf_store::LIST_STATE_LISTED,
                "source {} (enabled: {}) starts as listed",
                source.id.0,
                source.enabled
            );
            seen += 1;
        }
    }
    assert_eq!(seen, 3, "the primary, the disabled mirror, and Royal Road");

    // …and the state is one every engine reads as "listed".
    let state: wf_engine::ListState = serde_json::from_str(wf_store::LIST_STATE_LISTED).unwrap();
    assert!(state.complete);
    assert!(
        state.validators.is_none(),
        "nothing is claimed about the feed"
    );
    assert!(state.newest_key.is_none());
}

#[tokio::test]
async fn duplicate_source_urls_are_deduplicated_and_reported() {
    let (store, _dir, _pg) = target_store().await;
    let blobs_dir = tempfile::tempdir().unwrap();
    let blobs = BlobStore::open(blobs_dir.path()).unwrap();
    // The old layout has no UNIQUE on series.source_url, so duplicates exist.
    let seed = "
        INSERT INTO users (id, username, password_hash) VALUES (1, 'owner', '$2b$10$x');
        INSERT INTO series (id, title, source_url, provider_name, created_at) VALUES
            (1, 'First', 'https://forums.spacebattles.com/threads/dup.500/', 'spacebattles',
             '2023-01-02 09:00:00'),
            (2, 'Second', 'https://forums.spacebattles.com/threads/dup.500/', 'spacebattles',
             '2023-01-03 09:00:00');
        INSERT INTO chapters (id, series_id, title, url, created_at) VALUES
            (1, 1, 'A', 'https://forums.spacebattles.com/threads/dup.500/#post-1', '2023-01-02 09:00:00'),
            (2, 2, 'B', 'https://forums.spacebattles.com/threads/dup.500/#post-2', '2023-01-03 09:00:00');
    ";
    let (legacy, _legacy_dir) = legacy_db(SCHEMA_OLD, seed).await;

    let report = import(
        &store,
        &blobs,
        &legacy,
        &import_options(),
        &builtin_registry(),
    )
    .await
    .unwrap();

    // One work; both series' chapters merged under its single source.
    let work_id = only_work(&store).await;
    let sources = store.sources().list_for_work(work_id).await.unwrap();
    assert_eq!(sources.len(), 1, "duplicate URL de-duplicated");
    let chapters = store
        .chapters()
        .list_for_source(sources[0].id)
        .await
        .unwrap();
    assert_eq!(chapters.len(), 2, "chapters of both series carried");

    let dupes = report
        .warnings
        .iter()
        .filter(|w| w.kind == wf_import::WarningKind::DuplicateSourceUrl)
        .count();
    assert!(dupes >= 1, "duplicate must be reported");
    assert_eq!(report.entities["series"].rows_read, 2);
    assert_eq!(report.entities["series"].written, 1);
    assert_eq!(report.entities["series"].already_present, 1);
}

#[tokio::test]
async fn comics_import_with_inline_page_bytes() {
    let (store, _dir, _pg) = target_store().await;
    let blobs_dir = tempfile::tempdir().unwrap();
    let blobs = BlobStore::open(blobs_dir.path()).unwrap();
    let page0_hex = hex_blob(&png_bytes(800, 1200));
    let page1_hex = hex_blob(&png_bytes(900, 1350));
    let page0 = png_bytes(800, 1200);
    let seed = format!(
        "
        INSERT INTO users (id, username, password_hash) VALUES (1, 'owner', '$2b$10$x');
        INSERT INTO comic_series (id, source_id, title, author, artist, description,
                                  cover_url, source_url, provider_name, status, genres,
                                  rating, created_at)
            VALUES (1, 't-uuid', 'Manga', 'Draw-er', 'Inker', 'desc', 'https://img.example/c.jpg',
                    'https://mangadex.org/title/t-uuid/manga', 'mangadex', 'active', 'action', 8.5,
                    '2024-01-01 00:00:00');
        INSERT INTO comic_chapters (id, series_id, source_id, title, chapter_num, volume_num,
                                    source_url, pages, is_read, downloaded, published_at, created_at)
            VALUES (100, 1, 'ch-1', 'First', '1', '', 'https://mangadex.org/chapter/ch-1',
                    2, 1, 1, '2024-01-02T00:00:00+00:00', '2024-01-03 00:00:00'),
                   (101, 1, 'ch-2', 'Second', '2', '', 'https://mangadex.org/chapter/ch-2',
                    3, 0, 0, '', '2024-01-04 00:00:00');
        INSERT INTO comic_pages (id, chapter_id, page_index, image_url, data, content_type, width, height)
            VALUES (1, 100, 0, 'https://mangadex.org/data/p0.png', x'{page0_hex}', '', 0, 0),
                   (2, 100, 1, 'https://mangadex.org/data/p1.png', x'{page1_hex}', 'image/png', 0, 0);
        INSERT INTO comic_reading_progress (series_id, chapter_id, page_index, updated_at)
            VALUES (1, 101, 1, '2024-06-01 00:00:00');
        "
    );
    let (legacy, _dir2) = legacy_db(SCHEMA, &seed).await;

    let report = import(
        &store,
        &blobs,
        &legacy,
        &import_options(),
        &builtin_registry(),
    )
    .await
    .unwrap();
    assert!(report.total_unmapped() == 0, "{report:?}");

    let source = store
        .sources()
        .by_provider_ext("mangadex", "t-uuid")
        .await
        .unwrap()
        .expect("comic source imported");
    let wid = wf_core::ids::WorkId(store.sources().work_of(source.id).await.unwrap());
    let work = store.works().get(wid).await.unwrap().unwrap();
    assert_eq!(work.kind, Kind::Comic);
    let lib = store.library().get(wid).await.unwrap().unwrap();
    assert!((lib.rating - 8.5).abs() < 1e-12);

    // Comic meta with no new-model slot is carried verbatim.
    let meta = store
        .settings()
        .get("legacy:comic_series:1")
        .await
        .unwrap()
        .unwrap();
    assert!(meta.contains("Inker") && meta.contains("action") && meta.contains("active"));

    let chapters = store.chapters().list_for_source(source.id).await.unwrap();
    assert_eq!(chapters.len(), 2);
    // Keys are the engine's chapter keys (the site chapter ids). Reading
    // order is (published_at, key) with the legacy NULLS-first behaviour, so
    // the chapter with no published_at comes first.
    assert_eq!(chapters[0].ch_key, "ch-2");
    assert_eq!(chapters[1].ch_key, "ch-1");
    // Read state: chapter 100 (ch-1) read.
    assert!(chapters[1].read_at.is_some());
    assert!(chapters[0].read_at.is_none());
    assert_eq!(chapters[1].extras["downloaded"], serde_json::json!(true));
    assert_eq!(chapters[0].page_count, Some(3));
    // Empty published_at parses to unset; RFC 3339 parses exactly.
    assert_eq!(chapters[0].published_at, None);
    assert_eq!(
        chapters[1].published_at,
        Some(Timestamp::parse_rfc3339("2024-01-02T00:00:00Z").unwrap())
    );

    // Pages: inline bytes stored, dimensions sniffed from the headers.
    let stored_pages = store.pages().list(chapters[1].id).await.unwrap();
    assert_eq!(stored_pages.len(), 2);
    assert_eq!(stored_pages[0].width, Some(800));
    assert_eq!(stored_pages[0].height, Some(1200));
    assert_eq!(stored_pages[1].width, Some(900));
    assert_eq!(stored_pages[0].content_type, "image/png");
    let got = blobs
        .get(stored_pages[0].blob_key.as_deref().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(got, page0);

    // Comic progress: page 1 of 3 -> fraction 1/3, origin legacy.
    assert!((chapters[0].progress - 1.0 / 3.0).abs() < 1e-9);
    assert_eq!(chapters[0].progress_origin, Some(ProgressOrigin::Legacy));

    let verification = verify(
        &store,
        Some(&blobs),
        &legacy,
        &import_options(),
        &builtin_registry(),
    )
    .await
    .unwrap();
    assert!(verification.is_clean(), "{:?}", verification.mismatches);
}

#[tokio::test]
async fn comic_pages_import_from_legacy_blob_files() {
    let (store, _dir, _pg) = target_store().await;
    let blobs_dir = tempfile::tempdir().unwrap();
    let blobs = BlobStore::open(blobs_dir.path()).unwrap();
    let seed = "
        INSERT INTO users (id, username, password_hash) VALUES (1, 'owner', '$2b$10$x');
        INSERT INTO comic_series (id, source_id, title, source_url, provider_name, created_at)
            VALUES (1, 't-uuid', 'Manga', 'https://mangadex.org/title/t-uuid/m', 'mangadex',
                    '2024-01-01 00:00:00');
        INSERT INTO comic_chapters (id, series_id, source_id, title, source_url, pages, created_at)
            VALUES (100, 1, 'ch-1', 'First', 'https://mangadex.org/chapter/ch-1', 3,
                    '2024-01-03 00:00:00');
        INSERT INTO comic_pages (id, chapter_id, page_index, image_url, data, content_type, width, height)
            VALUES (1, 100, 0, 'https://mangadex.org/data/p0.png', NULL, 'image/png', 0, 0),
                   (2, 100, 1, 'https://mangadex.org/data/p1.png', NULL, 'image/png', 11, 22),
                   (3, 100, 2, 'https://mangadex.org/data/p2.png', NULL, 'image/png', 0, 0);
    ";
    let (legacy, _legacy_dir) = legacy_db(SCHEMA, seed).await;

    // The legacy data root with two of the three page files.
    let root = tempfile::tempdir().unwrap();
    let chapter_dir = root.path().join("comic-page").join("100");
    std::fs::create_dir_all(&chapter_dir).unwrap();
    std::fs::write(chapter_dir.join("page-000000"), png_bytes(10, 20)).unwrap();
    std::fs::write(chapter_dir.join("page-000001"), png_bytes(30, 40)).unwrap();

    let options = Options {
        legacy_blob_root: Some(root.path().to_owned()),
        ..Default::default()
    };
    let report = import(&store, &blobs, &legacy, &options, &builtin_registry())
        .await
        .unwrap();

    let source = store
        .sources()
        .by_provider_ext("mangadex", "t-uuid")
        .await
        .unwrap()
        .unwrap();
    let chapters = store.chapters().list_for_source(source.id).await.unwrap();
    let pages = store.pages().list(chapters[0].id).await.unwrap();
    assert_eq!(pages.len(), 3);
    // Files became blobs; legacy dims win when present, otherwise sniffed.
    assert_eq!(pages[0].width, Some(10));
    assert_eq!(pages[1].width, Some(11), "legacy dims win over sniffed");
    assert_eq!(pages[2].state.as_str(), "pending");
    let missing = report
        .warnings
        .iter()
        .filter(|w| w.kind == wf_import::WarningKind::MissingBytes)
        .count();
    assert_eq!(missing, 1, "the file-less page is reported: {report:?}");

    // A run WITHOUT the legacy root leaves every page metadata-only. The
    // second target is plain SQLite: target_store() would re-take the
    // Postgres lock this test already holds (it is not re-entrant).
    let plain_dir = tempfile::tempdir().unwrap();
    let plain_store = Store::open_sqlite(plain_dir.path().join("w2.db"))
        .await
        .unwrap();
    plain_store.migrate().await.unwrap();
    let plain_blobs_dir = tempfile::tempdir().unwrap();
    let plain_blobs = BlobStore::open(plain_blobs_dir.path()).unwrap();
    let report2 = import(
        &plain_store,
        &plain_blobs,
        &legacy,
        &import_options(),
        &builtin_registry(),
    )
    .await
    .unwrap();
    let missing2 = report2
        .warnings
        .iter()
        .filter(|w| w.kind == wf_import::WarningKind::MissingBytes)
        .count();
    assert_eq!(missing2, 3);
}

#[tokio::test]
async fn second_run_writes_nothing() {
    let (store, _dir, _pg) = target_store().await;
    let blobs_dir = tempfile::tempdir().unwrap();
    let blobs = BlobStore::open(blobs_dir.path()).unwrap();
    let (legacy, _legacy_dir) = legacy_db(SCHEMA, FULL_SEED).await;
    let registry = builtin_registry();

    let first = import(&store, &blobs, &legacy, &import_options(), &registry)
        .await
        .unwrap();
    assert!(first.total_written() > 0);

    let before = [
        row_count(&store, "works").await,
        row_count(&store, "sources").await,
        row_count(&store, "chapters").await,
        row_count(&store, "pages").await,
        row_count(&store, "users").await,
        row_count(&store, "api_tokens").await,
        row_count(&store, "settings").await,
        row_count(&store, "provider_configs").await,
        row_count(&store, "library").await,
    ];

    let second = import(&store, &blobs, &legacy, &import_options(), &registry)
        .await
        .unwrap();
    assert_eq!(
        second.total_written(),
        0,
        "second run must write nothing: {second:?}"
    );
    let after = [
        row_count(&store, "works").await,
        row_count(&store, "sources").await,
        row_count(&store, "chapters").await,
        row_count(&store, "pages").await,
        row_count(&store, "users").await,
        row_count(&store, "api_tokens").await,
        row_count(&store, "settings").await,
        row_count(&store, "provider_configs").await,
        row_count(&store, "library").await,
    ];
    assert_eq!(before, after, "row counts changed on the second run");
    assert_eq!(
        second.total_already_present(),
        first.total_written(),
        "every row the first run wrote is already-present on the second"
    );
}

#[tokio::test]
async fn dry_run_writes_nothing() {
    let (store, _dir, _pg) = target_store().await;
    let blobs_dir = tempfile::tempdir().unwrap();
    let blobs = BlobStore::open(blobs_dir.path()).unwrap();
    let (legacy, _legacy_dir) = legacy_db(SCHEMA, FULL_SEED).await;

    let options = Options {
        dry_run: true,
        ..Default::default()
    };
    let report = import(&store, &blobs, &legacy, &options, &builtin_registry())
        .await
        .unwrap();
    assert!(report.dry_run);
    assert!(
        report.total_written() > 0,
        "dry run reports what it would do"
    );

    // Nothing landed.
    for table in [
        "works",
        "sources",
        "chapters",
        "users",
        "api_tokens",
        "settings",
        "blobs",
    ] {
        assert_eq!(
            row_count(&store, table).await,
            0,
            "{table} written on a dry run"
        );
    }

    // The real run imports exactly what the dry run predicted.
    let real = import(
        &store,
        &blobs,
        &legacy,
        &import_options(),
        &builtin_registry(),
    )
    .await
    .unwrap();
    assert_eq!(real.total_written(), report.total_written());
}

#[tokio::test]
async fn verification_reports_injected_mismatch() {
    let (store, _dir, _pg) = target_store().await;
    let blobs_dir = tempfile::tempdir().unwrap();
    let blobs = BlobStore::open(blobs_dir.path()).unwrap();
    let (legacy, _legacy_dir) = legacy_db(SCHEMA, FULL_SEED).await;

    import(
        &store,
        &blobs,
        &legacy,
        &import_options(),
        &builtin_registry(),
    )
    .await
    .unwrap();
    let clean = verify(
        &store,
        Some(&blobs),
        &legacy,
        &import_options(),
        &builtin_registry(),
    )
    .await
    .unwrap();
    assert!(
        clean.is_clean(),
        "expected a clean verification: {:?}",
        clean.mismatches
    );

    // Inject: mark one read chapter unread (the legacy DB says it is read).
    let source = store
        .sources()
        .by_provider_ext("spacebattles", "456789")
        .await
        .unwrap()
        .unwrap();
    let chapters = store.chapters().list_for_source(source.id).await.unwrap();
    let victim = chapters
        .iter()
        .find(|c| c.read_at.is_some())
        .expect("a read chapter exists");
    store
        .progress()
        .mark_unread(victim.id, Timestamp::now())
        .await
        .unwrap();

    let broken = verify(
        &store,
        Some(&blobs),
        &legacy,
        &import_options(),
        &builtin_registry(),
    )
    .await
    .unwrap();
    assert!(!broken.is_clean());
    assert!(
        broken
            .mismatches
            .iter()
            .any(|m| m.entity == "chapters" && m.detail.contains("read flag")),
        "expected a read-flag mismatch, got {:?}",
        broken.mismatches
    );
    assert!(
        broken
            .mismatches
            .iter()
            .any(|m| m.entity == "series" && m.detail.contains("unread_count")),
        "expected a per-series unread-count mismatch, got {:?}",
        broken.mismatches
    );
}

#[tokio::test]
async fn decompress_failure_is_reported_not_lost() {
    let (store, _dir, _pg) = target_store().await;
    let blobs_dir = tempfile::tempdir().unwrap();
    let blobs = BlobStore::open(blobs_dir.path()).unwrap();
    let seed = "
        INSERT INTO users (id, username, password_hash) VALUES (1, 'owner', '$2b$10$x');
        INSERT INTO series (id, title, source_url, provider_name, created_at) VALUES
            (1, 'T', 'https://forums.spacebattles.com/threads/t.42/', 'spacebattles',
             '2023-01-02 09:00:00');
        INSERT INTO chapters (id, series_id, title, url, created_at, content_html, content_compressed)
            VALUES (5, 1, 'C', 'https://forums.spacebattles.com/threads/t.42/#post-99',
                    '2023-01-02 09:00:00', x'0001020304', 1);
    ";
    let (legacy, _legacy_dir) = legacy_db(SCHEMA, seed).await;

    let report = import(
        &store,
        &blobs,
        &legacy,
        &import_options(),
        &builtin_registry(),
    )
    .await
    .unwrap();
    let failed = report
        .warnings
        .iter()
        .any(|w| w.kind == wf_import::WarningKind::DecompressFailed);
    assert!(failed, "corrupt gzip must be reported: {report:?}");
    // The raw bytes are still attached (lossily decoded), nothing lost.
    let source = store
        .sources()
        .by_provider_ext("spacebattles", "42")
        .await
        .unwrap()
        .unwrap();
    let chapters = store.chapters().list_for_source(source.id).await.unwrap();
    assert!(
        chapters[0].content_key.is_some(),
        "content carried despite the failure"
    );
}

// ---------------------------------------------------------------------------
// what a real legacy database taught (a copy of production)
// ---------------------------------------------------------------------------

/// The legacy app stored one chapter under several rows when a site offered
/// it under several addresses: a forum post as the thread-page address its
/// full listing recorded, and again as `posts/N/` when the feed poll saw it.
/// They are one chapter here, and it counts as read only when every row was.
#[tokio::test]
async fn a_chapter_stored_twice_is_one_chapter() {
    let (store, _dir, _pg) = target_store().await;
    let blobs_dir = tempfile::tempdir().unwrap();
    let blobs = BlobStore::open(blobs_dir.path()).unwrap();
    // Posts 10 and 20 exist twice. Post 20's second row was left unread.
    // Both of post 10's rows carry an archived body; only its second row
    // has a word count.
    let seed = "
        INSERT INTO users (id, username, password_hash) VALUES (1, 'owner', '$2b$10$x');
        INSERT INTO series (id, title, source_url, provider_name, created_at) VALUES
            (1, 'Twice', 'https://forums.spacebattles.com/threads/twice.42/', 'spacebattles',
             '2023-01-02 09:00:00');
        INSERT INTO series_sources (series_id, provider_name, source_url, priority, is_primary)
            VALUES (1, 'spacebattles', 'https://forums.spacebattles.com/threads/twice.42/', 0, 1);
        INSERT INTO chapters (id, series_id, title, url, published_at, is_read, created_at,
                              content_html, content_compressed, word_count) VALUES
            (1, 1, 'A', 'https://forums.spacebattles.com/threads/twice.42/#post-10',
                '2023-01-01 10:00:00', 1, '2023-01-02 09:00:00', x'3C703E66697273743C2F703E', 0, 0),
            (2, 1, 'A', 'https://forums.spacebattles.com/posts/10/',
                '2023-01-01 10:00:00', 1, '2023-06-01 09:00:00', x'3C703E7365636F6E643C2F703E', 0, 1400),
            (3, 1, 'B', 'https://forums.spacebattles.com/threads/twice.42/#post-20',
                '2023-01-02 10:00:00', 1, '2023-01-02 09:01:00', '', 0, 0),
            (4, 1, 'B', 'https://forums.spacebattles.com/posts/20/',
                '2023-01-02 10:00:00', 0, '2023-06-01 09:01:00', '', 0, 0),
            (5, 1, 'C', 'https://forums.spacebattles.com/threads/twice.42/#post-30',
                '2023-01-03 10:00:00', 0, '2023-01-02 09:02:00', '', 0, 900);
    ";
    let (legacy, _legacy_dir) = legacy_db(SCHEMA, seed).await;
    let registry = builtin_registry();

    let report = import(&store, &blobs, &legacy, &import_options(), &registry)
        .await
        .unwrap();
    assert!(report.total_unmapped() == 0, "{report:?}");

    // Five legacy rows, three chapters: two rows were merged, none lost.
    assert_eq!(report.entities["chapters"].rows_read, 5);
    assert_eq!(report.entities["chapters"].written, 3);
    assert_eq!(report.entities["chapters"].merged_duplicates, 2);
    assert_eq!(report.entities["chapter_content"].rows_read, 2);
    assert_eq!(report.entities["chapter_content"].written, 1);
    assert_eq!(report.entities["chapter_content"].merged_duplicates, 1);
    assert_eq!(report.total_merged_duplicates(), 3);

    let source = store
        .sources()
        .by_provider_ext("spacebattles", "42")
        .await
        .unwrap()
        .unwrap();
    let chapters = store.chapters().list_for_source(source.id).await.unwrap();
    let key = |chapter: &wf_store::Chapter| chapter.ch_key.clone();
    assert_eq!(
        chapters.iter().map(key).collect::<Vec<_>>(),
        vec!["10", "20", "30"],
        "one chapter per post, in reading order"
    );
    // The earliest row lends the chapter its address; a word count only the
    // later row had is still taken over.
    assert_eq!(
        chapters[0].url.as_deref(),
        Some("https://forums.spacebattles.com/threads/twice.42/#post-10")
    );
    assert_eq!(chapters[0].word_count, Some(1400));
    // Read only when every row was: post 20 keeps its place in the queue.
    assert!(chapters[0].read_at.is_some(), "both rows read");
    assert!(
        chapters[1].read_at.is_none(),
        "one row left unread: the owner still has it to read"
    );
    assert!(chapters[2].read_at.is_none());
    assert_eq!(chapters[1].word_count, None);

    // Of two archived copies the first is kept, and stays the kept one.
    let first_key = chapters[0].content_key.clone();
    assert!(first_key.is_some(), "content attached");
    let stored = blobs.get(first_key.as_deref().unwrap()).unwrap().unwrap();
    assert_eq!(stored, b"<p>first</p>");

    let lib = store
        .library()
        .get(wf_core::ids::WorkId(
            store.sources().work_of(source.id).await.unwrap(),
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(lib.chapter_count, 3);
    assert_eq!(lib.read_count, 1);
    assert_eq!(lib.unread_count, 2);
    // A legacy read flag is no date: the import does not claim the owner
    // read it today.
    assert_eq!(lib.last_read_at, None);

    let verification = verify(&store, Some(&blobs), &legacy, &import_options(), &registry)
        .await
        .unwrap();
    assert!(verification.is_clean(), "{:?}", verification.mismatches);
    assert_eq!(verification.compared["merged_duplicates"], 2);
    assert_eq!(verification.compared["chapter_pairs"], 3);

    // A second run changes nothing — the kept body included.
    let again = import(&store, &blobs, &legacy, &import_options(), &registry)
        .await
        .unwrap();
    assert_eq!(again.total_written(), 0, "{again:?}");
    let after = store.chapters().list_for_source(source.id).await.unwrap();
    assert_eq!(after[0].content_key, first_key);

    // A dry run over the imported target plans nothing.
    let options = wf_import::Options {
        dry_run: true,
        ..import_options()
    };
    let dry = import(&store, &blobs, &legacy, &options, &registry)
        .await
        .unwrap();
    assert_eq!(dry.total_written(), 0, "{dry:?}");
    assert_eq!(dry.entities["chapters"].already_present, 3);
    assert_eq!(dry.entities["chapter_content"].already_present, 1);
}

/// The legacy reader saved a pixel offset into the chapter, not a fraction
/// of it. It is carried as what it is and never becomes progress, and a
/// progress row on an unread chapter does not read the chapter.
#[tokio::test]
async fn a_pixel_offset_is_carried_not_turned_into_progress() {
    let (store, _dir, _pg) = target_store().await;
    let blobs_dir = tempfile::tempdir().unwrap();
    let blobs = BlobStore::open(blobs_dir.path()).unwrap();
    let seed = "
        INSERT INTO users (id, username, password_hash) VALUES (1, 'owner', '$2b$10$x');
        INSERT INTO series (id, title, source_url, provider_name, created_at) VALUES
            (1, 'Mid', 'https://www.royalroad.com/fiction/9', 'royalroad',
             '2023-01-02 09:00:00');
        INSERT INTO chapters (id, series_id, title, url, published_at, is_read, created_at) VALUES
            (1, 1, 'One', 'https://www.royalroad.com/fiction/9/chapter/101', '2023-01-01 10:00:00', 0, '2023-01-02 09:00:00'),
            (2, 1, 'Two', 'https://www.royalroad.com/fiction/9/chapter/102', '2023-01-02 10:00:00', 0, '2023-01-02 09:00:00');
        INSERT INTO reading_progress (series_id, chapter_id, scroll_position, updated_at) VALUES
            (1, 2, 14738.5, '2024-06-01 12:00:00');
    ";
    let (legacy, _legacy_dir) = legacy_db(SCHEMA, seed).await;
    let registry = builtin_registry();

    let report = import(&store, &blobs, &legacy, &import_options(), &registry)
        .await
        .unwrap();
    assert_eq!(report.total_unmapped(), 0, "{report:?}");

    let source = store
        .sources()
        .by_provider_ext("royalroad", "9")
        .await
        .unwrap()
        .unwrap();
    let chapters = store.chapters().list_for_source(source.id).await.unwrap();
    assert_eq!(chapters.len(), 2);
    assert!(chapters.iter().all(|c| c.read_at.is_none()), "nothing read");
    let mid = &chapters[1];
    assert!(
        mid.progress == 0.0,
        "pixels are not a fraction: {}",
        mid.progress
    );
    assert_eq!(mid.extras["legacy_scroll_px"], serde_json::json!(14738.5));
    assert_eq!(mid.progress_origin, Some(ProgressOrigin::Legacy));
    assert_eq!(
        mid.progress_at,
        Some(Timestamp::parse_rfc3339("2024-06-01T12:00:00Z").unwrap())
    );
    assert!(chapters[0].extras.get("legacy_scroll_px").is_none());

    // The row's real value: which chapter the owner was in.
    let wid = wf_core::ids::WorkId(store.sources().work_of(source.id).await.unwrap());
    let lib = store.library().get(wid).await.unwrap().unwrap();
    assert_eq!(lib.current_chapter_id, Some(mid.id));
    assert!((lib.current_progress - 0.0).abs() < 1e-9);
    assert_eq!(lib.unread_count, 2);
    assert_eq!(lib.last_read_at, None, "nothing here says when they read");
    let verification = verify(&store, Some(&blobs), &legacy, &import_options(), &registry)
        .await
        .unwrap();
    assert!(verification.is_clean(), "{:?}", verification.mismatches);
}

/// The legacy per-engine poll interval was a Go duration under another
/// name; it becomes the new engine's poll target, in milliseconds.
#[test]
fn legacy_poll_intervals_become_poll_targets() {
    use wf_import::mapped_setting as map;
    assert_eq!(
        map("poll_interval:spacebattles", "10m"),
        (
            "poll_target_ms:spacebattles".to_owned(),
            "600000".to_owned()
        )
    );
    assert_eq!(map("poll_interval:ao3", "1h30m").1, "5400000".to_owned());
    assert_eq!(map("poll_interval:x", "2.5h").1, "9000000".to_owned());
    assert_eq!(map("poll_interval:x", "300ms").1, "300".to_owned());
    assert_eq!(map("poll_interval:x", "90s").1, "90000".to_owned());
    // Empty meant "the engine's default"; unreadable is not a duration.
    // Both travel under the legacy prefix instead of becoming a target.
    assert_eq!(
        map("poll_interval:x", ""),
        ("legacy:poll_interval:x".to_owned(), String::new())
    );
    assert_eq!(
        map("poll_interval:x", "soon"),
        ("legacy:poll_interval:x".to_owned(), "soon".to_owned())
    );
    assert_eq!(
        map("poll_interval:x", "-5m"),
        ("legacy:poll_interval:x".to_owned(), "-5m".to_owned())
    );
    assert_eq!(
        wf_import::parse_go_duration("1500us"),
        None,
        "not a whole millisecond"
    );
    assert_eq!(wf_import::parse_go_duration("0"), None, "Go wants a unit");
    // The other settings keep their name, or get the legacy prefix.
    assert_eq!(
        map("archive_all", "true"),
        ("archive_all".to_owned(), "true".to_owned())
    );
    assert_eq!(
        map("reader_settings", "{}"),
        ("reader_settings".to_owned(), "{}".to_owned())
    );
    assert_eq!(
        map("mystery_key", "v"),
        ("legacy:mystery_key".to_owned(), "v".to_owned())
    );
}

// ---------------------------------------------------------------------------
// the Postgres legacy reader (runs when WFP_TEST_PG may create a database)
// ---------------------------------------------------------------------------

/// The legacy schema above, with the same rows written for Postgres.
const PG_SEED: &str = "
INSERT INTO users (id, username, password_hash) VALUES (1, 'owner', '$2b$10$abc');
INSERT INTO series (id, title, author, source_url, provider_name, rating, status, summary,
                    image_url, archive, created_at) VALUES
    (1, 'Overlord', 'Author A', 'https://forums.spacebattles.com/threads/overlord.456789/',
     'spacebattles', 7.5, 'binge', 'A summary', 'https://img.example/cover.jpg', TRUE,
     '2023-01-02 09:00:00+00'),
    (2, 'RR', 'Author B', 'https://www.royalroad.com/fiction/21220', 'royalroad',
     -1, 'dropped', '', '', FALSE, '2023-02-03 10:00:00+00');
INSERT INTO series_sources (id, series_id, provider_name, source_url, priority, is_primary,
                            last_ok, last_fail, last_error, consecutive_fails, disabled,
                            created_at) VALUES
    (1, 1, 'spacebattles', 'https://forums.spacebattles.com/threads/overlord.456789/', 0, TRUE,
     '2026-01-01 00:00:00+00', NULL, '', 0, FALSE, '2023-01-02 09:00:00+00');
INSERT INTO chapters (id, series_id, title, url, published_at, is_read, preview_html,
                      content_html, content_compressed, word_count, premium, created_at) VALUES
    (10, 1, 'One', 'https://forums.spacebattles.com/threads/overlord.456789/#post-111111',
     '2023-01-01 10:00:00+00', FALSE, '<p>pv</p>', {BODY}, TRUE, 1500, TRUE,
     '2023-01-02 09:05:00+00'),
    (11, 1, 'One', 'https://forums.spacebattles.com/posts/111111/',
     '2023-01-01 10:00:00+00', FALSE, '', '', FALSE, 0, FALSE, '2023-06-01 09:05:00+00'),
    (12, 1, 'Two', 'https://forums.spacebattles.com/threads/overlord.456789/#post-222222',
     NULL, TRUE, '', '', FALSE, 0, FALSE, '2023-01-02 09:06:00+00'),
    (13, 2, 'R1', 'https://www.royalroad.com/fiction/21220/chapter/301',
     '2023-02-04 10:00:00+00', TRUE, '', '', FALSE, 900, FALSE, '2023-02-03 10:01:00+00');
INSERT INTO chapter_images (id, chapter_id, url, data, content_type) VALUES
    (1, 10, 'https://img.example/pic-a.png', {IMAGE}, 'image/png');
INSERT INTO reading_progress (series_id, chapter_id, scroll_position, updated_at) VALUES
    (1, 12, 14738.5, '2024-06-01 12:00:00+00');
INSERT INTO provider_configs (provider_name, cookie_data, username, encrypted_password,
                              login_tested, last_polled) VALUES
    ('questionablequesting', 'k=v', 'reader', 'aabb', TRUE, '2026-02-02 02:02:02+00');
INSERT INTO settings (key, value) VALUES
    ('archive_all', 'true'), ('poll_interval:spacebattles', '10m');
INSERT INTO api_tokens (id, user_id, token_hash, label, device_id, created_at, last_used_at,
                        expires_at, revoked_at) VALUES
    (1, 1, '$2b$10$token', 'phone', 'iPhone', '2025-01-01 00:00:00+00',
     '2025-06-01 00:00:00+00', NULL, NULL);
";

/// … and for SQLite.
const SQLITE_SEED: &str = "
INSERT INTO users (id, username, password_hash) VALUES (1, 'owner', '$2b$10$abc');
INSERT INTO series (id, title, author, source_url, provider_name, rating, status, summary,
                    image_url, archive, created_at) VALUES
    (1, 'Overlord', 'Author A', 'https://forums.spacebattles.com/threads/overlord.456789/',
     'spacebattles', 7.5, 'binge', 'A summary', 'https://img.example/cover.jpg', 1,
     '2023-01-02 09:00:00'),
    (2, 'RR', 'Author B', 'https://www.royalroad.com/fiction/21220', 'royalroad',
     -1, 'dropped', '', '', 0, '2023-02-03 10:00:00');
INSERT INTO series_sources (id, series_id, provider_name, source_url, priority, is_primary,
                            last_ok, last_fail, last_error, consecutive_fails, disabled,
                            created_at) VALUES
    (1, 1, 'spacebattles', 'https://forums.spacebattles.com/threads/overlord.456789/', 0, 1,
     '2026-01-01 00:00:00', NULL, '', 0, 0, '2023-01-02 09:00:00');
INSERT INTO chapters (id, series_id, title, url, published_at, is_read, preview_html,
                      content_html, content_compressed, word_count, premium, created_at) VALUES
    (10, 1, 'One', 'https://forums.spacebattles.com/threads/overlord.456789/#post-111111',
     '2023-01-01 10:00:00', 0, '<p>pv</p>', {BODY}, 1, 1500, 1, '2023-01-02 09:05:00'),
    (11, 1, 'One', 'https://forums.spacebattles.com/posts/111111/',
     '2023-01-01 10:00:00', 0, '', '', 0, 0, 0, '2023-06-01 09:05:00'),
    (12, 1, 'Two', 'https://forums.spacebattles.com/threads/overlord.456789/#post-222222',
     NULL, 1, '', '', 0, 0, 0, '2023-01-02 09:06:00'),
    (13, 2, 'R1', 'https://www.royalroad.com/fiction/21220/chapter/301',
     '2023-02-04 10:00:00', 1, '', '', 0, 900, 0, '2023-02-03 10:01:00');
INSERT INTO chapter_images (id, chapter_id, url, data, content_type) VALUES
    (1, 10, 'https://img.example/pic-a.png', {IMAGE}, 'image/png');
INSERT INTO reading_progress (series_id, chapter_id, scroll_position, updated_at) VALUES
    (1, 12, 14738.5, '2024-06-01 12:00:00');
INSERT INTO provider_configs (provider_name, cookie_data, username, encrypted_password,
                              login_tested, last_polled) VALUES
    ('questionablequesting', 'k=v', 'reader', 'aabb', 1, '2026-02-02 02:02:02');
INSERT INTO settings (key, value) VALUES
    ('archive_all', 'true'), ('poll_interval:spacebattles', '10m');
INSERT INTO api_tokens (id, user_id, token_hash, label, device_id, created_at, last_used_at,
                        expires_at, revoked_at) VALUES
    (1, 1, '$2b$10$token', 'phone', 'iPhone', '2025-01-01 00:00:00',
     '2025-06-01 00:00:00', NULL, NULL);
";

/// The Postgres reader sees exactly what the SQLite one sees on the same
/// rows, and an import driven by it reconciles. Runs when `WFP_TEST_PG`
/// points at a server where this test may create a throwaway database.
#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn the_postgres_reader_sees_what_the_sqlite_one_sees() {
    let Ok(base) = std::env::var("WFP_TEST_PG") else {
        eprintln!("WFP_TEST_PG is not set: the Postgres legacy reader was not exercised");
        return;
    };
    let base = base.trim().to_owned();
    let (head, _) = base
        .rsplit_once('/')
        .expect("WFP_TEST_PG has a database name");
    let name = "wfp_import_legacy_reader_test";
    let admin = sqlx::PgPool::connect(&format!("{head}/postgres"))
        .await
        .expect("connect to the test server's maintenance database");
    for statement in [
        format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)"),
        format!("CREATE DATABASE {name}"),
    ] {
        // Without the right to create a database there is nothing to test.
        if sqlx::query(sqlx::AssertSqlSafe(statement))
            .execute(&admin)
            .await
            .is_err()
        {
            eprintln!("cannot create a database on the WFP_TEST_PG server: skipped");
            admin.close().await;
            return;
        }
    }
    admin.close().await;

    let body = gzip("<p>body</p>");
    let image: [u8; 4] = [0x89, 0x50, 0x4E, 0x47];
    let fill = |seed: &str, blob: &dyn Fn(&[u8]) -> String| {
        seed.replace("{BODY}", &blob(&body))
            .replace("{IMAGE}", &blob(&image))
    };

    // The legacy Postgres schema, verbatim from the Go program.
    let legacy_url = format!("{head}/{name}");
    let pool = sqlx::PgPool::connect(&legacy_url).await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(
        include_str!("fixtures/legacy/schema.pg.sql").to_owned(),
    ))
    .execute(&pool)
    .await
    .expect("the legacy Postgres schema loads");
    sqlx::raw_sql(sqlx::AssertSqlSafe(fill(PG_SEED, &|bytes| {
        format!("'\\x{}'", hex_blob(bytes))
    })))
    .execute(&pool)
    .await
    .expect("the Postgres seed loads");
    pool.close().await;

    let sqlite_body = format!("x'{}'", hex_blob(&body));
    let sqlite_image = format!("x'{}'", hex_blob(&image));
    let sqlite_seed = SQLITE_SEED
        .replace("{BODY}", &sqlite_body)
        .replace("{IMAGE}", &sqlite_image);
    let (sqlite, _dir) = legacy_db(SCHEMA, &sqlite_seed).await;

    let from_postgres = wf_import::legacy::read_snapshot(&LegacyDb::Postgres(legacy_url.clone()))
        .await
        .unwrap();
    let from_sqlite = wf_import::legacy::read_snapshot(&sqlite).await.unwrap();
    assert_eq!(
        from_postgres.layout.has_comics,
        from_sqlite.layout.has_comics
    );
    assert_eq!(from_postgres.users, from_sqlite.users);
    assert_eq!(from_postgres.series, from_sqlite.series);
    assert_eq!(from_postgres.series_sources, from_sqlite.series_sources);
    assert_eq!(from_postgres.chapters, from_sqlite.chapters);
    assert_eq!(from_postgres.chapter_bodies, from_sqlite.chapter_bodies);
    assert_eq!(from_postgres.chapter_images, from_sqlite.chapter_images);
    assert_eq!(from_postgres.reading_progress, from_sqlite.reading_progress);
    assert_eq!(from_postgres.provider_configs, from_sqlite.provider_configs);
    assert_eq!(from_postgres.settings, from_sqlite.settings);
    assert_eq!(from_postgres.api_tokens, from_sqlite.api_tokens);

    // An import driven by the Postgres reader carries and reconciles.
    let target_dir = tempfile::tempdir().unwrap();
    let store = Store::open_sqlite(target_dir.path().join("target.db"))
        .await
        .unwrap();
    store.migrate().await.unwrap();
    let blobs_dir = tempfile::tempdir().unwrap();
    let blobs = BlobStore::open(blobs_dir.path()).unwrap();
    let legacy = LegacyDb::Postgres(legacy_url.clone());
    let registry = builtin_registry();
    let report = import(&store, &blobs, &legacy, &import_options(), &registry)
        .await
        .unwrap();
    assert_eq!(report.total_unmapped(), 0, "{report:?}");
    assert_eq!(report.legacy_backend, "postgres");
    assert_eq!(report.entities["chapters"].merged_duplicates, 1);
    let verification = verify(&store, Some(&blobs), &legacy, &import_options(), &registry)
        .await
        .unwrap();
    assert!(verification.is_clean(), "{:?}", verification.mismatches);
    let target = store
        .settings()
        .get("poll_target_ms:spacebattles")
        .await
        .unwrap();
    assert_eq!(target.as_deref(), Some("600000"));
    store.close().await;

    let admin = sqlx::PgPool::connect(&format!("{head}/postgres"))
        .await
        .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP DATABASE IF EXISTS {name} WITH (FORCE)"
    )))
    .execute(&admin)
    .await
    .unwrap();
    admin.close().await;
}

// ---------------------------------------------------------------------------
// schema fixture vs the Go binary (ignored; needs WFP_IMPORT_GO_BIN)
// ---------------------------------------------------------------------------

/// Normalises schema SQL so dumps from different runs compare equal.
fn normalise(sql: &str) -> String {
    sql.lines()
        .filter(|line| !line.trim_start().starts_with("--"))
        .collect::<Vec<_>>()
        .join("\n")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// A fresh database created by the Go binary contains exactly the schema
/// committed under `fixtures/legacy/schema.sql`.
#[test]
#[ignore = "needs WFP_IMPORT_GO_BIN (path to the Go webfictionpoller binary)"]
fn legacy_schema_matches_go_binary() {
    let Some(binary) = std::env::var("WFP_IMPORT_GO_BIN")
        .ok()
        .filter(|p| !p.trim().is_empty())
        .map(PathBuf::from)
    else {
        panic!("set WFP_IMPORT_GO_BIN to the Go webfictionpoller binary");
    };
    let run_dir = tempfile::tempdir().unwrap();
    let db_path = run_dir.path().join("data.db");
    let mut command = std::process::Command::new(&binary);
    command
        .env("DB_PATH", &db_path)
        .env("LOG_DIR", run_dir.path().join("logs"))
        .env("SECRET_KEY_PATH", run_dir.path().join("secret.key"))
        .env("ADDR", "127.0.0.1:19193")
        .env("PROVIDERS_DIR", run_dir.path().join("providers"))
        .env("STORAGE_BACKEND", "fs")
        .env("STORAGE_FS_ROOT", run_dir.path().join("blobs"))
        .env("COOKIE_SECURE", "false");
    // No network: prefer bwrap; otherwise send proxy traffic to a closed port.
    let bwrap = which("bwrap");
    let mut child = match bwrap {
        Some(path) => {
            let mut cmd = std::process::Command::new(path);
            cmd.arg("--unshare-net")
                .arg("--dev-bind")
                .arg("/")
                .arg("/")
                .arg(&binary);
            cmd.env("DB_PATH", &db_path)
                .env("LOG_DIR", run_dir.path().join("logs"))
                .env("SECRET_KEY_PATH", run_dir.path().join("secret.key"))
                .env("ADDR", "127.0.0.1:19193")
                .env("PROVIDERS_DIR", run_dir.path().join("providers"))
                .env("STORAGE_BACKEND", "fs")
                .env("STORAGE_FS_ROOT", run_dir.path().join("blobs"))
                .env("COOKIE_SECURE", "false");
            cmd.stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .expect("spawn bwrap")
        }
        None => command
            .env("HTTP_PROXY", "http://127.0.0.1:1")
            .env("HTTPS_PROXY", "http://127.0.0.1:1")
            .env("ALL_PROXY", "http://127.0.0.1:1")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn go binary"),
    };

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let schema = rt.block_on(async {
        let url = format!("sqlite://{}?mode=ro", db_path.display());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        loop {
            if std::time::Instant::now() > deadline {
                let _ = child.kill();
                panic!("the Go binary did not create its database in time");
            }
            if let Ok(pool) = sqlx::sqlite::SqlitePool::connect(&url).await {
                let rows: Vec<(String,)> = sqlx::query_as(
                    "SELECT COALESCE(sql, '') FROM sqlite_master \
                     WHERE sql IS NOT NULL AND name NOT LIKE 'sqlite_%' \
                     ORDER BY rowid",
                )
                .fetch_all(&pool)
                .await
                .unwrap_or_default();
                if rows.len() >= 20 {
                    pool.close().await;
                    return rows
                        .into_iter()
                        .map(|(sql,)| format!("{sql};"))
                        .collect::<Vec<_>>()
                        .join("\n");
                }
                pool.close().await;
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
    });
    child.kill().ok();
    child.wait().ok();

    let fixture = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/legacy/schema.sql"),
    )
    .expect("read committed fixture");
    assert_eq!(
        normalise(&schema),
        normalise(&fixture),
        "the Go binary's schema drifted from the committed fixture"
    );
}

/// Minimal `which` (the schema check must not require external crates).
fn which(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
}
