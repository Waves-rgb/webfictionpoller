//! `/works/{id}`: one serial — where it lives, how far in the owner is,
//! its chapters. The page renders the truth the store holds; every control
//! on it posts to the `/api/v2` routes from the island, optimistically.

use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::get;
use serde::Deserialize;
use wf_core::ids::WorkId;
use wf_core::kinds::Kind;
use wf_core::time::Timestamp;
use wf_engine::Registry;
use wf_store::{Chapter, Store};
use wf_ui::pages::work::{
    ChapterInput, ChapterRowVm, ChaptersVm, LibraryStateVm, ResumeVm, SourceVm, WorkHeadVm, WorkVm,
    chapter_row, health_of,
};

use super::Pages;
use super::shared::{PageQuery, SignedIn, csrf_of, gone_wrong, html, theme_of};
use crate::inbox::lead_of;

pub(super) fn routes() -> Router<Arc<Pages>> {
    Router::new().route("/works/{id}", get(work_page))
}

#[derive(Debug, Default, Deserialize)]
struct WorkParams {
    theme: Option<String>,
}

async fn work_page(
    State(pages): State<Arc<Pages>>,
    auth: SignedIn,
    Path(id): Path<i64>,
    Query(params): Query<WorkParams>,
    headers: HeaderMap,
) -> Response {
    let (theme, cookie) = theme_of(
        &PageQuery {
            theme: params.theme.clone(),
            ..Default::default()
        },
        &headers,
    );
    match load_work(&pages.web.store, &pages.web.registry, WorkId(id)).await {
        Ok(Some(vm)) => {
            let csrf = csrf_of(&auth.0.0);
            html(
                wf_ui::pages::work::work_shell(theme, &csrf, &vm, false),
                StatusCode::OK,
                cookie,
            )
        }
        Ok(None) => gone_wrong(
            StatusCode::NOT_FOUND,
            "No such serial",
            "The shelf has no work at this address. It may have been stopped.",
        ),
        Err(err) => {
            tracing::error!(error = %err, work = id, "the work could not be read");
            gone_wrong(
                StatusCode::INTERNAL_SERVER_ERROR,
                "The work could not be read",
                "The library did not answer. The log says why; nothing was lost.",
            )
        }
    }
}

/// The whole page's view-model from the store: the work, its tracking
/// state, its sources, the primary source's chapters, and the resume
/// pointer. `Ok(None)` when no such work exists.
async fn load_work(
    store: &Store,
    registry: &Registry,
    work_id: WorkId,
) -> wf_core::Result<Option<WorkVm>> {
    let Some(work) = store.works().get(work_id).await? else {
        return Ok(None);
    };
    let library = store.library().get(work_id).await?;
    let sources = store.sources().list_for_work(work_id).await?;
    let primary = sources
        .iter()
        .find(|source| source.is_primary)
        .or_else(|| sources.first());

    // The chapters of the primary source: the list the reader follows.
    let chapters = match primary {
        Some(source) => store.chapters().list_for_source(source.id).await?,
        None => Vec::new(),
    };
    let total = chapters.len();
    let cached = chapters
        .iter()
        .filter(|chapter| chapter.content_key.is_some())
        .count();
    let read_count = chapters
        .iter()
        .filter(|chapter| chapter.read_at.is_some())
        .count();
    let shown = total.min(wf_ui::pages::work::CHAPTERS_PAGE);
    let shown_rows: Vec<ChapterRowVm> = chapters
        .iter()
        .take(wf_ui::pages::work::CHAPTERS_PAGE)
        .map(|chapter| chapter_row(&chapter_input(chapter, work.kind)))
        .collect();

    // Where the owner stopped: the library's current chapter and the
    // library row's own progress (the chapter's `progress` column can read
    // finished when the reader has already moved the pointer on).
    let resume = match library.as_ref().and_then(|row| row.current_chapter_id) {
        Some(chapter_id) => {
            let progress = library.as_ref().map_or(0.0, |row| row.current_progress);
            chapters
                .iter()
                .find(|chapter| chapter.id == chapter_id)
                .map(|chapter| ResumeVm {
                    href: format!(
                        "{}/{}",
                        if work.kind == Kind::Comic {
                            "/comic"
                        } else {
                            "/read"
                        },
                        chapter_id.0
                    ),
                    chapter_title: chapter.title.clone(),
                    part: wf_ui::pages::work::part_or_position(chapter.ch_number, chapter.ord),
                    pct: wf_ui::pages::work::resume_percent(progress),
                })
        }
        None => None,
    };

    let status_key = library
        .as_ref()
        .map_or("reading", |row| row.status.as_str())
        .to_owned();
    Ok(Some(WorkVm {
        work: WorkHeadVm {
            id: work.id.0.to_string(),
            title: work.title.clone(),
            author: work.author.clone(),
            description: work.description.clone(),
            kind: work.kind.as_str().to_owned(),
            publish_status: work.publish_status.as_str().to_owned(),
        },
        library: LibraryStateVm {
            status: status_key.clone(),
            status_label: wf_ui::pages::work::status_label_of(&status_key).to_owned(),
            rating: library.as_ref().map_or(-1.0, |row| row.rating),
            pinned: library.as_ref().is_some_and(|row| row.pinned),
            notes: library
                .as_ref()
                .map_or(String::new(), |row| row.notes.clone()),
            archive_policy: library
                .as_ref()
                .map_or("none", |row| row.archive_policy.as_str())
                .to_owned(),
            read_count: i64::try_from(read_count).unwrap_or(i64::MAX),
            chapter_count: i64::try_from(total).unwrap_or(i64::MAX),
            unread_count: library
                .as_ref()
                .map_or(i64::try_from(total - read_count).unwrap_or(0), |row| {
                    row.unread_count
                }),
            cached_count: i64::try_from(cached).unwrap_or(i64::MAX),
            dropped: library.as_ref().is_some_and(|row| row.dropped_at.is_some()),
        },
        resume,
        sources: sources
            .iter()
            .map(|source| source_vm(source, registry))
            .collect(),
        chapters: ChaptersVm {
            rows: shown_rows,
            total,
            shown,
        },
    }))
}

/// The parts of a chapter row the store's row carries.
fn chapter_input(chapter: &Chapter, kind: Kind) -> ChapterInput {
    ChapterInput {
        id: chapter.id.0,
        number: chapter.ch_number,
        ord: chapter.ord,
        title: chapter.title.clone(),
        read: chapter.read_at.is_some(),
        cached: chapter.content_key.is_some(),
        published_at_micros: chapter.published_at.map(Timestamp::as_micros),
        word_count: chapter.word_count,
        page_count: chapter.page_count,
        reader_base: if kind == Kind::Comic {
            "/comic"
        } else {
            "/read"
        },
    }
}

/// One hosting location as "Also on" words it.
fn source_vm(source: &wf_store::Source, registry: &Registry) -> SourceVm {
    let (lead, custom) = lead_of(source.provider.as_str(), registry);
    let health = health_of(source.health.as_str());
    SourceVm {
        id: format!("s{}", source.id.0),
        lead,
        label: custom.unwrap_or_else(|| lead.label().to_owned()),
        url: source.url.clone(),
        is_primary: source.is_primary,
        enabled: source.enabled,
        tone: health.map_or(String::new(), |(_, tone)| tone.to_owned()),
        health: health.map_or(String::new(), |(fact, _)| fact.to_owned()),
        error: source.last_error.clone(),
    }
}
