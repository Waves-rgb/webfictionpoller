//! Per-scope data versions: what `ETag`s are made of.
//!
//! The rows live in their own table and are kept current by triggers
//! (`migrations/*/0002_data_versions.sql`): every write to works, library
//! rows, sources, chapters and pages bumps the scopes that depend on it, in
//! the same statement. This module is therefore read-mostly; [`Self::bump`]
//! exists for the rare change that lives outside those tables.

use sqlx::Row;
use wf_core::Result;

use crate::support::{Scalar, sql_err};

/// The scope of library listings, totals and work metadata.
pub const LIBRARY: &str = "library";
/// The scope of the arrivals feed.
pub const INBOX: &str = "inbox";
/// The scope of one work's aggregate, chapters and sources.
#[must_use]
pub fn work(work_id: i64) -> String {
    format!("work:{work_id}")
}

/// Bumps the version of `scope` and answers the new value.
const VERSION_BUMP: &str = "INSERT INTO data_versions (scope) VALUES (?) \
    ON CONFLICT (scope) DO UPDATE SET version = data_versions.version + 1 \
    RETURNING version";

crate::repo! {
    group DataVersions;

    /// The current version of `scope` (0 until something touches it).
    async fn get(pool: &Pool, scope: &str) -> Result<i64> {
        let row: Option<Scalar<i64>> = qa("SELECT version FROM data_versions WHERE scope = ?")
            .bind(scope)
            .fetch_optional(pool)
            .await
            .map_err(sql_err)?;
        Ok(row.map_or(0, |row| row.0))
    }

    /// The versions of `scopes`, in the order given (0 for an untouched
    /// scope). One round trip, for building an `ETag`.
    async fn get_many(pool: &Pool, scopes: &[&str]) -> Result<Vec<i64>> {
        let mut found = std::collections::HashMap::new();
        for chunk in scopes.chunks(500) {
            let mut b = builder();
            b.push("SELECT scope, version FROM data_versions WHERE scope IN (");
            let mut sep = b.separated(", ");
            for scope in chunk {
                sep.push_bind(*scope);
            }
            sep.push_unseparated(")");
            let rows = b.build().fetch_all(pool).await.map_err(sql_err)?;
            for row in rows {
                let scope: String = row.try_get(0).map_err(sql_err)?;
                let version: i64 = row.try_get(1).map_err(sql_err)?;
                found.insert(scope, version);
            }
        }
        Ok(scopes
            .iter()
            .map(|scope| found.get(*scope).copied().unwrap_or(0))
            .collect())
    }

    /// Bumps the version of `scope` and answers the new value. Only for
    /// changes that live outside the versioned tables: the triggers already
    /// cover every write to them.
    async fn bump(pool: &Pool, scope: &str) -> Result<i64> {
        let row = qs::<i64>(VERSION_BUMP)
            .bind(scope)
            .fetch_one(pool)
            .await
            .map_err(sql_err)?;
        Ok(row.0)
    }
}
