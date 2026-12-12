//! Domain events: append-only, with SSE-replayable ids.

use wf_core::Result;
use wf_core::events::Event;
use wf_core::time::Timestamp;

use crate::row::EventRecord;
use crate::support::{json_text, sql_err};

const EVENT_APPEND: &str = "INSERT INTO events (at, kind, work_id, source_id, chapter_id, \
    data) VALUES (?, ?, ?, ?, ?, ?) RETURNING id";

const EVENT_AFTER: &str = "SELECT id, at, kind, work_id, source_id, chapter_id, data \
    FROM events WHERE id > ? ORDER BY id ASC LIMIT ?";

const EVENT_PRUNE: &str = "DELETE FROM events WHERE at < ?";

const EVENT_LATEST: &str = "SELECT COALESCE(MAX(id), 0) FROM events";

crate::repo! {
    group Events;

    /// Records one event and returns its sequence number (the SSE `id`).
    async fn append(pool: &Pool, event: &Event) -> Result<i64> {
        let seq = qs::<i64>(EVENT_APPEND)
            .bind(event.at.as_micros())
            .bind(event.kind.as_str())
            .bind(event.work_id.map(|w| w.0))
            .bind(event.source_id.map(|s| s.0))
            .bind(event.chapter_id.map(|c| c.0))
            .bind(json_text(&event.data)?)
            .fetch_one(pool)
            .await
            .map_err(sql_err)?;
        Ok(seq.0)
    }

    /// The newest event's sequence number; 0 while none is recorded. A
    /// client that subscribes after it sees only what comes next.
    async fn latest_seq(pool: &Pool) -> Result<i64> {
        let seq = qs::<i64>(EVENT_LATEST)
            .fetch_one(pool)
            .await
            .map_err(sql_err)?;
        Ok(seq.0)
    }

    /// Events after a sequence number, ascending — SSE replay.
    async fn after(pool: &Pool, last_seq: i64, limit: i64) -> Result<Vec<EventRecord>> {
        qa::<EventRecord>(EVENT_AFTER)
            .bind(last_seq)
            .bind(limit)
            .fetch_all(pool)
            .await
            .map_err(sql_err)
    }

    /// Deletes events older than the cutoff; returns how many went away.
    async fn prune(pool: &Pool, older_than: Timestamp) -> Result<u64> {
        let res = q(EVENT_PRUNE)
            .bind(older_than.as_micros())
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(res.rows_affected())
    }
}
