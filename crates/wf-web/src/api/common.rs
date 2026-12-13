//! Shared handler helpers: data-version `ETag`s, mutation version bumps,
//! pagination parsing and small response utilities.

use std::sync::Arc;

use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::Value;
use wf_core::Result;
use wf_core::time::Timestamp;
use wf_store::{KeysetCursor, LibraryQuery};

use crate::state::WebState;

/// Reads the combined data version of `scopes`, as one string usable
/// inside an `ETag`. The store keeps these current by itself: every write
/// to a work, a library row, a source, a chapter or a page bumps the
/// scopes that depend on it, whoever makes the write.
pub async fn version_of(state: &WebState, scopes: &[&str]) -> Result<String> {
    let mut combined = String::with_capacity(scopes.len() * 12);
    for (scope, version) in scopes
        .iter()
        .zip(state.store.versions().get_many(scopes).await?)
    {
        combined.push_str(scope);
        combined.push('-');
        combined.push_str(&version.to_string());
        combined.push(' ');
    }
    Ok(combined)
}

/// Strong `ETag` from the combined scope versions.
pub async fn etag_for(state: &WebState, scopes: &[&str]) -> Result<String> {
    Ok(format!(
        "\"{}\"",
        version_of(state, scopes).await?.trim_end()
    ))
}

/// `true` when the request's `If-None-Match` matches the `ETag` (ignoring the
/// weak marker and extra candidates).
#[must_use]
pub fn etag_matches(headers: &HeaderMap, etag: &str) -> bool {
    let Some(inm) = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    inm.split(',')
        .map(str::trim)
        .any(|candidate| candidate.trim_start_matches("W/") == etag || candidate == "*")
}

/// `304 Not Modified` with the `ETag` attached.
pub fn not_modified(etag: &str) -> Response {
    let mut res = StatusCode::NOT_MODIFIED.into_response();
    if let Ok(value) = header::HeaderValue::from_str(etag) {
        res.headers_mut().insert(header::ETAG, value);
    }
    res
}

/// Attaches the `ETag` (and cache policy) to a response.
pub fn stamp_etag(mut response: Response, etag: &str) -> Response {
    if let Ok(value) = header::HeaderValue::from_str(etag) {
        response.headers_mut().insert(header::ETAG, value);
    }
    response
}

/// `Cache-Control` for API reads derived from store state: revalidate every
/// time, never share.
#[must_use]
pub fn api_cache_control() -> &'static str {
    "private, no-cache"
}

/// Query parameters accepted by paginated list endpoints.
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct ListParams {
    /// Reading-status filter (`reading`, `caught_up`, ...).
    pub status: Option<String>,
    /// Kind filter (`text`, `comic`).
    pub kind: Option<String>,
    /// Provider filter (engine id).
    pub provider: Option<String>,
    /// Pinned filter.
    pub pinned: Option<bool>,
    /// Only the works dropped from the shelves (`true`). Anything else
    /// leaves them out: no listing shows a dropped work that does not ask.
    pub dropped: Option<bool>,
    /// Only works whose title or author match these words.
    pub q: Option<String>,
    /// Sort order (`recently_updated`, `recently_read`, `title`, `unread`,
    /// `rating`).
    pub sort: Option<String>,
    /// Opaque keyset cursor.
    pub cursor: Option<String>,
    /// Page size (1..=200, default 50).
    pub limit: Option<i64>,
}

/// Parses common list parameters into a [`LibraryQuery`]; rejects unknown
/// enum values instead of silently ignoring them.
pub fn parse_library_query(params: &ListParams) -> Result<LibraryQuery> {
    let mut query = LibraryQuery::default();
    if let Some(status) = &params.status {
        query.status = Some(match status.as_str() {
            "reading" => wf_store::LibraryStatus::Reading,
            "caught_up" => wf_store::LibraryStatus::CaughtUp,
            "plan_to_read" => wf_store::LibraryStatus::PlanToRead,
            "on_hold" => wf_store::LibraryStatus::OnHold,
            "dropped" => wf_store::LibraryStatus::Dropped,
            "completed" => wf_store::LibraryStatus::Completed,
            other => {
                return Err(wf_core::Error::InvalidInput(format!(
                    "unknown status filter: {other}"
                )));
            }
        });
    }
    if let Some(kind) = &params.kind {
        query.kind = Some(match kind.as_str() {
            "text" => wf_store::Kind::Text,
            "comic" => wf_store::Kind::Comic,
            other => {
                return Err(wf_core::Error::InvalidInput(format!(
                    "unknown kind filter: {other}"
                )));
            }
        });
    }
    query.provider.clone_from(&params.provider);
    query.pinned = params.pinned;
    query.dropped = params.dropped.filter(|dropped| *dropped);
    query.search = params
        .q
        .as_deref()
        .map(|q| q.trim().to_owned())
        .filter(|q| !q.is_empty());
    if let Some(sort) = &params.sort {
        query.sort = match sort.as_str() {
            "recently_updated" => wf_store::LibrarySort::RecentlyUpdated,
            "recently_read" => wf_store::LibrarySort::RecentlyRead,
            "title" => wf_store::LibrarySort::Title,
            "unread" => wf_store::LibrarySort::Unread,
            "rating" => wf_store::LibrarySort::Rating,
            other => {
                return Err(wf_core::Error::InvalidInput(format!(
                    "unknown sort: {other}"
                )));
            }
        };
    }
    if let Some(token) = &params.cursor {
        query.cursor = Some(crate::util::decode_cursor(token)?);
    }
    if let Some(limit) = params.limit {
        if !(1..=200).contains(&limit) {
            return Err(wf_core::Error::InvalidInput(
                "limit must be between 1 and 200".to_owned(),
            ));
        }
        query.limit = limit;
    }
    Ok(query)
}

/// Keyset cursor of the last row of a page (for `next_cursor`).
pub fn cursor_of_last(key: wf_store::KeyVal, id: i64) -> KeysetCursor {
    KeysetCursor { key, id }
}

/// Ok-or-`404` helper for optional rows.
pub fn found_or_404<T>(value: Option<T>, what: &str, id: impl std::fmt::Display) -> Result<T> {
    value.ok_or_else(|| wf_core::Error::NotFound(format!("{what} {id}")))
}

/// Says on the event stream that a chapter's reading progress changed, for
/// the pages that show it: the Inbox open in another tab, the Work page.
/// The change is saved by the time this runs, so a stream that is not
/// there, or one that fails, changes nothing and is logged.
pub async fn announce_progress(
    state: &WebState,
    chapter: &wf_store::Chapter,
    progress: f64,
    read: bool,
) {
    let Some(sink) = state.ports.sink.clone() else {
        return;
    };
    let work = state
        .store
        .sources()
        .work_of(chapter.source_id)
        .await
        .ok()
        .map(wf_core::ids::WorkId);
    let mut event = wf_core::events::Event::new(
        wf_core::events::EventKind::ProgressChanged,
        serde_json::json!({ "read": read, "progress": progress }),
    )
    .source(chapter.source_id)
    .chapter(chapter.id);
    if let Some(work) = work {
        event = event.work(work);
    }
    if let Err(err) = sink.publish(event).await {
        tracing::debug!(error = %err, "a progress change was not announced");
    }
}

/// Says on the event stream that a work left the shelves or came back to
/// them, for every page that shows it: the Inbox, the shelf, Discover, the
/// work's own page. The change is saved by the time this runs, so a stream
/// that is not there, or one that fails, changes nothing and is logged.
pub async fn announce_library(state: &WebState, work_id: wf_core::ids::WorkId, reason: &str) {
    let Some(sink) = state.ports.sink.clone() else {
        return;
    };
    let event = wf_core::events::Event::new(
        wf_core::events::EventKind::LibraryChanged,
        serde_json::json!({ "reason": reason }),
    )
    .work(work_id);
    if let Err(err) = sink.publish(event).await {
        tracing::debug!(error = %err, "a change of the shelves was not announced");
    }
}

/// JSON body of a plain `{ "ok": true }` reply.
#[must_use]
pub fn ok_json() -> Value {
    serde_json::json!({ "ok": true })
}

/// The scope names whose data versions an operation invalidates.
pub mod scopes {
    /// Library listings, totals, work metadata.
    pub const LIBRARY: &str = "library";
    /// The inbox feed.
    pub const INBOX: &str = "inbox";
    /// One work's aggregate; format with the work id.
    #[must_use]
    pub fn work(id: i64) -> String {
        format!("work:{id}")
    }
}

/// `now`, in one place, so tests could pin it later if needed.
#[must_use]
pub fn now() -> Timestamp {
    Timestamp::now()
}

/// Convenience: resolves an `Arc<WebState>`'s store reference.
pub fn store(state: &Arc<WebState>) -> &wf_store::Store {
    &state.store
}
