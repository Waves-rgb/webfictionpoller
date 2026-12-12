//! Pages: comic page (and in-chapter image) manifests.

use wf_core::Result;
use wf_core::ids::ChapterId;
use wf_core::time::Timestamp;

use crate::row::*;
use crate::support::{json_text, sql_err};

const PAGE_UPSERT: &str = "INSERT INTO pages (chapter_id, page_index, url, src, blob_key, \
    width, height, content_type, state, fetched_at) \
    VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
    ON CONFLICT (chapter_id, page_index) DO UPDATE SET \
    url = excluded.url, src = excluded.src, blob_key = excluded.blob_key, \
    width = COALESCE(NULLIF(excluded.width, 0), pages.width), \
    height = COALESCE(NULLIF(excluded.height, 0), pages.height), \
    content_type = excluded.content_type, state = excluded.state, \
    fetched_at = excluded.fetched_at";

const PAGE_GET: &str = "SELECT chapter_id, page_index, url, src, blob_key, width, height, \
    content_type, state, fetched_at FROM pages WHERE chapter_id = ? AND page_index = ?";

const PAGE_LIST: &str = "SELECT chapter_id, page_index, url, src, blob_key, width, height, \
    content_type, state, fetched_at FROM pages WHERE chapter_id = ? ORDER BY page_index ASC";

const PAGE_SET_BLOB: &str = "UPDATE pages SET blob_key = ?, state = ?, fetched_at = ? \
    WHERE chapter_id = ? AND page_index = ?";

const PAGE_DELETE_FOR_CHAPTER: &str = "DELETE FROM pages WHERE chapter_id = ?";

crate::repo! {
    group Pages;

    /// Upserts one page; zero/`None` dimensions keep the stored values.
    async fn upsert(pool: &Pool, page: &NewPage) -> Result<()> {
        let src = json_text(&page.src)?;
        q(PAGE_UPSERT)
            .bind(page.chapter_id.0)
            .bind(page.page_index)
            .bind(&page.url)
            .bind(src)
            .bind(page.blob_key.as_deref())
            .bind(page.width)
            .bind(page.height)
            .bind(&page.content_type)
            .bind(page.state.as_str())
            .bind(page.fetched_at.map(Timestamp::as_micros))
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(())
    }

    /// One page by chapter and index.
    async fn get(pool: &Pool, chapter_id: ChapterId, page_index: i64) -> Result<Option<Page>> {
        qa::<Page>(PAGE_GET)
            .bind(chapter_id.0)
            .bind(page_index)
            .fetch_optional(pool)
            .await
            .map_err(sql_err)
    }

    /// All pages of a chapter, in order.
    async fn list(pool: &Pool, chapter_id: ChapterId) -> Result<Vec<Page>> {
        qa::<Page>(PAGE_LIST)
            .bind(chapter_id.0)
            .fetch_all(pool)
            .await
            .map_err(sql_err)
    }

    /// Records that a page's blob was stored.
    async fn set_blob(
        pool: &Pool,
        chapter_id: ChapterId,
        page_index: i64,
        blob_key: &str,
        at: Timestamp,
    ) -> Result<()> {
        q(PAGE_SET_BLOB)
            .bind(blob_key)
            .bind(PageState::Ready.as_str())
            .bind(at.as_micros())
            .bind(chapter_id.0)
            .bind(page_index)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(())
    }

    /// Deletes every page of a chapter; returns how many rows went away.
    async fn delete_for_chapter(pool: &Pool, chapter_id: ChapterId) -> Result<u64> {
        let res = q(PAGE_DELETE_FOR_CHAPTER)
            .bind(chapter_id.0)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(res.rows_affected())
    }
}
