//! Two queries the HTTP layer needs that `wf-store` does not expose yet.
//!
//! **This is a documented stopgap, not a pattern.** The storage layer is
//! supposed to own every SQL statement; these two reads cannot be expressed
//! through its current public functions and this crate cannot edit
//! `wf-store`. Each query is a single, constant, portable `SELECT` (identical
//! text on both backends — the schema is portable per DESIGN §6, and the
//! Postgres variant differs only in placeholder syntax). The integrator
//! should move them into `wf-store` as:
//! - `Works::by_legacy(kind, id)` — used to resolve legacy `series` /
//!   `comic_series` ids for the `/api/v1` shim (imported works get *new* ids
//!   because both legacy domains share one table, so `works.id` is not the
//!   legacy id);
//! - `Tokens::list_legacy_active()` — bearer tokens whose hash is still the
//!   imported bcrypt string; they cannot be looked up by SHA-256 and must be
//!   verified by bcrypt comparison before being upgraded on first use.

use sqlx::FromRow;
use wf_core::Error;
use wf_core::Result;
use wf_core::ids::WorkId;
use wf_store::{ApiToken, Store, Work};

/// Row projection for the legacy lookup (the store's `Work` needs every
/// column, which this query provides).
#[derive(Debug, FromRow)]
struct LegacyWorkRow {
    id: i64,
}

/// Finds a work by its legacy domain and id (`legacy_kind` is `"series"` for
/// prose and `"comic_series"` for comics — exactly the legacy table names).
pub async fn work_by_legacy(
    store: &Store,
    legacy_kind: &str,
    legacy_id: i64,
) -> Result<Option<Work>> {
    match store {
        Store::Sqlite(pool) => {
            let row: Option<LegacyWorkRow> = sqlx::query_as(
                "SELECT id FROM works WHERE legacy_kind = ? AND legacy_id = ? LIMIT 1",
            )
            .bind(legacy_kind)
            .bind(legacy_id)
            .fetch_optional(pool)
            .await
            .map_err(|e| Error::Storage(e.to_string()))?;
            fetch_work(store, row).await
        }
        Store::Postgres(pool) => {
            let row: Option<LegacyWorkRow> = sqlx::query_as(
                "SELECT id FROM works WHERE legacy_kind = $1 AND legacy_id = $2 LIMIT 1",
            )
            .bind(legacy_kind)
            .bind(legacy_id)
            .fetch_optional(pool)
            .await
            .map_err(|e| Error::Storage(e.to_string()))?;
            fetch_work(store, row).await
        }
    }
}

/// All non-revoked tokens that still carry an imported bcrypt hash (their
/// `token_hash` column holds the bcrypt string, not a SHA-256 hex).
pub async fn legacy_tokens(store: &Store) -> Result<Vec<ApiToken>> {
    const SQL: &str = "SELECT id, user_id, token_hash, prefix, label, device_id, \
        legacy_bcrypt, created_at, last_used_at, expires_at, revoked_at \
        FROM api_tokens WHERE legacy_bcrypt IS NOT NULL AND revoked_at IS NULL \
        ORDER BY id ASC";
    match store {
        Store::Sqlite(pool) => sqlx::query_as::<_, ApiToken>(SQL)
            .fetch_all(pool)
            .await
            .map_err(|e| Error::Storage(e.to_string())),
        Store::Postgres(pool) => sqlx::query_as::<_, ApiToken>(SQL)
            .fetch_all(pool)
            .await
            .map_err(|e| Error::Storage(e.to_string())),
    }
}

async fn fetch_work(store: &Store, row: Option<LegacyWorkRow>) -> Result<Option<Work>> {
    let Some(row) = row else {
        return Ok(None);
    };
    store.works().get(WorkId(row.id)).await
}
