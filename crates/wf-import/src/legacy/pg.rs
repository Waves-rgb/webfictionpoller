//! Legacy Postgres reader (a URL, opened with a read-only default session).
//!
//! Column detection goes through `information_schema.columns` for the current
//! schema. `TIMESTAMPTZ` values are converted to epoch microseconds in SQL
//! (`EXTRACT(EPOCH FROM …) * 1000000`), so both legacy dialects hand the
//! mapping the same [`Timestamp`] values. `chapters.content_html` is `BYTEA`
//! on Postgres (a deliberate legacy divergence, `POSTGRES_AUDIT` "P2d") and is
//! read as bytes.

use std::collections::HashSet;
use std::time::Duration;

use sqlx::Row;
use sqlx::postgres::{PgConnectOptions, PgPool, PgPoolOptions, PgRow};
use wf_core::time::Timestamp;
use wf_core::{Error, Result};

use super::time::parse_comic_timestamp;
use super::{
    LegacyApiToken, LegacyChapter, LegacyChapterBody, LegacyChapterImage, LegacyComicChapter,
    LegacyComicPage, LegacyComicProgress, LegacyComicSeries, LegacyLayout, LegacyProviderConfig,
    LegacyReadingProgress, LegacySeries, LegacySeriesSource, LegacySnapshot, LegacyUser,
};

/// Rows per batched read.
const BATCH: usize = 1_000;

/// The read-only session guard: every transaction and implicit statement in
/// this pool refuses to write.
const READ_ONLY: (&str, &str) = ("default_transaction_read_only", "on");

/// Opens the legacy database read-only.
async fn open(url: &str) -> Result<PgPool> {
    let opts = url
        .parse::<PgConnectOptions>()
        .map_err(|e| Error::InvalidInput(format!("bad legacy postgres URL: {e}")))?
        .options([READ_ONLY]);
    PgPoolOptions::new()
        .max_connections(2)
        .acquire_timeout(Duration::from_secs(15))
        .connect_with(opts)
        .await
        .map_err(|e| Error::Storage(format!("open legacy postgres: {e}")))
}

/// The set of columns of one table; empty when the table does not exist.
async fn columns(pool: &PgPool, table: &str) -> Result<HashSet<String>> {
    let rows = sqlx::query(
        "SELECT column_name FROM information_schema.columns \
         WHERE table_schema = current_schema() AND table_name = $1",
    )
    .bind(table)
    .fetch_all(pool)
    .await
    .map_err(|e| Error::Storage(format!("information_schema({table}): {e}")))?;
    Ok(rows
        .iter()
        .filter_map(|row| row.try_get::<String, _>(0).ok())
        .collect())
}

/// `SELECT <cols> FROM <table> WHERE id > $1 ORDER BY id LIMIT n` in batches.
async fn keyset_batches(
    pool: &PgPool,
    columns: &str,
    table: &str,
    body: &mut dyn FnMut(&PgRow) -> Result<()>,
) -> Result<()> {
    let sql = format!("SELECT {columns} FROM {table} WHERE id > $1 ORDER BY id LIMIT {BATCH}");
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

fn text(row: &PgRow, col: &str) -> Result<String> {
    row.try_get::<String, _>(col)
        .map_err(|e| Error::Storage(format!("read {col}: {e}")))
}

fn int(row: &PgRow, col: &str) -> Result<i64> {
    row.try_get::<i64, _>(col)
        .map_err(|e| Error::Storage(format!("read {col}: {e}")))
}

/// INTEGER columns (legacy `priority`, `consecutive_fails`, `word_count`,
/// `pages`, `page_index`, `width`, `height`) decode as `i32`.
fn int32(row: &PgRow, col: &str) -> Result<i64> {
    row.try_get::<i32, _>(col)
        .map(i64::from)
        .map_err(|e| Error::Storage(format!("read {col}: {e}")))
}

fn opt_int(row: &PgRow, col: &str) -> Result<Option<i64>> {
    row.try_get::<Option<i64>, _>(col)
        .map_err(|e| Error::Storage(format!("read {col}: {e}")))
}

fn float(row: &PgRow, col: &str) -> Result<f64> {
    row.try_get::<f64, _>(col)
        .map_err(|e| Error::Storage(format!("read {col}: {e}")))
}

fn bool_col(row: &PgRow, col: &str) -> Result<bool> {
    row.try_get::<bool, _>(col)
        .map_err(|e| Error::Storage(format!("read {col}: {e}")))
}

/// Reads a `TIMESTAMPTZ` selected as `(EXTRACT(EPOCH …) * 1000000)::bigint`.
fn ts(row: &PgRow, col: &str) -> Result<Option<Timestamp>> {
    opt_int(row, col).map(|v| v.map(Timestamp::from_micros))
}

/// Reads the whole legacy Postgres database.
pub async fn read_snapshot(url: &str) -> Result<LegacySnapshot> {
    let pool = open(url).await?;
    let result = read_with_pool(&pool).await;
    pool.close().await;
    result
}

async fn read_with_pool(pool: &PgPool) -> Result<LegacySnapshot> {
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

async fn read_users(pool: &PgPool, snapshot: &mut LegacySnapshot) -> Result<()> {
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
    pool: &PgPool,
    snapshot: &mut LegacySnapshot,
    cols: &HashSet<String>,
) -> Result<()> {
    let mut selected = String::from(
        "id, title, author, source_url, provider_name, rating, status, \
         (EXTRACT(EPOCH FROM created_at) * 1000000)::bigint AS created_at",
    );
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

async fn read_series_sources(pool: &PgPool, snapshot: &mut LegacySnapshot) -> Result<()> {
    keyset_batches(
        pool,
        "id, series_id, provider_name, source_url, priority, is_primary, \
         (EXTRACT(EPOCH FROM last_ok) * 1000000)::bigint AS last_ok, \
         (EXTRACT(EPOCH FROM last_fail) * 1000000)::bigint AS last_fail, \
         last_error, consecutive_fails, disabled, \
         (EXTRACT(EPOCH FROM created_at) * 1000000)::bigint AS created_at",
        "series_sources",
        &mut |row| {
            snapshot.series_sources.push(LegacySeriesSource {
                id: int(row, "id")?,
                series_id: int(row, "series_id")?,
                provider_name: text(row, "provider_name")?,
                source_url: text(row, "source_url")?,
                priority: int32(row, "priority")?,
                is_primary: bool_col(row, "is_primary")?,
                last_ok: ts(row, "last_ok")?,
                last_fail: ts(row, "last_fail")?,
                last_error: text(row, "last_error")?,
                consecutive_fails: int32(row, "consecutive_fails")?,
                disabled: bool_col(row, "disabled")?,
                created_at: ts(row, "created_at")?,
            });
            Ok(())
        },
    )
    .await
}

async fn read_chapters(
    pool: &PgPool,
    snapshot: &mut LegacySnapshot,
    cols: &HashSet<String>,
) -> Result<()> {
    let mut selected = String::from(
        "id, series_id, title, url, \
         (EXTRACT(EPOCH FROM published_at) * 1000000)::bigint AS published_at, \
         is_read, (EXTRACT(EPOCH FROM created_at) * 1000000)::bigint AS created_at",
    );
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
                int32(row, "word_count")?
            } else {
                0
            },
            premium: cols.contains("premium") && bool_col(row, "premium")?,
        });
        Ok(())
    })
    .await
}

async fn read_chapter_bodies(
    pool: &PgPool,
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
         WHERE content_html IS NOT NULL AND octet_length(content_html) > 0 \
         AND id > $1 ORDER BY id LIMIT {BATCH}"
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

async fn read_chapter_images(pool: &PgPool, snapshot: &mut LegacySnapshot) -> Result<()> {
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

async fn read_reading_progress(pool: &PgPool, snapshot: &mut LegacySnapshot) -> Result<()> {
    let sql = format!(
        "SELECT series_id, chapter_id, scroll_position, \
         (EXTRACT(EPOCH FROM updated_at) * 1000000)::bigint AS updated_at \
         FROM reading_progress WHERE series_id > $1 ORDER BY series_id LIMIT {BATCH}"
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
    pool: &PgPool,
    snapshot: &mut LegacySnapshot,
    cols: &HashSet<String>,
) -> Result<()> {
    let mut selected = String::from(
        "provider_name, cookie_data, \
         (EXTRACT(EPOCH FROM last_polled) * 1000000)::bigint AS last_polled",
    );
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

async fn read_settings(pool: &PgPool, snapshot: &mut LegacySnapshot) -> Result<()> {
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT key, value FROM settings ORDER BY key")
            .fetch_all(pool)
            .await
            .map_err(|e| Error::Storage(format!("read settings: {e}")))?;
    snapshot.settings = rows;
    Ok(())
}

async fn read_api_tokens(pool: &PgPool, snapshot: &mut LegacySnapshot) -> Result<()> {
    keyset_batches(
        pool,
        "id, user_id, token_hash, label, device_id, \
         (EXTRACT(EPOCH FROM created_at) * 1000000)::bigint AS created_at, \
         (EXTRACT(EPOCH FROM last_used_at) * 1000000)::bigint AS last_used_at, \
         (EXTRACT(EPOCH FROM expires_at) * 1000000)::bigint AS expires_at, \
         (EXTRACT(EPOCH FROM revoked_at) * 1000000)::bigint AS revoked_at",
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

async fn read_comics(pool: &PgPool, snapshot: &mut LegacySnapshot) -> Result<()> {
    keyset_batches(
        pool,
        "id, source_id, title, author, artist, description, cover_url, source_url, \
         provider_name, status, genres, rating, \
         (EXTRACT(EPOCH FROM created_at) * 1000000)::bigint AS created_at",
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
         downloaded, published_at, \
         (EXTRACT(EPOCH FROM created_at) * 1000000)::bigint AS created_at",
        "comic_chapters",
        &mut |row| {
            let published_raw: Option<String> = row
                .try_get("published_at")
                .map_err(|e| Error::Storage(format!("read published_at: {e}")))?;
            snapshot.comic_chapters.push(LegacyComicChapter {
                id: int(row, "id")?,
                series_id: int(row, "series_id")?,
                source_id: text(row, "source_id")?,
                title: text(row, "title")?,
                chapter_num: text(row, "chapter_num")?,
                volume_num: text(row, "volume_num")?,
                source_url: text(row, "source_url")?,
                pages: int32(row, "pages")?,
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
                page_index: int32(row, "page_index")?,
                image_url: text(row, "image_url")?,
                data: row
                    .try_get::<Option<Vec<u8>>, _>("data")
                    .map_err(|e| Error::Storage(format!("read comic_pages.data: {e}")))?,
                content_type: text(row, "content_type")?,
                width: int32(row, "width")?,
                height: int32(row, "height")?,
            });
            Ok(())
        },
    )
    .await?;

    let sql = format!(
        "SELECT series_id, chapter_id, page_index, \
         (EXTRACT(EPOCH FROM updated_at) * 1000000)::bigint AS updated_at \
         FROM comic_reading_progress WHERE series_id > $1 ORDER BY series_id LIMIT {BATCH}"
    );
    batched_by_first_col(pool, &sql, "comic_reading_progress", &mut |row| {
        snapshot.comic_progress.push(LegacyComicProgress {
            series_id: int(row, "series_id")?,
            chapter_id: int(row, "chapter_id")?,
            page_index: int32(row, "page_index")?,
            updated_at: ts(row, "updated_at")?,
        });
        Ok(())
    })
    .await
}

/// Batches a fixed query whose keyset column is bound first.
async fn batched_by_first_col(
    pool: &PgPool,
    sql: &str,
    table: &str,
    body: &mut dyn FnMut(&PgRow) -> Result<()>,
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
