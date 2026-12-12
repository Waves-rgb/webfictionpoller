//! Import and export hooks: OPML 2.0 and the versioned JSON backup.

use std::sync::Arc;

use crate::web_json::Json;
use axum::body::Body;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::json;

use crate::backup;
use crate::error::ApiError;
use crate::opml;
use crate::state::WebState;

/// `GET /api/v2/export/opml` — the whole library as OPML 2.0 outlines
/// (`application/xml`), legacy-compatible feed URLs included.
pub async fn export_opml(State(state): State<Arc<WebState>>) -> Result<Response, ApiError> {
    let items = crate::api::v1::library_items(&state)
        .await
        .map_err(ApiError::from)?;
    let body = opml::export(&state, &items).map_err(ApiError::from)?;
    Ok((
        StatusCode::OK,
        [(
            axum::http::header::CONTENT_TYPE,
            "application/xml; charset=utf-8".to_owned(),
        )],
        body,
    )
        .into_response())
}

/// `POST /api/v2/import/opml` — validates an OPML 2.0 document and enqueues
/// one `import_opml` job per new outline (the actual fetching goes through
/// the `JobControl` port). Answers a summary of imported / duplicates /
/// skipped counts.
pub async fn import_opml(
    State(state): State<Arc<WebState>>,
    body: Body,
) -> Result<Response, ApiError> {
    let bytes = axum::body::to_bytes(body, state.config.max_body_bytes)
        .await
        .map_err(|_| ApiError::invalid_input("OPML body too large or unreadable"))?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let summary = opml::import(&state, &text).await.map_err(ApiError::from)?;
    Ok((StatusCode::OK, Json(json!({ "summary": summary }))).into_response())
}

/// `GET /api/v2/export/backup` — the versioned JSON backup (works, sources,
/// chapters, reading state, library rows, settings; provider secrets are
/// never exported).
pub async fn export_backup(State(state): State<Arc<WebState>>) -> Result<Response, ApiError> {
    let snapshot = backup::export(&state).await.map_err(ApiError::from)?;
    let body = serde_json::to_vec_pretty(&snapshot)
        .map_err(|e| ApiError::from(wf_core::Error::Storage(format!("serialize backup: {e}"))))?;
    Ok((
        StatusCode::OK,
        [(
            axum::http::header::CONTENT_DISPOSITION,
            "attachment; filename=\"webfictionpoller-backup.json\"".to_owned(),
        )],
        body,
    )
        .into_response())
}

/// `POST /api/v2/import/backup` — validates the whole document first, then
/// applies it: existing works (by primary source identity) update rating and
/// status; unknown works are inserted with their chapters and read state.
/// Answers a per-section summary.
pub async fn import_backup(
    State(state): State<Arc<WebState>>,
    body: Body,
) -> Result<Response, ApiError> {
    let bytes = axum::body::to_bytes(body, state.config.max_body_bytes)
        .await
        .map_err(|_| ApiError::invalid_input("backup body too large or unreadable"))?;
    let snapshot: backup::Backup = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::invalid_input(format!("invalid backup: {e}")))?;
    let summary = backup::import(&state, &snapshot)
        .await
        .map_err(ApiError::from)?;
    Ok((StatusCode::OK, Json(json!({ "summary": summary }))).into_response())
}
