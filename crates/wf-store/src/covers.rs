//! Covers: cover image metadata pointing into the blob store.

use wf_core::Result;
use wf_core::ids::WorkId;

use crate::row::*;
use crate::support::sql_err;

const COVER_UPSERT: &str = "INSERT INTO covers (key, work_id, url, blob_key, content_type, \
    width, height, fetched_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?) \
    ON CONFLICT (key) DO UPDATE SET work_id = excluded.work_id, url = excluded.url, \
    blob_key = excluded.blob_key, content_type = excluded.content_type, \
    width = excluded.width, height = excluded.height, fetched_at = excluded.fetched_at";

const COVER_GET: &str = "SELECT key, work_id, url, blob_key, content_type, width, height, \
    fetched_at FROM covers WHERE key = ?";

const COVER_LIST_FOR_WORK: &str = "SELECT key, work_id, url, blob_key, content_type, width, \
    height, fetched_at FROM covers WHERE work_id = ? ORDER BY key ASC";

const COVER_DELETE: &str = "DELETE FROM covers WHERE key = ?";

crate::repo! {
    group Covers;

    /// Upserts a cover, keyed by its content-addressed key.
    async fn put(pool: &Pool, cover: &NewCover) -> Result<()> {
        q(COVER_UPSERT)
            .bind(&cover.key)
            .bind(cover.work_id.map(|w| w.0))
            .bind(&cover.url)
            .bind(&cover.blob_key)
            .bind(&cover.content_type)
            .bind(cover.width)
            .bind(cover.height)
            .bind(cover.fetched_at.map(wf_core::time::Timestamp::as_micros))
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(())
    }

    /// One cover by key.
    async fn get(pool: &Pool, key: &str) -> Result<Option<Cover>> {
        qa::<Cover>(COVER_GET).bind(key).fetch_optional(pool).await.map_err(sql_err)
    }

    /// Covers attached to a work.
    async fn list_for_work(pool: &Pool, work_id: WorkId) -> Result<Vec<Cover>> {
        qa::<Cover>(COVER_LIST_FOR_WORK)
            .bind(work_id.0)
            .fetch_all(pool)
            .await
            .map_err(sql_err)
    }

    /// Deletes a cover; returns whether it existed.
    async fn delete(pool: &Pool, key: &str) -> Result<bool> {
        let res = q(COVER_DELETE).bind(key).execute(pool).await.map_err(sql_err)?;
        Ok(res.rows_affected() > 0)
    }
}
