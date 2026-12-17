//! Per-backend query helpers behind one portable surface.
//!
//! The portable SQL core writes `?` placeholders. The SQLite helpers pass the
//! store-owned SQL text straight through; the Postgres helpers rewrite `?` to
//! `$N` and wrap the result in [`sqlx::AssertSqlSafe`] (the rewrite is purely
//! mechanical over constant SQL owned by this crate, never over user input).
//! Dynamic SQL is always built through the `builder` helpers, which emit
//! correct placeholders per backend by themselves.
//!
//! SQL that must run inside a caller's transaction (counter maintenance) is
//! generated for both backends from one macro body at the bottom of this file,
//! with the statements themselves shared as constants.

use std::fmt::Write as _;

use sqlx::postgres::{PgArguments, PgPool, PgRow};
use sqlx::query::{Query, QueryAs};
use sqlx::sqlite::{SqliteArguments, SqlitePool, SqliteRow};
use sqlx::types::Type;
use sqlx::{
    AssertSqlSafe, Decode, FromRow, Postgres, QueryBuilder, Sqlite, Transaction, query, query_as,
};

use wf_core::{Error, Result};

/// Single-column wrapper: sqlx 0.9 dropped the 1-tuple `FromRow` impl, so
/// scalar reads go through this type (column 0, by index).
pub(crate) struct Scalar<T>(pub T);

impl<'r, R: sqlx::Row, T> FromRow<'r, R> for Scalar<T>
where
    usize: sqlx::ColumnIndex<R>,
    T: sqlx::Decode<'r, <R as sqlx::Row>::Database> + sqlx::Type<<R as sqlx::Row>::Database>,
{
    fn from_row(row: &'r R) -> sqlx::Result<Self> {
        Ok(Self(row.try_get(0_usize)?))
    }
}

/// Maps a driver error onto the domain error so callers can act on it.
pub(crate) fn sql_err(e: sqlx::Error) -> Error {
    match e {
        sqlx::Error::RowNotFound => Error::NotFound("row not found".to_owned()),
        other => Error::Storage(other.to_string()),
    }
}

/// Whether a driver error is a unique-constraint violation: the row was
/// there already.
pub(crate) fn is_unique_violation(e: &sqlx::Error) -> bool {
    match e {
        sqlx::Error::Database(db) => db.is_unique_violation(),
        _ => false,
    }
}

/// Serialises a JSON column value to its TEXT representation.
pub(crate) fn json_text<T: serde::Serialize>(value: &T) -> Result<String> {
    serde_json::to_string(value).map_err(|e| Error::Storage(format!("serialize json column: {e}")))
}

/// Derives `title_sort` from a title (lowercased, trimmed).
#[must_use]
pub(crate) fn title_sort_key(title: &str) -> String {
    title.trim().to_lowercase()
}

/// Rewrites `?` placeholders to `$N` for Postgres.
///
/// Store SQL never contains `?` inside string literals, so the scan is exact.
fn rewrite_placeholders(sql: &str) -> String {
    let mut out = String::with_capacity(sql.len() + 8);
    let mut n = 0usize;
    for c in sql.chars() {
        if c == '?' {
            n += 1;
            let _ = write!(out, "${n}");
        } else {
            out.push(c);
        }
    }
    out
}

/// SQL of the shared transaction helpers, single-sourced for both backends.
mod txsql {
    /// Re-derives the `library` counters from the chapters of one work.
    pub(super) const RECOUNT: &str = "SELECT COUNT(*) AS chapter_count, \
         COALESCE(SUM(CASE WHEN c.read_at IS NULL THEN 1 ELSE 0 END), 0) AS unread, \
         COALESCE(SUM(CASE WHEN c.read_at IS NULL AND c.is_backlog = ? THEN 1 ELSE 0 END), 0) AS new_unread, \
         COALESCE(SUM(CASE WHEN c.read_at IS NOT NULL THEN 1 ELSE 0 END), 0) AS read_count \
         FROM chapters c JOIN sources s ON s.id = c.source_id WHERE s.work_id = ?";

    /// Writes the re-derived counters back.
    pub(super) const RECOUNT_APPLY: &str = "UPDATE library SET chapter_count = ?, \
         unread_count = ?, new_unread_count = ?, read_count = ?, updated_at = ? \
         WHERE work_id = ?";

    /// Serialises concurrent recounts of one work on Postgres so a recount
    /// never overwrites another worker's just-committed chapter changes with
    /// a stale snapshot (SQLite serialises through its single connection).
    pub(super) const LOCK_LIBRARY_PG: &str =
        "SELECT work_id FROM library WHERE work_id = ? FOR UPDATE";
}

/// Transaction-scoped helpers, one macro body instantiated per backend. They
/// run on `&mut Transaction` (deref to the connection, which is the executor).
/// `locking` adds the Postgres row lock that serialises recounts of one work
/// (SQLite serialises through its single connection; the branch is folded out
/// there and never executed).
macro_rules! tx_fns {
    ($db:ident, $locking:literal) => {
        /// Recomputes the `library` counters of one work from its chapters.
        pub(crate) async fn recount_work_tx(
            tx: &mut Transaction<'static, $db>,
            work_id: i64,
            now: i64,
        ) -> Result<()> {
            if $locking {
                q(txsql::LOCK_LIBRARY_PG)
                    .bind(work_id)
                    .fetch_optional(&mut **tx)
                    .await
                    .map_err(sql_err)?;
            }
            let counts: (i64, i64, i64, i64) = qa(txsql::RECOUNT)
                // new-unread = unread AND NOT backlog
                .bind(false)
                .bind(work_id)
                .fetch_one(&mut **tx)
                .await
                .map_err(sql_err)?;
            q(txsql::RECOUNT_APPLY)
                .bind(counts.0)
                .bind(counts.1)
                .bind(counts.2)
                .bind(counts.3)
                .bind(now)
                .bind(work_id)
                .execute(&mut **tx)
                .await
                .map_err(sql_err)?;
            Ok(())
        }
    };
}

/// Helpers for the SQLite backend.
pub(crate) mod sqlite {
    use super::*;

    /// The pooled connection type behind [`crate::Store::Sqlite`].
    pub(crate) type Pool = SqlitePool;

    /// Static SQL with `?` placeholders.
    pub(crate) fn q<'q>(sql: &'static str) -> Query<'q, Sqlite, SqliteArguments> {
        query(sql)
    }

    /// Static SQL mapped onto a row struct.
    pub(crate) fn qa<'q, O>(sql: &'static str) -> QueryAs<'q, Sqlite, O, SqliteArguments>
    where
        O: for<'r> FromRow<'r, SqliteRow>,
    {
        query_as(sql)
    }

    /// Static SQL returning a single column value (wrapped in [`Scalar`]).
    pub(crate) fn qs<'q, T>(sql: &'static str) -> QueryAs<'q, Sqlite, Scalar<T>, SqliteArguments>
    where
        T: Type<Sqlite> + for<'r> Decode<'r, Sqlite>,
    {
        query_as(sql)
    }

    /// A portable dynamic-SQL builder emitting `?` placeholders.
    pub(crate) fn builder() -> QueryBuilder<Sqlite> {
        QueryBuilder::new("")
    }

    /// Narrows a query over `works w` to the works whose title or author
    /// match `query`: the full-text index for the words there are, and a
    /// plain substring match for the rest (a word cut in the middle).
    pub(crate) fn push_work_match(b: &mut QueryBuilder<Sqlite>, query: &str) {
        b.push(" AND w.id IN (");
        let terms = crate::works::search_terms(query);
        if !terms.is_empty() {
            b.push("SELECT work_id FROM library_fts WHERE library_fts MATCH ");
            b.push_bind(
                terms
                    .iter()
                    .map(|term| format!("\"{term}\"*"))
                    .collect::<Vec<_>>()
                    .join(" "),
            );
            b.push(" UNION ");
        }
        b.push("SELECT id FROM works WHERE LOWER(title) LIKE ");
        b.push_bind(crate::works::like_pattern(query));
        b.push(" OR LOWER(author) LIKE ");
        b.push_bind(crate::works::like_pattern(query));
        b.push(')');
    }

    /// Opens a transaction; executed through `&mut *tx`.
    pub(crate) async fn begin(pool: &Pool) -> Result<Transaction<'static, Sqlite>> {
        pool.begin().await.map_err(sql_err)
    }

    tx_fns!(Sqlite, false);
}

/// Helpers for the Postgres backend.
pub(crate) mod pg {
    use super::*;

    /// The pooled connection type behind [`crate::Store::Postgres`].
    pub(crate) type Pool = PgPool;

    /// Static SQL with `?` placeholders, rewritten to `$N`.
    pub(crate) fn q<'q>(sql: &'static str) -> Query<'q, Postgres, PgArguments> {
        query(AssertSqlSafe(rewrite_placeholders(sql)))
    }

    /// Static SQL mapped onto a row struct.
    pub(crate) fn qa<'q, O>(sql: &'static str) -> QueryAs<'q, Postgres, O, PgArguments>
    where
        O: for<'r> FromRow<'r, PgRow>,
    {
        query_as(AssertSqlSafe(rewrite_placeholders(sql)))
    }

    /// Static SQL returning a single column value (wrapped in [`Scalar`]).
    pub(crate) fn qs<'q, T>(sql: &'static str) -> QueryAs<'q, Postgres, Scalar<T>, PgArguments>
    where
        T: Type<Postgres> + for<'r> Decode<'r, Postgres>,
    {
        query_as(AssertSqlSafe(rewrite_placeholders(sql)))
    }

    /// A portable dynamic-SQL builder emitting `$N` placeholders.
    pub(crate) fn builder() -> QueryBuilder<Postgres> {
        QueryBuilder::new("")
    }

    /// Narrows a query over `works w` to the works whose title or author
    /// match `query`: the full-text index for the words there are, and a
    /// plain substring match for the rest (a word cut in the middle).
    pub(crate) fn push_work_match(b: &mut QueryBuilder<Postgres>, query: &str) {
        b.push(" AND w.id IN (");
        let terms = crate::works::search_terms(query);
        if !terms.is_empty() {
            b.push("SELECT id FROM works WHERE search_tsv @@ to_tsquery('simple', ");
            b.push_bind(
                terms
                    .iter()
                    .map(|term| format!("\"{term}\":*"))
                    .collect::<Vec<_>>()
                    .join(" & "),
            );
            b.push(") UNION ");
        }
        b.push("SELECT id FROM works WHERE LOWER(title) LIKE ");
        b.push_bind(crate::works::like_pattern(query));
        b.push(" OR LOWER(author) LIKE ");
        b.push_bind(crate::works::like_pattern(query));
        b.push(')');
    }

    /// Opens a transaction; executed through `&mut *tx`.
    pub(crate) async fn begin(pool: &Pool) -> Result<Transaction<'static, Postgres>> {
        pool.begin().await.map_err(sql_err)
    }

    tx_fns!(Postgres, true);
}
