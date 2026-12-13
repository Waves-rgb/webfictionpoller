//! Source management: enable, disable, check-now, promote.

use std::sync::Arc;

use crate::web_json::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::json;
use wf_core::Error;
use wf_core::ids::SourceId;

use crate::api::common;
use crate::error::ApiError;
use crate::state::WebState;

/// Loads a source or `404`.
async fn source_or_404(state: &WebState, id: SourceId) -> Result<wf_store::Source, Error> {
    state
        .store
        .sources()
        .get(id)
        .await?
        .ok_or_else(|| Error::NotFound(format!("source {}", id.0)))
}

/// Query of `GET /api/v2/sources`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ListSourcesParams {
    /// Only sources switched on (`true`) or off (`false`); both when unset.
    pub enabled: Option<bool>,
    /// The id of the last source of the page before; the list continues
    /// after it.
    pub cursor: Option<i64>,
    /// Page size (1..=500, default 100).
    pub limit: Option<i64>,
}

/// `GET /api/v2/sources` — sources in id order, switched on or off. The
/// scheduler's view of a source is enabled-only; this one is the owner's, so
/// that a source switched off can be found and switched back on.
pub async fn list(
    State(state): State<Arc<WebState>>,
    Query(params): Query<ListSourcesParams>,
) -> Result<Response, ApiError> {
    let limit = params.limit.unwrap_or(100).clamp(1, 500);
    let mut rows = state
        .store
        .sources()
        .list_every(params.cursor.map(SourceId), params.enabled, limit + 1)
        .await
        .map_err(ApiError::from)?;
    let has_more = i64::try_from(rows.len()).unwrap_or(i64::MAX) > limit;
    if has_more {
        rows.truncate(usize::try_from(limit).unwrap_or(rows.len()));
    }
    let next_cursor = if has_more {
        rows.last().map(|source| source.id.0)
    } else {
        None
    };
    let (enabled, disabled) = state
        .store
        .sources()
        .enabled_counts()
        .await
        .map_err(ApiError::from)?;
    Ok((
        StatusCode::OK,
        Json(json!({
            "sources": rows.iter().map(crate::dto::SourceDto::from_row).collect::<Vec<_>>(),
            "next_cursor": next_cursor,
            "has_more": has_more,
            "enabled": enabled,
            "disabled": disabled,
        })),
    )
        .into_response())
}

/// `POST /api/v2/sources/{id}/enable`.
pub async fn enable(
    State(state): State<Arc<WebState>>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    source_or_404(&state, SourceId(id))
        .await
        .map_err(ApiError::from)?;
    state
        .store
        .sources()
        .set_enabled(SourceId(id), true, common::now())
        .await
        .map_err(ApiError::from)?;
    Ok((StatusCode::OK, Json(json!({ "ok": true, "enabled": true }))).into_response())
}

/// `POST /api/v2/sources/{id}/disable`.
pub async fn disable(
    State(state): State<Arc<WebState>>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    source_or_404(&state, SourceId(id))
        .await
        .map_err(ApiError::from)?;
    state
        .store
        .sources()
        .set_enabled(SourceId(id), false, common::now())
        .await
        .map_err(ApiError::from)?;
    Ok((
        StatusCode::OK,
        Json(json!({ "ok": true, "enabled": false })),
    )
        .into_response())
}

/// Body of `PATCH /api/v2/sources/{id}`.
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct UpdateSourceBody {
    /// Whether the source is polled and read from.
    pub enabled: Option<bool>,
    /// Its place in the work's failover order (lower is tried first);
    /// `0` makes it the primary.
    pub priority: Option<i64>,
}

/// `PATCH /api/v2/sources/{id}` — enable/disable, and/or set the source's
/// place in the work's failover order.
pub async fn update(
    State(state): State<Arc<WebState>>,
    Path(id): Path<i64>,
    Json(body): Json<UpdateSourceBody>,
) -> Result<Response, ApiError> {
    source_or_404(&state, SourceId(id))
        .await
        .map_err(ApiError::from)?;
    let now = common::now();
    if let Some(enabled) = body.enabled {
        state
            .store
            .sources()
            .set_enabled(SourceId(id), enabled, now)
            .await
            .map_err(ApiError::from)?;
    }
    if let Some(priority) = body.priority {
        if priority < 0 {
            return Err(ApiError::invalid_input(
                "priority is 0 or more (0 = primary)",
            ));
        }
        state
            .store
            .sources()
            .set_priority(SourceId(id), priority, now)
            .await
            .map_err(ApiError::from)?;
    }
    let fresh = source_or_404(&state, SourceId(id))
        .await
        .map_err(ApiError::from)?;
    Ok((
        StatusCode::OK,
        Json(json!({ "ok": true, "source": crate::dto::SourceDto::from_row(&fresh) })),
    )
        .into_response())
}

/// `DELETE /api/v2/sources/{id}` — stops using one of a work's locations.
/// `409 last_source` when it is the work's only one; when the primary goes,
/// the first source behind it takes over.
pub async fn remove(
    State(state): State<Arc<WebState>>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    source_or_404(&state, SourceId(id))
        .await
        .map_err(ApiError::from)?;
    if !state
        .store
        .sources()
        .delete(SourceId(id), common::now())
        .await
        .map_err(ApiError::from)?
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            crate::error::code::CONFLICT,
            "a work keeps at least one source; disable it instead",
            json!({ "source_id": id }),
        ));
    }
    let _ = state
        .store
        .jobs()
        .cancel_queued(&[
            crate::ports::job_keys::poll(id),
            crate::ports::job_keys::poll_full(id),
            crate::ports::job_keys::cover(id),
        ])
        .await;
    Ok((StatusCode::OK, Json(json!({ "ok": true }))).into_response())
}

/// `POST /api/v2/sources/{id}/check-now` — enqueues a `poll_source` job to
/// run immediately (deduped against any queued/running check of the same
/// source; one waiting out a rate-limit pause is brought forward). Requires
/// the `JobControl` port.
pub async fn check_now(
    State(state): State<Arc<WebState>>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    let port = state
        .ports
        .jobs
        .clone()
        .ok_or_else(|| ApiError::port_unavailable("JobControl"))?;
    source_or_404(&state, SourceId(id))
        .await
        .map_err(ApiError::from)?;
    let job = port
        .run_now(
            crate::ports::JobRequest::new(crate::ports::job_kinds::POLL_SOURCE)
                .dedupe(crate::ports::job_keys::poll(id))
                .with_payload(json!({ "source_id": id })),
        )
        .await
        .map_err(ApiError::from)?;
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({ "ok": true, "job_id": job.0, "kind": "poll_source" })),
    )
        .into_response())
}

/// `POST /api/v2/sources/{id}/promote` — makes the source the work's
/// primary (demoting the previous one).
pub async fn promote(
    State(state): State<Arc<WebState>>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    source_or_404(&state, SourceId(id))
        .await
        .map_err(ApiError::from)?;
    state
        .store
        .sources()
        .set_primary(SourceId(id), common::now())
        .await
        .map_err(ApiError::from)?;
    Ok((StatusCode::OK, Json(json!({ "ok": true, "primary": id }))).into_response())
}
