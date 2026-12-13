//! `/api/v1` — the compatibility shim over the new data model.
//!
//! Legacy ids map through `works.legacy_kind` / `legacy_id` (`"series"` /
//! `"comic_series"` — exactly the legacy table names). When the importer
//! preserved ids, `works.id == legacy_id`; when it remapped, resolution goes
//! through the store's legacy index (`Works::by_legacy`).
//!
//! # Route table
//!
//! Auth: bearer token **or** session cookie (no CSRF — the legacy v1 was
//! exempt, and its clients never sent tokens). Public: `openapi.json`,
//! `meta`, `auth/login`.
//!
//! | Method + Path | Auth | New-model mapping | Notes |
//! |---|---|---|---|
//! | GET `/api/v1/openapi.json` | public | static spec of this shim | |
//! | GET `/api/v1/meta` | public | build metadata | `go_version` is `null` (Go build metadata is gone) |
//! | POST `/api/v1/auth/login` | public | `verify_login` + SHA-256 token issue | legacy body `{token, expires_at, user_id, username}`; `400 missing_credentials` when empty; default label `iOS <date>` |
//! | GET `/api/v1/auth/me` | bearer/session | `users().get` | legacy `{user_id, username}` top level |
//! | POST `/api/v1/auth/logout` | bearer/session | no-op | legacy was a no-op `{ok:true}` and did not revoke; the bearer stays valid |
//! | GET `/api/v1/tokens` | bearer/session | `tokens().list_for_user` | no hashes |
//! | POST `/api/v1/tokens` | bearer/session | `auth::token::issue` | 201, plaintext once, legacy `label`/`expires_at`/`created_at`; default label `New token <date time>` |
//! | DELETE `/api/v1/tokens/{id}` | bearer/session | `auth::token::revoke_own` | 404 on missing/foreign |
//! | GET `/api/v1/library?kind=text\|comic` | bearer/session | `library().list` (all pages, title sort) | legacy `series`/`comic_series` shapes incl. `archive` (derived from `archive_policy`); `id` is the legacy id when mapped |
//! | GET `/api/v1/library/{id}` | bearer/session | work + primary-source chapter list | comic chapters carry `series_id`, `downloaded` (derived from page rows) and `volume_num` |
//! | GET `/api/v1/library/{id}/page?kind=` | bearer/session | fat aggregate: series + sources + full chapters + counters + `next_chapter_id` | `next_chapter_id` = first unread else last |
//! | GET `/api/v1/library/{id}/sources` | bearer/session | `sources().list_for_work` | |
//! | POST `/api/v1/library/{id}/sources` | bearer/session | URL normalisation + `sources().insert` | 201; validates provider/URL |
//! | PATCH `/api/v1/library/{id}/sources/{sid}` | bearer/session | `set_enabled`, `set_priority` | `priority` `0` is the primary; `-1` leaves it |
//! | DELETE `/api/v1/library/{id}/sources/{sid}` | bearer/session | `Sources::delete` | `409 last_source` when it is the only one; the primary's successor is promoted |
//! | POST `/api/v1/library/{id}/sources/{sid}/promote` | bearer/session | `sources().set_primary` | |
//! | GET `/api/v1/chapters` | bearer/session | the **inbox** (`is_backlog = 0`) | legacy envelope `{chapters, has_more, next_cursor}` with `provider`/`word_count_label`/`published_label`; `page` (1-indexed offset) and `sort` (`received` default \| `published`/`newest` \| `oldest`) honoured; keyset cursors only advance the `received` order |
//! | GET `/api/v1/chapters/{id}` | bearer/session | `chapters().get` + source context | |
//! | GET `/api/v1/chapters/{id}/content` | bearer/session | blob read or `{url, provider}` pointers | premium answers `402 {premium:true}` |
//! | POST `/api/v1/chapters/{id}/cache` | bearer/session | sanitise + store (push-cache) | the new API never stores unsanitised HTML |
//! | POST `/api/v1/chapters/{id}/read` | bearer/session | `progress().mark_read` | |
//! | GET `/api/v1/read/chapter/{id}` | bearer/session | pages + adjacent ids (comic reader manifest) | page URLs point at `/api/v2/chapters/{id}/pages/{index}` |
//! | GET `/api/v1/unread-count` | bearer/session | `library().totals().unread` | |
//! | GET `/api/v1/poll/status` | bearer/session | job counts through `JobControl` | `{active,total,done}`; `done` is not recoverable from the queue (0) |
//! | POST `/api/v1/poll/now` | bearer/session | `run_now("poll_sweep")` | 202 |
//! | GET `/api/v1/metrics/providers` | bearer/session | per-provider source health under legacy field names | legacy poll counters (`total_polls`, ...) are always 0 — the durable queue keeps no per-provider counters |
//! | POST `/api/v1/downloads/comics/{cid}` | bearer/session | `run_now("fetch_pages")` | 202 |
//! | GET `/api/v1/downloads/comics/{cid}/status` | bearer/session | page manifest state | |
//! | GET `/api/v1/downloads/comics/{cid}/cbz` | bearer/session | `wf_content::build_cbz` over stored pages | `409` when any page blob is missing |
//! | GET `/api/v1/downloads/chapters/{cid}` | bearer/session | cached blob, else `ContentOnDemand` under deadline | premium `402`; timeout `504 {url, provider}` |
//! | POST `/api/v1/library/{id}/archive` | bearer/session | `archive_policy = all` + one `apply_archive_policy` job | the legacy "bulk fetch" archive |
//! | GET `/api/v1/library/{id}/archive/status` | bearer/session | queued/running `fetch_content` job counts | counts are queue-wide (per-work tracking lives in wf-sync) |
//! | GET `/api/v1/providers` | bearer/session | providers derived from enabled sources | legacy `providerInfo` fields (`name`, `display_name`, `kind`, `auth_modes`); `homepage`/`poll_interval_default` are never known, so omitted |
//! | GET `/api/v1/discover/providers` | bearer/session | text providers, legacy bare array | |
//! | GET `/api/v1/discover/search?provider&q&page` | bearer/session | `Search` port (one provider) | legacy envelope `{results, has_next, provider, query, page}`; `page` is echoed (the port streams all hits) |
//! | GET `/api/v1/discover/browse` | bearer/session | — | `501`: the four ports do not include browse |
//! | GET `/api/v1/discover/categories` | bearer/session | — | `501`: see browse |
//!
//! Reproducibility gaps (documented, not invented): `go_version` in `meta`
//! is `null`; the `/api/v1/chapters` feed maps to the inbox, so backlog
//! chapters are never listed, and offset pages / the published sorts only
//! reach the first [`FEED_WINDOW_MAX`] inbox rows (the store has no
//! published-order inbox page); `downloaded` per comic chapter is derived
//! from page rows (the store carries no per-chapter flag); the provider
//! catalog is derived from enabled sources (engine display metadata is not
//! wired into this crate); legacy poll counters in `metrics/providers` are
//! always 0.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use wf_core::Error;
use wf_core::Result as CoreResult;
use wf_core::ids::{ChapterId, WorkId};
use wf_core::kinds::Kind;
use wf_core::time::Timestamp;
use wf_store::{Chapter, LibraryRow, LibraryStatus, Source, Work};

use crate::error::ApiError;
use crate::middleware::{Authed, require_auth_v1};
use crate::state::WebState;

/// Assembles `/api/v1`. The public trio sits outside the auth middleware.
pub fn router(state: &Arc<WebState>) -> axum::Router<Arc<WebState>> {
    let protected = axum::Router::new()
        .route("/auth/me", axum::routing::get(auth_me))
        .route("/auth/logout", axum::routing::post(auth_logout))
        .route("/tokens", axum::routing::get(tokens_list))
        .route("/tokens", axum::routing::post(tokens_issue))
        .route("/tokens/{id}", axum::routing::delete(tokens_revoke))
        .route("/library", axum::routing::get(library_index))
        .route("/library/{id}", axum::routing::get(library_detail))
        .route("/library/{id}/page", axum::routing::get(library_page))
        .route("/library/{id}/sources", axum::routing::get(sources_list))
        .route("/library/{id}/sources", axum::routing::post(sources_add))
        .route(
            "/library/{id}/sources/{sid}",
            axum::routing::patch(source_update),
        )
        .route(
            "/library/{id}/sources/{sid}",
            axum::routing::delete(source_delete),
        )
        .route(
            "/library/{id}/sources/{sid}/promote",
            axum::routing::post(source_promote),
        )
        .route("/library/{id}/archive", axum::routing::post(archive_start))
        .route(
            "/library/{id}/archive/status",
            axum::routing::get(archive_status),
        )
        .route("/chapters", axum::routing::get(chapters_feed))
        .route("/chapters/{id}", axum::routing::get(chapter_get))
        .route(
            "/chapters/{id}/content",
            axum::routing::get(chapter_content),
        )
        .route("/chapters/{id}/cache", axum::routing::post(chapter_cache))
        .route("/chapters/{id}/read", axum::routing::post(chapter_read))
        .route(
            "/read/chapter/{id}",
            axum::routing::get(comic_reader_manifest),
        )
        .route("/unread-count", axum::routing::get(unread_count))
        .route("/poll/status", axum::routing::get(poll_status))
        .route("/poll/now", axum::routing::post(poll_now))
        .route("/metrics/providers", axum::routing::get(provider_metrics))
        .route(
            "/downloads/comics/{id}",
            axum::routing::post(comic_download_start),
        )
        .route(
            "/downloads/comics/{id}/status",
            axum::routing::get(comic_download_status),
        )
        .route(
            "/downloads/comics/{id}/cbz",
            axum::routing::get(comic_download_cbz),
        )
        .route(
            "/downloads/chapters/{id}",
            axum::routing::get(text_download),
        )
        .route("/providers", axum::routing::get(providers_list))
        .route(
            "/discover/providers",
            axum::routing::get(discover_providers),
        )
        .route("/discover/search", axum::routing::get(discover_search))
        .route("/discover/browse", axum::routing::get(discover_browse))
        .route(
            "/discover/categories",
            axum::routing::get(discover_categories),
        )
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            require_auth_v1,
        ));
    let public = axum::Router::new()
        .route("/openapi.json", axum::routing::get(openapi))
        .route("/meta", axum::routing::get(meta))
        .route("/auth/login", axum::routing::post(auth_login));
    axum::Router::new().nest("/api/v1", protected.merge(public))
}

// ---------------------------------------------------------------------------
// shared helpers
// ---------------------------------------------------------------------------

/// One legacy "series": the work, its library row and its primary source.
#[derive(Debug, Clone)]
pub struct LegacySeries {
    /// The work row (carries the legacy mapping).
    pub work: Work,
    /// Tracking state, when tracked.
    pub library: Option<LibraryRow>,
    /// Primary (or first) source.
    pub primary: Option<Source>,
}

/// The whole library as legacy series (title sort). Sources are loaded per
/// work; the store exposes no batched primary-source query.
pub async fn library_items(state: &WebState) -> CoreResult<Vec<LegacySeries>> {
    let query = wf_store::LibraryQuery {
        search: None,
        sort: wf_store::LibrarySort::Title,
        limit: 10_000,
        ..wf_store::LibraryQuery::default()
    };
    let rows = state.store.library().list(&query).await?;
    let ids: Vec<WorkId> = rows.iter().map(|row| row.work_id).collect();
    let works = state.store.works().by_ids(&ids).await?;
    let by_id: std::collections::HashMap<i64, Work> =
        works.into_iter().map(|work| (work.id.0, work)).collect();
    // One query for every primary source, however many works are listed.
    let by_work: std::collections::HashMap<i64, Source> = state
        .store
        .sources()
        .primary_of(&ids)
        .await?
        .into_iter()
        .map(|source| (source.work_id.0, source))
        .collect();
    let mut out = Vec::with_capacity(rows.len());
    for row in &rows {
        let Some(work) = by_id.get(&row.work_id.0) else {
            continue;
        };
        out.push(LegacySeries {
            work: work.clone(),
            library: Some(row_into_library(row)),
            primary: by_work.get(&row.work_id.0).cloned(),
        });
    }
    Ok(out)
}

/// The primary source of a work (or the first one).
async fn primary_source(state: &WebState, work_id: WorkId) -> CoreResult<Option<Source>> {
    let sources = state.store.sources().list_for_work(work_id).await?;
    Ok(sources
        .iter()
        .find(|source| source.is_primary)
        .or_else(|| sources.first())
        .cloned())
}

/// Flattens a `LibraryItem` into a `LibraryRow` (the v1 helpers work with
/// rows).
pub(crate) fn row_into_library(item: &wf_store::LibraryItem) -> LibraryRow {
    LibraryRow {
        work_id: item.work_id,
        status: item.status,
        rating: item.rating,
        notes: item.notes.clone(),
        archive_policy: item.archive_policy,
        pinned: item.pinned,
        added_at: item.added_at,
        last_read_at: item.last_read_at,
        current_chapter_id: item.current_chapter_id,
        current_progress: item.current_progress,
        chapter_count: item.chapter_count,
        unread_count: item.unread_count,
        new_unread_count: item.new_unread_count,
        read_count: item.read_count,
        last_update_at: item.last_update_at,
        updated_at: item.library_updated_at,
    }
}

/// New-model status → legacy status string (`active`/`hiatus`/`dropped`/
/// `completed`; the legacy `binge` maps to `active`).
#[must_use]
pub fn legacy_status(status: LibraryStatus) -> &'static str {
    match status {
        LibraryStatus::Reading | LibraryStatus::CaughtUp | LibraryStatus::PlanToRead => "active",
        LibraryStatus::OnHold => "hiatus",
        LibraryStatus::Dropped => "dropped",
        LibraryStatus::Completed => "completed",
    }
}

/// Legacy kind string for a kind hint.
fn legacy_kind(kind: Kind) -> &'static str {
    match kind {
        Kind::Text => "series",
        Kind::Comic => "comic_series",
    }
}

/// Resolves a v1 id to a work. Order: explicit kind hint → legacy index;
/// then the new id (covers imports that preserved ids).
pub async fn resolve_work(
    state: &WebState,
    kind_hint: Option<Kind>,
    id: i64,
) -> CoreResult<LegacySeries> {
    if let Some(kind) = kind_hint {
        // Hinted lookups stay strictly inside the hinted legacy domain (the
        // legacy `series` and `comic_series` id spaces were disjoint).
        if let Some(work) = state.store.works().by_legacy(legacy_kind(kind), id).await? {
            return to_series(state, work).await;
        }
        // Imports that preserved ids: the new id doubles as the legacy id.
        if let Some(work) =
            state.store.works().get(WorkId(id)).await?.filter(|work| {
                work.kind == kind && work.legacy_id.is_none_or(|legacy| legacy == id)
            })
        {
            return to_series(state, work).await;
        }
        return Err(Error::NotFound(format!("series {id}")));
    }
    // No hint: the new id first, then both legacy domains.
    let by_new_id = state.store.works().get(WorkId(id)).await?;
    if let Some(work) = by_new_id.filter(|work| work.legacy_id.is_none_or(|legacy| legacy == id)) {
        return to_series(state, work).await;
    }
    for kind in [Kind::Text, Kind::Comic] {
        if let Some(work) = state.store.works().by_legacy(legacy_kind(kind), id).await? {
            return to_series(state, work).await;
        }
    }
    Err(Error::NotFound(format!("series {id}")))
}

/// Builds the [`LegacySeries`] around a work row.
async fn to_series(state: &WebState, work: Work) -> CoreResult<LegacySeries> {
    let library = state.store.library().get(work.id).await?;
    let primary = primary_source(state, work.id).await?;
    Ok(LegacySeries {
        work,
        library,
        primary,
    })
}

/// The legacy series JSON shape.
fn series_json(item: &LegacySeries) -> Value {
    json!({
        "id": item.work.legacy_id.unwrap_or(item.work.id.0),
        "kind": item.work.legacy_kind.clone().unwrap_or_else(|| legacy_kind(item.work.kind).to_owned()),
        "title": item.work.title,
        "author": item.work.author,
        "summary": item.work.description,
        "image_url": item.primary.as_ref().map_or("", |s| s.cover_url.as_str()),
        "source_url": item.primary.as_ref().map_or("", |s| s.url.as_str()),
        "provider_name": item.primary.as_ref().map_or("", |s| s.provider.as_str()),
        "rating": item.library.as_ref().map_or(-1.0, |row| row.rating),
        "status": item
            .library
            .as_ref()
            .map_or("active", |row| legacy_status(row.status)),
        // The legacy `series.archive` flag maps onto the offline-archive
        // policy: anything but `none` counts as archived.
        "archive": item
            .library
            .as_ref()
            .is_some_and(|row| row.archive_policy != wf_store::ArchivePolicy::None),
        "created_at": item.work.created_at.to_rfc3339(),
        "new_work_id": item.work.id.0,
    })
}

/// The legacy text-chapter shape.
fn text_chapter_json(chapter: &Chapter) -> Value {
    json!({
        "id": chapter.id.0,
        "title": chapter.title,
        "url": chapter.url,
        "published_at": chapter.published_at.map(wf_core::time::Timestamp::to_rfc3339),
        "is_read": chapter.read_at.is_some(),
        "has_content": chapter.content_key.is_some(),
        "word_count": chapter.word_count,
        "premium": chapter.extras.get("premium").and_then(Value::as_bool).unwrap_or(false),
        "progress": chapter.progress,
        "ord": chapter.ord,
    })
}

/// The legacy comic-chapter shape. `series_id` is the legacy id and
/// `downloaded` is derived from the page rows (the store keeps no
/// per-chapter flag).
fn comic_chapter_json(chapter: &Chapter, series_id: i64, downloaded: bool) -> Value {
    json!({
        "id": chapter.id.0,
        "series_id": series_id,
        "title": chapter.title,
        "chapter_num": chapter.ch_number.map(|n| n.to_string()),
        "volume_num": chapter.volume,
        "source_url": chapter.url,
        "pages": chapter.page_count,
        "is_read": chapter.read_at.is_some(),
        "downloaded": downloaded,
        "published_at": chapter.published_at.map(wf_core::time::Timestamp::to_rfc3339),
        "progress": chapter.progress,
        "ord": chapter.ord,
    })
}

/// A comic chapter counts as downloaded when page rows exist and every
/// declared page carries a blob; with an unknown declared count, any stored
/// page counts as downloaded.
async fn comic_downloaded(state: &WebState, chapter: &Chapter) -> CoreResult<bool> {
    let pages = state.store.pages().list(chapter.id).await?;
    if pages.is_empty() {
        return Ok(false);
    }
    let ready = pages.iter().filter(|page| page.blob_key.is_some()).count();
    let total = usize::try_from(chapter.page_count.unwrap_or(0)).unwrap_or(usize::MAX);
    Ok(total == 0 || ready >= total)
}

/// `YYYY-MM-DD` of an instant (the legacy "iOS <date>" token label).
fn iso_date(at: Timestamp) -> String {
    at.to_rfc3339().get(0..10).unwrap_or("").to_owned()
}

/// `YYYY-MM-DD HH:MM` of an instant (the legacy "New token <date time>"
/// label).
fn iso_datetime(at: Timestamp) -> String {
    at.to_rfc3339()
        .get(0..16)
        .map(|head| head.replace('T', " "))
        .unwrap_or_default()
}

/// English month abbreviations for [`published_label`]'s calendar fallback
/// ("Jan 2" in the legacy code).
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Server-side humanized word-count label: "812 words", "3.4k words",
/// "1.2M words". Empty when the count is unknown (the legacy client renders
/// these strings verbatim).
// The f64 scaling matches the legacy Go formatting byte for byte.
#[allow(clippy::cast_precision_loss)]
fn word_count_label(count: i64) -> String {
    if count <= 0 {
        return String::new();
    }
    if count >= 1_000_000 {
        return format!("{} words", scaled_label(count as f64 / 1_000_000.0, "M"));
    }
    if count >= 1000 {
        return format!("{} words", scaled_label(count as f64 / 1000.0, "k"));
    }
    format!("{count} words")
}

/// One-decimal magnitude with a trailing ".0" dropped ("3.4k", "12k").
fn scaled_label(value: f64, suffix: &str) -> String {
    let text = format!("{value:.1}");
    let trimmed = text.strip_suffix(".0").map_or(text.as_str(), |head| head);
    format!("{trimmed}{suffix}")
}

/// Relative-time label: "just now", "5m ago", "2h ago", "3d ago", then the
/// calendar date "Jan 5". Empty when the instant is unknown.
fn published_label(published_at: Option<Timestamp>) -> String {
    let Some(at) = published_at.filter(|value| value.is_set()) else {
        return String::new();
    };
    let secs = Timestamp::now().diff_micros(at) / 1_000_000;
    if secs < 60 {
        // Covers future instants too (the legacy code answered "just now").
        return "just now".to_owned();
    }
    if secs < 3600 {
        return format!("{}m ago", secs / 60);
    }
    if secs < 24 * 3600 {
        return format!("{}h ago", secs / 3600);
    }
    if secs < 7 * 24 * 3600 {
        return format!("{}d ago", secs / (24 * 3600));
    }
    let rfc = at.to_rfc3339();
    let month = rfc
        .get(5..7)
        .and_then(|text| text.parse::<usize>().ok())
        .and_then(|index| MONTHS.get(index.saturating_sub(1)))
        .copied()
        .unwrap_or("");
    let day = rfc
        .get(8..10)
        .and_then(|text| text.parse::<usize>().ok())
        .unwrap_or(0);
    format!("{month} {day}")
}

/// Kind hint parsed from a `kind` query parameter.
fn kind_hint(params: &KindParams) -> CoreResult<Option<Kind>> {
    match params.kind.as_deref() {
        None | Some("") => Ok(None),
        Some("text") => Ok(Some(Kind::Text)),
        Some("comic") => Ok(Some(Kind::Comic)),
        Some(other) => Err(Error::InvalidInput(format!("unknown kind: {other}"))),
    }
}

/// `kind` query parameter.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct KindParams {
    /// `text` or `comic`.
    pub kind: Option<String>,
}

// ---------------------------------------------------------------------------
// public routes
// ---------------------------------------------------------------------------

/// `GET /api/v1/openapi.json` — a minimal spec of this shim.
async fn openapi(State(state): State<Arc<WebState>>) -> Result<Response, ApiError> {
    let mut paths = serde_json::Map::new();
    let routes: [(&str, &[&str]); 34] = [
        ("/api/v1/meta", &["get"]),
        ("/api/v1/auth/login", &["post"]),
        ("/api/v1/auth/me", &["get"]),
        ("/api/v1/auth/logout", &["post"]),
        ("/api/v1/tokens", &["get", "post"]),
        ("/api/v1/tokens/{id}", &["delete"]),
        ("/api/v1/library", &["get"]),
        ("/api/v1/library/{id}", &["get"]),
        ("/api/v1/library/{id}/page", &["get"]),
        ("/api/v1/library/{id}/sources", &["get", "post"]),
        (
            "/api/v1/library/{id}/sources/{sourceID}",
            &["patch", "delete"],
        ),
        ("/api/v1/library/{id}/sources/{sourceID}/promote", &["post"]),
        ("/api/v1/library/{id}/archive", &["post"]),
        ("/api/v1/library/{id}/archive/status", &["get"]),
        ("/api/v1/chapters", &["get"]),
        ("/api/v1/chapters/{id}", &["get"]),
        ("/api/v1/chapters/{id}/content", &["get"]),
        ("/api/v1/chapters/{id}/cache", &["post"]),
        ("/api/v1/chapters/{id}/read", &["post"]),
        ("/api/v1/read/chapter/{id}", &["get"]),
        ("/api/v1/unread-count", &["get"]),
        ("/api/v1/poll/status", &["get"]),
        ("/api/v1/poll/now", &["post"]),
        ("/api/v1/metrics/providers", &["get"]),
        ("/api/v1/downloads/comics/{chapterID}", &["post"]),
        ("/api/v1/downloads/comics/{chapterID}/status", &["get"]),
        ("/api/v1/downloads/comics/{chapterID}/cbz", &["get"]),
        ("/api/v1/downloads/chapters/{chapterID}", &["get"]),
        ("/api/v1/providers", &["get"]),
        ("/api/v1/discover/providers", &["get"]),
        ("/api/v1/discover/search", &["get"]),
        ("/api/v1/discover/browse", &["get"]),
        ("/api/v1/discover/categories", &["get"]),
        ("/api/v1/openapi.json", &["get"]),
    ];
    for (path, methods) in routes {
        let mut ops = serde_json::Map::new();
        for method in methods {
            ops.insert(
                (*method).to_owned(),
                json!({ "summary": format!("{method} {path}") }),
            );
        }
        paths.insert((*path).to_owned(), Value::Object(ops));
    }
    Ok((
        StatusCode::OK,
        Json(json!({
            "openapi": "3.0.3",
            "info": {
                "title": "webfictionpoller v1 compatibility API",
                "version": state.config.build_version,
                "description": "Shim over the new data model; see crates/wf-web/src/api/v1.rs for the mapping table."
            },
            "paths": Value::Object(paths),
        })),
    )
        .into_response())
}

/// `GET /api/v1/meta`.
async fn meta(State(state): State<Arc<WebState>>) -> Result<Response, ApiError> {
    Ok((
        StatusCode::OK,
        [(header::CACHE_CONTROL, "no-store".to_owned())],
        Json(json!({
            "build_version": state.config.build_version,
            "commit": state.config.build_commit,
            "started_at": state.started_at.to_rfc3339(),
            "go_version": Value::Null,
        })),
    )
        .into_response())
}

/// Body of `POST /api/v1/auth/login`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct V1LoginBody {
    /// Account name.
    #[serde(default)]
    pub username: String,
    /// Plaintext password.
    #[serde(default)]
    pub password: String,
    /// Device label for the issued token.
    #[serde(default)]
    pub label: String,
    /// Optional, client-generated.
    #[serde(default)]
    pub device_id: String,
}

/// `POST /api/v1/auth/login` — issues a bearer token (plaintext returned
/// once). The legacy response shape `{token, expires_at, user_id, username}`
/// is kept top level; empty credentials answer the legacy
/// `400 missing_credentials`. Throttled like the v2 login.
async fn auth_login(
    State(state): State<Arc<WebState>>,
    connect_info: Option<axum::Extension<axum::extract::ConnectInfo<std::net::SocketAddr>>>,
    headers: axum::http::HeaderMap,
    Json(body): Json<V1LoginBody>,
) -> Result<Response, ApiError> {
    let username = body.username.trim();
    if username.is_empty() || body.password.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "missing_credentials",
            "username and password are required",
            Value::Null,
        ));
    }
    let address = state.client_address(&headers, connect_info.map(|info| (info.0).0));
    let now = Timestamp::now();
    if let crate::auth::Throttle::Locked(seconds) =
        state.auth.throttle.check(username, &address, now)
    {
        return Err(ApiError::rate_limited("too many failed logins", seconds));
    }
    let Some(user) = crate::auth::verify_login(
        &state.store,
        username,
        &body.password,
        &state.auth.burn,
        now,
    )
    .await
    .map_err(ApiError::from)?
    else {
        state
            .auth
            .throttle
            .record_failure(username, &address, &state.config, now);
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "invalid_credentials",
            "invalid credentials",
            Value::Null,
        ));
    };
    state.auth.throttle.clear(username, &address);
    // Legacy default label: "iOS <YYYY-MM-DD>".
    let label = if body.label.is_empty() {
        format!("iOS {}", iso_date(now))
    } else {
        body.label
    };
    let (plaintext, token_id) = crate::auth::token::issue(
        &state.store,
        user.id,
        &label,
        &body.device_id,
        &state.config,
        now,
    )
    .await
    .map_err(ApiError::from)?;
    let expires_at = state
        .config
        .token_lifetime
        .map(|lifetime| now.plus(lifetime));
    Ok((
        StatusCode::OK,
        [(header::CACHE_CONTROL, "no-store".to_owned())],
        Json(json!({
            "token": plaintext,
            "expires_at": crate::dto::ts(expires_at),
            "user_id": user.id.0,
            "username": username,
            // New-model extras.
            "token_id": token_id,
            "user": crate::dto::UserDto::from_row(&user),
        })),
    )
        .into_response())
}

// ---------------------------------------------------------------------------
// auth + tokens
// ---------------------------------------------------------------------------

/// `GET /api/v1/auth/me` — the legacy `{user_id, username}` shape (the
/// new-model `user` object rides along).
async fn auth_me(
    State(state): State<Arc<WebState>>,
    axum::Extension(auth): axum::Extension<Authed>,
) -> Result<Response, ApiError> {
    let user = state
        .store
        .users()
        .get(auth.0.user_id())
        .await
        .map_err(ApiError::from)?
        .ok_or_else(|| ApiError::from(Error::NotFound("user".to_owned())))?;
    Ok((
        StatusCode::OK,
        Json(json!({
            "user_id": user.id.0,
            "username": user.username,
            "user": crate::dto::UserDto::from_row(&user),
        })),
    )
        .into_response())
}

/// `POST /api/v1/auth/logout` — a no-op `{ok:true}`, exactly like the legacy
/// endpoint: stateless bearer tokens are "logged out" by the client
/// discarding them, and revoking here would lock out legacy clients that
/// call logout at exit and reuse their token.
async fn auth_logout() -> Result<Response, ApiError> {
    Ok((StatusCode::OK, Json(json!({ "ok": true }))).into_response())
}

/// `GET /api/v1/tokens`.
async fn tokens_list(
    State(state): State<Arc<WebState>>,
    axum::Extension(auth): axum::Extension<Authed>,
) -> Result<Response, ApiError> {
    let rows = state
        .store
        .tokens()
        .list_for_user(auth.0.user_id())
        .await
        .map_err(ApiError::from)?;
    Ok((
        StatusCode::OK,
        Json(json!({
            "tokens": rows.iter().map(crate::dto::TokenDto::from_row).collect::<Vec<_>>(),
        })),
    )
        .into_response())
}

/// Body of `POST /api/v1/tokens`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct V1TokenBody {
    /// Label.
    #[serde(default)]
    pub label: String,
    /// Device id.
    #[serde(default)]
    pub device_id: String,
}

/// `POST /api/v1/tokens` — 201, plaintext once, with the legacy `label`,
/// `expires_at` and `created_at` fields.
async fn tokens_issue(
    State(state): State<Arc<WebState>>,
    axum::Extension(auth): axum::Extension<Authed>,
    Json(body): Json<V1TokenBody>,
) -> Result<Response, ApiError> {
    let now = Timestamp::now();
    // Legacy default label: "New token <YYYY-MM-DD HH:MM>".
    let label = if body.label.is_empty() {
        format!("New token {}", iso_datetime(now))
    } else {
        body.label
    };
    let (plaintext, id) = crate::auth::token::issue(
        &state.store,
        auth.0.user_id(),
        &label,
        &body.device_id,
        &state.config,
        now,
    )
    .await
    .map_err(ApiError::from)?;
    let expires_at = state
        .config
        .token_lifetime
        .map(|lifetime| now.plus(lifetime));
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "token": plaintext,
            "id": id,
            "label": label,
            "expires_at": crate::dto::ts(expires_at),
            "created_at": crate::dto::ts_set(now),
        })),
    )
        .into_response())
}

/// `DELETE /api/v1/tokens/{id}`.
async fn tokens_revoke(
    State(state): State<Arc<WebState>>,
    axum::Extension(auth): axum::Extension<Authed>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    let revoked =
        crate::auth::token::revoke_own(&state.store, auth.0.user_id(), id, Timestamp::now())
            .await
            .map_err(ApiError::from)?;
    if !revoked {
        return Err(ApiError::from(Error::NotFound(format!("token {id}"))));
    }
    Ok((StatusCode::OK, Json(json!({ "ok": true }))).into_response())
}

// ---------------------------------------------------------------------------
// library
// ---------------------------------------------------------------------------

/// `GET /api/v1/library?kind=text|comic` — the whole library in legacy
/// shapes.
async fn library_index(
    State(state): State<Arc<WebState>>,
    Query(params): Query<KindParams>,
) -> Result<Response, ApiError> {
    let kind = kind_hint(&params).map_err(ApiError::from)?;
    let items = library_items(&state).await.map_err(ApiError::from)?;
    let series: Vec<Value> = items
        .iter()
        .filter(|item| kind.is_none_or(|hint| item.work.kind == hint))
        .map(series_json)
        .collect();
    Ok((
        StatusCode::OK,
        [(header::CACHE_CONTROL, "private, no-cache".to_owned())],
        Json(json!({ "series": series, "count": series.len() })),
    )
        .into_response())
}

/// `GET /api/v1/library/{id}` — series + full chapter list of the primary
/// source.
async fn library_detail(
    State(state): State<Arc<WebState>>,
    Path(id): Path<i64>,
    Query(params): Query<KindParams>,
) -> Result<Response, ApiError> {
    let kind = kind_hint(&params).map_err(ApiError::from)?;
    let item = resolve_work(&state, kind, id)
        .await
        .map_err(ApiError::from)?;
    let chapters = match &item.primary {
        Some(source) => state
            .store
            .chapters()
            .list_for_source(source.id)
            .await
            .map_err(ApiError::from)?,
        None => Vec::new(),
    };
    let chapters_json = chapters_json(&state, &item, &chapters).await?;
    Ok((
        StatusCode::OK,
        Json(json!({
            "series": series_json(&item),
            "chapters": chapters_json,
        })),
    )
        .into_response())
}

/// The legacy chapter shapes for a series' chapter list (comic chapters
/// carry the derived `downloaded` flag, which needs one page-row query per
/// chapter).
async fn chapters_json(
    state: &WebState,
    item: &LegacySeries,
    chapters: &[Chapter],
) -> CoreResult<Vec<Value>> {
    let series_id = item.work.legacy_id.unwrap_or(item.work.id.0);
    let mut out = Vec::with_capacity(chapters.len());
    for chapter in chapters {
        if item.work.kind == Kind::Comic {
            let downloaded = comic_downloaded(state, chapter).await?;
            out.push(comic_chapter_json(chapter, series_id, downloaded));
        } else {
            out.push(text_chapter_json(chapter));
        }
    }
    Ok(out)
}

/// `GET /api/v1/library/{id}/page?kind=` — the fat aggregate.
async fn library_page(
    State(state): State<Arc<WebState>>,
    Path(id): Path<i64>,
    Query(params): Query<KindParams>,
) -> Result<Response, ApiError> {
    let kind = kind_hint(&params).map_err(ApiError::from)?;
    let item = resolve_work(&state, kind, id)
        .await
        .map_err(ApiError::from)?;
    let sources = state
        .store
        .sources()
        .list_for_work(item.work.id)
        .await
        .map_err(ApiError::from)?;
    let chapters = match &item.primary {
        Some(source) => state
            .store
            .chapters()
            .list_for_source(source.id)
            .await
            .map_err(ApiError::from)?,
        None => Vec::new(),
    };
    let chapters_json = chapters_json(&state, &item, &chapters).await?;
    let next_chapter_id = chapters
        .iter()
        .find(|chapter| chapter.read_at.is_none())
        .or_else(|| chapters.last())
        .map(|chapter| chapter.id.0);
    let sources_json: Vec<Value> = sources.iter().map(source_json).collect();
    Ok((
        StatusCode::OK,
        Json(json!({
            "series": series_json(&item),
            "chapters": chapters_json,
            "sources": sources_json,
            "counters": item.library.as_ref().map(|row| json!({
                "chapter_count": row.chapter_count,
                "unread_count": row.unread_count,
                "new_unread_count": row.new_unread_count,
                "read_count": row.read_count,
            })),
            "next_chapter_id": next_chapter_id,
            "current_chapter_id": item.library.as_ref().and_then(|row| row.current_chapter_id).map(|id| id.0),
            "current_progress": item.library.as_ref().map_or(0.0, |row| row.current_progress),
        })),
    )
        .into_response())
}

/// The legacy source shape.
fn source_json(source: &Source) -> Value {
    json!({
        "id": source.id.0,
        "provider_name": source.provider,
        "url": source.url,
        "priority": source.priority,
        "is_primary": source.is_primary,
        "disabled": !source.enabled,
        "last_ok": source.last_ok_at.map(wf_core::time::Timestamp::to_rfc3339),
        "last_fail": source
            .last_polled_at
            .filter(|_| source.health != wf_store::SourceHealth::Ok)
            .map(wf_core::time::Timestamp::to_rfc3339),
        "last_error": source.last_error,
        "consecutive_fails": source.consecutive_failures,
        "new_source_id": source.id.0,
    })
}

// ---------------------------------------------------------------------------
// sources
// ---------------------------------------------------------------------------

/// `GET /api/v1/library/{id}/sources`.
async fn sources_list(
    State(state): State<Arc<WebState>>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    let item = resolve_work(&state, None, id)
        .await
        .map_err(ApiError::from)?;
    let sources = state
        .store
        .sources()
        .list_for_work(item.work.id)
        .await
        .map_err(ApiError::from)?;
    Ok((
        StatusCode::OK,
        Json(json!({ "sources": sources.iter().map(source_json).collect::<Vec<_>>() })),
    )
        .into_response())
}

/// Body of `POST /api/v1/library/{id}/sources`.
#[derive(Debug, Clone, Deserialize)]
pub struct V1AddSourceBody {
    /// Source URL.
    pub url: String,
    /// Engine id (legacy provider name); derived from the URL when absent.
    pub provider: Option<String>,
    /// Priority (lower = sooner).
    pub priority: Option<i64>,
}

/// `POST /api/v1/library/{id}/sources` — 201 on insert, `409` when already
/// tracked.
async fn sources_add(
    State(state): State<Arc<WebState>>,
    Path(id): Path<i64>,
    Json(body): Json<V1AddSourceBody>,
) -> Result<Response, ApiError> {
    let item = resolve_work(&state, None, id)
        .await
        .map_err(ApiError::from)?;
    let identity =
        crate::interchange::normalize(&state.registry, &body.url, body.provider.as_deref())
            .map_err(ApiError::from)?;
    if state
        .store
        .sources()
        .by_provider_ext(&identity.provider, &identity.ext_id)
        .await
        .map_err(ApiError::from)?
        .is_some()
    {
        return Err(ApiError::conflict("source is already tracked"));
    }
    let now = Timestamp::now();
    let existing = state
        .store
        .sources()
        .list_for_work(item.work.id)
        .await
        .map_err(ApiError::from)?;
    let source_id = state
        .store
        .sources()
        .insert(
            &wf_store::NewSource {
                work_id: item.work.id,
                provider: identity.provider,
                ext_id: identity.ext_id,
                url: identity.url,
                title: None,
                author: None,
                description: None,
                cover_url: String::new(),
                kind: item.work.kind,
                publish_status: item.work.publish_status,
                is_primary: existing.is_empty(),
                priority: body.priority.unwrap_or(100),
                enabled: true,
            },
            now,
        )
        .await
        .map_err(ApiError::from)?;
    let source = state
        .store
        .sources()
        .get(source_id)
        .await
        .map_err(ApiError::from)?
        .ok_or_else(|| ApiError::from(Error::NotFound("source".to_owned())))?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "source": source_json(&source) })),
    )
        .into_response())
}

/// Body of `PATCH /api/v1/library/{id}/sources/{sid}`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct V1UpdateSourceBody {
    /// `-1` = unchanged.
    pub priority: Option<i64>,
    /// Disable/enable the source.
    pub disabled: Option<bool>,
}

/// `PATCH /api/v1/library/{id}/sources/{sid}` — applies `disabled` and, for
/// a concrete `priority` (not `-1`), the source's place in the work's
/// failover order (`0` makes it the primary).
async fn source_update(
    State(state): State<Arc<WebState>>,
    Path((id, sid)): Path<(i64, i64)>,
    Json(body): Json<V1UpdateSourceBody>,
) -> Result<Response, ApiError> {
    let item = resolve_work(&state, None, id)
        .await
        .map_err(ApiError::from)?;
    let source = state
        .store
        .sources()
        .get(wf_core::ids::SourceId(sid))
        .await
        .map_err(ApiError::from)?
        .ok_or_else(|| ApiError::from(Error::NotFound(format!("source {sid}"))))?;
    if source.work_id != item.work.id {
        return Err(ApiError::from(Error::NotFound(format!("source {sid}"))));
    }
    if let Some(priority) = body.priority
        && priority != -1
    {
        state
            .store
            .sources()
            .set_priority(source.id, priority, Timestamp::now())
            .await
            .map_err(ApiError::from)?;
    }
    if let Some(disabled) = body.disabled
        && disabled == source.enabled
    {
        state
            .store
            .sources()
            .set_enabled(source.id, !disabled, Timestamp::now())
            .await
            .map_err(ApiError::from)?;
    }
    let fresh = state
        .store
        .sources()
        .get(source.id)
        .await
        .map_err(ApiError::from)?
        .ok_or_else(|| ApiError::from(Error::NotFound(format!("source {sid}"))))?;
    Ok((
        StatusCode::OK,
        Json(json!({ "source": source_json(&fresh) })),
    )
        .into_response())
}

/// `DELETE /api/v1/library/{id}/sources/{sid}` — `404` for a source of
/// another work, `409` when it is the work's last one.
async fn source_delete(
    State(state): State<Arc<WebState>>,
    Path((id, sid)): Path<(i64, i64)>,
) -> Result<Response, ApiError> {
    let item = resolve_work(&state, None, id)
        .await
        .map_err(ApiError::from)?;
    let source = state
        .store
        .sources()
        .get(wf_core::ids::SourceId(sid))
        .await
        .map_err(ApiError::from)?
        .ok_or_else(|| ApiError::from(Error::NotFound(format!("source {sid}"))))?;
    if source.work_id != item.work.id {
        return Err(ApiError::from(Error::NotFound(format!("source {sid}"))));
    }
    if !state
        .store
        .sources()
        .delete(source.id, Timestamp::now())
        .await
        .map_err(ApiError::from)?
    {
        return Err(ApiError::conflict("last_source"));
    }
    Ok((StatusCode::OK, Json(json!({ "ok": true }))).into_response())
}

/// `POST /api/v1/library/{id}/sources/{sid}/promote`.
async fn source_promote(
    State(state): State<Arc<WebState>>,
    Path((id, sid)): Path<(i64, i64)>,
) -> Result<Response, ApiError> {
    let item = resolve_work(&state, None, id)
        .await
        .map_err(ApiError::from)?;
    let source = state
        .store
        .sources()
        .get(wf_core::ids::SourceId(sid))
        .await
        .map_err(ApiError::from)?
        .ok_or_else(|| ApiError::from(Error::NotFound(format!("source {sid}"))))?;
    if source.work_id != item.work.id {
        return Err(ApiError::from(Error::NotFound(format!("source {sid}"))));
    }
    state
        .store
        .sources()
        .set_primary(source.id, Timestamp::now())
        .await
        .map_err(ApiError::from)?;
    Ok((StatusCode::OK, Json(json!({ "ok": true }))).into_response())
}

// ---------------------------------------------------------------------------
// chapters
// ---------------------------------------------------------------------------

/// How far the feed window reaches: offset pages fetch at most this many
/// arrival-ordered rows, and the `published`/`oldest` sorts (which reorder
/// the window locally, the inbox page having only an arrival order) never
/// look past it. The same bound the library listing uses.
const FEED_WINDOW_MAX: i64 = 10_000;

/// Feed pagination/sort knobs for `GET /api/v1/chapters` (the legacy
/// vocabulary; `limit` values clamp to 1..=100 and fall back to the
/// default of 50).
const FEED_LIMIT_DEFAULT: i64 = 50;
const FEED_LIMIT_MAX: i64 = 100;

/// Parameters of `GET /api/v1/chapters`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ChaptersParams {
    /// `received` (default), `oldest`, or `published`/`newest`.
    pub sort: Option<String>,
    /// Only unread chapters.
    pub unread: Option<bool>,
    /// `text` or `comic`.
    pub kind: Option<String>,
    /// Legacy cursor `<unix-nanos>__<id>` (advances the `received` order).
    pub cursor: Option<String>,
    /// Legacy 1-indexed page; offset = (page - 1) * limit.
    pub page: Option<String>,
    /// Page size (1..=100, default 50; malformed values fall back to 50).
    pub limit: Option<String>,
}

/// The legacy feed sort vocabulary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FeedSort {
    /// Arrival order (the historical v1 default; the inbox's native order).
    Received,
    /// Newest published first.
    Published,
    /// Oldest published first.
    Oldest,
}

/// Maps the public sort vocabulary onto the feed orders: `newest` and
/// `published` are aliases (the web UI's internal value was accepted too),
/// anything else keeps the historical arrival-order default.
fn feed_sort(key: Option<&str>) -> FeedSort {
    match key {
        Some("newest" | "published") => FeedSort::Published,
        Some("oldest") => FeedSort::Oldest,
        _ => FeedSort::Received,
    }
}

/// Parses the limit parameter: numeric values clamp to 1..=100; anything
/// missing or malformed falls back to the default of 50 (the legacy
/// handler never rejected a bad limit).
fn feed_limit(raw: Option<&str>) -> i64 {
    raw.and_then(|text| text.parse::<i64>().ok())
        .map_or(FEED_LIMIT_DEFAULT, |n| n.clamp(1, FEED_LIMIT_MAX))
}

/// `GET /api/v1/chapters` — the legacy time-view feed, mapped onto the
/// inbox (`is_backlog = 0`): the new model lists newly discovered chapters.
/// Two pagination modes: the legacy 1-indexed `page` (offset-based) and the
/// `<unix-nanos>__<id>` keyset cursor, which takes precedence and only
/// advances the arrival order. Envelope and item fields are the legacy
/// ones (`chapters`/`has_more`/`next_cursor`, `provider`,
/// `word_count_label`, `published_label`).
async fn chapters_feed(
    State(state): State<Arc<WebState>>,
    Query(params): Query<ChaptersParams>,
) -> Result<Response, ApiError> {
    let mut query = wf_store::InboxQuery {
        unread_only: params.unread.unwrap_or(false),
        ..wf_store::InboxQuery::default()
    };
    match params.kind.as_deref() {
        None | Some("" | "text") => {}
        Some("comic") => query.kind = Some(Kind::Comic),
        Some(other) => {
            return Err(ApiError::invalid_input(format!("unknown kind: {other}")));
        }
    }
    let limit = feed_limit(params.limit.as_deref());
    let sort = feed_sort(params.sort.as_deref());
    // The keyset cursor is only meaningful in the arrival order; for the
    // published sorts it is ignored (the store has no published-order
    // inbox page, and handing back a cursor that would rewind the client
    // is worse than omitting it).
    let cursor_mode = sort == FeedSort::Received && params.cursor.is_some();
    // Offset of the legacy 1-indexed `page` (0 when a cursor drives the
    // query — the legacy handler let the cursor take precedence).
    let page: i64 = params
        .page
        .as_deref()
        .and_then(|text| text.parse::<i64>().ok())
        .filter(|n| *n > 0)
        .unwrap_or(1);
    let offset = if cursor_mode {
        0
    } else {
        page.saturating_sub(1).saturating_mul(limit)
    };
    if cursor_mode {
        let cursor = params.cursor.as_deref().unwrap_or("");
        query.cursor = Some(parse_legacy_cursor(cursor).map_err(ApiError::from)?);
        query.limit = limit + 1;
    } else {
        // Offset path: fetch enough arrival-ordered rows to cover the
        // requested window, bounded so an absurd `page` cannot turn the
        // LIMIT into a whole-table fetch.
        let need = offset.saturating_add(limit).saturating_add(1);
        query.limit = need.min(FEED_WINDOW_MAX);
    }
    let mut rows = state
        .store
        .inbox()
        .page(&query)
        .await
        .map_err(ApiError::from)?;
    let total = i64::try_from(rows.len()).unwrap_or(i64::MAX);
    if sort != FeedSort::Received {
        // Reorder the fetched window by publication (see `feed_row_order`).
        rows.sort_by(|a, b| feed_row_order(sort, a, b));
    }
    let has_more = total > offset + limit;
    let start = usize::try_from(offset.min(total)).unwrap_or(usize::MAX);
    let end = usize::try_from((offset + limit).min(total)).unwrap_or(0);
    let page_rows = rows.get(start..end).unwrap_or(&[]);
    // Legacy `series_id` values go through the legacy index (imports that
    // remapped ids list the legacy numbers the old clients already know).
    let ids: Vec<wf_core::ids::WorkId> = page_rows.iter().map(|row| row.work_id).collect();
    let works = state
        .store
        .works()
        .by_ids(&ids)
        .await
        .map_err(ApiError::from)?;
    let items: Vec<Value> = page_rows
        .iter()
        .map(|row| feed_item_json(row, &works))
        .collect();
    // The cursor is emitted (and honoured) only in the arrival order; it
    // keys on the last row of the served page.
    let next_cursor = if sort == FeedSort::Received && has_more {
        page_rows.last().map(|last| {
            format!(
                "{}__{}",
                last.first_seen_at.as_micros() * 1_000,
                last.chapter_id.0
            )
        })
    } else {
        None
    };
    let mut body = serde_json::Map::new();
    body.insert("chapters".to_owned(), Value::Array(items));
    body.insert("has_more".to_owned(), Value::from(has_more));
    if let Some(cursor) = next_cursor {
        body.insert("next_cursor".to_owned(), Value::from(cursor));
    }
    Ok((StatusCode::OK, Json(Value::Object(body))).into_response())
}

/// The published-sorts comparator over the fetched arrival-ordered window:
/// `published_at` first, the chapter id as the total-order tiebreak
/// (mirroring the legacy time-view `ORDER BY key DIR, id DIR`).
fn feed_row_order(
    sort: FeedSort,
    a: &wf_store::InboxItem,
    b: &wf_store::InboxItem,
) -> std::cmp::Ordering {
    let ord = match (&a.published_at, &b.published_at) {
        (Some(x), Some(y)) => x.cmp(y),
        (Some(_), None) => std::cmp::Ordering::Greater,
        (None, Some(_)) => std::cmp::Ordering::Less,
        (None, None) => std::cmp::Ordering::Equal,
    };
    if sort == FeedSort::Published {
        ord.reverse().then(b.chapter_id.0.cmp(&a.chapter_id.0))
    } else {
        ord.then(a.chapter_id.0.cmp(&b.chapter_id.0))
    }
}

/// One legacy `chapterFeedItem`: the fields the legacy clients read plus the
/// new-model extras.
fn feed_item_json(row: &wf_store::InboxItem, works: &[Work]) -> Value {
    let series_id = works
        .iter()
        .find(|work| work.id == row.work_id)
        .and_then(|work| work.legacy_id)
        .unwrap_or(row.work_id.0);
    json!({
        "id": row.chapter_id.0,
        "series_id": series_id,
        "title": row.title,
        "url": row.url,
        "published_at": row.published_at.map(wf_core::time::Timestamp::to_rfc3339),
        "is_read": row.read_at.is_some(),
        "series_title": row.work_title,
        "provider": row.provider,
        "word_count_label": word_count_label(row.word_count.unwrap_or(0)),
        "published_label": published_label(row.published_at),
        // New-model extras.
        "work_id": row.work_id.0,
        "provider_name": row.provider,
        "word_count": row.word_count,
        "page_count": row.page_count,
        "ch_number": row.ch_number,
    })
}

/// Parses the legacy `<unix-nanos>__<id>` cursor.
fn parse_legacy_cursor(cursor: &str) -> CoreResult<wf_store::KeysetCursor> {
    let (nanos, id) = cursor
        .split_once("__")
        .ok_or_else(|| Error::InvalidInput("cursor must be <unix-nanos>__<id>".to_owned()))?;
    let nanos: i64 = nanos
        .parse()
        .map_err(|_| Error::InvalidInput("cursor timestamp must be an integer".to_owned()))?;
    let id: i64 = id
        .parse()
        .map_err(|_| Error::InvalidInput("cursor id must be an integer".to_owned()))?;
    Ok(wf_store::KeysetCursor {
        key: wf_store::KeyVal::Int(nanos / 1_000), // nanos → micros
        id,
    })
}

/// `GET /api/v1/chapters/{id}`.
async fn chapter_get(
    State(state): State<Arc<WebState>>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    let chapter = chapter_or_404(&state, ChapterId(id))
        .await
        .map_err(ApiError::from)?;
    let source = source_or_404(&state, &chapter)
        .await
        .map_err(ApiError::from)?;
    Ok((
        StatusCode::OK,
        Json(json!({
            "chapter": text_chapter_json(&chapter),
            "series_id": source.work_id.0,
            "provider_name": source.provider,
        })),
    )
        .into_response())
}

/// `GET /api/v1/chapters/{id}/content` — cached HTML or `{url, provider}`
/// pointers for the phone push-cache flow; premium answers `402`.
async fn chapter_content(
    State(state): State<Arc<WebState>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    let chapter = chapter_or_404(&state, ChapterId(id))
        .await
        .map_err(ApiError::from)?;
    let source = source_or_404(&state, &chapter)
        .await
        .map_err(ApiError::from)?;
    let premium = chapter
        .extras
        .get("premium")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    if let Some(key) = chapter.content_key.as_deref()
        && let Some(bytes) = state.blobs.get(key).map_err(ApiError::from)?
    {
        let hash = chapter
            .content_hash
            .clone()
            .unwrap_or_else(|| key.to_owned());
        let etag = format!("\"{hash}\"");
        if crate::api::common::etag_matches(&headers, &etag) {
            return Ok(crate::api::common::not_modified(&etag));
        }
        return Ok(crate::api::common::stamp_etag(
            (
                StatusCode::OK,
                Json(json!({
                    "id": id,
                    "html": String::from_utf8_lossy(&bytes),
                    "content_hash": hash,
                    "word_count": chapter.word_count,
                    "cached": true,
                    "premium": premium,
                })),
            )
                .into_response(),
            &etag,
        ));
    }
    Ok((
        StatusCode::OK,
        Json(json!({
            "id": id,
            "html": Value::Null,
            "url": chapter.url,
            "provider": source.provider,
            "premium": premium,
            "cached": false,
        })),
    )
        .into_response())
}

/// Body of `POST /api/v1/chapters/{id}/cache` (push-cache).
#[derive(Debug, Clone, Deserialize)]
pub struct V1CacheBody {
    /// Raw chapter HTML (sanitised on arrival).
    pub html: String,
    /// Optional word count.
    pub word_count: Option<u32>,
}

/// `POST /api/v1/chapters/{id}/cache`.
async fn chapter_cache(
    State(state): State<Arc<WebState>>,
    Path(id): Path<i64>,
    Json(body): Json<V1CacheBody>,
) -> Result<Response, ApiError> {
    let chapter = chapter_or_404(&state, ChapterId(id))
        .await
        .map_err(ApiError::from)?;
    let source = source_or_404(&state, &chapter)
        .await
        .map_err(ApiError::from)?;
    let base = url::Url::parse(chapter.url.as_deref().unwrap_or(source.url.as_str()))
        .or_else(|_| url::Url::parse(source.url.as_str()))
        .map_err(|_| {
            ApiError::from(Error::InvalidInput(
                "chapter has no usable base URL".to_owned(),
            ))
        })?;
    let cleaned = wf_content::sanitize::clean_chapter_html(&body.html, &base);
    let word_count = body
        .word_count
        .unwrap_or(cleaned.word_count)
        .max(cleaned.word_count);
    crate::api::v2::chapters::store_content(
        &state,
        ChapterId(id),
        cleaned.html.as_bytes(),
        word_count,
    )
    .await?;
    Ok((
        StatusCode::OK,
        Json(json!({ "ok": true, "word_count": word_count })),
    )
        .into_response())
}

/// `POST /api/v1/chapters/{id}/read`.
async fn chapter_read(
    State(state): State<Arc<WebState>>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    chapter_or_404(&state, ChapterId(id))
        .await
        .map_err(ApiError::from)?;
    state
        .store
        .progress()
        .mark_read(ChapterId(id), Timestamp::now())
        .await
        .map_err(ApiError::from)?;
    Ok((StatusCode::OK, Json(json!({ "ok": true }))).into_response())
}

/// `GET /api/v1/read/chapter/{id}` — the comic reader manifest with page
/// URLs pointing at `/api/v2/chapters/{id}/pages/{index}`.
async fn comic_reader_manifest(
    State(state): State<Arc<WebState>>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    let chapter = chapter_or_404(&state, ChapterId(id))
        .await
        .map_err(ApiError::from)?;
    let source = source_or_404(&state, &chapter)
        .await
        .map_err(ApiError::from)?;
    if source.kind != Kind::Comic {
        return Err(ApiError::from(Error::InvalidInput(format!(
            "chapter {id} is not a comic chapter"
        ))));
    }
    let pages = state
        .store
        .pages()
        .list(chapter.id)
        .await
        .map_err(ApiError::from)?;
    let prev = state
        .store
        .chapters()
        .prev(chapter.id)
        .await
        .map_err(ApiError::from)?;
    let next = state
        .store
        .chapters()
        .next(chapter.id)
        .await
        .map_err(ApiError::from)?;
    let pages_json: Vec<Value> = pages
        .iter()
        .map(|page| {
            json!({
                "index": page.page_index,
                "url": format!("/api/v2/chapters/{}/pages/{}", id, page.page_index),
                "width": page.width,
                "height": page.height,
                "downloaded": page.blob_key.is_some(),
            })
        })
        .collect();
    Ok((
        StatusCode::OK,
        Json(json!({
            "chapter_id": id,
            "series_id": source.work_id.0,
            "title": chapter.title,
            "chapter_num": chapter.ch_number.map(|n| n.to_string()),
            "pages": pages_json,
            "prev_chapter_id": prev.map(|c| c.id.0),
            "next_chapter_id": next.map(|c| c.id.0),
        })),
    )
        .into_response())
}

/// `GET /api/v1/unread-count`.
async fn unread_count(State(state): State<Arc<WebState>>) -> Result<Response, ApiError> {
    let totals = state
        .store
        .library()
        .totals()
        .await
        .map_err(ApiError::from)?;
    Ok((StatusCode::OK, Json(json!({ "unread": totals.unread }))).into_response())
}

// ---------------------------------------------------------------------------
// poll, downloads, providers, discover
// ---------------------------------------------------------------------------

/// `GET /api/v1/poll/status` — `{active, total, done}` derived from the
/// queue (`done` is not recoverable from the durable queue and stays 0;
/// a live sweep tracker belongs to wf-sync).
async fn poll_status(State(state): State<Arc<WebState>>) -> Result<Response, ApiError> {
    let port = state
        .ports
        .jobs
        .clone()
        .ok_or_else(|| ApiError::port_unavailable("JobControl"))?;
    let jobs = port.list(1000).await.map_err(ApiError::from)?;
    let mut active = 0i64;
    let mut queued = 0i64;
    for job in &jobs {
        if job.kind != "poll_source" && job.kind != "poll_sweep" {
            continue;
        }
        match job.state {
            wf_store::JobState::Running => active += 1,
            wf_store::JobState::Queued => queued += 1,
            _ => {}
        }
    }
    Ok((
        StatusCode::OK,
        Json(json!({ "active": active, "total": active + queued, "done": 0 })),
    )
        .into_response())
}

/// `POST /api/v1/poll/now` — 202 with a `poll_sweep` job.
async fn poll_now(State(state): State<Arc<WebState>>) -> Result<Response, ApiError> {
    let port = state
        .ports
        .jobs
        .clone()
        .ok_or_else(|| ApiError::port_unavailable("JobControl"))?;
    let job = port
        .run_now(crate::ports::JobRequest::new("poll_sweep").with_payload(json!({})))
        .await
        .map_err(ApiError::from)?;
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({ "ok": true, "job_id": job.0 })),
    )
        .into_response())
}

/// `GET /api/v1/metrics/providers` — the legacy `MetricsSnapshot` field
/// names over the enabled-source health aggregate. The durable queue keeps
/// no per-provider poll counters, so `total_polls` / `total_errors` /
/// `total_chapters` / `last_chapter_count` are always 0 (documented gap,
/// not invented values).
async fn provider_metrics(State(state): State<Arc<WebState>>) -> Result<Response, ApiError> {
    let engines = crate::api::v2::admin::engine_list(&state)
        .await
        .map_err(ApiError::from)?;
    let providers: Vec<Value> = engines
        .iter()
        .map(|engine| {
            let mut row = json!({
                "name": engine.provider,
                "last_poll_at": engine.last_ok_at,
                "last_chapter_count": 0,
                "total_polls": 0,
                "total_errors": 0,
                "total_chapters": 0,
                // New-model health extras.
                "sources": engine.sources,
                "healthy": engine.healthy,
                "failing": engine.failing,
                "throttled": engine.throttled,
            });
            if let Some(last_error) = engine.last_error.clone() {
                row["last_error"] = Value::from(last_error);
            }
            row
        })
        .collect();
    Ok((StatusCode::OK, Json(json!({ "providers": providers }))).into_response())
}

/// `POST /api/v1/downloads/comics/{chapterID}` — enqueue page fetching.
async fn comic_download_start(
    State(state): State<Arc<WebState>>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    let port = state
        .ports
        .jobs
        .clone()
        .ok_or_else(|| ApiError::port_unavailable("JobControl"))?;
    let chapter = chapter_or_404(&state, ChapterId(id))
        .await
        .map_err(ApiError::from)?;
    let _ = chapter;
    let job = port
        .run_now(
            crate::ports::JobRequest::new("fetch_pages")
                .dedupe(format!("chapter:{id}"))
                .with_payload(json!({ "chapter_id": id })),
        )
        .await
        .map_err(ApiError::from)?;
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({ "ok": true, "chapter_id": id, "job_id": job.0 })),
    )
        .into_response())
}

/// `GET /api/v1/downloads/comics/{chapterID}/status`.
async fn comic_download_status(
    State(state): State<Arc<WebState>>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    let chapter = chapter_or_404(&state, ChapterId(id))
        .await
        .map_err(ApiError::from)?;
    let pages = state
        .store
        .pages()
        .list(chapter.id)
        .await
        .map_err(ApiError::from)?;
    let total = chapter
        .page_count
        .unwrap_or_else(|| i64::try_from(pages.len()).unwrap_or(i64::MAX));
    let ready = pages.iter().filter(|page| page.blob_key.is_some()).count();
    let ready = i64::try_from(ready).unwrap_or(i64::MAX);
    let errored = pages
        .iter()
        .any(|page| page.state == wf_store::PageState::Error);
    let state_name = if total > 0 && ready >= total {
        "ready"
    } else if errored {
        "error"
    } else {
        "pending"
    };
    Ok((
        StatusCode::OK,
        Json(json!({
            "chapter_id": id,
            "state": state_name,
            "pages_ready": ready,
            "pages_total": total,
        })),
    )
        .into_response())
}

/// `GET /api/v1/downloads/comics/{chapterID}/cbz` — builds the archive from
/// stored page blobs (`409` when any page blob is missing, so the client
/// re-polls `/status` instead of treating it as a server fault).
async fn comic_download_cbz(
    State(state): State<Arc<WebState>>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    let chapter = chapter_or_404(&state, ChapterId(id))
        .await
        .map_err(ApiError::from)?;
    let pages = state
        .store
        .pages()
        .list(chapter.id)
        .await
        .map_err(ApiError::from)?;
    if pages.iter().any(|page| page.blob_key.is_none()) {
        return Err(ApiError::conflict(format!(
            "chapter {id} has pages that are not downloaded"
        )));
    }
    let cbz = build_chapter_cbz(&state, &chapter, &pages)
        .await
        .map_err(ApiError::from)?;
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/x-cbz".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"chapter-{id}.cbz\""),
            ),
        ],
        bytes::Bytes::from(cbz),
    )
        .into_response())
}

/// Builds a per-chapter CBZ from stored pages (callers pre-check that every
/// page row carries a blob).
async fn build_chapter_cbz(
    state: &WebState,
    chapter: &Chapter,
    pages: &[wf_store::Page],
) -> CoreResult<Vec<u8>> {
    let source = source_or_404(state, chapter).await?;
    let mut stored: Vec<wf_content::pages::StoredPage> = Vec::with_capacity(pages.len());
    for page in pages {
        let blob_key = page
            .blob_key
            .as_deref()
            .ok_or_else(|| Error::Other("page without a blob".to_owned()))?;
        let bytes = state
            .blobs
            .get(blob_key)?
            .ok_or_else(|| Error::Other(format!("missing blob {blob_key}")))?;
        stored.push(wf_content::pages::StoredPage {
            index: u32::try_from(page.page_index).unwrap_or(0),
            key: blob_key.to_owned(),
            width: page.width.and_then(|w| u32::try_from(w).ok()),
            height: page.height.and_then(|h| u32::try_from(h).ok()),
            content_type: leak_content_type(&page.content_type),
            aspect_ratio: None,
            bytes: bytes::Bytes::from(bytes),
            size: 0,
            hash: String::new(),
        });
    }
    let series = source
        .title
        .clone()
        .unwrap_or_else(|| source.provider.clone());
    let info = wf_content::cbz::ComicInfo::chapter(
        series,
        chapter.ch_number.map_or(String::new(), |n| n.to_string()),
        chapter.title.clone(),
    );
    wf_content::cbz::build_cbz(&info, &stored)
}

/// `StoredPage.content_type` is `&'static str`; the stored metadata strings
/// come from the sniffed set, so only known values are accepted.
fn leak_content_type(content_type: &str) -> &'static str {
    match content_type {
        "image/jpeg" => "image/jpeg",
        "image/png" => "image/png",
        "image/gif" => "image/gif",
        "image/webp" => "image/webp",
        "image/avif" => "image/avif",
        "image/bmp" => "image/bmp",
        _ => "application/octet-stream",
    }
}

/// `GET /api/v1/downloads/chapters/{chapterID}` — cached content, else an
/// on-demand fetch through the port; premium answers `402`.
async fn text_download(
    State(state): State<Arc<WebState>>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    let chapter = chapter_or_404(&state, ChapterId(id))
        .await
        .map_err(ApiError::from)?;
    let source = source_or_404(&state, &chapter)
        .await
        .map_err(ApiError::from)?;
    let premium = chapter
        .extras
        .get("premium")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if premium && chapter.content_key.is_none() {
        return Err(ApiError::new(
            StatusCode::PAYMENT_REQUIRED,
            crate::error::code::FORBIDDEN,
            "chapter is behind a paywall",
            json!({ "premium": true, "url": chapter.url, "provider": source.provider }),
        ));
    }
    let mut content_key = chapter.content_key.clone();
    if content_key.is_none()
        && let Some(port) = state.ports.content.clone()
    {
        let deadline =
            std::time::Duration::from_secs(state.config.content_deadline.as_secs().max(1));
        let _ = port.fetch_content(ChapterId(id), deadline).await;
        let fresh = state
            .store
            .chapters()
            .get(ChapterId(id))
            .await
            .map_err(ApiError::from)?;
        content_key = fresh.and_then(|chapter| chapter.content_key);
    }
    if let Some(key) = content_key
        && let Some(bytes) = state.blobs.get(&key).map_err(ApiError::from)?
    {
        return Ok((
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "text/html; charset=utf-8".to_owned()),
                (
                    header::CONTENT_DISPOSITION,
                    format!("attachment; filename=\"chapter-{id}.html\""),
                ),
            ],
            bytes::Bytes::from(bytes),
        )
            .into_response());
    }
    Err(ApiError::new(
        StatusCode::GATEWAY_TIMEOUT,
        crate::error::code::TIMEOUT,
        "content could not be fetched in time",
        json!({ "url": chapter.url, "provider": source.provider }),
    ))
}

/// `POST /api/v1/library/{id}/archive` — the legacy bulk-fetch "archive":
/// sets `archive_policy = all` and enqueues `fetch_content` jobs for the
/// chapters still missing content.
async fn archive_start(
    State(state): State<Arc<WebState>>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    let item = resolve_work(&state, None, id).await?;
    // The legacy "archive" set the policy and fetched what was missing.
    // The policy change is instant; the downloads are one job, so a work
    // with a thousand chapters does not hold this request open.
    state
        .store
        .library()
        .set_archive_policy(item.work.id, wf_store::ArchivePolicy::All, Timestamp::now())
        .await
        .map_err(ApiError::from)?;
    let port = state
        .ports
        .jobs
        .clone()
        .ok_or_else(|| ApiError::port_unavailable("JobControl"))?;
    port.run_now(
        crate::ports::JobRequest::new(crate::ports::job_kinds::APPLY_ARCHIVE_POLICY)
            .dedupe(format!("policy:{}", item.work.id.0))
            .with_payload(json!({ "work_id": item.work.id.0 })),
    )
    .await
    .map_err(ApiError::from)?;
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({ "ok": true, "policy": "all", "queued": true })),
    )
        .into_response())
}

/// `GET /api/v1/library/{id}/archive/status` — whether the work's
/// "download what is missing" job is still at it (the content jobs it
/// queued count too; they carry only a chapter id, so that count is
/// queue-wide).
async fn archive_status(
    State(state): State<Arc<WebState>>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    let item = resolve_work(&state, None, id)
        .await
        .map_err(ApiError::from)?;
    let key = format!("policy:{}", item.work.id.0);
    let Some(port) = state.ports.jobs.clone() else {
        return Ok((
            StatusCode::OK,
            Json(json!({ "running": false, "queued": 0, "running_jobs": 0 })),
        )
            .into_response());
    };
    let jobs = port.list(1000).await.map_err(ApiError::from)?;
    let (mut queued, mut running) = (0i64, 0i64);
    let mut applying = false;
    for job in &jobs {
        if job.kind == crate::ports::job_kinds::APPLY_ARCHIVE_POLICY {
            applying |= job.dedupe_key.as_deref() == Some(key.as_str())
                && matches!(
                    job.state,
                    wf_store::JobState::Queued | wf_store::JobState::Running
                );
        } else if matches!(job.kind.as_str(), "fetch_content" | "fetch_pages") {
            match job.state {
                wf_store::JobState::Queued => queued += 1,
                wf_store::JobState::Running => running += 1,
                _ => {}
            }
        }
    }
    Ok((
        StatusCode::OK,
        Json(json!({
            "running": applying || running > 0 || queued > 0,
            "queued": queued,
            "running_jobs": running,
        })),
    )
        .into_response())
}

/// `GET /api/v1/providers` — the legacy `providerInfo` shape, derived from
/// the enabled sources (engine display metadata is not wired into this
/// crate, so `display_name` falls back to the engine id and `homepage` /
/// `poll_interval_default` are never emitted).
async fn providers_list(State(state): State<Arc<WebState>>) -> Result<Response, ApiError> {
    let catalog = provider_catalog(&state).await.map_err(ApiError::from)?;
    let providers: Vec<Value> = catalog
        .iter()
        .map(|(name, kind)| provider_info_json(name, Some(*kind)))
        .collect();
    Ok((StatusCode::OK, Json(json!({ "providers": providers }))).into_response())
}

/// `GET /api/v1/discover/providers` — the legacy endpoint lists the text
/// searchers as a bare JSON array.
async fn discover_providers(State(state): State<Arc<WebState>>) -> Result<Response, ApiError> {
    let catalog = provider_catalog(&state).await.map_err(ApiError::from)?;
    let providers: Vec<Value> = catalog
        .iter()
        .filter(|(_, kind)| *kind == Kind::Text)
        .map(|(name, kind)| provider_info_json(name, Some(*kind)))
        .collect();
    Ok((StatusCode::OK, Json(Value::Array(providers))).into_response())
}

/// The legacy `providerInfo` row (`auth_modes` is always empty — the new
/// engines expose no auth-mode metadata yet).
fn provider_info_json(name: &str, kind: Option<Kind>) -> Value {
    json!({
        "name": name,
        "display_name": name,
        "kind": kind.map_or("", Kind::as_str),
        "auth_modes": [],
    })
}

/// The engines known to this instance: id → the kind of its sources
/// (`Text` when any prose source exists at the engine). Derived from the
/// enabled sources, the same query the v2 admin health aggregate uses.
async fn provider_catalog(state: &WebState) -> CoreResult<Vec<(String, Kind)>> {
    let far_future = Timestamp::from_micros(i64::MAX);
    let sources = state.store.sources().due(far_future, 10_000).await?;
    let mut kinds: std::collections::BTreeMap<String, Kind> = std::collections::BTreeMap::new();
    for source in &sources {
        let entry = kinds.entry(source.provider.clone()).or_insert(source.kind);
        if source.kind == Kind::Text {
            *entry = Kind::Text;
        }
    }
    Ok(kinds.into_iter().collect())
}

/// Parameters of `GET /api/v1/discover/search`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct DiscoverSearchParams {
    /// Engine id.
    pub provider: Option<String>,
    /// Query text.
    pub q: Option<String>,
    /// 1-indexed page (echoed back; the port streams every hit it finds).
    pub page: Option<String>,
}

/// `GET /api/v1/discover/search` — the legacy envelope
/// `{results, has_next, provider, query, page}` with `discoverResult` items
/// mapped from the port's hits (the same port the v2 SSE search streams).
async fn discover_search(
    State(state): State<Arc<WebState>>,
    Query(params): Query<DiscoverSearchParams>,
) -> Result<Response, ApiError> {
    let port = state
        .ports
        .search
        .clone()
        .ok_or_else(|| ApiError::port_unavailable("Search"))?;
    let provider = params.provider.unwrap_or_default();
    let query = params.q.unwrap_or_default();
    if provider.is_empty() || query.trim().is_empty() {
        return Err(ApiError::invalid_input(
            "provider and q parameters required",
        ));
    }
    let page = params
        .page
        .as_deref()
        .and_then(|text| text.parse::<i64>().ok())
        .filter(|n| *n > 0)
        .unwrap_or(1);
    let stream = port
        .search(query.trim(), Some(provider.as_str()))
        .await
        .map_err(ApiError::from)?;
    let mut hits: Vec<crate::ports::SearchHit> = Vec::new();
    let mut updates = stream;
    while let Some(update) = futures::StreamExt::next(&mut updates).await {
        match update {
            Ok(crate::ports::SearchUpdate::Hits { hits: batch, .. }) => {
                hits.extend(batch);
            }
            Ok(crate::ports::SearchUpdate::Cards { .. }) => break,
            Err(err) => return Err(ApiError::from(err)),
        }
    }
    // The legacy handler had no result fields beyond the provider-reported
    // ones; unknowns stay at their zero values rather than being invented.
    let results: Vec<Value> = hits
        .iter()
        .map(|hit| {
            json!({
                "title": hit.title,
                "source_url": hit.url,
                "author": hit.author,
                "summary": hit.description,
                "image_url": hit.cover_url,
                "rating": 0.0,
                "status": "",
                "tags": [],
                "updated_at": "",
            })
        })
        .collect();
    // Legacy pagination heuristic for "there are probably more pages".
    let has_next = results.len() >= 10;
    Ok((
        StatusCode::OK,
        Json(json!({
            "results": results,
            "has_next": has_next,
            "provider": provider,
            "query": query,
            "page": page,
        })),
    )
        .into_response())
}

/// `GET /api/v1/discover/browse` — the port set has no browse capability.
async fn discover_browse() -> Response {
    ApiError::not_representable("browse is not exposed by the Search port").into_response()
}

/// `GET /api/v1/discover/categories`.
async fn discover_categories() -> Response {
    ApiError::not_representable("categories are not exposed by the Search port").into_response()
}

// ---------------------------------------------------------------------------
// row helpers
// ---------------------------------------------------------------------------

/// Loads a chapter or `404`.
async fn chapter_or_404(state: &WebState, id: ChapterId) -> CoreResult<Chapter> {
    state
        .store
        .chapters()
        .get(id)
        .await?
        .ok_or_else(|| Error::NotFound(format!("chapter {}", id.0)))
}

/// Loads a chapter's source or `404`.
async fn source_or_404(state: &WebState, chapter: &Chapter) -> CoreResult<Source> {
    state
        .store
        .sources()
        .get(chapter.source_id)
        .await?
        .ok_or_else(|| Error::NotFound(format!("source {}", chapter.source_id.0)))
}
