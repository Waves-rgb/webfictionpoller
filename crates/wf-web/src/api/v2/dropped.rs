//! Dropping a work from the shelves, and bringing it back.
//!
//! A dropped work keeps everything — its reading status, the place in it,
//! what was downloaded — and is no longer polled for updates nor shown on
//! any shelf or in the Inbox. What the API does beyond the store's own
//! mark: the jobs the work had queued are withdrawn, so nothing more is
//! asked of any site for it, and every open page hears of the change.

use std::sync::Arc;

use crate::web_json::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::json;
use wf_core::ids::WorkId;

use crate::api::common;
use crate::error::ApiError;
use crate::ports::{JobRequest, job_keys, job_kinds};
use crate::state::WebState;

/// The work's library row, or `404` for a work that is not tracked.
async fn tracked(state: &WebState, id: i64) -> Result<wf_store::LibraryRow, ApiError> {
    state
        .store
        .library()
        .get(WorkId(id))
        .await
        .map_err(ApiError::from)?
        .ok_or_else(|| ApiError::not_found(format!("work {id} in the library")))
}

/// `POST /api/v2/works/{id}/drop` — takes the work off the shelves. It is
/// not polled for updates from here on, and no listing that does not ask
/// for dropped works shows it; everything it has stays for when it comes
/// back. `409` when it is dropped already.
pub async fn drop(
    State(state): State<Arc<WebState>>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    let work_id = WorkId(id);
    tracked(&state, id).await?;
    if !state
        .store
        .library()
        .drop(work_id, common::now())
        .await
        .map_err(ApiError::from)?
    {
        return Err(ApiError::conflict("this work is dropped already"));
    }
    withdraw_jobs(&state, work_id).await?;
    tracing::info!(work = id, "a work was dropped from the shelves");
    common::announce_library(&state, work_id, "dropped").await;
    Ok((
        StatusCode::OK,
        Json(json!({ "ok": true, "dropped": true, "work_id": id })),
    )
        .into_response())
}

/// `POST /api/v2/works/{id}/restore` — puts a dropped work back exactly as
/// it was, and checks it at once for what it missed. `409` when it is on
/// the shelves already.
pub async fn restore(
    State(state): State<Arc<WebState>>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    tracked(&state, id).await?;
    if !state
        .store
        .library()
        .restore(WorkId(id), common::now())
        .await
        .map_err(ApiError::from)?
    {
        return Err(ApiError::conflict("this work is on the shelves already"));
    }
    bring_back(&state, WorkId(id)).await;
    Ok((
        StatusCode::OK,
        Json(json!({ "ok": true, "dropped": false, "work_id": id })),
    )
        .into_response())
}

/// What follows a work's return: it is checked at once, and every open
/// page hears that the shelves changed. Nothing here can fail the return
/// — the store has it back by now.
pub async fn bring_back(state: &WebState, work_id: WorkId) {
    // What it missed while it was away: each of its switched-on copies is
    // checked now (one queued for later is brought forward).
    if let Some(jobs) = state.ports.jobs.clone()
        && let Ok(sources) = state.store.sources().list_for_work(work_id).await
    {
        for source in sources.iter().filter(|source| source.enabled) {
            let request = JobRequest::new(job_kinds::POLL_SOURCE)
                .dedupe(job_keys::poll(source.id.0))
                .with_payload(json!({ "source_id": source.id.0 }));
            if let Err(err) = jobs.run_now(request).await {
                tracing::debug!(
                    source = source.id.0,
                    error = %err,
                    "a restored work's check could not be queued"
                );
            }
        }
    }
    tracing::info!(work = work_id.0, "a dropped work is back on the shelves");
    common::announce_library(state, work_id, "restored").await;
}

/// Withdraws the jobs the work has waiting — its checks, its copies, its
/// cover, its offline policy — so that nothing more is asked of any site
/// for it. (A job already running ends by the guard in its handler.)
async fn withdraw_jobs(state: &WebState, work_id: WorkId) -> Result<(), ApiError> {
    let mut keys = vec![job_keys::policy(work_id.0)];
    let sources = state
        .store
        .sources()
        .list_for_work(work_id)
        .await
        .map_err(ApiError::from)?;
    for source in &sources {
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
    let withdrawn = state
        .store
        .jobs()
        .cancel_queued(&keys)
        .await
        .map_err(ApiError::from)?;
    if withdrawn > 0 {
        tracing::debug!(
            work = work_id.0,
            withdrawn,
            "a dropped work's waiting jobs were withdrawn"
        );
    }
    Ok(())
}
