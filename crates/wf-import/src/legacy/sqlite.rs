//! Legacy SQLite reader (a file path, opened read-only).
//!
//! Column detection goes through `pragma_table_info`; the read queries then
//! select exactly the columns that exist (built from this module's own
//! fixed whitelist, never from input), so absent columns degrade to their
//! defaults without per-row probes. Every table is read in keyset batches.
//! Timestamps are parsed by [`crate::legacy::time::parse_sqlite_timestamp`].

use std::collections::HashSet;
use std::path::Path;
use std::time::Duration;

use sqlx::Row;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePool, SqlitePoolOptions, SqliteRow};
use wf_core::time::Timestamp;
use wf_core::{Error, Result};

use super::time::{parse_comic_timestamp, parse_sqlite_timestamp};
use super::{
    LegacyApiToken, LegacyChapter, LegacyChapterBody, LegacyChapterImage, LegacyComicChapter,
    LegacyComicPage, LegacyComicProgress, LegacyComicSeries, LegacyLayout, LegacyProviderConfig,
    LegacyReadingProgress, LegacySeries, LegacySeriesSource, LegacySnapshot, LegacyUser,
};

/// Rows per batched read (bounded memory on production-sized tables).
const BATCH: usize = 1_000;

/// Opens the legacy file read-only (never creates one).
async fn open(path: &Path) -> Result<SqlitePool> {
    let opts = SqliteConnectOptions::new()
        .filename(path)
        .read_only(true)
        .busy_timeout(Duration::from_secs(10));
    SqlitePoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_secs(15))
        .connect_with(opts)
        .await
        .map_err(|e| Error::Storage(format!("open legacy sqlite {}: {e}", path.display())))
}

/// The set of columns of one table; empty when the table does not exist.
async fn columns(pool: &SqlitePool, table: &str) -> Result<HashSet<String>> {
    let rows = sqlx::query("SELECT name FROM pragma_table_info(?1)")
        .bind(table)
        .fetch_all(pool)
        .await
        .map_err(|e| Error::Storage(format!("pragma_table_info({table}): {e}")))?;
    Ok(rows
        .iter()
        .filter_map(|row| row.try_get::<String, _>(0).ok())
        .collect())
}

/// `SELECT <cols> FROM <table> WHERE id > ? ORDER BY id LIMIT ?` in batches,
/// feeding every row to `body`.
async fn keyset_batches(
    pool: &SqlitePool,
    columns: &str,
    table: &str,
    body: &mut dyn FnMut(&SqliteRow) -> Result<()>,
) -> Result<()> {
    let sql = format!("SELECT {columns} FROM {table} WHERE id > ? ORDER BY id LIMIT {BATCH}");
    let mut cursor = 0_i64;
    loop {
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.clone()))
            .bind(cursor)
            .fetch_all(pool)
            .await
            .map_err(|e| Error::Storage(format!("read {table}: {e}")))?;
        if rows.is_empty() {
            break;
        }
        for row in &rows {
            let id = row
                .try_get::<i64, _>("id")
                .map_err(|e| Error::Storage(format!("read {table}.id: {e}")))?;
            cursor = cursor.max(id);
            body(row)?;
        }
        if rows.len() < BATCH {
            break;
        }
    }
    Ok(())
}

fn text(row: &SqliteRow, col: &str) -> Result<String> {
    row.try_get::<Option<String>, _>(col)
        .map(std::option::Option::unwrap_or_default)
        .map_err(|e| Error::Storage(format!("read {col}: {e}")))
}

fn opt_text(row: &SqliteRow, col: &str) -> Result<Option<String>> {
    row.try_get::<Option<String>, _>(col)
        .map_err(|e| Error::Storage(format!("read {col}: {e}")))
}

fn int(row: &SqliteRow, col: &str) -> Result<i64> {
    row.try_get::<i64, _>(col)
        .map_err(|e| Error::Storage(format!("read {col}: {e}")))
}

/// Real columns may hold integer storage on legacy databases (the old
/// `rating INTEGER DEFAULT 0` scheme), so decode leniently.
fn float(row: &SqliteRow, col: &str) -> Result<f64> {
    row.try_get::<f64, _>(col)
        .or_else(|_| {
            // Ratings and scroll positions are small magnitudes; the cast is
            // exact for everything a legacy database can hold.
            #[allow(clippy::cast_precision_loss)]
            row.try_get::<i64, _>(col).map(|n| n as f64)
        })
        .map_err(|e| Error::Storage(format!("read {col}: {e}")))
}

fn bool_col(row: &SqliteRow, col: &str) -> Result<bool> {
    row.try_get::<i64, _>(col)
        .map(|v| v != 0)
        .map_err(|e| Error::Storage(format!("read {col}: {e}")))
}

fn ts(row: &SqliteRow, col: &str) -> Result<Option<Timestamp>> {
    let raw = opt_text(row, col)?;
    parse_sqlite_timestamp(raw.as_deref())
}

/// Reads the whole legacy SQLite database.
pub async fn read_snapshot(path: &Path) -> Result<LegacySnapshot> {
    let pool = open(path).await?;
    let result = read_with_pool(&pool).await;
    pool.close().await;
    result
}

async fn read_with_pool(pool: &SqlitePool) -> Result<LegacySnapshot> {
    let mut snapshot = LegacySnapshot::default();

    let series_cols = columns(pool, "series").await?;
    let chapters_cols = columns(pool, "chapters").await?;
    let provider_cols = columns(pool, "provider_configs").await?;
    // Build the layout as an owned value first: the readers take `&mut
    // snapshot`, so no borrow of it may live across those calls.
    let layout = LegacyLayout {
        has_series_sources: !columns(pool, "series_sources").await?.is_empty(),
        has_chapter_images: !columns(pool, "chapter_images").await?.is_empty(),
        has_settings: !columns(pool, "settings").await?.is_empty(),
        has_reading_progress: !columns(pool, "reading_progress").await?.is_empty(),
        has_api_tokens: !columns(pool, "api_tokens").await?.is_empty(),
        has_comics: !columns(pool, "comic_series").await?.is_empty(),
        has_provider_username: provider_cols.contains("username"),
        has_provider_secret: provider_cols.contains("encrypted_password"),
        has_provider_login_tested: provider_cols.contains("login_tested"),
        has_series_summary: series_cols.contains("summary"),
        has_series_image_url: series_cols.contains("image_url"),
        has_series_archive: series_cols.contains("archive"),
        has_chapter_preview: chapters_cols.contains("preview_html"),
        has_chapter_content: chapters_cols.contains("content_html"),
        has_content_compressed: chapters_cols.contains("content_compressed"),
        has_word_count: chapters_cols.contains("word_count"),
        has_premium: chapters_cols.contains("premium"),
    };
    snapshot.layout = layout.clone();

    read_users(pool, &mut snapshot).await?;
    read_series(pool, &mut snapshot, &series_cols).await?;
    if layout.has_series_sources {
        read_series_sources(pool, &mut snapshot).await?;
    }
    read_chapters(pool, &mut snapshot, &chapters_cols).await?;
    if layout.has_chapter_content {
        read_chapter_bodies(pool, &mut snapshot, &chapters_cols).await?;
    }
    if layout.has_chapter_images {
        read_chapter_images(pool, &mut snapshot).await?;
    }
    if layout.has_reading_progress {
        read_reading_progress(pool, &mut snapshot).await?;
    }
    read_provider_configs(pool, &mut snapshot, &provider_cols).await?;
    if layout.has_settings {
        read_settings(pool, &mut snapshot).await?;
    }
    if layout.has_api_tokens {
        read_api_tokens(pool, &mut snapshot).await?;
    }
    if layout.has_comics {
        read_comics(pool, &mut snapshot).await?;
    }
    Ok(snapshot)
}

async fn read_users(pool: &SqlitePool, snapshot: &mut LegacySnapshot) -> Result<()> {
    keyset_batches(pool, "id, username, password_hash", "users", &mut |row| {
        snapshot.users.push(LegacyUser {
            id: int(row, "id")?,
            username: text(row, "username")?,
            password_hash: text(row, "password_hash")?,
        });
        Ok(())
    })
    .await
}

async fn read_series(
    pool: &SqlitePool,
    snapshot: &mut LegacySnapshot,
    cols: &HashSet<String>,
) -> Result<()> {
    let mut selected =
        String::from("id, title, author, source_url, provider_name, rating, status, created_at");
    if cols.contains("summary") {
        selected.push_str(", summary");
    }
    if cols.contains("image_url") {
        selected.push_str(", image_url");
    }
    if cols.contains("archive") {
        selected.push_str(", archive");
    }
    keyset_batches(pool, &selected, "series", &mut |row| {
        snapshot.series.push(LegacySeries {
            id: int(row, "id")?,
            title: text(row, "title")?,
            author: text(row, "author")?,
            source_url: text(row, "source_url")?,
            provider_name: text(row, "provider_name")?,
            rating: float(row, "rating")?,
            status: text(row, "status")?,
            summary: if cols.contains("summary") {
                text(row, "summary")?
            } else {
                String::new()
            },
            image_url: if cols.contains("image_url") {
                text(row, "image_url")?
            } else {
                String::new()
            },
            archive: cols.contains("archive") && bool_col(row, "archive")?,
            created_at: ts(row, "created_at")?,
        });
        Ok(())
    })
    .await
}

async fn read_series_sources(pool: &SqlitePool, snapshot: &mut LegacySnapshot) -> Result<()> {
    keyset_batches(
        pool,
        "id, series_id, provider_name, source_url, priority, is_primary, last_ok, last_fail, \
         last_error, consecutive_fails, disabled, created_at",
        "series_sources",
        &mut |row| {
            snapshot.series_sources.push(LegacySeriesSource {
                id: int(row, "id")?,
                series_id: int(row, "series_id")?,
                provider_name: text(row, "provider_name")?,
                source_url: text(row, "source_url")?,
                priority: int(row, "priority")?,
                is_primary: bool_col(row, "is_primary")?,
                last_ok: ts(row, "last_ok")?,
                last_fail: ts(row, "last_fail")?,
                last_error: text(row, "last_error")?,
                consecutive_fails: int(row, "consecutive_fails")?,
                disabled: bool_col(row, "disabled")?,
                created_at: ts(row, "created_at")?,
            });
            Ok(())
        },
    )
    .await
}

async fn read_chapters(
    pool: &SqlitePool,
    snapshot: &mut LegacySnapshot,
    cols: &HashSet<String>,
) -> Result<()> {
    let mut selected = String::from("id, series_id, title, url, published_at, is_read, created_at");
    if cols.contains("preview_html") {
        selected.push_str(", preview_html");
    }
    if cols.contains("word_count") {
        selected.push_str(", word_count");
    }
    if cols.contains("premium") {
        selected.push_str(", premium");
    }
    keyset_batches(pool, &selected, "chapters", &mut |row| {
        snapshot.chapters.push(LegacyChapter {
            id: int(row, "id")?,
            series_id: int(row, "series_id")?,
            title: text(row, "title")?,
            url: text(row, "url")?,
            published_at: ts(row, "published_at")?,
            is_read: bool_col(row, "is_read")?,
            created_at: ts(row, "created_at")?,
            preview_html: if cols.contains("preview_html") {
                text(row, "preview_html")?
            } else {
                String::new()
            },
            word_count: if cols.contains("word_count") {
                int(row, "word_count")?
            } else {
                0
            },
            premium: cols.contains("premium") && bool_col(row, "premium")?,
        });
        Ok(())
    })
    .await
}

/// The archived chapter bodies: a second pass over only the rows that have
/// one, so the main chapter read stays light.
async fn read_chapter_bodies(
    pool: &SqlitePool,
    snapshot: &mut LegacySnapshot,
    cols: &HashSet<String>,
) -> Result<()> {
    let compressed_flag = cols.contains("content_compressed");
    let mut selected = String::from("id, content_html");
    if compressed_flag {
        selected.push_str(", content_compressed");
    }
    let sql = format!(
        "SELECT {selected} FROM chapters \
         WHERE content_html IS NOT NULL AND length(content_html) > 0 \
         AND id > ? ORDER BY id LIMIT {BATCH}"
    );
    let mut cursor = 0_i64;
    loop {
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.clone()))
            .bind(cursor)
            .fetch_all(pool)
            .await
            .map_err(|e| Error::Storage(format!("read chapters.content_html: {e}")))?;
        if rows.is_empty() {
            break;
        }
        for row in &rows {
            let id = int(row, "id")?;
            cursor = cursor.max(id);
            snapshot.chapter_bodies.push(LegacyChapterBody {
                chapter_id: id,
                bytes: row
                    .try_get::<Vec<u8>, _>("content_html")
                    .map_err(|e| Error::Storage(format!("read content_html: {e}")))?,
                compressed: compressed_flag && bool_col(row, "content_compressed")?,
            });
        }
        if rows.len() < BATCH {
            break;
        }
    }
    Ok(())
}

async fn read_chapter_images(pool: &SqlitePool, snapshot: &mut LegacySnapshot) -> Result<()> {
    keyset_batches(
        pool,
        "id, chapter_id, url, data, content_type",
        "chapter_images",
        &mut |row| {
            snapshot.chapter_images.push(LegacyChapterImage {
                id: int(row, "id")?,
                chapter_id: int(row, "chapter_id")?,
                url: text(row, "url")?,
                data: row
                    .try_get::<Vec<u8>, _>("data")
                    .map_err(|e| Error::Storage(format!("read chapter_images.data: {e}")))?,
                content_type: text(row, "content_type")?,
            });
            Ok(())
        },
    )
    .await
}

/// Progress rows key on `series_id`, not `id`; batched the same way.
async fn read_reading_progress(pool: &SqlitePool, snapshot: &mut LegacySnapshot) -> Result<()> {
    let sql = format!(
        "SELECT series_id, chapter_id, scroll_position, updated_at FROM reading_progress \
         WHERE series_id > ? ORDER BY series_id LIMIT {BATCH}"
    );
    batched_by_first_col(pool, &sql, "reading_progress", &mut |row| {
        snapshot.reading_progress.push(LegacyReadingProgress {
            series_id: int(row, "series_id")?,
            chapter_id: int(row, "chapter_id")?,
            scroll_position: float(row, "scroll_position")?,
            updated_at: ts(row, "updated_at")?,
        });
        Ok(())
    })
    .await
}

async fn read_provider_configs(
    pool: &SqlitePool,
    snapshot: &mut LegacySnapshot,
    cols: &HashSet<String>,
) -> Result<()> {
    let mut selected = String::from("provider_name, cookie_data, last_polled");
    if cols.contains("username") {
        selected.push_str(", username");
    }
    if cols.contains("encrypted_password") {
        selected.push_str(", encrypted_password");
    }
    if cols.contains("login_tested") {
        selected.push_str(", login_tested");
    }
    let sql = format!("SELECT {selected} FROM provider_configs ORDER BY provider_name");
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .fetch_all(pool)
        .await
        .map_err(|e| Error::Storage(format!("read provider_configs: {e}")))?;
    for row in &rows {
        snapshot.provider_configs.push(LegacyProviderConfig {
            provider_name: text(row, "provider_name")?,
            cookie_data: text(row, "cookie_data")?,
            username: if cols.contains("username") {
                text(row, "username")?
            } else {
                String::new()
            },
            encrypted_password: if cols.contains("encrypted_password") {
                text(row, "encrypted_password")?
            } else {
                String::new()
            },
            login_tested: cols.contains("login_tested") && bool_col(row, "login_tested")?,
            last_polled: ts(row, "last_polled")?,
        });
    }
    Ok(())
}

async fn read_settings(pool: &SqlitePool, snapshot: &mut LegacySnapshot) -> Result<()> {
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT key, value FROM settings ORDER BY key")
            .fetch_all(pool)
            .await
            .map_err(|e| Error::Storage(format!("read settings: {e}")))?;
    snapshot.settings = rows;
    Ok(())
}

async fn read_api_tokens(pool: &SqlitePool, snapshot: &mut LegacySnapshot) -> Result<()> {
    keyset_batches(
        pool,
        "id, user_id, token_hash, label, device_id, created_at, last_used_at, expires_at, \
         revoked_at",
        "api_tokens",
        &mut |row| {
            snapshot.api_tokens.push(LegacyApiToken {
                id: int(row, "id")?,
                user_id: int(row, "user_id")?,
                token_hash: text(row, "token_hash")?,
                label: text(row, "label")?,
                device_id: text(row, "device_id")?,
                created_at: ts(row, "created_at")?,
                last_used_at: ts(row, "last_used_at")?,
                expires_at: ts(row, "expires_at")?,
                revoked_at: ts(row, "revoked_at")?,
            });
            Ok(())
        },
    )
    .await
}

async fn read_comics(pool: &SqlitePool, snapshot: &mut LegacySnapshot) -> Result<()> {
    keyset_batches(
        pool,
        "id, source_id, title, author, artist, description, cover_url, source_url, \
         provider_name, status, genres, rating, created_at",
        "comic_series",
        &mut |row| {
            snapshot.comic_series.push(LegacyComicSeries {
                id: int(row, "id")?,
                source_id: text(row, "source_id")?,
                title: text(row, "title")?,
                author: text(row, "author")?,
                artist: text(row, "artist")?,
                description: text(row, "description")?,
                cover_url: text(row, "cover_url")?,
                source_url: text(row, "source_url")?,
                provider_name: text(row, "provider_name")?,
                status: text(row, "status")?,
                genres: text(row, "genres")?,
                rating: float(row, "rating")?,
                created_at: ts(row, "created_at")?,
            });
            Ok(())
        },
    )
    .await?;

    keyset_batches(
        pool,
        "id, series_id, source_id, title, chapter_num, volume_num, source_url, pages, is_read, \
         downloaded, published_at, created_at",
        "comic_chapters",
        &mut |row| {
            let published_raw = opt_text(row, "published_at")?;
            snapshot.comic_chapters.push(LegacyComicChapter {
                id: int(row, "id")?,
                series_id: int(row, "series_id")?,
                source_id: text(row, "source_id")?,
                title: text(row, "title")?,
                chapter_num: text(row, "chapter_num")?,
                volume_num: text(row, "volume_num")?,
                source_url: text(row, "source_url")?,
                pages: int(row, "pages")?,
                is_read: bool_col(row, "is_read")?,
                downloaded: bool_col(row, "downloaded")?,
                published_at: parse_comic_timestamp(published_raw.as_deref())?,
                created_at: ts(row, "created_at")?,
            });
            Ok(())
        },
    )
    .await?;

    keyset_batches(
        pool,
        "id, chapter_id, page_index, image_url, data, content_type, width, height",
        "comic_pages",
        &mut |row| {
            snapshot.comic_pages.push(LegacyComicPage {
                id: int(row, "id")?,
                chapter_id: int(row, "chapter_id")?,
                page_index: int(row, "page_index")?,
                image_url: text(row, "image_url")?,
                data: row
                    .try_get::<Option<Vec<u8>>, _>("data")
                    .map_err(|e| Error::Storage(format!("read comic_pages.data: {e}")))?,
                content_type: text(row, "content_type")?,
                width: int(row, "width")?,
                height: int(row, "height")?,
            });
            Ok(())
        },
    )
    .await?;

    let sql = format!(
        "SELECT series_id, chapter_id, page_index, updated_at FROM comic_reading_progress \
         WHERE series_id > ? ORDER BY series_id LIMIT {BATCH}"
    );
    batched_by_first_col(pool, &sql, "comic_reading_progress", &mut |row| {
        snapshot.comic_progress.push(LegacyComicProgress {
            series_id: int(row, "series_id")?,
            chapter_id: int(row, "chapter_id")?,
            page_index: int(row, "page_index")?,
            updated_at: ts(row, "updated_at")?,
        });
        Ok(())
    })
    .await
}

/// Batches a fixed query whose keyset column is bound first (used for the
/// progress tables, which key on `series_id` instead of `id`).
async fn batched_by_first_col(
    pool: &SqlitePool,
    sql: &str,
    table: &str,
    body: &mut dyn FnMut(&SqliteRow) -> Result<()>,
) -> Result<()> {
    let mut cursor = 0_i64;
    loop {
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.to_owned()))
            .bind(cursor)
            .fetch_all(pool)
            .await
            .map_err(|e| Error::Storage(format!("read {table}: {e}")))?;
        if rows.is_empty() {
            break;
        }
        for row in &rows {
            let key = row
                .try_get::<i64, _>(0)
                .map_err(|e| Error::Storage(format!("read {table} key: {e}")))?;
            cursor = cursor.max(key);
            body(row)?;
        }
        if rows.len() < BATCH {
            break;
        }
    }
    Ok(())
}
