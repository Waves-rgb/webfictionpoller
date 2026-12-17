//! `/img/{key}` — serves the blob behind a sanitised image reference.
//!
//! The sanitiser rewrites every chapter image to `/img/{key}`; the bytes
//! live in the blob store (content-addressed). Any authenticated principal
//! (session, bearer or Basic) may read them.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use wf_core::Error;

use crate::error::ApiError;
use crate::state::WebState;

/// Builds the image routes (mounted at `/img` by the root router).
pub fn router(state: &Arc<WebState>) -> axum::Router<Arc<WebState>> {
    axum::Router::new()
        .route("/{key}", axum::routing::get(get_image))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::middleware::require_auth_or_basic,
        ))
}

/// `GET /img/{key}` — the image bytes, strongly cached (blob keys are
/// content addresses; one key is one byte sequence forever).
async fn get_image(
    State(state): State<Arc<WebState>>,
    _auth: crate::middleware::RequiredAuth,
    Path(key): Path<String>,
) -> Result<Response, ApiError> {
    // The blob store validates keys itself (hex, fixed length) — anything
    // else is a client error, never a filesystem path.
    let Some(info) = state.blobs.stat(&key).map_err(ApiError::from)? else {
        return Err(ApiError::from(Error::NotFound(format!("image {key}"))));
    };
    let bytes: Vec<u8> = state
        .blobs
        .get(&key)
        .map_err(ApiError::from)?
        .ok_or_else(|| ApiError::from(Error::NotFound(format!("image {key}"))))?;
    let etag = format!("\"{key}\"");
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, info.content_type.clone()),
            (header::ETAG, etag),
            (
                header::CACHE_CONTROL,
                "private, max-age=31536000, immutable".to_owned(),
            ),
        ],
        Bytes::from(bytes),
    )
        .into_response())
}
