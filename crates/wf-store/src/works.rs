//! Works: metadata, covers and library search.

use std::collections::HashMap;

use sqlx::FromRow;
use wf_core::Result;
use wf_core::ids::WorkId;
use wf_core::time::Timestamp;

use crate::row::{NewWork, Work, WorkUpdate};
use crate::support::{json_text, sql_err, title_sort_key};

// --- portable SQL, written once -------------------------------------------

const WORK_COLS: &str = "id, kind, title, title_sort, author, description, cover_key, \
    publish_status, started_at, aliases, tags, ext_ids, legacy_kind, legacy_id, \
    created_at, updated_at";

const WORK_INSERT: &str = "INSERT INTO works (kind, title, title_sort, author, description, \
    cover_key, publish_status, started_at, aliases, tags, ext_ids, legacy_kind, legacy_id, \
    created_at, updated_at) \
    VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) RETURNING id";

const WORK_GET: &str = "SELECT * FROM works WHERE id = ?";

const WORK_SET_COVER: &str = "UPDATE works SET cover_key = ?, updated_at = ? WHERE id = ?";

const WORK_DELETE: &str = "DELETE FROM works WHERE id = ?";

/// Tokenises a search query into lowercase alphanumeric terms.
pub(crate) fn search_terms(query: &str) -> Vec<String> {
    query
        .split_whitespace()
        .map(|term| {
            term.chars()
                .filter(|c| c.is_alphanumeric())
                .collect::<String>()
                .to_lowercase()
        })
        .filter(|term| !term.is_empty())
        .collect()
}

/// Builds the `LOWER(col) LIKE ?` pattern (LIKE metacharacters removed).
pub(crate) fn like_pattern(query: &str) -> String {
    let cleaned: String = query
        .chars()
        .filter(|c| !matches!(c, '%' | '_' | '\\'))
        .collect::<String>()
        .to_lowercase();
    format!("%{cleaned}%")
}

// --- one body, instantiated for both backends ------------------------------

crate::repo! {
    group Works;

    /// Inserts a work and returns its id.
    async fn insert(pool: &Pool, work: &NewWork, now: Timestamp) -> Result<WorkId> {
        let title_sort = work
            .title_sort
            .clone()
            .unwrap_or_else(|| title_sort_key(&work.title));
        let id = qs::<i64>(WORK_INSERT)
            .bind(work.kind.as_str())
            .bind(&work.title)
            .bind(title_sort)
            .bind(&work.author)
            .bind(&work.description)
            .bind(work.cover_key.as_deref())
            .bind(work.publish_status.as_str())
            .bind(work.started_at.map(Timestamp::as_micros))
            .bind(json_text(&work.aliases)?)
            .bind(json_text(&work.tags)?)
            .bind(json_text(&work.ext_ids)?)
            .bind(work.legacy_kind.as_deref())
            .bind(work.legacy_id)
            .bind(now.as_micros())
            .bind(now.as_micros())
            .fetch_one(pool)
            .await
            .map_err(sql_err)?;
        Ok(WorkId(id.0))
    }

    /// Fetches one work by id.
    async fn get(pool: &Pool, id: WorkId) -> Result<Option<Work>> {
        qa::<Work>(WORK_GET)
            .bind(id.0)
            .fetch_optional(pool)
            .await
            .map_err(sql_err)
    }

    /// The work that was imported from the legacy row `legacy_id` of the
    /// legacy table `legacy_kind` (`series`, `comic_series`).
    async fn by_legacy(pool: &Pool, legacy_kind: &str, legacy_id: i64) -> Result<Option<Work>> {
        let mut b = builder();
        b.push("SELECT ");
        b.push(WORK_COLS);
        b.push(" FROM works WHERE legacy_kind = ");
        b.push_bind(legacy_kind.to_owned());
        b.push(" AND legacy_id = ");
        b.push_bind(legacy_id);
        b.push(" LIMIT 1");
        let row = b.build().fetch_optional(pool).await.map_err(sql_err)?;
        row.as_ref().map(Work::from_row).transpose().map_err(sql_err)
    }

    /// How many works the store holds, tracked or not.
    async fn count(pool: &Pool) -> Result<i64> {
        let n = qs::<i64>("SELECT COUNT(*) FROM works")
            .fetch_one(pool)
            .await
            .map_err(sql_err)?;
        Ok(n.0)
    }

    /// Fetches works by ids (chunked `IN`, returned in the caller's order).
    async fn by_ids(pool: &Pool, ids: &[WorkId]) -> Result<Vec<Work>> {
        let mut out = Vec::with_capacity(ids.len());
        for chunk in ids.chunks(500) {
            let mut b = builder();
            b.push("SELECT ");
            b.push(WORK_COLS);
            b.push(" FROM works WHERE id IN (");
            let mut sep = b.separated(", ");
            for id in chunk {
                sep.push_bind(id.0);
            }
            sep.push_unseparated(")");
            let rows = b.build().fetch_all(pool).await.map_err(sql_err)?;
            for row in &rows {
                out.push(Work::from_row(row).map_err(sql_err)?);
            }
        }
        let by_id: HashMap<i64, Work> =
            out.into_iter().map(|w| (w.id.0, w)).collect();
        Ok(ids
            .iter()
            .filter_map(|id| by_id.get(&id.0).cloned())
            .collect())
    }

    /// Updates work metadata. `None` fields are left untouched.
    async fn update_metadata(
        pool: &Pool,
        id: WorkId,
        update: &WorkUpdate,
        now: Timestamp,
    ) -> Result<()> {
        let mut b = builder();
        b.push("UPDATE works SET updated_at = ").push_bind(now.0);
        if let Some(v) = &update.title {
            b.push(", title = ").push_bind(v.clone());
        }
        if let Some(v) = &update.title_sort {
            b.push(", title_sort = ").push_bind(v.clone());
        }
        if let Some(v) = &update.author {
            b.push(", author = ").push_bind(v.clone());
        }
        if let Some(v) = &update.description {
            b.push(", description = ").push_bind(v.clone());
        }
        if let Some(v) = &update.publish_status {
            b.push(", publish_status = ").push_bind(v.as_str());
        }
        if let Some(v) = &update.started_at {
            b.push(", started_at = ")
                .push_bind(v.map(Timestamp::as_micros));
        }
        if let Some(v) = &update.aliases {
            b.push(", aliases = ").push_bind(json_text(v)?);
        }
        if let Some(v) = &update.tags {
            b.push(", tags = ").push_bind(json_text(v)?);
        }
        if let Some(v) = &update.ext_ids {
            b.push(", ext_ids = ").push_bind(json_text(v)?);
        }
        b.push(" WHERE id = ").push_bind(id.0);
        b.build().execute(pool).await.map_err(sql_err)?;
        Ok(())
    }

    /// Points the work at a cover row (or clears it with `None`).
    async fn set_cover(
        pool: &Pool,
        id: WorkId,
        cover_key: Option<&str>,
        now: Timestamp,
    ) -> Result<()> {
        q(WORK_SET_COVER)
            .bind(cover_key)
            .bind(now.as_micros())
            .bind(id.0)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(())
    }

    /// Deletes a work (cascades to sources, chapters, pages, library).
    async fn delete(pool: &Pool, id: WorkId) -> Result<bool> {
        let res = q(WORK_DELETE).bind(id.0).execute(pool).await.map_err(sql_err)?;
        Ok(res.rows_affected() > 0)
    }
}

// --- backend-specific search (FTS dialects are never in the portable core) --

const SQL_FTS_SQLITE: &str = "SELECT w.id, w.kind, w.title, w.title_sort, w.author, \
    w.description, w.cover_key, w.publish_status, w.started_at, w.aliases, w.tags, w.ext_ids, \
    w.legacy_kind, w.legacy_id, w.created_at, w.updated_at \
    FROM library_fts f JOIN works w ON w.id = f.work_id \
    WHERE library_fts MATCH ? ORDER BY bm25(library_fts) LIMIT ?";

const SQL_LIKE: &str = "SELECT id, kind, title, title_sort, author, description, cover_key, \
    publish_status, started_at, aliases, tags, ext_ids, legacy_kind, legacy_id, \
    created_at, updated_at FROM works \
    WHERE LOWER(title) LIKE ? OR LOWER(author) LIKE ? ORDER BY id LIMIT ?";

pub(crate) mod sqlite_search {
    use super::*;
    use crate::support::sqlite::qa;

    pub(crate) async fn search(
        pool: &sqlx::SqlitePool,
        query: &str,
        limit: i64,
    ) -> Result<Vec<Work>> {
        let terms = search_terms(query);
        let mut out: Vec<Work> = Vec::new();
        if !terms.is_empty() {
            let match_expr = terms
                .iter()
                .map(|t| format!("\"{t}\"*"))
                .collect::<Vec<_>>()
                .join(" ");
            out = qa::<Work>(SQL_FTS_SQLITE)
                .bind(match_expr)
                .bind(limit)
                .fetch_all(pool)
                .await
                .map_err(sql_err)?;
        }
        if usize::try_from(limit).map_or(true, |lim| out.len() < lim) {
            let like = like_pattern(query);
            let more = qa::<Work>(SQL_LIKE)
                .bind(like.clone())
                .bind(like)
                .bind(limit)
                .fetch_all(pool)
                .await
                .map_err(sql_err)?;
            let seen: std::collections::HashSet<i64> = out.iter().map(|w| w.id.0).collect();
            for w in more {
                if !seen.contains(&w.id.0) {
                    out.push(w);
                }
            }
        }
        Ok(out)
    }
}

pub(crate) mod pg_search {
    use super::*;
    use crate::support::pg::builder;

    pub(crate) async fn search(pool: &sqlx::PgPool, query: &str, limit: i64) -> Result<Vec<Work>> {
        let terms = search_terms(query);
        let like = like_pattern(query);
        let mut b = builder();
        b.push(
            "SELECT id, kind, title, title_sort, author, description, cover_key, \
            publish_status, started_at, aliases, tags, ext_ids, legacy_kind, legacy_id, \
            created_at, updated_at FROM works WHERE (",
        );
        if terms.is_empty() {
            b.push("LOWER(title) LIKE ");
            b.push_bind(like.clone());
            b.push(" OR LOWER(author) LIKE ");
            b.push_bind(like);
            b.push(") ORDER BY id LIMIT ");
            b.push_bind(limit);
        } else {
            let tsquery = terms
                .iter()
                .map(|t| format!("\"{t}\":*"))
                .collect::<Vec<_>>()
                .join(" & ");
            b.push("search_tsv @@ to_tsquery('simple', ");
            b.push_bind(tsquery.clone());
            b.push(") OR LOWER(title) LIKE ");
            b.push_bind(like.clone());
            b.push(" OR LOWER(author) LIKE ");
            b.push_bind(like);
            b.push(") ORDER BY ts_rank(search_tsv, to_tsquery('simple', ");
            b.push_bind(tsquery);
            b.push(")) DESC, id LIMIT ");
            b.push_bind(limit);
        }
        let rows = b.build().fetch_all(pool).await.map_err(sql_err)?;
        let mut out = Vec::with_capacity(rows.len());
        for row in &rows {
            out.push(Work::from_row(row).map_err(sql_err)?);
        }
        Ok(out)
    }
}

impl crate::Works<'_> {
    /// Full-text library search (title, author, aliases) with prefix
    /// matching and a `LOWER() LIKE` substring fallback.
    pub async fn search(&self, query: &str, limit: i64) -> Result<Vec<Work>> {
        match self.0 {
            crate::Store::Sqlite(pool) => sqlite_search::search(pool, query, limit).await,
            crate::Store::Postgres(pool) => pg_search::search(pool, query, limit).await,
        }
    }
}
