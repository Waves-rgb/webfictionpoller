//! Source management: enable, disable, check-now, promote.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::json;
use wf_core::ids::SourceId;
use wf_core::Error;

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

/// `POST /api/v2/sources/{id}/enable`.
pub async fn enable(
    State(state): State<Arc<WebState>>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    let source = source_or_404(&state, SourceId(id))
        .await
        .map_err(ApiError::from)?;
    state
        .store
        .sources()
        .set_enabled(SourceId(id), true, common::now())
        .await
        .map_err(ApiError::from)?;
    common::bump(&state, &[&common::scopes::work(source.work_id.0)])
        .await
        .map_err(ApiError::from)?;
    Ok((StatusCode::OK, Json(json!({ "ok": true, "enabled": true }))).into_response())
}

/// `POST /api/v2/sources/{id}/disable`.
pub async fn disable(
    State(state): State<Arc<WebState>>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    let source = source_or_404(&state, SourceId(id))
        .await
        .map_err(ApiError::from)?;
    state
        .store
        .sources()
        .set_enabled(SourceId(id), false, common::now())
        .await
        .map_err(ApiError::from)?;
    common::bump(&state, &[&common::scopes::work(source.work_id.0)])
        .await
        .map_err(ApiError::from)?;
    Ok((StatusCode::OK, Json(json!({ "ok": true, "enabled": false }))).into_response())
}

/// `POST /api/v2/sources/{id}/check-now` — enqueues a `poll_source` job to
/// run immediately (deduped against any queued/running check of the same
/// source). Requires the `JobControl` port.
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
            crate::ports::JobRequest::new("poll_source")
                .dedupe(format!("source:{id}"))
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
    let source = source_or_404(&state, SourceId(id))
        .await
        .map_err(ApiError::from)?;
    state
        .store
        .sources()
        .set_primary(SourceId(id), common::now())
        .await
        .map_err(ApiError::from)?;
    common::bump(&state, &[&common::scopes::work(source.work_id.0)])
        .await
        .map_err(ApiError::from)?;
    Ok((
        StatusCode::OK,
        Json(json!({ "ok": true, "primary": id })),
    )
        .into_response())
}
