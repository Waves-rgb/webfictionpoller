//! Sources: hosting locations of a work, poll bookkeeping and scheduling.

use sqlx::FromRow as _;
use wf_core::Result;
use wf_core::ids::{SourceId, WorkId};
use wf_core::kinds::SourceHealth;
use wf_core::time::Timestamp;

use crate::row::{ImportSourceState, NewSource, PollOutcome, Source};
use crate::support::sql_err;

// --- portable SQL, written once -------------------------------------------

const SOURCE_INSERT: &str = "INSERT INTO sources (work_id, provider, ext_id, url, title, \
    author, description, cover_url, kind, publish_status, is_primary, priority, enabled, \
    created_at, updated_at) \
    VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) RETURNING id";

const SOURCE_GET: &str = "SELECT id, work_id, provider, ext_id, url, title, author, \
    description, cover_url, kind, publish_status, is_primary, priority, enabled, list_state, \
    health, last_error, last_polled_at, last_ok_at, last_change_at, consecutive_failures, \
    consecutive_empty, poll_interval_ms, next_poll_at, created_at, updated_at \
    FROM sources WHERE id = ?";

const SOURCE_BY_EXT: &str = "SELECT id, work_id, provider, ext_id, url, title, author, \
    description, cover_url, kind, publish_status, is_primary, priority, enabled, list_state, \
    health, last_error, last_polled_at, last_ok_at, last_change_at, consecutive_failures, \
    consecutive_empty, poll_interval_ms, next_poll_at, created_at, updated_at \
    FROM sources WHERE provider = ? AND ext_id = ?";

/// A source whose work was dropped from the shelves is on none of the
/// scheduler's listings, whatever its own `enabled` and `next_poll_at`
/// say: a dropped work is not polled for updates until it is restored.
/// Each of the three listings below (`SOURCE_DUE`, `SOURCE_ENABLED`,
/// `SOURCE_NEXT_POLL`) carries the same `NOT EXISTS`, as `s` is aliased
/// per statement and a `const` cannot be spliced into a string literal.
const SOURCE_NEXT_POLL: &str = "SELECT MIN(s.next_poll_at) FROM sources s WHERE s.enabled = ? \
    AND NOT EXISTS (SELECT 1 FROM library l \
    WHERE l.work_id = s.work_id AND l.dropped_at IS NOT NULL)";
const SOURCE_DEGRADED: &str = "SELECT s.provider AS provider, COUNT(*) AS works \
    FROM sources s JOIN library l ON l.work_id = s.work_id \
    WHERE s.is_primary = ? AND s.enabled = ? AND s.health <> 'ok' AND l.dropped_at IS NULL \
    GROUP BY s.provider ORDER BY works DESC, s.provider ASC";

const SOURCE_LIST_FOR_WORK: &str = "SELECT id, work_id, provider, ext_id, url, title, \
    author, description, cover_url, kind, publish_status, is_primary, priority, enabled, \
    list_state, health, last_error, last_polled_at, last_ok_at, last_change_at, \
    consecutive_failures, consecutive_empty, poll_interval_ms, next_poll_at, created_at, \
    updated_at FROM sources WHERE work_id = ? ORDER BY priority ASC, is_primary DESC, id ASC";

/// How many sources are switched on, and how many off.
const SOURCE_ENABLED_COUNTS: &str = "SELECT COALESCE(SUM(CASE WHEN enabled THEN 1 ELSE 0 END), 0), \
    COALESCE(SUM(CASE WHEN NOT enabled THEN 1 ELSE 0 END), 0) FROM sources";

const SOURCE_DEMOTE_ALL: &str = "UPDATE sources SET is_primary = ?, priority = 100, \
    updated_at = ? WHERE work_id = (SELECT work_id FROM sources WHERE id = ?) AND id <> ?";

const SOURCE_PROMOTE: &str =
    "UPDATE sources SET is_primary = ?, priority = 0, updated_at = ? WHERE id = ?";

const SOURCE_SET_ENABLED: &str = "UPDATE sources SET enabled = ?, updated_at = ? WHERE id = ?";

const SOURCE_SET_PRIORITY: &str = "UPDATE sources SET priority = ?, updated_at = ? WHERE id = ?";

/// Locks the sources of the source's work for the rest of the transaction
/// (a write that changes nothing): two removals from one work then see each
/// other's result instead of both finding a source left.
const SOURCE_LOCK_WORK: &str = "UPDATE sources SET updated_at = updated_at \
    WHERE work_id = (SELECT work_id FROM sources WHERE id = ?)";

const SOURCE_IS_PRIMARY: &str = "SELECT is_primary FROM sources WHERE id = ?";

/// The source that takes over when the primary one is removed.
const SOURCE_SUCCESSOR: &str = "SELECT id FROM sources WHERE work_id = ? AND id <> ? \
    ORDER BY priority ASC, id ASC LIMIT 1";

const SOURCE_DELETE: &str = "DELETE FROM sources WHERE id = ?";

const SOURCE_DEMOTE_WORK: &str = "UPDATE sources SET is_primary = ?, priority = 100, \
    updated_at = ? WHERE work_id = ?";

const SOURCE_COLS: &str = "id, work_id, provider, ext_id, url, title, author, \
    description, cover_url, kind, publish_status, is_primary, priority, enabled, list_state, \
    health, last_error, last_polled_at, last_ok_at, last_change_at, consecutive_failures, \
    consecutive_empty, poll_interval_ms, next_poll_at, created_at, updated_at";

const SOURCE_SET_LIST_STATE: &str =
    "UPDATE sources SET list_state = ?, updated_at = ? WHERE id = ?";

const SOURCE_SET_COVER_URL: &str = "UPDATE sources SET cover_url = ?, updated_at = ? WHERE id = ?";

const SOURCE_RECORD_POLL: &str = "UPDATE sources SET health = ?, last_error = ?, \
    last_polled_at = ?, \
    last_ok_at = CASE WHEN ? THEN ? ELSE last_ok_at END, \
    last_change_at = CASE WHEN ? THEN ? ELSE last_change_at END, \
    consecutive_failures = CASE WHEN ? THEN 0 ELSE consecutive_failures + 1 END, \
    consecutive_empty = CASE WHEN ? AND NOT ? THEN consecutive_empty + 1 ELSE 0 END, \
    poll_interval_ms = ?, next_poll_at = ?, updated_at = ? \
    WHERE id = ?";

/// Restores the poll bookkeeping a legacy install recorded for a source, and
/// the listing state it starts with. Scheduling is deliberately untouched: a
/// source that has never been polled by this instance keeps `next_poll_at`
/// and gets its first poll spread like any other.
const SOURCE_APPLY_IMPORT_STATE: &str = "UPDATE sources SET health = ?, last_error = ?, \
    last_ok_at = ?, last_polled_at = ?, consecutive_failures = ?, \
    list_state = COALESCE(?, list_state), last_change_at = COALESCE(?, last_change_at), \
    updated_at = ? WHERE id = ?";

const SOURCE_DUE: &str = "SELECT id, work_id, provider, ext_id, url, title, author, \
    description, cover_url, kind, publish_status, is_primary, priority, enabled, list_state, \
    health, last_error, last_polled_at, last_ok_at, last_change_at, consecutive_failures, \
    consecutive_empty, poll_interval_ms, next_poll_at, created_at, updated_at \
    FROM sources s WHERE s.enabled = ? AND s.next_poll_at <= ? \
    AND NOT EXISTS (SELECT 1 FROM library l \
    WHERE l.work_id = s.work_id AND l.dropped_at IS NOT NULL) \
    ORDER BY s.next_poll_at ASC, s.id ASC LIMIT ?";

/// Every enabled source, due or not (a "check everything" sweep).
const SOURCE_ENABLED: &str = "SELECT id, work_id, provider, ext_id, url, title, author, \
    description, cover_url, kind, publish_status, is_primary, priority, enabled, list_state, \
    health, last_error, last_polled_at, last_ok_at, last_change_at, consecutive_failures, \
    consecutive_empty, poll_interval_ms, next_poll_at, created_at, updated_at \
    FROM sources s WHERE s.enabled = ? \
    AND NOT EXISTS (SELECT 1 FROM library l \
    WHERE l.work_id = s.work_id AND l.dropped_at IS NOT NULL) ORDER BY s.id ASC LIMIT ?";

pub(crate) const SOURCE_WORK_OF: &str = "SELECT work_id FROM sources WHERE id = ?";

// --- one body, instantiated for both backends ------------------------------

crate::repo! {
    group Sources;

    /// Inserts a source and returns its id.
    async fn insert(pool: &Pool, source: &NewSource, now: Timestamp) -> Result<SourceId> {
        let id = qs::<i64>(SOURCE_INSERT)
            .bind(source.work_id.0)
            .bind(&source.provider)
            .bind(&source.ext_id)
            .bind(&source.url)
            .bind(source.title.as_deref())
            .bind(source.author.as_deref())
            .bind(source.description.as_deref())
            .bind(&source.cover_url)
            .bind(source.kind.as_str())
            .bind(source.publish_status.as_str())
            .bind(source.is_primary)
            .bind(source.priority)
            .bind(source.enabled)
            .bind(now.as_micros())
            .bind(now.as_micros())
            .fetch_one(pool)
            .await
            .map_err(sql_err)?;
        Ok(SourceId(id.0))
    }

    /// Fetches one source by id.
    async fn get(pool: &Pool, id: SourceId) -> Result<Option<Source>> {
        qa::<Source>(SOURCE_GET).bind(id.0).fetch_optional(pool).await.map_err(sql_err)
    }

    /// Fetches a source by its `(provider, ext_id)` identity.
    async fn by_provider_ext(pool: &Pool, provider: &str, ext_id: &str) -> Result<Option<Source>> {
        qa::<Source>(SOURCE_BY_EXT)
            .bind(provider)
            .bind(ext_id)
            .fetch_optional(pool)
            .await
            .map_err(sql_err)
    }

    /// Lists a work's sources, primary first.
    async fn list_for_work(pool: &Pool, work_id: WorkId) -> Result<Vec<Source>> {
        qa::<Source>(SOURCE_LIST_FOR_WORK)
            .bind(work_id.0)
            .fetch_all(pool)
            .await
            .map_err(sql_err)
    }

    /// Makes one source the work's only primary.
    async fn set_primary(pool: &Pool, id: SourceId, now: Timestamp) -> Result<()> {
        let mut tx = begin(pool).await?;
        q(SOURCE_DEMOTE_ALL)
            .bind(false)
            .bind(now.as_micros())
            .bind(id.0)
            .bind(id.0)
            .execute(&mut *tx)
            .await
            .map_err(sql_err)?;
        q(SOURCE_PROMOTE)
            .bind(true)
            .bind(now.as_micros())
            .bind(id.0)
            .execute(&mut *tx)
            .await
            .map_err(sql_err)?;
        tx.commit().await.map_err(sql_err)?;
        Ok(())
    }

    /// Sets a source's place in the work's failover order (lower is
    /// tried first). Priority `0` is the primary: the source is promoted
    /// and the others fall back behind it.
    async fn set_priority(pool: &Pool, id: SourceId, priority: i64, now: Timestamp) -> Result<()> {
        if priority <= 0 {
            return set_primary(pool, id, now).await;
        }
        q(SOURCE_SET_PRIORITY)
            .bind(priority)
            .bind(now.as_micros())
            .bind(id.0)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(())
    }

    /// Removes a source. `false` when there is no such source or it is the
    /// work's last one: a work always keeps a place to read. When the
    /// primary source goes, the first source behind it takes over.
    async fn delete(pool: &Pool, id: SourceId, now: Timestamp) -> Result<bool> {
        let mut tx = begin(pool).await?;
        q(SOURCE_LOCK_WORK)
            .bind(id.0)
            .execute(&mut *tx)
            .await
            .map_err(sql_err)?;
        let Some(work_id) = qs::<i64>(SOURCE_WORK_OF)
            .bind(id.0)
            .fetch_optional(&mut *tx)
            .await
            .map_err(sql_err)?
        else {
            return Ok(false);
        };
        let was_primary: bool = qs::<bool>(SOURCE_IS_PRIMARY)
            .bind(id.0)
            .fetch_one(&mut *tx)
            .await
            .map_err(sql_err)?
            .0;
        let successor = qs::<i64>(SOURCE_SUCCESSOR)
            .bind(work_id.0)
            .bind(id.0)
            .fetch_optional(&mut *tx)
            .await
            .map_err(sql_err)?;
        let Some(successor) = successor else {
            // The work's only source stays.
            return Ok(false);
        };
        q(SOURCE_DELETE)
            .bind(id.0)
            .execute(&mut *tx)
            .await
            .map_err(sql_err)?;
        if was_primary {
            q(SOURCE_DEMOTE_WORK)
                .bind(false)
                .bind(now.as_micros())
                .bind(work_id.0)
                .execute(&mut *tx)
                .await
                .map_err(sql_err)?;
            q(SOURCE_PROMOTE)
                .bind(true)
                .bind(now.as_micros())
                .bind(successor.0)
                .execute(&mut *tx)
                .await
                .map_err(sql_err)?;
        }
        tx.commit().await.map_err(sql_err)?;
        Ok(true)
    }

    /// The primary source of each of `works` that has one (one query,
    /// however many works).
    async fn primary_of(pool: &Pool, works: &[WorkId]) -> Result<Vec<Source>> {
        let mut out = Vec::new();
        for chunk in works.chunks(500) {
            let mut b = builder();
            b.push("SELECT ");
            b.push(SOURCE_COLS);
            b.push(" FROM sources WHERE is_primary = ");
            b.push_bind(true);
            b.push(" AND work_id IN (");
            let mut sep = b.separated(", ");
            for work_id in chunk {
                sep.push_bind(work_id.0);
            }
            sep.push_unseparated(") ORDER BY work_id ASC");
            let rows = b.build().fetch_all(pool).await.map_err(sql_err)?;
            for row in &rows {
                out.push(Source::from_row(row).map_err(sql_err)?);
            }
        }
        Ok(out)
    }

    /// Enables or disables polling of a source.
    async fn set_enabled(pool: &Pool, id: SourceId, enabled: bool, now: Timestamp) -> Result<()> {
        q(SOURCE_SET_ENABLED)
            .bind(enabled)
            .bind(now.as_micros())
            .bind(id.0)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(())
    }

    /// Replaces the engine's persisted list state (`wf_engine::ListState` JSON).
    async fn set_list_state(pool: &Pool, id: SourceId, list_state: &str, now: Timestamp) -> Result<()> {
        q(SOURCE_SET_LIST_STATE)
            .bind(list_state)
            .bind(now.as_micros())
            .bind(id.0)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(())
    }

    /// Records the cover address whose image is the one on hand for this
    /// source. A poll compares the listing's cover address with it and asks
    /// for the image only when they differ.
    async fn set_cover_url(pool: &Pool, id: SourceId, cover_url: &str, now: Timestamp) -> Result<()> {
        q(SOURCE_SET_COVER_URL)
            .bind(cover_url)
            .bind(now.as_micros())
            .bind(id.0)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(())
    }

    /// Records the outcome of one poll: health, timestamps, failure/empty
    /// streaks and the next scheduled poll.
    async fn record_poll(
        pool: &Pool,
        id: SourceId,
        outcome: &PollOutcome,
        now: Timestamp,
    ) -> Result<()> {
        let is_ok = outcome.health == SourceHealth::Ok;
        q(SOURCE_RECORD_POLL)
            .bind(outcome.health.as_str())
            .bind(outcome.error.as_deref().unwrap_or(""))
            .bind(now.as_micros())
            .bind(is_ok)
            .bind(now.as_micros())
            .bind(outcome.changed)
            .bind(now.as_micros())
            .bind(is_ok)
            .bind(is_ok)
            .bind(outcome.changed)
            .bind(outcome.poll_interval_ms)
            .bind(outcome.next_poll_at.as_micros())
            .bind(now.as_micros())
            .bind(id.0)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(())
    }

    /// Restores a source's poll bookkeeping from the legacy app (see
    /// [`ImportSourceState`](crate::ImportSourceState)). Nothing here decides
    /// when it is next polled.
    async fn apply_import_state(
        pool: &Pool,
        id: SourceId,
        state: &ImportSourceState,
        now: Timestamp,
    ) -> Result<()> {
        q(SOURCE_APPLY_IMPORT_STATE)
            .bind(state.health.as_str())
            .bind(&state.last_error)
            .bind(state.last_ok_at.map(Timestamp::as_micros))
            .bind(state.last_polled_at.map(Timestamp::as_micros))
            .bind(state.consecutive_failures)
            .bind(state.list_state.as_deref())
            .bind(state.last_change_at.map(Timestamp::as_micros))
            .bind(now.as_micros())
            .bind(id.0)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(())
    }

    /// Sources in id order after `after`, switched on or off as asked, or
    /// both. The scheduler's listings only know enabled sources; this one
    /// is for the owner, who otherwise cannot see a source that is off — nor
    /// find it to switch it back on.
    async fn list_every(
        pool: &Pool,
        after: Option<SourceId>,
        enabled: Option<bool>,
        limit: i64,
    ) -> Result<Vec<Source>> {
        let mut b = builder();
        b.push("SELECT ");
        b.push(SOURCE_COLS);
        b.push(" FROM sources WHERE 1=1");
        if let Some(after) = after {
            b.push(" AND id > ").push_bind(after.0);
        }
        if let Some(enabled) = enabled {
            b.push(" AND enabled = ").push_bind(enabled);
        }
        b.push(" ORDER BY id ASC LIMIT ");
        b.push_bind(limit);
        let rows = b.build().fetch_all(pool).await.map_err(sql_err)?;
        rows.iter()
            .map(Source::from_row)
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(sql_err)
    }

    /// How many sources are switched on, and how many off.
    async fn enabled_counts(pool: &Pool) -> Result<(i64, i64)> {
        qa::<(i64, i64)>(SOURCE_ENABLED_COUNTS)
            .fetch_one(pool)
            .await
            .map_err(sql_err)
    }

    /// Sources switched off, the most recently added first: the owner's
    /// list, where the one just switched off is the one being looked for.
    async fn newest_switched_off(pool: &Pool, limit: i64) -> Result<Vec<Source>> {
        let mut b = builder();
        b.push("SELECT ");
        b.push(SOURCE_COLS);
        b.push(" FROM sources WHERE NOT enabled ORDER BY id DESC LIMIT ");
        b.push_bind(limit);
        let rows = b.build().fetch_all(pool).await.map_err(sql_err)?;
        rows.iter()
            .map(Source::from_row)
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(sql_err)
    }

    /// Sources due for a poll now, most overdue first.
    async fn due(pool: &Pool, now: Timestamp, limit: i64) -> Result<Vec<Source>> {
        qa::<Source>(SOURCE_DUE)
            .bind(true)
            .bind(now.as_micros())
            .bind(limit)
            .fetch_all(pool)
            .await
            .map_err(sql_err)
    }

    /// Every enabled source, whether due or not, in id order.
    async fn list_enabled(pool: &Pool, limit: i64) -> Result<Vec<Source>> {
        qa::<Source>(SOURCE_ENABLED)
            .bind(true)
            .bind(limit)
            .fetch_all(pool)
            .await
            .map_err(sql_err)
    }

    /// When the next poll of any enabled source falls due.
    async fn next_poll(pool: &Pool) -> Result<Option<Timestamp>> {
        let row = qa::<(Option<i64>,)>(SOURCE_NEXT_POLL)
            .bind(true)
            .fetch_one(pool)
            .await
            .map_err(sql_err)?;
        Ok(row.0.map(Timestamp::from_micros))
    }

    /// Tracked works per provider whose primary source is not answering as
    /// it should, the provider with the most waiting first.
    async fn degraded(pool: &Pool) -> Result<Vec<(String, i64)>> {
        qa::<(String, i64)>(SOURCE_DEGRADED)
            .bind(true)
            .bind(true)
            .fetch_all(pool)
            .await
            .map_err(sql_err)
    }

    /// The work a source belongs to.
    async fn work_of(pool: &Pool, id: SourceId) -> Result<i64> {
        let row = qs::<i64>(SOURCE_WORK_OF).bind(id.0).fetch_one(pool).await.map_err(sql_err)?;
        Ok(row.0)
    }
}
