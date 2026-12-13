//! Library: tracking, status, ratings, listings with keyset pagination over
//! maintained counters.

use sqlx::FromRow as _;
use wf_core::Result;
use wf_core::ids::WorkId;
use wf_core::kinds::{ArchivePolicy, LibraryStatus};
use wf_core::time::Timestamp;

use crate::row::*;
use crate::support::sql_err;

// --- portable SQL, written once -------------------------------------------

const LIBRARY_COLS: &str = "w.id AS work_id, w.kind AS kind, w.title AS title, \
    w.title_sort AS title_sort, w.author AS author, w.description AS description, \
    w.cover_key AS cover_key, w.publish_status AS publish_status, w.started_at AS started_at, \
    w.aliases AS aliases, w.tags AS tags, w.ext_ids AS ext_ids, w.created_at AS created_at, \
    w.updated_at AS work_updated_at, l.status AS status, l.rating AS rating, l.notes AS notes, \
    l.archive_policy AS archive_policy, l.pinned AS pinned, l.added_at AS added_at, \
    l.last_read_at AS last_read_at, l.current_chapter_id AS current_chapter_id, \
    l.current_progress AS current_progress, l.chapter_count AS chapter_count, \
    l.unread_count AS unread_count, l.new_unread_count AS new_unread_count, \
    l.read_count AS read_count, l.last_update_at AS last_update_at, \
    l.updated_at AS library_updated_at, l.dropped_at AS dropped_at";

const LIBRARY_FROM: &str = "FROM library l JOIN works w ON w.id = l.work_id";

const LIBRARY_INSERT: &str = "INSERT INTO library (work_id, status, rating, notes, \
    archive_policy, pinned, added_at, current_progress, updated_at) \
    VALUES (?, ?, -1, '', ?, ?, ?, 0, ?) \
    ON CONFLICT (work_id) DO NOTHING RETURNING work_id";

const LIBRARY_GET: &str = "SELECT work_id, status, rating, notes, archive_policy, pinned, \
    added_at, last_read_at, current_chapter_id, current_progress, chapter_count, unread_count, \
    new_unread_count, read_count, last_update_at, updated_at, dropped_at \
    FROM library WHERE work_id = ?";

const LIBRARY_SET_STATUS: &str = "UPDATE library SET status = ?, updated_at = ? WHERE work_id = ?";

const LIBRARY_SET_RATING: &str = "UPDATE library SET rating = ?, updated_at = ? WHERE work_id = ?";

const LIBRARY_SET_NOTES: &str = "UPDATE library SET notes = ?, updated_at = ? WHERE work_id = ?";

const LIBRARY_SET_LAST_READ: &str =
    "UPDATE library SET last_read_at = ?, updated_at = ? WHERE work_id = ?";

const LIBRARY_SET_PINNED: &str = "UPDATE library SET pinned = ?, updated_at = ? WHERE work_id = ?";

const LIBRARY_SET_ARCHIVE_POLICY: &str =
    "UPDATE library SET archive_policy = ?, updated_at = ? WHERE work_id = ?";

/// Drops the work from the shelves: when it was dropped is kept, and
/// nothing else about it changes. Only a work on the shelves can be.
const LIBRARY_DROP: &str = "UPDATE library \
    SET dropped_at = ?, updated_at = ? WHERE work_id = ? AND dropped_at IS NULL";

/// Brings a dropped work back exactly as it was.
const LIBRARY_RESTORE: &str = "UPDATE library \
    SET dropped_at = NULL, updated_at = ? WHERE work_id = ? AND dropped_at IS NOT NULL";

const LIBRARY_TOTALS: &str = "SELECT COUNT(*) AS works, \
    CAST(COALESCE(SUM(unread_count), 0) AS BIGINT) AS unread, \
    CAST(COALESCE(SUM(new_unread_count), 0) AS BIGINT) AS new_unread, \
    CAST(COALESCE(SUM(read_count), 0) AS BIGINT) AS read_count \
    FROM library WHERE dropped_at IS NULL";

const LIBRARY_FIRST_TRACKED: &str = "SELECT MIN(added_at) FROM library";
const LIBRARY_STATUS_COUNTS: &str = "SELECT status, COUNT(*) FROM library WHERE dropped_at IS NULL \
    GROUP BY status ORDER BY status";
const LIBRARY_DROPPED_COUNT: &str = "SELECT COUNT(*) FROM library WHERE dropped_at IS NOT NULL";

const LIBRARY_BACKLOG: &str = "UPDATE chapters SET is_backlog = ? \
    WHERE is_backlog = ? AND source_id IN (SELECT id FROM sources WHERE work_id = ?)";

/// Sort key expression and direction per sort order (all NOT NULL columns or
/// `COALESCE`d, so row-value keyset comparisons are total).
fn sort_key(sort: LibrarySort) -> (&'static str, bool) {
    match sort {
        LibrarySort::RecentlyUpdated => ("l.updated_at", true),
        LibrarySort::RecentlyRead => ("COALESCE(l.last_read_at, 0)", true),
        LibrarySort::Title => ("w.title_sort", false),
        LibrarySort::Unread => ("l.unread_count", true),
        LibrarySort::Rating => ("l.rating", true),
    }
}

// --- one body, instantiated for both backends ------------------------------

crate::repo! {
    group Library;

    /// Starts tracking a work: inserts the library row, marks every existing
    /// chapter as backlog (they predate tracking) and derives the counters,
    /// all in one transaction. Returns `false` if it was already tracked.
    async fn track(
        pool: &Pool,
        work_id: WorkId,
        status: LibraryStatus,
        now: Timestamp,
    ) -> Result<bool> {
        let mut tx = begin(pool).await?;
        let fresh = qa::<(i64,)>(LIBRARY_INSERT)
            .bind(work_id.0)
            .bind(status.as_str())
            .bind(ArchivePolicy::None.as_str())
            .bind(false)
            .bind(now.as_micros())
            .bind(now.as_micros())
            .fetch_optional(&mut *tx)
            .await
            .map_err(sql_err)?;
        if fresh.is_none() {
            tx.commit().await.map_err(sql_err)?;
            return Ok(false);
        }
        q(LIBRARY_BACKLOG)
            .bind(true)
            .bind(false)
            .bind(work_id.0)
            .execute(&mut *tx)
            .await
            .map_err(sql_err)?;
        recount_work_tx(&mut tx, work_id.0, now.as_micros()).await?;
        tx.commit().await.map_err(sql_err)?;
        Ok(true)
    }

    /// The library row of one work.
    async fn get(pool: &Pool, work_id: WorkId) -> Result<Option<LibraryRow>> {
        qa::<LibraryRow>(LIBRARY_GET)
            .bind(work_id.0)
            .fetch_optional(pool)
            .await
            .map_err(sql_err)
    }

    /// The library rows of each of `works` that has one (one query,
    /// however many works; the rows come in the order of their work ids).
    async fn for_works(pool: &Pool, works: &[WorkId]) -> Result<Vec<LibraryRow>> {
        let mut out = Vec::new();
        for chunk in works.chunks(500) {
            let mut b = builder();
            b.push("SELECT work_id, status, rating, notes, archive_policy, pinned, \
                added_at, last_read_at, current_chapter_id, current_progress, chapter_count, \
                unread_count, new_unread_count, read_count, last_update_at, updated_at, \
                dropped_at FROM library WHERE work_id IN (");
            let mut sep = b.separated(", ");
            for work_id in chunk {
                sep.push_bind(work_id.0);
            }
            sep.push_unseparated(") ORDER BY work_id ASC");
            let rows = b.build().fetch_all(pool).await.map_err(sql_err)?;
            for row in &rows {
                out.push(LibraryRow::from_row(row).map_err(sql_err)?);
            }
        }
        Ok(out)
    }

    /// When the first work was tracked. The issue count starts there.
    async fn first_tracked(pool: &Pool) -> Result<Option<Timestamp>> {
        let row = qa::<(Option<i64>,)>(LIBRARY_FIRST_TRACKED)
            .fetch_one(pool)
            .await
            .map_err(sql_err)?;
        Ok(row.0.map(Timestamp::from_micros))
    }
    /// Lists the library with filters, one sort order and keyset pagination,
    /// reading the maintained counters (never a per-row subquery).
    async fn list(pool: &Pool, query: &LibraryQuery) -> Result<Vec<LibraryItem>> {
        let mut b = builder();
        b.push("SELECT ");
        b.push(LIBRARY_COLS);
        b.push(' ');
        b.push(LIBRARY_FROM);
        b.push(" WHERE 1=1");
        // A dropped work is on no listing but the one that asks for it.
        b.push(if query.dropped == Some(true) {
            " AND l.dropped_at IS NOT NULL"
        } else {
            " AND l.dropped_at IS NULL"
        });
        if let Some(status) = query.status {
            b.push(" AND l.status = ").push_bind(status.as_str());
        }
        if let Some(kind) = query.kind {
            b.push(" AND w.kind = ").push_bind(kind.as_str());
        }
        if let Some(provider) = &query.provider {
            b.push(" AND EXISTS (SELECT 1 FROM sources s WHERE s.work_id = l.work_id \
                AND s.provider = ");
            b.push_bind(provider.clone());
            b.push(')');
        }
        if let Some(pinned) = query.pinned {
            b.push(" AND l.pinned = ").push_bind(pinned);
        }
        if let Some(search) = &query.search {
            push_work_match(&mut b, search);
        }
        let (key, descending) = sort_key(query.sort);
        let (op, dir) = if descending { ("<", "DESC") } else { (">", "ASC") };
        if let Some(cursor) = &query.cursor {
            b.push(" AND (");
            b.push(key);
            b.push(", l.work_id) ");
            b.push(op);
            b.push(" (");
            match &cursor.key {
                KeyVal::Int(v) => b.push_bind(*v),
                KeyVal::Float(v) => b.push_bind(*v),
                KeyVal::Text(s) => b.push_bind(s.clone()),
            };
            b.push(", ");
            b.push_bind(cursor.id);
            b.push(')');
        }
        b.push(" ORDER BY ");
        b.push(key);
        b.push(' ');
        b.push(dir);
        b.push(", l.work_id ");
        b.push(dir);
        b.push(" LIMIT ");
        b.push_bind(query.limit);
        let rows = b.build_query_as::<LibraryItem>().fetch_all(pool).await.map_err(sql_err)?;
        Ok(rows)
    }

    /// Sets the reading status.
    async fn set_status(
        pool: &Pool,
        work_id: WorkId,
        status: LibraryStatus,
        now: Timestamp,
    ) -> Result<()> {
        q(LIBRARY_SET_STATUS)
            .bind(status.as_str())
            .bind(now.as_micros())
            .bind(work_id.0)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(())
    }

    /// Sets the rating (`-1` is unrated).
    async fn set_rating(pool: &Pool, work_id: WorkId, rating: f64, now: Timestamp) -> Result<()> {
        q(LIBRARY_SET_RATING)
            .bind(rating)
            .bind(now.as_micros())
            .bind(work_id.0)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(())
    }

    /// Sets when the owner last read the work — or `None` when that is
    /// unknown, which sorts the work after everything dated. Reading in this
    /// app only ever moves the date forward; this is for carrying state in.
    async fn set_last_read_at(
        pool: &Pool,
        work_id: WorkId,
        at: Option<Timestamp>,
        now: Timestamp,
    ) -> Result<()> {
        q(LIBRARY_SET_LAST_READ)
            .bind(at.map(Timestamp::as_micros))
            .bind(now.as_micros())
            .bind(work_id.0)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(())
    }

    /// Sets the notes.
    async fn set_notes(pool: &Pool, work_id: WorkId, notes: &str, now: Timestamp) -> Result<()> {
        q(LIBRARY_SET_NOTES)
            .bind(notes)
            .bind(now.as_micros())
            .bind(work_id.0)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(())
    }

    /// Pins or unpins the work.
    async fn set_pinned(pool: &Pool, work_id: WorkId, pinned: bool, now: Timestamp) -> Result<()> {
        q(LIBRARY_SET_PINNED)
            .bind(pinned)
            .bind(now.as_micros())
            .bind(work_id.0)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(())
    }

    /// Sets the offline archive policy.
    async fn set_archive_policy(
        pool: &Pool,
        work_id: WorkId,
        policy: ArchivePolicy,
        now: Timestamp,
    ) -> Result<()> {
        q(LIBRARY_SET_ARCHIVE_POLICY)
            .bind(policy.as_str())
            .bind(now.as_micros())
            .bind(work_id.0)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(())
    }

    /// Drops the work from the shelves: it is no longer polled for updates
    /// nor shown, and everything it has is kept. Returns `false` if it was
    /// dropped already (or is not tracked).
    async fn drop(pool: &Pool, work_id: WorkId, now: Timestamp) -> Result<bool> {
        let res = q(LIBRARY_DROP)
            .bind(now.as_micros())
            .bind(now.as_micros())
            .bind(work_id.0)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(res.rows_affected() > 0)
    }

    /// Brings a dropped work back as it was. Returns `false` if it was on
    /// the shelves already.
    async fn restore(pool: &Pool, work_id: WorkId, now: Timestamp) -> Result<bool> {
        let res = q(LIBRARY_RESTORE)
            .bind(now.as_micros())
            .bind(work_id.0)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(res.rows_affected() > 0)
    }

    /// How many works are dropped from the shelves.
    async fn dropped_count(pool: &Pool) -> Result<i64> {
        let row = qa::<(i64,)>(LIBRARY_DROPPED_COUNT)
            .fetch_one(pool)
            .await
            .map_err(sql_err)?;
        Ok(row.0)
    }

    /// Library-wide totals and per-status counts, over the works on the
    /// shelves: a dropped one is in none of them.
    async fn totals(pool: &Pool) -> Result<LibraryTotals> {
        let row = qa::<(i64, i64, i64, i64)>(LIBRARY_TOTALS)
            .fetch_one(pool)
            .await
            .map_err(sql_err)?;
        let statuses = qa::<(String, i64)>(LIBRARY_STATUS_COUNTS)
            .fetch_all(pool)
            .await
            .map_err(sql_err)?;
        let mut by_status = Vec::with_capacity(statuses.len());
        for (status, count) in statuses {
            by_status.push((LibraryStatus::parse(&status), count));
        }
        Ok(LibraryTotals {
            works: row.0,
            unread: row.1,
            new_unread: row.2,
            read: row.3,
            by_status,
        })
    }

    /// Repairs the maintained counters from the chapter rows.
    async fn recount(pool: &Pool, work_id: WorkId, now: Timestamp) -> Result<()> {
        let mut tx = begin(pool).await?;
        recount_work_tx(&mut tx, work_id.0, now.as_micros()).await?;
        tx.commit().await.map_err(sql_err)?;
        Ok(())
    }
}
