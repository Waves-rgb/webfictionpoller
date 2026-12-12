//! Reading progress and read state, with library counter maintenance in the
//! same transaction as every mutation.

use sqlx::Row;
use wf_core::Result;
use wf_core::ids::{ChapterId, SourceId};
use wf_core::time::Timestamp;

use crate::row::*;
use crate::sources::SOURCE_WORK_OF;
use crate::support::{Scalar, sql_err};

const PROGRESS_SET: &str = "UPDATE chapters SET progress = ?, progress_at = ?, \
    progress_origin = ?, read_at = COALESCE(?, read_at) WHERE id = ?";

const PROGRESS_CLEAR: &str = "UPDATE chapters SET read_at = NULL, progress = 0, \
    progress_origin = NULL WHERE id = ?";

const PROGRESS_RESOLVE_WORK: &str = "SELECT s.work_id FROM sources s \
    JOIN chapters c ON c.source_id = s.id WHERE c.id = ? LIMIT 1";

const PROGRESS_THROUGH_ORD: &str = "SELECT ord FROM chapters WHERE id = ? AND source_id = ?";

const PROGRESS_THROUGH_MARK_READ: &str = "UPDATE chapters SET read_at = ?, progress = 1, \
    progress_at = ?, progress_origin = ? \
    WHERE source_id = ? AND ord <= ? AND read_at IS NULL";

const PROGRESS_THROUGH_MARK_UNREAD: &str = "UPDATE chapters SET read_at = NULL, progress = 0, \
    progress_origin = NULL WHERE source_id = ? AND ord <= ? AND read_at IS NOT NULL";

const PROGRESS_REMOTE: &str = "UPDATE chapters SET progress = ?, progress_at = ?, \
    progress_origin = ?, read_at = COALESCE(read_at, ?) WHERE id = ?";

const LIBRARY_LAST_READ_REMOTE: &str = "UPDATE library SET last_read_at = CASE \
    WHEN last_read_at IS NULL THEN ? WHEN last_read_at < ? THEN ? ELSE last_read_at END, \
    updated_at = ? WHERE work_id = ?";

crate::repo! {
    group Progress;

    /// Sets per-chapter progress (0..1). A `read_at` of `None` keeps the
    /// existing read state, unless `progress >= 1` which marks the chapter
    /// read (the end of a chapter is read). Updates the work's `current_*`
    /// to the furthest given chapter and its counters in the same
    /// transaction.
    async fn set_progress(
        pool: &Pool,
        chapter_ids: &[ChapterId],
        progress: f64,
        read_at: Option<Timestamp>,
        origin: ProgressOrigin,
        now: Timestamp,
    ) -> Result<()> {
        if chapter_ids.is_empty() {
            return Ok(());
        }
        let effective_read = read_at.or((progress >= 1.0).then_some(now));
        let mut tx = begin(pool).await?;
        for id in chapter_ids {
            q(PROGRESS_SET)
                .bind(progress)
                .bind(now.as_micros())
                .bind(origin.as_str())
                .bind(effective_read.map(Timestamp::as_micros))
                .bind(id.0)
                .execute(&mut *tx)
                .await
                .map_err(sql_err)?;
        }

        let mut b = builder();
        b.push("SELECT id FROM chapters WHERE id IN (");
        let mut sep = b.separated(", ");
        for id in chapter_ids {
            sep.push_bind(id.0);
        }
        sep.push_unseparated(") ORDER BY ord DESC, id DESC LIMIT 1");
        let rows = b.build().fetch_all(&mut *tx).await.map_err(sql_err)?;
        let current = rows
            .first()
            .map(|r| r.try_get::<i64, _>("id"))
            .transpose()
            .map_err(sql_err)?;

        let work: Option<Scalar<i64>> = match chapter_ids.first() {
            Some(first) => qs::<i64>(PROGRESS_RESOLVE_WORK)
                .bind(first.0)
                .fetch_optional(&mut *tx)
                .await
                .map_err(sql_err)?,
            None => None,
        };

        if let Some(current) = current {
            let mut lb = builder();
            lb.push("UPDATE library SET current_chapter_id = ")
                .push_bind(current)
                .push(", current_progress = ")
                .push_bind(progress);
            if let Some(ra) = effective_read {
                lb.push(", last_read_at = CASE WHEN last_read_at IS NULL \
                    OR last_read_at < ");
                lb.push_bind(ra.as_micros());
                lb.push(" THEN ");
                lb.push_bind(ra.as_micros());
                lb.push(" ELSE last_read_at END");
            }
            lb.push(", updated_at = ");
            lb.push_bind(now.as_micros());
            lb.push(" WHERE work_id = (SELECT s.work_id FROM sources s \
                JOIN chapters c ON c.source_id = s.id WHERE c.id = ");
            lb.push_bind(current);
            lb.push(')');
            if work.is_some() {
                lb.build().execute(&mut *tx).await.map_err(sql_err)?;
            }
        }

        if let Some(work_id) = work {
            recount_work_tx(&mut tx, work_id.0, now.as_micros()).await?;
        }
        tx.commit().await.map_err(sql_err)?;
        Ok(())
    }

    /// Marks one chapter read (progress 1, `read_at` now).
    async fn mark_read(pool: &Pool, id: ChapterId, now: Timestamp) -> Result<()> {
        set_progress(pool, &[id], 1.0, Some(now), ProgressOrigin::Local, now).await
    }

    /// Marks many chapters read.
    async fn mark_read_many(pool: &Pool, ids: &[ChapterId], now: Timestamp) -> Result<()> {
        set_progress(pool, ids, 1.0, Some(now), ProgressOrigin::Local, now).await
    }

    /// Marks everything in this source up to and including the chapter read.
    async fn mark_read_through(
        pool: &Pool,
        source_id: SourceId,
        id: ChapterId,
        now: Timestamp,
    ) -> Result<()> {
        let mut tx = begin(pool).await?;
        let ord = qs::<i64>(PROGRESS_THROUGH_ORD)
            .bind(id.0)
            .bind(source_id.0)
            .fetch_one(&mut *tx)
            .await
            .map_err(sql_err)?;
        let work: Option<Scalar<i64>> = qs::<i64>(SOURCE_WORK_OF)
            .bind(source_id.0)
            .fetch_optional(&mut *tx)
            .await
            .map_err(sql_err)?;
        q(PROGRESS_THROUGH_MARK_READ)
            .bind(now.as_micros())
            .bind(now.as_micros())
            .bind(ProgressOrigin::Local.as_str())
            .bind(source_id.0)
            .bind(ord.0)
            .execute(&mut *tx)
            .await
            .map_err(sql_err)?;
        if let Some(work_id) = work {
            let wid = work_id.0;
            let mut lb = builder();
            lb.push("UPDATE library SET current_chapter_id = ");
            lb.push_bind(id.0);
            lb.push(", current_progress = 1, last_read_at = CASE WHEN last_read_at IS NULL \
                OR last_read_at < ");
            lb.push_bind(now.as_micros());
            lb.push(" THEN ");
            lb.push_bind(now.as_micros());
            lb.push(" ELSE last_read_at END, updated_at = ");
            lb.push_bind(now.as_micros());
            lb.push(" WHERE work_id = ");
            lb.push_bind(wid);
            lb.build().execute(&mut *tx).await.map_err(sql_err)?;
            recount_work_tx(&mut tx, wid, now.as_micros()).await?;
        }
        tx.commit().await.map_err(sql_err)?;
        Ok(())
    }

    /// Clears read state of one chapter.
    async fn mark_unread(pool: &Pool, id: ChapterId, now: Timestamp) -> Result<()> {
        mark_unread_many(pool, &[id], now).await
    }

    /// Clears read state of many chapters, then repairs counters.
    async fn mark_unread_many(pool: &Pool, ids: &[ChapterId], now: Timestamp) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let mut tx = begin(pool).await?;
        for id in ids {
            q(PROGRESS_CLEAR)
                .bind(id.0)
                .execute(&mut *tx)
                .await
                .map_err(sql_err)?;
        }
        let work: Option<Scalar<i64>> = match ids.first() {
            Some(first) => qs::<i64>(PROGRESS_RESOLVE_WORK)
                .bind(first.0)
                .fetch_optional(&mut *tx)
                .await
                .map_err(sql_err)?,
            None => None,
        };
        if let Some(work_id) = work {
            recount_work_tx(&mut tx, work_id.0, now.as_micros()).await?;
        }
        tx.commit().await.map_err(sql_err)?;
        Ok(())
    }

    /// Records reading that happened elsewhere (a sync source), without
    /// moving the work's continue-reading pointer: the owner reads on here,
    /// and the sync only fills in what they read at the other place. Each row
    /// is stamped with its own `at`; a chapter that is already read keeps its
    /// earlier `read_at`. `last_read_at` and the counters are repaired in the
    /// same transaction. An empty batch is a no-op.
    async fn apply_remote(
        pool: &Pool,
        rows: &[RemoteProgress],
        origin: ProgressOrigin,
        now: Timestamp,
    ) -> Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let mut tx = begin(pool).await?;
        let mut latest_read = None::<Timestamp>;
        for row in rows {
            q(PROGRESS_REMOTE)
                .bind(row.progress.clamp(0.0, 1.0))
                .bind(row.at.as_micros())
                .bind(origin.as_str())
                .bind(row.read_at.map(Timestamp::as_micros))
                .bind(row.id.0)
                .execute(&mut *tx)
                .await
                .map_err(sql_err)?;
            if let Some(read_at) = row.read_at {
                latest_read = Some(latest_read.map_or(read_at, |old: Timestamp| old.max(read_at)));
            }
        }

        let work_id: Option<i64> = qs::<i64>(PROGRESS_RESOLVE_WORK)
            .bind(rows[0].id.0)
            .fetch_optional(&mut *tx)
            .await
            .map_err(sql_err)?
            .map(|id| id.0);
        if let (Some(work_id), Some(latest_read)) = (work_id, latest_read) {
            let micros = latest_read.as_micros();
            q(LIBRARY_LAST_READ_REMOTE)
                .bind(micros)
                .bind(micros)
                .bind(micros)
                .bind(now.as_micros())
                .bind(work_id)
                .execute(&mut *tx)
                .await
                .map_err(sql_err)?;
        }
        if let Some(work_id) = work_id {
            recount_work_tx(&mut tx, work_id, now.as_micros()).await?;
        }
        tx.commit().await.map_err(sql_err)?;
        Ok(())
    }

    /// Clears read state for everything in this source up to and including
    /// the chapter, then repairs counters.
    async fn mark_unread_through(
        pool: &Pool,
        source_id: SourceId,
        id: ChapterId,
        now: Timestamp,
    ) -> Result<()> {
        let mut tx = begin(pool).await?;
        let ord = qs::<i64>(PROGRESS_THROUGH_ORD)
            .bind(id.0)
            .bind(source_id.0)
            .fetch_one(&mut *tx)
            .await
            .map_err(sql_err)?;
        let work: Option<Scalar<i64>> = qs::<i64>(SOURCE_WORK_OF)
            .bind(source_id.0)
            .fetch_optional(&mut *tx)
            .await
            .map_err(sql_err)?;
        q(PROGRESS_THROUGH_MARK_UNREAD)
            .bind(source_id.0)
            .bind(ord.0)
            .execute(&mut *tx)
            .await
            .map_err(sql_err)?;
        if let Some(work_id) = work {
            recount_work_tx(&mut tx, work_id.0, now.as_micros()).await?;
        }
        tx.commit().await.map_err(sql_err)?;
        Ok(())
    }
}
