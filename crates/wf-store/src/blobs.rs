//! Blobs: the catalogue of content-addressed objects (bytes live in the blob
//! store owned by `wf-content`; this is the index).

use wf_core::Result;
use wf_core::time::Timestamp;

use crate::row::*;
use crate::support::sql_err;

const BLOB_UPSERT: &str = "INSERT INTO blobs (key, kind, size, content_type, created_at, \
    last_access_at) VALUES (?, ?, ?, ?, ?, ?) \
    ON CONFLICT (key) DO UPDATE SET kind = excluded.kind, size = excluded.size, \
    content_type = excluded.content_type, last_access_at = excluded.last_access_at";

const BLOB_GET: &str = "SELECT key, kind, size, content_type, created_at, last_access_at \
    FROM blobs WHERE key = ?";

const BLOB_TOUCH: &str = "UPDATE blobs SET last_access_at = ? WHERE key = ?";

const BLOB_DELETE: &str = "DELETE FROM blobs WHERE key = ?";

/// Blobs not referenced by any page, cover, chapter content or work cover,
/// oldest first — the garbage-collection candidate list.
const BLOB_ORPHANS: &str = "SELECT key, kind, size, content_type, created_at, \
    last_access_at FROM blobs b \
    WHERE NOT EXISTS (SELECT 1 FROM pages p WHERE p.blob_key = b.key) \
      AND NOT EXISTS (SELECT 1 FROM covers c WHERE c.blob_key = b.key) \
      AND NOT EXISTS (SELECT 1 FROM chapters ch WHERE ch.content_key = b.key) \
      AND NOT EXISTS (SELECT 1 FROM works w WHERE w.cover_key = b.key) \
      AND b.created_at < ? \
    ORDER BY b.created_at ASC LIMIT ?";

crate::repo! {
    group Blobs;

    /// Upserts a catalogue entry.
    async fn put(pool: &Pool, blob: &NewBlob) -> Result<()> {
        q(BLOB_UPSERT)
            .bind(&blob.key)
            .bind(&blob.kind)
            .bind(blob.size)
            .bind(&blob.content_type)
            .bind(blob.created_at.as_micros())
            .bind(blob.last_access_at.map(Timestamp::as_micros))
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(())
    }

    /// One catalogue entry by key.
    async fn get(pool: &Pool, key: &str) -> Result<Option<Blob>> {
        qa::<Blob>(BLOB_GET).bind(key).fetch_optional(pool).await.map_err(sql_err)
    }

    /// Bumps the last-access time (LRU bookkeeping).
    async fn touch(pool: &Pool, key: &str, at: Timestamp) -> Result<()> {
        q(BLOB_TOUCH)
            .bind(at.as_micros())
            .bind(key)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(())
    }

    /// Deletes a catalogue entry; returns whether it existed.
    async fn delete(pool: &Pool, key: &str) -> Result<bool> {
        let res = q(BLOB_DELETE).bind(key).execute(pool).await.map_err(sql_err)?;
        Ok(res.rows_affected() > 0)
    }

    /// Blobs nothing points at (created before `older_than`), oldest first.
    async fn orphans(pool: &Pool, older_than: Timestamp, limit: i64) -> Result<Vec<Blob>> {
        qa::<Blob>(BLOB_ORPHANS)
            .bind(older_than.as_micros())
            .bind(limit)
            .fetch_all(pool)
            .await
            .map_err(sql_err)
    }
}
