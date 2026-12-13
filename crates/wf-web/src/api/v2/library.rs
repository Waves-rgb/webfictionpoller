//! Library listings and tracking mutations.

use std::sync::Arc;

use crate::web_json::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::json;
use wf_core::Error;

use crate::api::common::{self, ListParams};
use crate::dto;
use crate::error::ApiError;
use crate::state::WebState;

/// `GET /api/v2/library` — keyset-paginated, filterable, sortable list of
/// tracked works with their maintained counters.
///
/// Query: `status`, `kind`, `provider`, `pinned`, `sort`, `cursor`, `limit`.
/// Sorts: `recently_updated` (default), `recently_read`, `title`, `unread`,
/// `rating`.
pub async fn list(
    State(state): State<Arc<WebState>>,
    headers: HeaderMap,
    Query(params): Query<ListParams>,
) -> Result<Response, ApiError> {
    let query = common::parse_library_query(&params).map_err(ApiError::from)?;
    let etag = common::etag_for(&state, &[common::scopes::LIBRARY])
        .await
        .map_err(ApiError::from)?;
    if common::etag_matches(&headers, &etag) {
        return Ok(common::not_modified(&etag));
    }
    // One extra row decides `has_more` without a second query.
    let mut fetch = query.clone();
    fetch.limit += 1;
    let mut rows = state
        .store
        .library()
        .list(&fetch)
        .await
        .map_err(ApiError::from)?;
    let fetched = i64::try_from(rows.len()).unwrap_or(i64::MAX);
    let has_more = fetched > query.limit;
    if has_more {
        rows.truncate(usize::try_from(query.limit).unwrap_or(rows.len()));
    }
    let next_cursor = rows.last().map(|last| {
        let key = match query.sort {
            wf_store::LibrarySort::RecentlyUpdated => {
                wf_store::KeyVal::Int(last.library_updated_at.as_micros())
            }
            wf_store::LibrarySort::RecentlyRead => wf_store::KeyVal::Int(
                last.last_read_at
                    .map_or(0, wf_core::time::Timestamp::as_micros),
            ),
            wf_store::LibrarySort::Title => wf_store::KeyVal::Text(last.title_sort.clone()),
            wf_store::LibrarySort::Unread => wf_store::KeyVal::Int(last.unread_count),
            wf_store::LibrarySort::Rating => wf_store::KeyVal::Float(last.rating),
        };
        crate::util::encode_cursor(&common::cursor_of_last(key, last.work_id.0))
    });
    // Each item names its source: one query for the page's primary sources.
    let ids: Vec<wf_core::ids::WorkId> = rows.iter().map(|row| row.work_id).collect();
    let sources = state
        .store
        .sources()
        .primary_of(&ids)
        .await
        .map_err(ApiError::from)?;
    let items: Vec<dto::LibraryItemDto> = rows
        .iter()
        .map(|row| {
            dto::LibraryItemDto::from_row(
                row,
                sources.iter().find(|source| source.work_id == row.work_id),
            )
        })
        .collect();
    let body = json!({
        "items": items,
        "next_cursor": next_cursor,
        "has_more": has_more,
    });
    Ok(common::stamp_etag(
        (StatusCode::OK, Json(body)).into_response(),
        &etag,
    ))
}

/// `GET /api/v2/library/totals` — library-wide counters.
pub async fn totals(
    State(state): State<Arc<WebState>>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let etag = common::etag_for(&state, &[common::scopes::LIBRARY])
        .await
        .map_err(ApiError::from)?;
    if common::etag_matches(&headers, &etag) {
        return Ok(common::not_modified(&etag));
    }
    let totals = state
        .store
        .library()
        .totals()
        .await
        .map_err(ApiError::from)?;
    // The works dropped from the shelves are counted apart: they are in
    // none of the totals, and the shelf's "Dropped" view says how many.
    let dropped = state
        .store
        .library()
        .dropped_count()
        .await
        .map_err(ApiError::from)?;
    Ok(common::stamp_etag(
        (
            StatusCode::OK,
            [(
                header::CACHE_CONTROL,
                common::api_cache_control().to_owned(),
            )],
            Json(json!({
                "totals": dto::TotalsDto::from_row(&totals),
                "dropped": dropped,
            })),
        )
            .into_response(),
        &etag,
    ))
}

/// `GET /api/v2/inbox` — newly discovered chapters, newest first, keyset on
/// `(first_seen_at, id)`.
pub async fn inbox(
    State(state): State<Arc<WebState>>,
    headers: HeaderMap,
    Query(params): Query<InboxParams>,
) -> Result<Response, ApiError> {
    let query = parse_inbox_query(&params).map_err(ApiError::from)?;
    let etag = common::etag_for(&state, &[common::scopes::INBOX])
        .await
        .map_err(ApiError::from)?;
    if common::etag_matches(&headers, &etag) {
        return Ok(common::not_modified(&etag));
    }
    let mut fetch = query.clone();
    fetch.limit += 1;
    let mut rows = state
        .store
        .inbox()
        .page(&fetch)
        .await
        .map_err(ApiError::from)?;
    let fetched = i64::try_from(rows.len()).unwrap_or(i64::MAX);
    let has_more = fetched > query.limit;
    if has_more {
        rows.truncate(usize::try_from(query.limit).unwrap_or(rows.len()));
    }
    let next_cursor = rows.last().map(|last| {
        crate::util::encode_cursor(&common::cursor_of_last(
            wf_store::KeyVal::Int(last.first_seen_at.as_micros()),
            last.chapter_id.0,
        ))
    });
    let items: Vec<dto::InboxItemDto> = rows.iter().map(dto::InboxItemDto::from_row).collect();
    Ok(common::stamp_etag(
        (
            StatusCode::OK,
            Json(json!({
                "items": items,
                "next_cursor": next_cursor,
                "has_more": has_more,
            })),
        )
            .into_response(),
        &etag,
    ))
}

/// Inbox query parameters.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct InboxParams {
    /// Only unread chapters.
    pub unread_only: Option<bool>,
    /// Kind filter (`text`, `comic`).
    pub kind: Option<String>,
    /// Opaque keyset cursor.
    pub cursor: Option<String>,
    /// Page size (1..=200, default 50).
    pub limit: Option<i64>,
}

fn parse_inbox_query(params: &InboxParams) -> Result<wf_store::InboxQuery, Error> {
    let kind = match params.kind.as_deref() {
        None | Some("" | "text") => None,
        Some("comic") => Some(wf_store::Kind::Comic),
        Some(other) => {
            return Err(Error::InvalidInput(format!("unknown kind filter: {other}")));
        }
    };
    let cursor = match &params.cursor {
        Some(token) => Some(crate::util::decode_cursor(token)?),
        None => None,
    };
    let limit = match params.limit {
        Some(limit) if !(1..=200).contains(&limit) => {
            return Err(Error::InvalidInput(
                "limit must be between 1 and 200".to_owned(),
            ));
        }
        Some(limit) => limit,
        None => wf_store::InboxQuery::default().limit,
    };
    Ok(wf_store::InboxQuery {
        unread_only: params.unread_only.unwrap_or(false),
        kind,
        cursor,
        limit,
    })
}

/// Body of the library mutation endpoints.
#[derive(Debug, Clone, Deserialize)]
pub struct StatusBody {
    /// New reading status.
    pub status: String,
}

/// `POST /api/v2/works/{id}/status`.
pub async fn set_status(
    State(state): State<Arc<WebState>>,
    axum::extract::Path(id): axum::extract::Path<i64>,
    Json(body): Json<StatusBody>,
) -> Result<Response, ApiError> {
    let status = match body.status.as_str() {
        "reading" => wf_store::LibraryStatus::Reading,
        "caught_up" => wf_store::LibraryStatus::CaughtUp,
        "plan_to_read" => wf_store::LibraryStatus::PlanToRead,
        "on_hold" => wf_store::LibraryStatus::OnHold,
        "dropped" => wf_store::LibraryStatus::Dropped,
        "completed" => wf_store::LibraryStatus::Completed,
        other => {
            return Err(ApiError::invalid_input(format!("unknown status: {other}")));
        }
    };
    let now = common::now();
    state
        .store
        .library()
        .set_status(wf_core::ids::WorkId(id), status, now)
        .await
        .map_err(ApiError::from)?;
    Ok((StatusCode::OK, Json(common::ok_json())).into_response())
}

/// Body of the rating endpoint.
#[derive(Debug, Clone, Deserialize)]
pub struct RatingBody {
    /// Rating from -1 (unrated) to 10.
    pub rating: f64,
}

/// `POST /api/v2/works/{id}/rating`.
pub async fn set_rating(
    State(state): State<Arc<WebState>>,
    axum::extract::Path(id): axum::extract::Path<i64>,
    Json(body): Json<RatingBody>,
) -> Result<Response, ApiError> {
    if !(-1.0..=10.0).contains(&body.rating) {
        return Err(ApiError::invalid_input(
            "rating must be between -1 (unrated) and 10",
        ));
    }
    let now = common::now();
    state
        .store
        .library()
        .set_rating(wf_core::ids::WorkId(id), body.rating, now)
        .await
        .map_err(ApiError::from)?;
    Ok((StatusCode::OK, Json(common::ok_json())).into_response())
}

/// Body of the notes endpoint.
#[derive(Debug, Clone, Deserialize)]
pub struct NotesBody {
    /// Free-form notes (max 10 KiB).
    pub notes: String,
}

/// `POST /api/v2/works/{id}/notes`.
pub async fn set_notes(
    State(state): State<Arc<WebState>>,
    axum::extract::Path(id): axum::extract::Path<i64>,
    Json(body): Json<NotesBody>,
) -> Result<Response, ApiError> {
    if body.notes.len() > 10 * 1024 {
        return Err(ApiError::invalid_input("notes must be under 10 KiB"));
    }
    let now = common::now();
    state
        .store
        .library()
        .set_notes(wf_core::ids::WorkId(id), &body.notes, now)
        .await
        .map_err(ApiError::from)?;
    Ok((StatusCode::OK, Json(common::ok_json())).into_response())
}

/// Body of the pinned endpoint.
#[derive(Debug, Clone, Deserialize)]
pub struct PinnedBody {
    /// Pinned state.
    pub pinned: bool,
}

/// `POST /api/v2/works/{id}/pinned`.
pub async fn set_pinned(
    State(state): State<Arc<WebState>>,
    axum::extract::Path(id): axum::extract::Path<i64>,
    Json(body): Json<PinnedBody>,
) -> Result<Response, ApiError> {
    let now = common::now();
    state
        .store
        .library()
        .set_pinned(wf_core::ids::WorkId(id), body.pinned, now)
        .await
        .map_err(ApiError::from)?;
    Ok((StatusCode::OK, Json(common::ok_json())).into_response())
}

/// Body of the archive-policy endpoint.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ArchivePolicyBody {
    /// `none`, `new` or `all`.
    pub policy: String,
    /// `true` to also download, now, what the work already lacks under the
    /// new policy (the same job as `POST /api/v2/works/{id}/archive`).
    #[serde(default)]
    pub apply_now: bool,
}

/// `POST /api/v2/works/{id}/archive-policy` — which chapters are kept
/// offline (`none`, `new`, `all`), from now on: chapters that arrive are
/// fetched as the policy says. What the work already lacks is only
/// downloaded when asked for — `apply_now`, or
/// `POST /api/v2/works/{id}/archive` — never because a policy changed.
pub async fn set_archive_policy(
    State(state): State<Arc<WebState>>,
    axum::extract::Path(id): axum::extract::Path<i64>,
    Json(body): Json<ArchivePolicyBody>,
) -> Result<Response, ApiError> {
    let policy = match body.policy.as_str() {
        "none" => wf_store::ArchivePolicy::None,
        "new" => wf_store::ArchivePolicy::New,
        "all" => wf_store::ArchivePolicy::All,
        other => {
            return Err(ApiError::invalid_input(format!("unknown policy: {other}")));
        }
    };
    let now = common::now();
    state
        .store
        .library()
        .set_archive_policy(wf_core::ids::WorkId(id), policy, now)
        .await
        .map_err(ApiError::from)?;
    let mut detail = serde_json::Map::new();
    if body.apply_now && policy != wf_store::ArchivePolicy::None {
        let job = state
            .ports
            .jobs
            .clone()
            .ok_or_else(|| ApiError::port_unavailable("JobControl"))?
            .run_now(
                crate::ports::JobRequest::new(crate::ports::job_kinds::APPLY_ARCHIVE_POLICY)
                    .dedupe(crate::ports::job_keys::policy(id))
                    .with_payload(json!({ "work_id": id })),
            )
            .await
            .map_err(ApiError::from)?;
        detail.insert("job_id".to_owned(), json!(job.0));
    }
    Ok((
        StatusCode::OK,
        Json(json!({ "ok": true, "policy": body.policy, "detail": detail })),
    )
        .into_response())
}
