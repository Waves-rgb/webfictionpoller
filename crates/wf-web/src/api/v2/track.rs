//! Starting and ending tracking, and the owner's bulk actions: add a work
//! by its location, remove it, download what it lacks, check everything.
//!
//! Everything that touches the network is a job: the request validates what
//! it can at once (a location no engine handles is a typo, not a job) and
//! answers `202` with the job's id. Progress arrives over
//! `/api/v2/events`; a client that missed it asks `GET /api/v2/jobs/{id}`.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::json;
use wf_core::ids::{JobId, WorkId};

use crate::error::{ApiError, code};
use crate::ports::{JobRequest, job_keys, job_kinds};
use crate::state::WebState;
use crate::web_json::Json;

fn jobs(state: &WebState) -> Result<std::sync::Arc<dyn crate::ports::JobControl>, ApiError> {
    state
        .ports
        .jobs
        .clone()
        .ok_or_else(|| ApiError::port_unavailable("JobControl"))
}

/// Accepted: the job's id is how the client follows the work.
fn accepted(job: JobId, what: &serde_json::Value) -> Response {
    (
        StatusCode::ACCEPTED,
        Json(json!({ "ok": true, "job_id": job.0, "detail": what })),
    )
        .into_response()
}

/// Body of `POST /api/v2/library`.
#[derive(Debug, Clone, Deserialize)]
pub struct TrackBody {
    /// Where the work lives: its page, a chapter of it, or a feed URL.
    pub url: String,
    /// The engine and the site's id, when the caller resolved them (a
    /// Discover result). Without both, the engine that owns the URL is
    /// found by its address.
    pub provider: Option<String>,
    /// See [`TrackBody::provider`].
    pub ext_id: Option<String>,
    /// A title to show until the first listing brings the real one.
    pub title: Option<String>,
}

/// `POST /api/v2/library` — start tracking the work at a location.
///
/// `202` with the job id: the job creates the work without touching the
/// network and queues the first poll, which fills in the title, the cover
/// and the chapters. `400` at once for a location no engine handles;
/// `409` with the work's id when the location is tracked already — unless
/// the work was dropped from the shelves since, in which case asking for
/// it brings it back as it was (`200`).
pub async fn track(
    State(state): State<Arc<WebState>>,
    Json(body): Json<TrackBody>,
) -> Result<Response, ApiError> {
    let port = jobs(&state)?;
    let url = body.url.trim();
    let (provider, ext_id) = match (body.provider.as_deref(), body.ext_id.as_deref()) {
        (Some(provider), Some(ext_id))
            if !provider.trim().is_empty() && !ext_id.trim().is_empty() =>
        {
            (provider.trim().to_owned(), ext_id.trim().to_owned())
        }
        _ => {
            let identity =
                crate::interchange::normalize(&state.registry, url, body.provider.as_deref())
                    .map_err(ApiError::from)?;
            (identity.provider, identity.ext_id)
        }
    };
    if let Some(source) = state
        .store
        .sources()
        .by_provider_ext(&provider, &ext_id)
        .await
        .map_err(ApiError::from)?
    {
        // Dropped from the shelves since, and asked for again: asking for a
        // work is asking to have it, so it comes back now, as it was.
        let dropped = state
            .store
            .library()
            .get(source.work_id)
            .await
            .map_err(ApiError::from)?
            .is_some_and(|library| library.dropped_at.is_some());
        if dropped {
            state
                .store
                .library()
                .restore(source.work_id, crate::api::common::now())
                .await
                .map_err(ApiError::from)?;
            super::dropped::bring_back(&state, source.work_id).await;
            return Ok((
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "restored": true,
                    "work_id": source.work_id.0,
                })),
            )
                .into_response());
        }
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            code::CONFLICT,
            "this location is tracked already",
            json!({ "work_id": source.work_id.0, "source_id": source.id.0 }),
        ));
    }
    let job = port
        .run_now(
            JobRequest::new(job_kinds::TRACK_SOURCE)
                .dedupe(job_keys::track(&provider, &ext_id))
                .with_payload(json!({
                    "url": url,
                    "provider": provider,
                    "ext_id": ext_id,
                    "title": body.title,
                })),
        )
        .await
        .map_err(ApiError::from)?;
    Ok(accepted(
        job,
        &json!({ "provider": provider, "ext_id": ext_id }),
    ))
}

/// `DELETE /api/v2/works/{id}` — stops tracking a work: its sources,
/// chapters, offline copies' pointers and reading state go with it. The
/// jobs it had queued are cancelled, so nothing fails job by job afterwards.
pub async fn remove(
    State(state): State<Arc<WebState>>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    let work_id = WorkId(id);
    if state
        .store
        .works()
        .get(work_id)
        .await
        .map_err(ApiError::from)?
        .is_none()
    {
        return Err(ApiError::not_found(format!("work {id}")));
    }
    // Everything the worker might still have queued for this work.
    let mut keys = vec![job_keys::policy(id)];
    for source in state
        .store
        .sources()
        .list_for_work(work_id)
        .await
        .map_err(ApiError::from)?
    {
        keys.push(job_keys::poll(source.id.0));
        keys.push(job_keys::poll_full(source.id.0));
        keys.push(job_keys::cover(source.id.0));
        for chapter in state
            .store
            .chapters()
            .list_for_source(source.id)
            .await
            .map_err(ApiError::from)?
        {
            keys.push(job_keys::content(chapter.id.0));
            keys.push(job_keys::pages(chapter.id.0));
        }
    }
    let cancelled = state
        .store
        .jobs()
        .cancel_queued(&keys)
        .await
        .map_err(ApiError::from)?;
    if !state
        .store
        .works()
        .delete(work_id)
        .await
        .map_err(ApiError::from)?
    {
        return Err(ApiError::not_found(format!("work {id}")));
    }
    tracing::info!(work = id, cancelled, "work removed from the library");
    Ok((
        StatusCode::OK,
        Json(json!({ "ok": true, "cancelled_jobs": cancelled })),
    )
        .into_response())
}

/// `POST /api/v2/works/{id}/archive` — download, now, everything the work
/// still lacks under its offline policy (backlog and earlier failures
/// included). Does not change the policy. Nothing to do under `none`.
pub async fn archive(
    State(state): State<Arc<WebState>>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    let work_id = WorkId(id);
    if state
        .store
        .works()
        .get(work_id)
        .await
        .map_err(ApiError::from)?
        .is_none()
    {
        return Err(ApiError::not_found(format!("work {id}")));
    }
    let job = jobs(&state)?
        .run_now(
            JobRequest::new(job_kinds::APPLY_ARCHIVE_POLICY)
                .dedupe(job_keys::policy(id))
                .with_payload(json!({ "work_id": id })),
        )
        .await
        .map_err(ApiError::from)?;
    Ok(accepted(job, &json!({ "work_id": id })))
}

/// `POST /api/v2/poll` — check every enabled source now ("fetch latest").
/// Each source is its own job at the queue's front; the per-host limits do
/// the pacing. `202` with the sweep job's id.
pub async fn poll_all(State(state): State<Arc<WebState>>) -> Result<Response, ApiError> {
    let job = jobs(&state)?
        .run_now(
            JobRequest::new(job_kinds::POLL_SWEEP)
                .dedupe(job_keys::SWEEP)
                .with_payload(json!({})),
        )
        .await
        .map_err(ApiError::from)?;
    Ok(accepted(job, &json!({})))
}

/// `GET /api/v2/jobs/{id}` — one job, for a client following work it asked
/// for (the outcome of adding a work, of a download). Anyone signed in may
/// read any job: the instance has one owner.
pub async fn job(
    State(state): State<Arc<WebState>>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    let view = jobs(&state)?
        .get(JobId(id))
        .await
        .map_err(ApiError::from)?
        .ok_or_else(|| ApiError::not_found(format!("job {id}")))?;
    let finished = matches!(
        view.state,
        wf_store::JobState::Done | wf_store::JobState::Dead
    );
    Ok((
        StatusCode::OK,
        Json(json!({ "job": view, "finished": finished })),
    )
        .into_response())
}
