//! Inbox: newly discovered (non-backlog) chapters, newest first, keyset
//! paginated on `(first_seen_at, id)`, and the slim page of unread arrivals
//! a front page folds by work.

use wf_core::Result;

use crate::row::*;
use crate::support::sql_err;

const INBOX_COLS: &str = "c.id AS chapter_id, c.source_id AS source_id, c.ch_key AS ch_key, \
    c.url AS url, c.title AS title, c.ch_number AS ch_number, c.volume AS volume, \
    c.published_at AS published_at, c.ord AS ord, c.progress AS progress, \
    c.read_at AS read_at, c.word_count AS word_count, c.page_count AS page_count, \
    c.first_seen_at AS first_seen_at, s.provider AS provider, s.title AS source_title, \
    w.id AS work_id, w.title AS work_title, w.kind AS kind";

const INBOX_FROM: &str = "FROM chapters c \
    JOIN sources s ON s.id = c.source_id \
    JOIN works w ON w.id = s.work_id";

/// The chapters of a work dropped from the shelves are not waiting in
/// anyone's Inbox, read or not; the work keeps them for when it is
/// restored. `s` is the alias of `sources` in the query.
const NOT_OF_A_DROPPED_WORK: &str = "NOT EXISTS (SELECT 1 FROM library l \
    WHERE l.work_id = s.work_id AND l.dropped_at IS NOT NULL)";

crate::repo! {
    group Inbox;

    /// One page of the inbox: non-backlog chapters joined with their work and
    /// source, newest first, with optional unread and kind filters.
    async fn page(pool: &Pool, query: &InboxQuery) -> Result<Vec<InboxItem>> {
        let mut b = builder();
        b.push("SELECT ");
        b.push(INBOX_COLS);
        b.push(' ');
        b.push(INBOX_FROM);
        b.push(" WHERE ");
        b.push(NOT_OF_A_DROPPED_WORK);
        b.push(" AND c.is_backlog = ");
        b.push_bind(false);
        if query.unread_only {
            b.push(" AND c.read_at IS NULL");
        }
        if let Some(kind) = query.kind {
            b.push(" AND w.kind = ");
            b.push_bind(kind.as_str());
        }
        if let Some(cursor) = &query.cursor {
            b.push(" AND (c.first_seen_at, c.id) < (");
            match &cursor.key {
                KeyVal::Int(v) => b.push_bind(*v),
                KeyVal::Float(v) => b.push_bind(*v),
                KeyVal::Text(s) => b.push_bind(s.clone()),
            };
            b.push(", ");
            b.push_bind(cursor.id);
            b.push(')');
        }
        b.push(" ORDER BY c.first_seen_at DESC, c.id DESC LIMIT ");
        b.push_bind(query.limit);
        let rows = b.build_query_as::<InboxItem>().fetch_all(pool).await.map_err(sql_err)?;
        Ok(rows)
    }

    /// The unread arrivals, newest first, at most `limit`: only what a page
    /// that folds them by work needs, joined with nothing but the source
    /// that owns each. [`Inbox::page`] is the full feed.
    async fn arrivals(pool: &Pool, limit: i64) -> Result<Vec<InboxArrival>> {
        let mut b = builder();
        b.push("SELECT c.id AS chapter_id, c.source_id AS source_id, s.work_id AS work_id, \
            c.ch_number AS ch_number, c.published_at AS published_at, \
            c.first_seen_at AS first_seen_at \
            FROM chapters c JOIN sources s ON s.id = c.source_id \
            WHERE ");
        b.push(NOT_OF_A_DROPPED_WORK);
        b.push(" AND c.is_backlog = ");
        b.push_bind(false);
        b.push(" AND c.read_at IS NULL ORDER BY c.first_seen_at DESC, c.id DESC LIMIT ");
        b.push_bind(limit);
        let rows = b.build_query_as::<InboxArrival>().fetch_all(pool).await.map_err(sql_err)?;
        Ok(rows)
    }
}
