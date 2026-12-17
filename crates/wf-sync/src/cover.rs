//! Cover fetching (`refresh_cover` jobs).
//!
//! The cover URL arrives in a listing's `SeriesInfo`; the poll handler
//! enqueues this job when the URL differs from what the source row carries.
//! The bytes go through the fetch port, are sniffed and dimensioned by
//! [`wf_content::cover::store_cover`] (content-derived, stable key), the
//! `covers` row is upserted, the work points at it and the source row takes
//! the address — so a cover is never re-fetched after the first time (DESIGN
//! §1: minimum requests), however often a listing offers it again.

use async_trait::async_trait;
use serde_json::{Value, json};
use url::Url;
use wf_content::blob::BlobKind;
use wf_content::cover::store_cover;
use wf_core::events::EventKind;
use wf_core::time::Timestamp;
use wf_core::{Error, Result};
use wf_store::{NewBlob, NewCover};

use crate::handler::{CoverJob, JobContext, JobHandler, parse_payload};

/// The `refresh_cover` handler.
pub(crate) struct CoverHandler;

#[async_trait]
impl JobHandler for CoverHandler {
    async fn run(&self, cx: &JobContext<'_>, payload: &Value) -> Result<()> {
        let job: CoverJob = parse_payload(payload)?;
        let Some(url_text) = job.url.clone().filter(|u| !u.is_empty()) else {
            return Ok(()); // nothing to fetch
        };
        let Ok(url) = Url::parse(&url_text) else {
            return Err(Error::InvalidInput(format!("bad cover URL: {url_text}")));
        };
        let Some(source) = cx.store.sources().get(job.source_id).await? else {
            return Ok(()); // source deleted since enqueue
        };
        let work_id = source.work_id;
        // A work dropped from the shelves is asked of nothing until it is
        // restored; its cover waits with it.
        if cx
            .store
            .library()
            .get(work_id)
            .await?
            .is_some_and(|library| library.dropped_at.is_some())
        {
            return Ok(());
        }

        // Fetch the bytes through the port (image route class, bounded).
        let req = wf_core::fetch::FetchRequest::get(url.clone())
            .route(wf_core::fetch::RouteClass::Image)
            .accept(wf_core::fetch::Accept::Image)
            .max_bytes(10 * 1024 * 1024)
            .timeout(
                cx.deadline
                    .saturating_duration_since(std::time::Instant::now()),
            )
            .token(cx.token.clone())
            .tag(source.provider.clone());
        let fetcher = fetcher_of(cx);
        let resp = tokio::select! {
            r = fetcher.fetch(req) => r?,
            () = cx.token.cancelled() => return Err(Error::Cancelled),
        };
        // The pipeline answers a revalidation with "304" and the bytes it
        // already holds for the address: the fetch port's way of saying
        // "unchanged, here it is". That is the cover. A 304 that carries
        // nothing offers no image and fails like any other status.
        let revalidated = resp.status == 304 && !resp.body.is_empty();
        if !resp.is_success() && !revalidated {
            return Err(Error::Status {
                status: resp.status,
                url: url.to_string(),
            });
        }
        let bytes = resp.body;

        let stored = store_cover(cx.blobs, &bytes, Some(&url))?;
        let now = Timestamp::now();
        catalogue(cx, &stored.key, stored.size, stored.content_type, now).await?;
        cx.store
            .covers()
            .put(&NewCover {
                key: stored.key.clone(),
                work_id: Some(work_id),
                url: url.to_string(),
                blob_key: stored.key.clone(),
                content_type: stored.content_type.to_owned(),
                width: stored.width.map(i64::from),
                height: stored.height.map(i64::from),
                fetched_at: Some(now),
            })
            .await?;
        cx.store
            .works()
            .set_cover(work_id, Some(&stored.key), now)
            .await?;
        // The address on hand is now the listing's, and the source row says
        // so: the next poll finds nothing different and queues no second
        // fetch of the same image (which the cache would answer "304").
        cx.store
            .sources()
            .set_cover_url(job.source_id, url.as_ref(), now)
            .await?;
        let event =
            wf_core::events::Event::new(EventKind::LibraryChanged, json!({ "reason": "cover" }))
                .work(work_id);
        let _ = cx.bus.publish(event).await;
        tracing::debug!(work = work_id.0, cover = %stored.key, "cover stored");
        Ok(())
    }
}

/// The fetcher lives behind an `Arc` in the shared state; `JobContext`
/// exposes a reference to it, so clone the `Arc` for the select.
fn fetcher_of(cx: &JobContext<'_>) -> std::sync::Arc<dyn wf_core::fetch::Fetcher> {
    std::sync::Arc::clone(cx.fetcher)
}

/// Writes the blob catalogue row for a cover.
async fn catalogue(
    cx: &JobContext<'_>,
    key: &str,
    size: u64,
    content_type: &str,
    now: Timestamp,
) -> Result<()> {
    cx.store
        .blobs()
        .put(&NewBlob {
            key: key.to_owned(),
            kind: BlobKind::Cover.as_str().to_owned(),
            size: i64::try_from(size).unwrap_or(i64::MAX),
            content_type: content_type.to_owned(),
            created_at: now,
            last_access_at: None,
        })
        .await?;
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn empty_url_is_a_noop_not_an_error() {
        let job: CoverJob = serde_json::from_str(r#"{"source_id": 1}"#).unwrap();
        assert!(job.url.is_none());
        let job: CoverJob = serde_json::from_str(r#"{"source_id": 1, "url": ""}"#).unwrap();
        assert_eq!(job.url.as_deref(), Some(""));
    }
}
