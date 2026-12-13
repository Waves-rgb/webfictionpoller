//! Schema parity: both backends must expose the same tables and columns,
//! modulo documented dialect-specific extras.

use super::common::test_store;
use sqlx::Row;
use std::collections::{BTreeMap, BTreeSet};

use crate::Store;

/// Tables that exist on exactly one backend by design:
/// - SQLite: FTS5 shadow/index tables (real names `library_fts%`).
/// - Postgres: none (its extra `search_tsv` column is filtered below).
fn sqlite_only_table(name: &str) -> bool {
    name.starts_with("library_fts") || name.starts_with("sqlite_") || name == "_sqlx_migrations"
}

async fn sqlite_schema(pool: &sqlx::SqlitePool) -> BTreeMap<String, BTreeSet<String>> {
    let mut out = BTreeMap::new();
    let tables = sqlx::query("SELECT name FROM sqlite_master WHERE type = 'table'")
        .fetch_all(pool)
        .await
        .unwrap();
    for t in &tables {
        let name: String = t.try_get("name").unwrap();
        if sqlite_only_table(&name) {
            continue;
        }
        let cols = sqlx::query(sqlx::AssertSqlSafe(format!("PRAGMA table_xinfo({name})")))
            .fetch_all(pool)
            .await
            .unwrap();
        let mut set = BTreeSet::new();
        for c in &cols {
            set.insert(c.try_get::<String, _>("name").unwrap());
        }
        out.insert(name, set);
    }
    out
}

async fn pg_schema(pool: &sqlx::PgPool) -> BTreeMap<String, BTreeSet<String>> {
    let mut out = BTreeMap::new();
    let tables = sqlx::query(
        "SELECT table_name FROM information_schema.tables \
         WHERE table_schema = 'public' AND table_type = 'BASE TABLE' \
         AND table_name <> '_sqlx_migrations'",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    for t in &tables {
        let name: String = t.try_get("table_name").unwrap();
        let cols = sqlx::query(
            "SELECT column_name FROM information_schema.columns \
             WHERE table_schema = 'public' AND table_name = $1",
        )
        .bind(&name)
        .fetch_all(pool)
        .await
        .unwrap();
        let mut set = BTreeSet::new();
        for c in &cols {
            set.insert(c.try_get::<String, _>("column_name").unwrap());
        }
        set.remove("search_tsv"); // Postgres-only generated search column
        out.insert(name, set);
    }
    out
}

#[tokio::test]
async fn migrations_apply_and_reapply() {
    let t = test_store().await;
    // Migrate ran at open; applying again must be a no-op.
    t.store.migrate().await.unwrap();
}

#[tokio::test]
async fn backends_expose_the_same_schema() {
    let t = test_store().await;
    let expected_tables: BTreeSet<&str> = [
        "users",
        "works",
        "sources",
        "chapters",
        "pages",
        "library",
        "covers",
        "data_versions",
        "jobs",
        "events",
        "sync_accounts",
        "sync_links",
        "sessions",
        "api_tokens",
        "provider_configs",
        "settings",
        "blobs",
    ]
    .into_iter()
    .collect();

    let schema = match &t.store {
        Store::Sqlite(pool) => sqlite_schema(pool).await,
        Store::Postgres(pool) => pg_schema(pool).await,
    };

    let present: BTreeSet<&str> = schema.keys().map(String::as_str).collect();
    assert_eq!(present, expected_tables, "table set mismatch");

    // Spot-check column parity against the DESIGN §6 model for the hottest
    // tables; the cross-backend equality is asserted in the dedicated dual
    // run of this suite (see tests/README note in the final report).
    let chapters = schema.get("chapters").unwrap();
    for col in [
        "id",
        "source_id",
        "ch_key",
        "url",
        "title",
        "ch_number",
        "volume",
        "published_at",
        "word_count",
        "page_count",
        "ord",
        "progress",
        "progress_at",
        "read_at",
        "progress_origin",
        "content_key",
        "content_hash",
        "content_at",
        "content_error",
        "extras",
        "first_seen_at",
        "is_backlog",
    ] {
        assert!(chapters.contains(col), "chapters missing column {col}");
    }
    let library = schema.get("library").unwrap();
    for col in [
        "work_id",
        "status",
        "rating",
        "notes",
        "archive_policy",
        "pinned",
        "added_at",
        "last_read_at",
        "current_chapter_id",
        "current_progress",
        "chapter_count",
        "unread_count",
        "new_unread_count",
        "read_count",
        "last_update_at",
        "updated_at",
        "dropped_at",
    ] {
        assert!(library.contains(col), "library missing column {col}");
    }
}
