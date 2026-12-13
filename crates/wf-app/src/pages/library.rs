//! `/library`: the shelf, rendered from the store, with the three things
//! its island asks for — the worded pages as JSON (`/library/more`), the
//! no-JS add fallback (`/library/add`), and the one-shot report of an add
//! that came back as `?added={job}`.
//!
//! The rows are worded here (facts, plates, sources) because the shelf
//! needs each work's source — lead square and name — which the
//! `/api/v2/library` items do not carry; the cursor semantics are the API's
//! (same keyset sorts, same opaque cursor).

use std::sync::Arc;

use axum::Router;
use axum::extract::{Form, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use wf_core::Result;
use wf_core::ids::WorkId;
use wf_core::kinds::{Kind, LibraryStatus, PublishStatus};
use wf_core::time::Timestamp;
use wf_engine::Registry;
use wf_store::{KeyVal, LibraryItem, LibraryQuery, LibraryRow, LibrarySort, LibraryTotals, Store};
use wf_ui::pages::library::{
    AddedVm, KindFilter, LibraryFilters, LibrarySerial, LibraryVm, PAGE, ProviderOption, RowVm,
    StatusFilter, TotalsVm,
};
use wf_ui::pages::work::resume_percent;
use wf_web::util::{decode_cursor, encode_cursor};

use super::Pages;
use super::shared::{SignedIn, csrf_of, gone_wrong, html, json_err, json_ok, theme_of};
use crate::inbox::{lead_of, source_name};

/// How far a search looks before it gives up. A shelf of 680 works is
/// answered well inside it.
const SEARCH_CAP: i64 = 60;

/// Query parameters of `/library` and `/library/more`.
#[derive(Debug, Default, Deserialize)]
pub(super) struct ShelfParams {
    pub theme: Option<String>,
    pub q: Option<String>,
    pub status: Option<String>,
    pub kind: Option<String>,
    pub source: Option<String>,
    pub pinned: Option<String>,
    pub sort: Option<String>,
    pub cursor: Option<String>,
    /// The job an add without JavaScript came back as.
    pub added: Option<String>,
}

pub(super) fn routes() -> Router<Arc<Pages>> {
    Router::new()
        .route("/library", get(library_page))
        .route("/library/more", get(library_more))
        .route("/library/add", post(library_add))
}

async fn library_page(
    State(pages): State<Arc<Pages>>,
    auth: SignedIn,
    Query(params): Query<ShelfParams>,
    headers: HeaderMap,
) -> Response {
    let (theme, cookie) = theme_of(
        &super::shared::PageQuery {
            theme: params.theme.clone(),
            ..Default::default()
        },
        &headers,
    );
    let filters = LibraryFilters::from_params(
        params.q.as_deref(),
        params.status.as_deref(),
        params.kind.as_deref(),
        params.source.as_deref(),
        params.pinned.as_deref(),
        params.sort.as_deref(),
    );
    let added = match &params.added {
        Some(job) => added_report(&pages, job).await,
        None => None,
    };
    let now = now_secs();
    match load_library(
        &pages.web.store,
        &pages.web.registry,
        &filters,
        None,
        added,
        now,
    )
    .await
    {
        Ok(vm) => {
            let csrf = csrf_of(&auth.0.0);
            html(
                wf_ui::pages::library::library_shell_at(theme, &csrf, &filters, &vm, false, now),
                StatusCode::OK,
                cookie,
            )
        }
        Err(err) => {
            tracing::error!(error = %err, "the shelf could not be read");
            gone_wrong(
                StatusCode::INTERNAL_SERVER_ERROR,
                "The shelf could not be read",
                "The library did not answer. The log says why; nothing was lost.",
            )
        }
    }
}

/// The next worded page of the shelf (or, with `q`, the search's matches).
async fn library_more(
    State(pages): State<Arc<Pages>>,
    _auth: SignedIn,
    Query(params): Query<ShelfParams>,
) -> Response {
    let filters = LibraryFilters::from_params(
        params.q.as_deref(),
        params.status.as_deref(),
        params.kind.as_deref(),
        params.source.as_deref(),
        params.pinned.as_deref(),
        params.sort.as_deref(),
    );
    let cursor = params.cursor.as_deref();
    let now = now_secs();
    let loaded = load_library(
        &pages.web.store,
        &pages.web.registry,
        &filters,
        cursor,
        None,
        now,
    )
    .await;
    match loaded {
        Ok(vm) => json_ok(serde_json::json!({
            "rows": vm.rows.iter().map(wf_ui::pages::library::row_json).collect::<Vec<_>>(),
            "cursor": vm.cursor,
            "hasMore": vm.has_more,
            "searched": vm.searched,
        })),
        Err(err) => json_err(err),
    }
}

/// Body of the no-JS add form.
#[derive(Debug, Deserialize)]
pub(super) struct AddForm {
    pub url: String,
    #[allow(dead_code)] // consumed by the CSRF middleware
    pub csrf_token: Option<String>,
}

/// The form fallback of `POST /api/v2/library`: resolve the location, queue
/// the same job, and come back to the shelf with `?added={job}`.
async fn library_add(
    State(pages): State<Arc<Pages>>,
    _auth: SignedIn,
    Form(form): Form<AddForm>,
) -> Response {
    let url = form.url.trim();
    let identity = match wf_web::interchange::normalize(&pages.web.registry, url, None) {
        Ok(identity) => identity,
        Err(err) => {
            tracing::info!(error = %err, "an add was refused: the location is not handled");
            return gone_wrong(
                StatusCode::BAD_REQUEST,
                "That address is not a story we can follow",
                "No source knows this location. Check the address, or try the story's page at its site.",
            );
        }
    };
    let jobs = match &pages.web.ports.jobs {
        Some(jobs) => Arc::clone(jobs),
        None => {
            return gone_wrong(
                StatusCode::SERVICE_UNAVAILABLE,
                "The queue is not running",
                "Adding needs the job queue, which this instance did not start.",
            );
        }
    };
    let job = match jobs
        .run_now(
            wf_web::ports::JobRequest::new(wf_web::ports::job_kinds::TRACK_SOURCE)
                .dedupe(wf_web::ports::job_keys::track(
                    &identity.provider,
                    &identity.ext_id,
                ))
                .with_payload(serde_json::json!({
                    "url": identity.url,
                    "provider": identity.provider,
                    "ext_id": identity.ext_id,
                    "title": None::<String>,
                })),
        )
        .await
    {
        Ok(job) => job,
        Err(err) => return json_err(err),
    };
    axum::response::Redirect::to(&format!("/library?added={}", job.0)).into_response()
}

// ------------------------------------------------------------- loading ---

fn now_secs() -> i64 {
    Timestamp::now().as_secs()
}

/// The store's status key as the shelf spells it.
fn status_key(status: LibraryStatus) -> &'static str {
    StatusFilter::parse(status.as_str()).key()
}

/// `StatusFilter` → the store's filter, or `None` for all.
fn status_opt(status: StatusFilter) -> Option<LibraryStatus> {
    match status {
        StatusFilter::All => None,
        StatusFilter::Reading => Some(LibraryStatus::Reading),
        StatusFilter::CaughtUp => Some(LibraryStatus::CaughtUp),
        StatusFilter::PlanToRead => Some(LibraryStatus::PlanToRead),
        StatusFilter::OnHold => Some(LibraryStatus::OnHold),
        StatusFilter::Dropped => Some(LibraryStatus::Dropped),
        StatusFilter::Completed => Some(LibraryStatus::Completed),
    }
}

fn kind_opt(kind: KindFilter) -> Option<Kind> {
    match kind {
        KindFilter::All => None,
        KindFilter::Text => Some(Kind::Text),
        KindFilter::Comic => Some(Kind::Comic),
    }
}

/// The keyset cursor of a page's last row, in the API's own encoding.
fn cursor_of_last(sort: LibrarySort, item: &LibraryItem) -> KeyVal {
    match sort {
        LibrarySort::RecentlyUpdated => KeyVal::Int(item.library_updated_at.as_micros()),
        LibrarySort::RecentlyRead => KeyVal::Int(
            item.last_read_at
                .map_or(0, wf_core::time::Timestamp::as_micros),
        ),
        LibrarySort::Title => KeyVal::Text(item.title_sort.clone()),
        LibrarySort::Unread => KeyVal::Int(item.unread_count),
        LibrarySort::Rating => KeyVal::Float(item.rating),
    }
}

/// The reader route a chapter of this kind opens in.
fn reader_base(kind: Kind) -> &'static str {
    match kind {
        Kind::Comic => "/comic",
        Kind::Text => "/read",
    }
}

/// Maps a library item and its primary source into the row the page words.
fn serial_of(
    item: &LibraryItem,
    source: Option<&wf_store::Source>,
    registry: &Registry,
) -> LibrarySerial {
    let provider = source.map_or("", |source| source.provider.as_str());
    let (lead, source_label) = lead_of(provider, registry);
    let author = if item.author.trim().is_empty() {
        source
            .and_then(|source| source.author.as_deref())
            .unwrap_or_default()
    } else {
        item.author.as_str()
    };
    let resume = item.current_chapter_id.is_some() && item.current_progress > 0.0;
    let resume_chapter_href = item
        .current_chapter_id
        .filter(|_| resume)
        .map(|id| format!("{}{}", reader_base(item.kind), id.0));
    LibrarySerial {
        id: format!("w{}", item.work_id.0),
        title: item.title.clone(),
        author: author.to_owned(),
        lead,
        source_label,
        status: status_key(item.status).to_owned(),
        resume_pct: resume.then(|| resume_percent(item.current_progress)),
        read_count: item.read_count,
        chapter_count: item.chapter_count,
        unread_count: item.unread_count,
        rating: item.rating,
        pinned: item.pinned,
        hiatus: item.publish_status == PublishStatus::Hiatus,
        last_update_at: item.last_update_at.map(Timestamp::as_secs),
        added_at: item.added_at.as_secs(),
        resume_chapter_href,
        kind_is_comic: item.kind == Kind::Comic,
        work_href: format!("/works/{}", item.work_id.0),
        source_href: source.map_or_else(
            || format!("/works/{}", item.work_id.0),
            |source| source.url.clone(),
        ),
    }
}

/// One page of the shelf (or a search's matches), worded. With `cursor`
/// the page continues the keyset; with the filters' `q` a search runs
/// instead (searches are capped, not paged).
async fn load_library(
    store: &Store,
    registry: &Registry,
    filters: &LibraryFilters,
    cursor: Option<&str>,
    added: Option<AddedVm>,
    now: i64,
) -> Result<LibraryVm> {
    let totals = store.library().totals().await?;
    let q = filters.q.trim();
    let (rows, next_cursor, has_more, searched) = if q.is_empty() {
        let keyset = cursor.and_then(|token| decode_cursor(token).ok());
        let query = LibraryQuery {
            status: status_opt(filters.status),
            kind: kind_opt(filters.kind),
            provider: (!filters.provider.is_empty()).then(|| filters.provider.clone()),
            pinned: filters.pinned.opt(),
            sort: match filters.sort {
                wf_ui::pages::library::Sort::RecentlyUpdated => LibrarySort::RecentlyUpdated,
                wf_ui::pages::library::Sort::RecentlyRead => LibrarySort::RecentlyRead,
                wf_ui::pages::library::Sort::Title => LibrarySort::Title,
                wf_ui::pages::library::Sort::Unread => LibrarySort::Unread,
                wf_ui::pages::library::Sort::Rating => LibrarySort::Rating,
            },
            cursor: keyset,
            limit: i64::try_from(PAGE).unwrap_or(50) + 1,
        };
        let mut items = store.library().list(&query).await?;
        let fetched = items.len();
        let more = fetched > PAGE;
        if more {
            items.truncate(PAGE);
        }
        let next = items.last().map(|last| {
            encode_cursor(&wf_store::KeysetCursor {
                key: cursor_of_last(query.sort, last),
                id: last.work_id.0,
            })
        });
        let rows = word_rows(store, registry, &items, now).await?;
        (rows, next, more, None)
    } else {
        let works = store.works().search(q, SEARCH_CAP).await?;
        let ids: Vec<WorkId> = works.iter().map(|work| work.id).collect();
        let mut items = Vec::with_capacity(ids.len());
        for work in &works {
            if let Some(row) = store.library().get(work.id).await? {
                items.push((work.clone(), row));
            }
        }
        let sources = store.sources().primary_of(&ids).await?;
        let want_status = status_opt(filters.status);
        let want_kind = kind_opt(filters.kind);
        let want_provider = (!filters.provider.is_empty()).then(|| filters.provider.clone());
        let mut worded: Vec<RowVm> = items
            .into_iter()
            .filter(|(work, row)| {
                let status_ok = want_status.is_none_or(|status| status == row.status);
                let kind_ok = want_kind.is_none_or(|kind| kind == work.kind);
                let pinned_ok = filters
                    .pinned
                    .opt()
                    .is_none_or(|pinned| pinned == row.pinned);
                status_ok && kind_ok && pinned_ok
            })
            .filter(|(work, _)| {
                want_provider.as_ref().is_none_or(|provider| {
                    sources
                        .iter()
                        .any(|source| source.work_id == work.id && &source.provider == provider)
                })
            })
            .map(|(work, row)| {
                let item = library_item_of(work, row);
                let primary = sources.iter().find(|source| source.work_id == item.work_id);
                serial_of(&item, primary, registry).row(now)
            })
            .collect();
        // Searches read in title order, like the shelf's own title sort.
        worded.sort_by_key(|row| row.title.to_lowercase());
        (worded, None, false, Some(q.to_owned()))
    };

    Ok(LibraryVm {
        totals: totals_vm(&totals),
        providers: providers(store, registry).await?,
        rows,
        cursor: next_cursor,
        has_more,
        searched,
        added,
    })
}

/// Words a page of library items: their primary sources fetched in one
/// query, authors falling back to the source's.
async fn word_rows(
    store: &Store,
    registry: &Registry,
    items: &[LibraryItem],
    now: i64,
) -> Result<Vec<RowVm>> {
    let ids: Vec<WorkId> = items.iter().map(|item| item.work_id).collect();
    let sources: std::collections::BTreeMap<WorkId, wf_store::Source> = store
        .sources()
        .primary_of(&ids)
        .await?
        .into_iter()
        .map(|source| (source.work_id, source))
        .collect();
    let mut rows = Vec::with_capacity(items.len());
    for item in items {
        let serial = serial_of(item, sources.get(&item.work_id), registry);
        rows.push(serial.row(now));
    }
    Ok(rows)
}

/// The flat item a search's (work, library row) pair makes. The store's
/// `LibraryItem` is the join; a search has both halves separately.
fn library_item_of(work: wf_store::Work, row: LibraryRow) -> LibraryItem {
    LibraryItem {
        work_id: work.id,
        kind: work.kind,
        title: work.title,
        title_sort: work.title_sort,
        author: work.author,
        description: work.description,
        cover_key: work.cover_key,
        publish_status: work.publish_status,
        started_at: work.started_at,
        aliases: work.aliases,
        tags: work.tags,
        ext_ids: work.ext_ids,
        created_at: work.created_at,
        work_updated_at: work.updated_at,
        status: row.status,
        rating: row.rating,
        notes: row.notes,
        archive_policy: row.archive_policy,
        pinned: row.pinned,
        added_at: row.added_at,
        last_read_at: row.last_read_at,
        current_chapter_id: row.current_chapter_id,
        current_progress: row.current_progress,
        chapter_count: row.chapter_count,
        unread_count: row.unread_count,
        new_unread_count: row.new_unread_count,
        read_count: row.read_count,
        last_update_at: row.last_update_at,
        library_updated_at: row.updated_at,
    }
}

fn totals_vm(totals: &LibraryTotals) -> TotalsVm {
    TotalsVm {
        works: u32::try_from(totals.works.max(0)).unwrap_or(u32::MAX),
        unread: u32::try_from(totals.unread.max(0)).unwrap_or(u32::MAX),
        read: u32::try_from(totals.read.max(0)).unwrap_or(u32::MAX),
        by_status: totals
            .by_status
            .iter()
            .map(|(status, count)| {
                (
                    status_key(*status).to_owned(),
                    u32::try_from((*count).max(0)).unwrap_or(u32::MAX),
                )
            })
            .collect(),
    }
}

/// The providers actually tracked, named as the pages name them.
async fn providers(store: &Store, registry: &Registry) -> Result<Vec<ProviderOption>> {
    let sources = store.sources().list_enabled(i64::MAX).await?;
    let mut seen: Vec<String> = Vec::new();
    for source in &sources {
        if !seen.contains(&source.provider) {
            seen.push(source.provider.clone());
        }
    }
    Ok(seen
        .into_iter()
        .map(|provider| ProviderOption {
            label: source_name(&provider, registry),
            key: provider,
        })
        .collect())
}

/// The one-shot report of an add that came back as `?added={job}`: the
/// job's state, and when it is done, the real chapter count.
async fn added_report(pages: &Pages, job_id: &str) -> Option<AddedVm> {
    let jobs = pages.web.ports.jobs.as_ref()?;
    let id = job_id.trim().parse::<i64>().ok()?;
    let view = jobs.get(wf_core::ids::JobId(id)).await.ok()??;
    let store = &pages.web.store;
    let state = view.state;
    match state {
        wf_store::JobState::Done => {
            // The work the job created: from the identity in its payload.
            let provider = view.payload.get("provider").and_then(|v| v.as_str());
            let ext_id = view.payload.get("ext_id").and_then(|v| v.as_str());
            let (Some(provider), Some(ext_id)) = (provider, ext_id) else {
                return Some(AddedVm {
                    state: "done".to_owned(),
                    text: "Added.".to_owned(),
                    href: None,
                });
            };
            let found = store.sources().by_provider_ext(provider, ext_id).await.ok()??;
            let chapters = source_chapter_count(store, found.work_id).await.ok()?;
            let href = format!("/works/{}", found.work_id.0);
            let text = if chapters > 0 {
                format!(
                    "Added — {} {}.",
                    chapters,
                    if chapters == 1 { "chapter" } else { "chapters" }
                )
            } else {
                "Added — the first check is still fetching the chapters.".to_owned()
            };
            Some(AddedVm {
                state: "done".to_owned(),
                text,
                href: Some(href),
            })
        }
        wf_store::JobState::Dead => Some(AddedVm {
            state: "failed".to_owned(),
            text: format!(
                "Adding failed — {}. Retry asks again.",
                view.last_error.as_deref().unwrap_or("the source never answered")
            ),
            href: None,
        }),
        _ => Some(AddedVm {
            state: "pending".to_owned(),
            text: "Adding — the first check is running; the chapter count appears here when it comes back.".to_owned(),
            href: None,
        }),
    }
}

/// The chapters of a work's primary source (the list the reader follows).
pub(super) async fn primary_source(
    store: &Store,
    work_id: WorkId,
) -> Result<Option<wf_store::Source>> {
    let sources = store.sources().list_for_work(work_id).await?;
    Ok(sources
        .iter()
        .find(|source| source.is_primary)
        .or_else(|| sources.first())
        .cloned())
}

/// How many chapters the work's primary source knows.
async fn source_chapter_count(store: &Store, work_id: WorkId) -> Result<i64> {
    match primary_source(store, work_id).await? {
        Some(source) => {
            let chapters = store.chapters().list_for_source(source.id).await?;
            Ok(i64::try_from(chapters.len()).unwrap_or(i64::MAX))
        }
        None => Ok(0),
    }
}
