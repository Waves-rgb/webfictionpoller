//! Reading progress and read state, with library counter maintenance in the
//! same transaction as every mutation.

use sqlx::Row;
use wf_core::Result;
use wf_core::ids::{ChapterId, SourceId};
use wf_core::time::Timestamp;

use crate::row::*;
use crate::sources::SOURCE_WORK_OF;
use crate::support::{Scalar, json_text, sql_err};

/// Chapters per batched statement in [`Progress::set_progress`] (one value
/// each, under both engines' parameter limits).
const PROGRESS_CHUNK: usize = 300;

/// What a write of progress does to the chapters' stored text anchors.
/// Public only because the repository macro makes every function of a group
/// public; it is not named outside this module.
pub enum Anchor<'a> {
    /// Lets them go: the fraction is written without the anchor that went
    /// with the old one, and that anchor would now name another place.
    Clear,
    /// Keeps the given one beside the fraction (a reader that measured both).
    Set(Option<&'a str>),
}

const LEGACY_SCROLL_READ: &str = "SELECT extras FROM chapters WHERE id = ?";

const LEGACY_SCROLL_WRITE: &str = "UPDATE chapters SET extras = ? WHERE id = ?";

const PROGRESS_SET_HEAD: &str = "UPDATE chapters SET progress = ";

const PROGRESS_FURTHEST: &str = "SELECT id, ord FROM chapters WHERE id IN (";

const PROGRESS_CLEAR: &str = "UPDATE chapters SET read_at = NULL, progress = 0, \
    progress_origin = NULL, progress_anchor = NULL WHERE id = ?";

const PROGRESS_RESOLVE_WORK: &str = "SELECT s.work_id FROM sources s \
    JOIN chapters c ON c.source_id = s.id WHERE c.id = ? LIMIT 1";

const PROGRESS_THROUGH_ORD: &str = "SELECT ord FROM chapters WHERE id = ? AND source_id = ?";

const PROGRESS_THROUGH_MARK_READ: &str = "UPDATE chapters SET read_at = ?, progress = 1, \
    progress_at = ?, progress_origin = ? \
    WHERE source_id = ? AND ord <= ? AND read_at IS NULL";

const PROGRESS_THROUGH_MARK_UNREAD: &str = "UPDATE chapters SET read_at = NULL, progress = 0, \
    progress_origin = NULL, progress_anchor = NULL \
    WHERE source_id = ? AND ord <= ? AND read_at IS NOT NULL";

const PROGRESS_REMOTE: &str = "UPDATE chapters SET progress = ?, progress_at = ?, \
    progress_origin = ?, read_at = COALESCE(read_at, ?), progress_anchor = NULL WHERE id = ?";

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
    ///
    /// No text anchor is given, so the chapters' anchors are let go: one
    /// kept beside a fraction written from elsewhere would name another
    /// place (the reader writes both through [`Progress::set_position`]).
    ///
    /// The chapters are written a few hundred per statement: a carry-over or
    /// a restored backup names thousands, and each is then not a round trip.
    async fn set_progress(
        pool: &Pool,
        chapter_ids: &[ChapterId],
        progress: f64,
        read_at: Option<Timestamp>,
        origin: ProgressOrigin,
        now: Timestamp,
    ) -> Result<()> {
        write_progress(pool, chapter_ids, progress, Anchor::Clear, read_at, origin, now).await
    }

    /// Sets where the reader is in one chapter: the fraction, and the first
    /// words of the passage in view. The words still name the place when a
    /// change of type size has moved every line; they are kept beside the
    /// fraction, for whichever browser or device opens the chapter next.
    /// A pixel offset an import carried for the chapter is let go here: the
    /// reader that reports a place has been there.
    async fn set_position(
        pool: &Pool,
        id: ChapterId,
        progress: f64,
        anchor: Option<&str>,
        now: Timestamp,
    ) -> Result<()> {
        write_progress(
            pool,
            std::slice::from_ref(&id),
            progress,
            Anchor::Set(anchor),
            None,
            ProgressOrigin::Local,
            now,
        )
        .await?;
        forget_legacy_scroll(pool, id).await
    }

    /// Forgets `legacy_scroll_px`, the offset the legacy reader kept in
    /// pixels, from a chapter's extras. Nothing else in the extras moves.
    async fn forget_legacy_scroll(pool: &Pool, id: ChapterId) -> Result<()> {
        let Some(Scalar(text)) = qs::<String>(LEGACY_SCROLL_READ)
            .bind(id.0)
            .fetch_optional(pool)
            .await
            .map_err(sql_err)?
        else {
            return Ok(());
        };
        let Ok(mut extras) = serde_json::from_str::<serde_json::Value>(&text) else {
            return Ok(());
        };
        let Some(object) = extras.as_object_mut() else {
            return Ok(());
        };
        if object.remove("legacy_scroll_px").is_none() {
            return Ok(());
        }
        let text = json_text(&extras)?;
        q(LEGACY_SCROLL_WRITE)
            .bind(text)
            .bind(id.0)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(())
    }

    /// The one body behind [`Progress::set_progress`] and
    /// [`Progress::set_position`]; not for calling directly.
    #[doc(hidden)]
    async fn write_progress(
        pool: &Pool,
        chapter_ids: &[ChapterId],
        progress: f64,
        anchor: Anchor<'_>,
        read_at: Option<Timestamp>,
        origin: ProgressOrigin,
        now: Timestamp,
    ) -> Result<()> {
        if chapter_ids.is_empty() {
            return Ok(());
        }
        let effective_read = read_at.or((progress >= 1.0).then_some(now));
        let mut tx = begin(pool).await?;
        for chunk in chapter_ids.chunks(PROGRESS_CHUNK) {
            let mut b = builder();
            b.push(PROGRESS_SET_HEAD)
                .push_bind(progress)
                .push(", progress_at = ")
                .push_bind(now.as_micros())
                .push(", progress_origin = ")
                .push_bind(origin.as_str())
                .push(", read_at = COALESCE(")
                .push_bind(effective_read.map(Timestamp::as_micros))
                .push(", read_at)");
            match anchor {
                Anchor::Clear => {
                    b.push(", progress_anchor = NULL");
                }
                Anchor::Set(text) => {
                    b.push(", progress_anchor = ").push_bind(text);
                }
            }
            b.push(" WHERE id IN (");
            let mut sep = b.separated(", ");
            for id in chunk {
                sep.push_bind(id.0);
            }
            sep.push_unseparated(")");
            b.build().execute(&mut *tx).await.map_err(sql_err)?;
        }

        // The furthest chapter named: each chunk's best, then the best of
        // those. The chunks hold every chapter exactly once.
        let mut furthest: Option<(i64, i64)> = None;
        for chunk in chapter_ids.chunks(PROGRESS_CHUNK) {
            let mut b = builder();
            b.push(PROGRESS_FURTHEST);
            let mut sep = b.separated(", ");
            for id in chunk {
                sep.push_bind(id.0);
            }
            sep.push_unseparated(") ORDER BY ord DESC, id DESC LIMIT 1");
            if let Some(row) = b
                .build()
                .fetch_optional(&mut *tx)
                .await
                .map_err(sql_err)?
            {
                let id: i64 = row.try_get("id").map_err(sql_err)?;
                let ord: i64 = row.try_get("ord").map_err(sql_err)?;
                if furthest.is_none_or(|best| (ord, id) > best) {
                    furthest = Some((ord, id));
                }
            }
        }
        let current = furthest.map(|(_, id)| id);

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
