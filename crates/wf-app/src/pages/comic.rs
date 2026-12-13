//! `/comic/{chapter_id}`: the comic reader. The page reads the store for
//! its first render — chapter, neighbours, the page manifest with each
//! page's dimensions — and the island owns mode, zoom, paging, preload and
//! progress. A prose chapter hands back to `/read/{id}`; `POST …/fetch`
//! queues the missing pages' materialisation.

use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use wf_core::ids::ChapterId;
use wf_core::time::Timestamp;
use wf_store::Page;
use wf_sync::PagesJob;
use wf_sync::job_kinds;

use super::Pages;
use super::reader::{Loaded, display_title, loaded, neighbour, wrong};
use super::shared::{PageQuery, SignedIn, csrf_of, html, json_err, json_ok, theme_of};
use wf_ui::pages::{ComicPageVm, ComicVm};

/// The comic reader, for a signed-in browser.
pub(super) fn routes() -> Router<Arc<Pages>> {
    Router::new()
        .route("/comic/{id}", get(comic_view))
        .route("/comic/{id}/fetch", post(fetch_pages))
}

/// The stored manifest as the view-model's pages: hrefs for what is
/// downloaded, dimensions where the engine recorded them.
fn page_rows(rows: &[Page]) -> Vec<ComicPageVm> {
    rows.iter()
        .map(|page| ComicPageVm {
            index: page.page_index,
            href: page.blob_key.as_deref().map(|key| format!("/img/{key}")),
            width: u32::try_from(page.width.unwrap_or(0))
                .ok()
                .filter(|w| *w > 0),
            height: u32::try_from(page.height.unwrap_or(0))
                .ok()
                .filter(|h| *h > 0),
        })
        .collect()
}

async fn comic_view(
    State(pages): State<Arc<Pages>>,
    auth: SignedIn,
    Path(id): Path<i64>,
    Query(query): Query<PageQuery>,
    headers: HeaderMap,
) -> Response {
    let id = ChapterId(id);
    let Loaded {
        chapter,
        source,
        work,
    } = match loaded(&pages, id).await {
        Ok(loaded) => loaded,
        Err(response) => return response,
    };
    // One reader per kind: a prose chapter hands back.
    if source.kind != wf_core::kinds::Kind::Comic {
        return Redirect::to(&format!("/read/{}", id.0)).into_response();
    }

    let store = &pages.web.store;
    let rows = match store.pages().list(id).await {
        Ok(rows) => rows,
        Err(err) => return wrong(&err.to_string()),
    };
    let listed = i64::try_from(rows.len()).unwrap_or(0);
    let (prev, next) = match (
        store.chapters().prev(id).await,
        store.chapters().next(id).await,
    ) {
        (Ok(prev), Ok(next)) => (
            prev.map(|c| neighbour(&c, |id| format!("/comic/{id}"))),
            next.map(|c| neighbour(&c, |id| format!("/comic/{id}"))),
        ),
        (Err(err), _) | (_, Err(err)) => return wrong(&err.to_string()),
    };

    let vm = ComicVm {
        id: id.0,
        title: display_title(&chapter),
        work: work.title.clone(),
        work_href: format!("/works/{}", work.id.0),
        part: {
            let label = crate::inbox::part_label(chapter.ch_number);
            (!label.is_empty()).then_some(label)
        },
        progress: chapter.progress,
        read: chapter.read_at.is_some(),
        source_href: chapter.url.clone().or_else(|| Some(source.url.clone())),
        prev,
        next,
        pages: page_rows(&rows),
        known_pages: chapter
            .page_count
            .and_then(|n| u64::try_from(n).ok())
            .filter(|n| *n > u64::try_from(listed.max(0)).unwrap_or(0)),
    };
    let (theme, cookie) = theme_of(&query, &headers);
    let csrf = csrf_of(&auth.0.0);
    html(
        wf_ui::pages::comic_page(theme, &csrf, &vm, false),
        StatusCode::OK,
        cookie,
    )
}

/// Asks the queue for the pages the strip is missing; the job runs now, so
/// an online reader fills in without the owner leaving the page.
async fn fetch_pages(
    State(pages): State<Arc<Pages>>,
    _auth: SignedIn,
    Path(id): Path<i64>,
) -> Response {
    let id = ChapterId(id);
    let Loaded { chapter, .. } = match loaded(&pages, id).await {
        Ok(loaded) => loaded,
        Err(response) => return response,
    };
    let job = wf_store::NewJob {
        kind: job_kinds::FETCH_PAGES.to_owned(),
        dedupe_key: Some(format!("pages:{}", id.0)),
        payload: match serde_json::to_value(PagesJob::new(id)) {
            Ok(payload) => payload,
            Err(err) => return wrong(&err.to_string()),
        },
        run_at: Timestamp::now(),
        priority: 50,
        max_attempts: 5,
    };
    match pages.sync.run_job_now(job).await {
        Ok(_) => json_ok(serde_json::json!({ "ok": true, "pages": chapter.page_count })),
        Err(err) => {
            tracing::error!(error = %err, "the page fetch could not be queued");
            json_err(err)
        }
    }
}
