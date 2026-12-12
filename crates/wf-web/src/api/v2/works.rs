//! Work aggregate, chapter pages, source management and read-through.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::json;
use wf_core::Error;
use wf_core::ids::{ChapterId, WorkId};

use crate::api::common;
use crate::dto;
use crate::error::ApiError;
use crate::state::WebState;

/// Loads a work or fails with `404`. `what` names the caller's context for
/// the message.
pub(crate) async fn work_or_404(state: &WebState, id: WorkId) -> Result<wf_store::Work, Error> {
    state
        .store
        .works()
        .get(id)
        .await?
        .ok_or_else(|| Error::NotFound(format!("work {id}")))
}

/// The primary source of a work (the chapter list the reader follows); the
/// first source when none is marked primary.
pub(crate) async fn primary_source(
    state: &WebState,
    work_id: WorkId,
) -> Result<Option<wf_store::Source>, Error> {
    let sources = state.store.sources().list_for_work(work_id).await?;
    Ok(sources
        .iter()
        .find(|source| source.is_primary)
        .or_else(|| sources.first())
        .cloned())
}

/// `GET /api/v2/works/{id}` — the whole work in one round trip: metadata,
/// tracking state, all sources, the primary source's chapter page and the
/// derived "next chapter" pointer.
///
/// `ETag` scopes: `library` + `work:{id}`.
pub async fn aggregate(
    State(state): State<Arc<WebState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    let work_id = WorkId(id);
    let work_scope = common::scopes::work(id);
    let scopes = [common::scopes::LIBRARY, work_scope.as_str()];
    let etag = common::etag_for(&state, &scopes)
        .await
        .map_err(ApiError::from)?;
    if common::etag_matches(&headers, &etag) {
        return Ok(common::not_modified(&etag));
    }
    let work = work_or_404(&state, work_id).await.map_err(ApiError::from)?;
    let library = state
        .store
        .library()
        .get(work_id)
        .await
        .map_err(ApiError::from)?;
    let sources = state
        .store
        .sources()
        .list_for_work(work_id)
        .await
        .map_err(ApiError::from)?;
    let chapters = match primary_source(&state, work_id)
        .await
        .map_err(ApiError::from)?
    {
        Some(source) => state
            .store
            .chapters()
            .list_for_source(source.id)
            .await
            .map_err(ApiError::from)?,
        None => Vec::new(),
    };

    // The next chapter to read: the first unread, else the last chapter.
    let next_chapter_id = chapters
        .iter()
        .find(|chapter| chapter.read_at.is_none())
        .or_else(|| chapters.last())
        .map(|chapter| chapter.id);

    let body = json!({
        "work": dto::WorkDto::from_row(&work),
        "library": library.as_ref().map(dto::LibraryDto::from_row),
        "sources": sources.iter().map(dto::SourceDto::from_row).collect::<Vec<_>>(),
        "chapters": {
            "items": chapters.iter().map(dto::ChapterDto::from_row).collect::<Vec<_>>(),
            "total": chapters.len(),
        },
        "next_chapter_id": next_chapter_id,
        "data_version": etag,
    });
    Ok(common::stamp_etag(
        (StatusCode::OK, Json(body)).into_response(),
        &etag,
    ))
}

/// `GET /api/v2/works/{id}/chapters` — the primary source's chapter list.
pub async fn chapters(
    State(state): State<Arc<WebState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    let work_id = WorkId(id);
    work_or_404(&state, work_id).await.map_err(ApiError::from)?;
    let work_scope = common::scopes::work(id);
    let scopes = [work_scope.as_str()];
    let etag = common::etag_for(&state, &scopes)
        .await
        .map_err(ApiError::from)?;
    if common::etag_matches(&headers, &etag) {
        return Ok(common::not_modified(&etag));
    }
    let chapters = match primary_source(&state, work_id)
        .await
        .map_err(ApiError::from)?
    {
        Some(source) => state
            .store
            .chapters()
            .list_for_source(source.id)
            .await
            .map_err(ApiError::from)?,
        None => Vec::new(),
    };
    Ok(common::stamp_etag(
        (
            StatusCode::OK,
            Json(json!({
                "items": chapters.iter().map(dto::ChapterDto::from_row).collect::<Vec<_>>(),
                "total": chapters.len(),
            })),
        )
            .into_response(),
        &etag,
    ))
}

/// `GET /api/v2/works/{id}/sources`.
pub async fn list_sources(
    State(state): State<Arc<WebState>>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    work_or_404(&state, WorkId(id))
        .await
        .map_err(ApiError::from)?;
    let sources = state
        .store
        .sources()
        .list_for_work(WorkId(id))
        .await
        .map_err(ApiError::from)?;
    Ok((
        StatusCode::OK,
        Json(json!({
            "sources": sources.iter().map(dto::SourceDto::from_row).collect::<Vec<_>>(),
        })),
    )
        .into_response())
}

/// Body of `POST /api/v2/works/{id}/sources`.
#[derive(Debug, Clone, Deserialize)]
pub struct AddSourceBody {
    /// Work URL (or feed URL; suffixes are normalised away).
    pub url: String,
    /// Engine id; derived from the URL when omitted.
    pub provider: Option<String>,
    /// Optional title override.
    pub title: Option<String>,
}

/// `POST /api/v2/works/{id}/sources` — adds an alternate source. The
/// provider is derived from the URL for the known engines; for unknown
/// hosts the engine id must be passed explicitly. Responds `409` when the
/// `(provider, ext_id)` pair is already tracked.
pub async fn add_source(
    State(state): State<Arc<WebState>>,
    Path(id): Path<i64>,
    Json(body): Json<AddSourceBody>,
) -> Result<Response, ApiError> {
    let work_id = WorkId(id);
    let work = work_or_404(&state, work_id).await.map_err(ApiError::from)?;
    let identity = crate::interchange::normalize(&body.url, body.provider.as_deref())
        .map_err(ApiError::from)?;
    if state
        .store
        .sources()
        .by_provider_ext(&identity.provider, &identity.ext_id)
        .await
        .map_err(ApiError::from)?
        .is_some()
    {
        return Err(ApiError::conflict(format!(
            "source {}:{} is already tracked",
            identity.provider, identity.ext_id
        )));
    }
    let existing = state
        .store
        .sources()
        .list_for_work(work_id)
        .await
        .map_err(ApiError::from)?;
    let now = common::now();
    let new_source = wf_store::NewSource {
        work_id,
        provider: identity.provider.clone(),
        ext_id: identity.ext_id.clone(),
        url: identity.url.clone(),
        title: body.title,
        author: None,
        description: None,
        cover_url: String::new(),
        kind: work.kind,
        publish_status: work.publish_status,
        // The first source of a work is its primary.
        is_primary: existing.is_empty(),
        priority: 100,
        enabled: true,
    };
    let source_id = state
        .store
        .sources()
        .insert(&new_source, now)
        .await
        .map_err(ApiError::from)?;
    common::bump(
        &state,
        &[common::scopes::LIBRARY, &common::scopes::work(id)],
    )
    .await
    .map_err(ApiError::from)?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "source": dto::SourceDto::from_row(
                &state
                    .store
                    .sources()
                    .get(source_id)
                    .await
                    .map_err(ApiError::from)?
                    .ok_or_else(|| ApiError::from(Error::NotFound("source".to_owned())))?,
            ),
        })),
    )
        .into_response())
}

/// Body of `POST /api/v2/works/{id}/read-through`.
#[derive(Debug, Clone, Deserialize)]
pub struct ReadThroughBody {
    /// The chapter read up to (everything before it is marked too).
    pub chapter_id: i64,
}

/// `POST /api/v2/works/{id}/read-through` — marks every chapter of the
/// chapter's source up to and including `chapter_id` read.
pub async fn read_through(
    State(state): State<Arc<WebState>>,
    Path(id): Path<i64>,
    Json(body): Json<ReadThroughBody>,
) -> Result<Response, ApiError> {
    let work_id = WorkId(id);
    work_or_404(&state, work_id).await.map_err(ApiError::from)?;
    let chapter_id = ChapterId(body.chapter_id);
    let chapter = state
        .store
        .chapters()
        .get(chapter_id)
        .await
        .map_err(ApiError::from)?
        .ok_or_else(|| ApiError::from(Error::NotFound(format!("chapter {}", body.chapter_id))))?;
    // The chapter must belong to this work (through its source).
    let source_work = state
        .store
        .sources()
        .work_of(chapter.source_id)
        .await
        .map_err(ApiError::from)?;
    if source_work != work_id.0 {
        return Err(ApiError::from(Error::InvalidInput(format!(
            "chapter {} does not belong to work {}",
            body.chapter_id, id
        ))));
    }
    let now = common::now();
    state
        .store
        .progress()
        .mark_read_through(chapter.source_id, chapter_id, now)
        .await
        .map_err(ApiError::from)?;
    common::bump(
        &state,
        &[
            common::scopes::LIBRARY,
            common::scopes::INBOX,
            &common::scopes::work(id),
        ],
    )
    .await
    .map_err(ApiError::from)?;
    Ok((StatusCode::OK, Json(common::ok_json())).into_response())
}
