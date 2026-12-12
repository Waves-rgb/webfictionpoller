//! OPDS 1.2 under `/opds`: navigation feeds by status and kind, acquisition
//! feeds with real `updated` timestamps, and acquisition links that serve
//! cached EPUB (text) and CBZ (comics) bundles built by `wf-content` —
//! built on demand when missing, then cached in the blob store.
//!
//! Auth on the whole subtree: bearer token or HTTP Basic (the e-reader
//! requirement). While no user exists the subtree is open, exactly like the
//! legacy catalog. Failure answers `401` with
//! `WWW-Authenticate: Basic realm="…"`.
//!
//! Feed structure:
//! - `/opds` — navigation feed (By status ×, By kind ×);
//! - `/opds/status/{status}` — acquisition feed for one reading status;
//! - `/opds/kind/{kind}` — acquisition feed for text or comic;
//! - `/opds/work/{id}` — acquisition feed for one work;
//! - `/opds/work/{id}/epub` / `/opds/work/{id}/cbz` — the bundles;
//! - `/opds/cover/{id}` — the work's cover image.
//!
//! Entry `updated` is `max(library.last_update_at, work.updated_at)` —
//! the fix for the legacy feed whose `<updated>` never moved.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use quick_xml::Writer;
use quick_xml::events::{BytesDecl, BytesText, Event};
use uuid::Uuid;
use wf_content::blob::{BlobKind, BlobMeta};
use wf_core::Error;
use wf_core::Result as CoreResult;
use wf_core::ids::WorkId;
use wf_core::kinds::Kind;
use wf_core::time::Timestamp;

use crate::error::ApiError;
use crate::state::WebState;

/// EPUB media type.
const EPUB_TYPE: &str = "application/epub+zip";
/// CBZ media type.
const CBZ_TYPE: &str = "application/x-cbz";
/// OPDS catalog type.
const OPDS_NAV: &str = "application/atom+xml;profile=opds-catalog;kind=navigation";
/// OPDS acquisition type.
const OPDS_ACQ: &str = "application/atom+xml;profile=opds-catalog;kind=acquisition";

/// Builds the OPDS router (own auth middleware — Basic or bearer).
pub fn router(state: &Arc<WebState>) -> axum::Router<Arc<WebState>> {
    axum::Router::new()
        .route("/", axum::routing::get(root_feed))
        .route("/status/{status}", axum::routing::get(status_feed))
        .route("/kind/{kind}", axum::routing::get(kind_feed))
        .route("/work/{id}", axum::routing::get(work_feed))
        .route("/work/{id}/epub", axum::routing::get(work_epub))
        .route("/work/{id}/cbz", axum::routing::get(work_cbz))
        .route("/cover/{id}", axum::routing::get(work_cover))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            opds_auth,
        ))
}

/// OPDS auth: bearer, session cookie or Basic; open while no users exist;
/// otherwise `401` with the Basic challenge (e-readers do not speak JSON).
/// Wrong Basic credentials count against the login throttle and are
/// remembered when right, so a reader's next request costs nothing.
async fn opds_auth(
    State(state): State<Arc<WebState>>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    if !state.users_exist() {
        return next.run(req).await;
    }
    let headers = req.headers().clone();
    let address = state.client_address(
        &headers,
        req.extensions()
            .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
            .map(|connect| connect.0),
    );
    let ok = matches!(
        crate::auth::resolve_principal(
            &state.store,
            &headers,
            &state.config,
            &state.auth,
            &address,
            Timestamp::now(),
            true,
        )
        .await,
        Ok(Some(_))
    );
    if ok {
        return next.run(req).await;
    }
    challenge(&state)
}

/// The `401` response with the Basic challenge.
fn challenge(state: &WebState) -> Response {
    let value = format!("Basic realm=\"{}\"", state.config.basic_realm);
    let header_value = header::HeaderValue::from_str(&value).unwrap_or(
        header::HeaderValue::from_static("Basic realm=\"WebFiction Poller\""),
    );
    (
        StatusCode::UNAUTHORIZED,
        [(header::WWW_AUTHENTICATE, header_value)],
        "authentication required",
    )
        .into_response()
}

// ---------------------------------------------------------------------------
// feeds
// ---------------------------------------------------------------------------

/// `GET /opds` — root navigation feed.
async fn root_feed(State(state): State<Arc<WebState>>) -> Result<Response, ApiError> {
    let totals = state
        .store
        .library()
        .totals()
        .await
        .map_err(ApiError::from)?;
    let updated = Timestamp::now();
    let mut entries: Vec<NavEntry> = Vec::new();
    let status_names = [
        ("reading", "Reading"),
        ("caught_up", "Caught up"),
        ("plan_to_read", "Plan to read"),
        ("on_hold", "On hold"),
        ("dropped", "Dropped"),
        ("completed", "Completed"),
    ];
    for (slug, title) in status_names {
        let count = totals
            .by_status
            .iter()
            .find(|(status, _)| status.as_str() == slug)
            .map(|(_, count)| u32::try_from(*count).unwrap_or(0));
        entries.push(NavEntry {
            id: format!("urn:webfictionpoller:status:{slug}"),
            title: title.to_owned(),
            href: format!("/opds/status/{slug}"),
            content: format!("{title} works in your library"),
            count,
        });
    }
    entries.push(NavEntry {
        id: "urn:webfictionpoller:kind:text".to_owned(),
        title: "Prose".to_owned(),
        href: "/opds/kind/text".to_owned(),
        content: "All tracked text works".to_owned(),
        count: None,
    });
    entries.push(NavEntry {
        id: "urn:webfictionpoller:kind:comic".to_owned(),
        title: "Comics".to_owned(),
        href: "/opds/kind/comic".to_owned(),
        content: "All tracked comics".to_owned(),
        count: None,
    });
    let xml = write_nav_feed(
        "urn:webfictionpoller:catalog",
        "WebFiction Poller",
        "/opds",
        updated,
        &entries,
    )
    .map_err(ApiError::from)?;
    Ok(xml_response(xml))
}

/// One navigation entry.
struct NavEntry {
    id: String,
    title: String,
    href: String,
    content: String,
    count: Option<u32>,
}

/// `GET /opds/status/{status}` — acquisition feed of one reading status.
async fn status_feed(
    State(state): State<Arc<WebState>>,
    Path(status): Path<String>,
) -> Result<Response, ApiError> {
    let parsed = match status.as_str() {
        "reading" => wf_store::LibraryStatus::Reading,
        "caught_up" => wf_store::LibraryStatus::CaughtUp,
        "plan_to_read" => wf_store::LibraryStatus::PlanToRead,
        "on_hold" => wf_store::LibraryStatus::OnHold,
        "dropped" => wf_store::LibraryStatus::Dropped,
        "completed" => wf_store::LibraryStatus::Completed,
        other => {
            return Err(ApiError::from(Error::InvalidInput(format!(
                "unknown status: {other}"
            ))));
        }
    };
    let items = crate::api::v1::library_items(&state)
        .await
        .map_err(ApiError::from)?;
    let filtered: Vec<&crate::api::v1::LegacySeries> = items
        .iter()
        .filter(|item| {
            item.library
                .as_ref()
                .is_some_and(|row| row.status == parsed)
        })
        .collect();
    let xml = acquisition_feed(
        &format!("urn:webfictionpoller:status:{}", status.as_str()),
        &status_title(&status),
        &format!("/opds/status/{}", status.as_str()),
        &filtered,
    )
    .map_err(ApiError::from)?;
    Ok(xml_response(xml))
}

/// Display title for a status slug.
fn status_title(status: &str) -> String {
    match status {
        "caught_up" => "Caught up".to_owned(),
        "plan_to_read" => "Plan to read".to_owned(),
        "on_hold" => "On hold".to_owned(),
        "dropped" => "Dropped".to_owned(),
        "completed" => "Completed".to_owned(),
        _ => "Reading".to_owned(),
    }
}

/// `GET /opds/kind/{kind}` — acquisition feed for text or comic.
async fn kind_feed(
    State(state): State<Arc<WebState>>,
    Path(kind): Path<String>,
) -> Result<Response, ApiError> {
    let parsed = match kind.as_str() {
        "text" => Kind::Text,
        "comic" => Kind::Comic,
        other => {
            return Err(ApiError::from(Error::InvalidInput(format!(
                "unknown kind: {other}"
            ))));
        }
    };
    let items = crate::api::v1::library_items(&state)
        .await
        .map_err(ApiError::from)?;
    let filtered: Vec<&crate::api::v1::LegacySeries> = items
        .iter()
        .filter(|item| item.work.kind == parsed)
        .collect();
    let title = if parsed == Kind::Text {
        "Prose"
    } else {
        "Comics"
    };
    let xml = acquisition_feed(
        &format!("urn:webfictionpoller:kind:{}", kind.as_str()),
        title,
        &format!("/opds/kind/{}", kind.as_str()),
        &filtered,
    )
    .map_err(ApiError::from)?;
    Ok(xml_response(xml))
}

/// `GET /opds/work/{id}` — acquisition feed of one work.
async fn work_feed(
    State(state): State<Arc<WebState>>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    let item = crate::api::v1::resolve_work(&state, None, id)
        .await
        .map_err(ApiError::from)?;
    let single = [&item];
    let xml = acquisition_feed(
        &format!("urn:webfictionpoller:work:{id}"),
        &item.work.title,
        &format!("/opds/work/{id}"),
        &single,
    )
    .map_err(ApiError::from)?;
    Ok(xml_response(xml))
}

/// Writes an Atom/OPDS acquisition feed for `items`.
fn acquisition_feed(
    feed_id: &str,
    title: &str,
    self_href: &str,
    items: &[&crate::api::v1::LegacySeries],
) -> CoreResult<Vec<u8>> {
    let updated = items
        .iter()
        .filter_map(|item| entry_updated(item))
        .max()
        .unwrap_or_else(Timestamp::now);
    let mut writer = Writer::new(Vec::new());
    writer
        .write_event(Event::Decl(BytesDecl::new("1.0", Some("UTF-8"), None)))
        .map_err(|err| opds_xml_err(&err))?;
    let feed = writer
        .create_element("feed")
        .with_attribute(("xmlns", "http://www.w3.org/2005/Atom"))
        .with_attribute(("xmlns:opds", "http://opds-spec.org/2010/catalog"));
    feed.write_inner_content(|writer| {
        writer
            .create_element("id")
            .write_text_content(BytesText::new(feed_id))?;
        writer
            .create_element("title")
            .write_text_content(BytesText::new(title))?;
        writer
            .create_element("updated")
            .write_text_content(BytesText::new(&updated.to_rfc3339()))?;
        writer
            .create_element("author")
            .write_inner_content(|author| {
                author
                    .create_element("name")
                    .write_text_content(BytesText::new("WebFiction Poller"))?;
                Ok(())
            })?;
        writer
            .create_element("link")
            .with_attributes([("rel", "self"), ("href", self_href), ("type", OPDS_ACQ)])
            .write_empty()?;
        writer
            .create_element("link")
            .with_attributes([("rel", "start"), ("href", "/opds"), ("type", OPDS_NAV)])
            .write_empty()?;
        for item in items {
            write_work_entry(writer, item)?;
        }
        Ok(())
    })
    .map_err(|err| opds_xml_err(&err))?;
    let mut bytes = writer.into_inner();
    bytes.push(b'\n');
    Ok(bytes)
}

/// The `updated` instant of a work entry: real chapter activity, not the
/// row creation time.
fn entry_updated(item: &crate::api::v1::LegacySeries) -> Option<Timestamp> {
    let from_library = item
        .library
        .as_ref()
        .and_then(|row| row.last_update_at)
        .filter(|t| t.is_set());
    from_library
        .or(Some(item.work.updated_at))
        .filter(|t| t.is_set())
}

/// Writes one acquisition entry: id, title, updated, author, summary, cover
/// and acquisition links (EPUB for prose, CBZ for comics).
fn write_work_entry(
    writer: &mut Writer<Vec<u8>>,
    item: &crate::api::v1::LegacySeries,
) -> std::io::Result<()> {
    let id = item.work.legacy_id.unwrap_or(item.work.id.0);
    let updated = entry_updated(item).unwrap_or(item.work.updated_at);
    writer
        .create_element("entry")
        .write_inner_content(|entry| {
            entry
                .create_element("id")
                .write_text_content(BytesText::new(&format!("urn:webfictionpoller:work:{id}")))?;
            entry
                .create_element("title")
                .write_text_content(BytesText::new(&item.work.title))?;
            entry
                .create_element("updated")
                .write_text_content(BytesText::new(&updated.to_rfc3339()))?;
            if !item.work.author.is_empty() {
                entry
                    .create_element("author")
                    .write_inner_content(|author| {
                        author
                            .create_element("name")
                            .write_text_content(BytesText::new(&item.work.author))?;
                        Ok(())
                    })?;
            }
            if !item.work.description.is_empty() {
                entry
                    .create_element("summary")
                    .with_attribute(("type", "text"))
                    .write_text_content(BytesText::new(&item.work.description))?;
            }
            if item
                .primary
                .as_ref()
                .is_some_and(|source| !source.cover_url.is_empty())
            {
                entry
                    .create_element("link")
                    .with_attributes([
                        ("rel", "http://opds-spec.org/image"),
                        ("href", &format!("/opds/cover/{id}")),
                        ("type", "image/jpeg"),
                    ])
                    .write_empty()?;
            }
            match item.work.kind {
                Kind::Text => {
                    entry
                        .create_element("link")
                        .with_attributes([
                            ("rel", "http://opds-spec.org/acquisition"),
                            ("href", &format!("/opds/work/{id}/epub")),
                            ("type", EPUB_TYPE),
                        ])
                        .write_empty()?;
                }
                Kind::Comic => {
                    entry
                        .create_element("link")
                        .with_attributes([
                            ("rel", "http://opds-spec.org/acquisition"),
                            ("href", &format!("/opds/work/{id}/cbz")),
                            ("type", CBZ_TYPE),
                        ])
                        .write_empty()?;
                }
            }
            Ok(())
        })
        .map(|_| ())
}

/// Writes the root navigation feed with subsection entries.
fn write_nav_feed(
    feed_id: &str,
    title: &str,
    self_href: &str,
    updated: Timestamp,
    entries: &[NavEntry],
) -> CoreResult<Vec<u8>> {
    let mut writer = Writer::new(Vec::new());
    writer
        .write_event(Event::Decl(BytesDecl::new("1.0", Some("UTF-8"), None)))
        .map_err(|err| opds_xml_err(&err))?;
    let feed = writer
        .create_element("feed")
        .with_attribute(("xmlns", "http://www.w3.org/2005/Atom"))
        .with_attribute(("xmlns:opds", "http://opds-spec.org/2010/catalog"));
    feed.write_inner_content(|writer| {
        writer
            .create_element("id")
            .write_text_content(BytesText::new(feed_id))?;
        writer
            .create_element("title")
            .write_text_content(BytesText::new(title))?;
        writer
            .create_element("updated")
            .write_text_content(BytesText::new(&updated.to_rfc3339()))?;
        writer
            .create_element("author")
            .write_inner_content(|author| {
                author
                    .create_element("name")
                    .write_text_content(BytesText::new("WebFiction Poller"))?;
                Ok(())
            })?;
        writer
            .create_element("link")
            .with_attributes([("rel", "self"), ("href", self_href), ("type", OPDS_NAV)])
            .write_empty()?;
        writer
            .create_element("link")
            .with_attributes([("rel", "start"), ("href", "/opds"), ("type", OPDS_NAV)])
            .write_empty()?;
        for entry_data in entries {
            writer
                .create_element("entry")
                .write_inner_content(|entry| {
                    entry
                        .create_element("id")
                        .write_text_content(BytesText::new(&entry_data.id))?;
                    entry
                        .create_element("title")
                        .write_text_content(BytesText::new(&entry_data.title))?;
                    entry
                        .create_element("updated")
                        .write_text_content(BytesText::new(&updated.to_rfc3339()))?;
                    entry
                        .create_element("link")
                        .with_attributes([
                            ("rel", "subsection"),
                            ("href", &entry_data.href),
                            ("type", OPDS_ACQ),
                        ])
                        .write_empty()?;
                    let text = match entry_data.count {
                        Some(n) => format!("{} ({} works)", entry_data.content, n),
                        None => entry_data.content.clone(),
                    };
                    entry
                        .create_element("content")
                        .with_attribute(("type", "text"))
                        .write_text_content(BytesText::new(&text))?;
                    Ok(())
                })?;
        }
        Ok(())
    })
    .map_err(|err| opds_xml_err(&err))?;
    let mut bytes = writer.into_inner();
    bytes.push(b'\n');
    Ok(bytes)
}

fn opds_xml_err(err: &std::io::Error) -> Error {
    Error::Parse(format!("OPDS serialisation failed: {err}"))
}

fn xml_response(xml: Vec<u8>) -> Response {
    (
        StatusCode::OK,
        [(
            header::CONTENT_TYPE,
            "application/atom+xml;profile=opds-catalog;kind=navigation; charset=utf-8".to_owned(),
        )],
        Bytes::from(xml),
    )
        .into_response()
}

// ---------------------------------------------------------------------------
// bundles
// ---------------------------------------------------------------------------

/// One chapter with its stored (sanitised) HTML and content stamp.
struct ChapterRow {
    title: String,
    html: String,
    content_at: Option<Timestamp>,
}

/// Content-version stamp of a work (drives the bundle cache key): the
/// latest content write plus the number of stored chapters.
async fn content_version(
    state: &WebState,
    work_id: WorkId,
) -> CoreResult<(String, Vec<ChapterRow>)> {
    let chapters = chapters_with_content(state, work_id).await?;
    let latest = chapters
        .iter()
        .filter_map(|chapter| chapter.content_at)
        .max()
        .unwrap_or(Timestamp::UNIX_EPOCH);
    Ok((
        format!("{}:{}:{}", work_id.0, chapters.len(), latest.as_micros()),
        chapters,
    ))
}

/// Loads every stored chapter of a work's primary source.
async fn chapters_with_content(state: &WebState, work_id: WorkId) -> CoreResult<Vec<ChapterRow>> {
    let Some(source) = primary_source_of(state, work_id).await? else {
        return Ok(Vec::new());
    };
    let rows = state.store.chapters().list_for_source(source.id).await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(key) = row.content_key.clone() else {
            continue;
        };
        let Some(bytes) = state.blobs.get(&key)? else {
            continue;
        };
        out.push(ChapterRow {
            title: row
                .title
                .clone()
                .unwrap_or_else(|| format!("Chapter {}", row.ord + 1)),
            html: String::from_utf8_lossy(&bytes).into_owned(),
            content_at: row.content_at,
        });
    }
    Ok(out)
}

/// The primary source of a work (or the first one).
async fn primary_source_of(
    state: &WebState,
    work_id: WorkId,
) -> CoreResult<Option<wf_store::Source>> {
    let sources = state.store.sources().list_for_work(work_id).await?;
    Ok(sources
        .iter()
        .find(|source| source.is_primary)
        .or_else(|| sources.first())
        .cloned())
}

/// The bundle cache key: SHA-256 hex of the canonical key string (the blob
/// store requires 32/64 lowercase hex keys).
fn cache_key(kind: &str, work_id: WorkId, version: &str) -> String {
    crate::util::sha256_hex(format!("{kind}:{work_id}:{version}").as_bytes())
}

/// `GET /opds/work/{id}/epub` — cached EPUB or a fresh `wf-content` build.
/// Images referenced by the stored HTML (`/img/{key}`) are embedded from
/// the blob store when present.
async fn work_epub(
    State(state): State<Arc<WebState>>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    let work_id = WorkId(id);
    let work = state
        .store
        .works()
        .get(work_id)
        .await
        .map_err(ApiError::from)?
        .ok_or_else(|| ApiError::from(Error::NotFound(format!("work {id}"))))?;
    if work.kind != Kind::Text {
        return Err(ApiError::from(Error::InvalidInput(
            "EPUB is only available for text works".to_owned(),
        )));
    }
    let (version, chapters) = content_version(&state, work_id)
        .await
        .map_err(ApiError::from)?;
    let key = cache_key("epub", work_id, &version);

    if let Some(cached) = state.blobs.get(&key).map_err(ApiError::from)? {
        return Ok(bundle_response(
            EPUB_TYPE,
            cached,
            &format!("work-{id}.epub"),
        ));
    }

    // Build: metadata + per-chapter cleaned HTML with embedded images
    // (present blobs only; missing images stay as local /img URLs).
    let mut epub_chapters = Vec::with_capacity(chapters.len());
    for chapter in &chapters {
        let images = collect_images(&state, &chapter.html).map_err(ApiError::from)?;
        epub_chapters.push(wf_content::epub::EpubChapter {
            title: chapter.title.clone(),
            html: chapter.html.clone(),
            images,
        });
    }
    let uuid = Uuid::from_u128(u128::from(u64::try_from(work_id.0).unwrap_or(0)));
    let source_url = work_primary_url(&state, work_id)
        .await
        .map_err(ApiError::from)?;
    let epub_work = wf_content::epub::EpubWork {
        title: work.title.clone(),
        author: work.author.clone(),
        language: "en".to_owned(),
        uuid,
        description: (!work.description.is_empty()).then(|| work.description.clone()),
        source_url: source_url.and_then(|url| url::Url::parse(&url).ok()),
        cover: None,
    };
    let bytes = wf_content::epub::build_epub(&epub_work, &epub_chapters).map_err(ApiError::from)?;
    // Cache for the next reader (keyed by the content version).
    let mut meta = BlobMeta::new();
    meta.set("work_id", id.to_string());
    meta.set("kind", "epub");
    let _ = state
        .blobs
        .put_keyed(&key, BlobKind::Binary, EPUB_TYPE, &bytes, &meta);
    Ok(bundle_response(
        EPUB_TYPE,
        bytes,
        &format!("work-{id}.epub"),
    ))
}

/// Loads the images an HTML fragment references (`/img/{key}`) that exist
/// in the blob store.
fn collect_images(state: &WebState, html: &str) -> CoreResult<Vec<wf_content::image::StoredImage>> {
    let mut images = Vec::new();
    let mut rest = html;
    while let Some(pos) = rest.find("/img/") {
        let tail = &rest[pos + 5..];
        let key: String = tail.chars().take_while(char::is_ascii_hexdigit).collect();
        rest = tail;
        if key.len() != 32 {
            continue;
        }
        if let Some(bytes) = state.blobs.get(&key)? {
            let content_type = state
                .blobs
                .stat(&key)?
                .map_or("application/octet-stream", |info| {
                    leak_type(&info.content_type)
                });
            images.push(wf_content::image::StoredImage {
                key,
                width: None,
                height: None,
                content_type,
                bytes: Bytes::from(bytes),
                size: 0,
                hash: String::new(),
            });
        }
    }
    Ok(images)
}

/// `StoredImage.content_type` is `&'static str`; only sniffed values are
/// stored, everything else falls back to `application/octet-stream`.
fn leak_type(content_type: &str) -> &'static str {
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

/// The primary source URL of a work.
async fn work_primary_url(state: &WebState, work_id: WorkId) -> CoreResult<Option<String>> {
    Ok(primary_source_of(state, work_id)
        .await?
        .map(|source| source.url))
}

/// `GET /opds/work/{id}/cbz` — whole-series CBZ (sequential page indexes
/// across chapters), cached by content version.
async fn work_cbz(
    State(state): State<Arc<WebState>>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    let work_id = WorkId(id);
    let work = state
        .store
        .works()
        .get(work_id)
        .await
        .map_err(ApiError::from)?
        .ok_or_else(|| ApiError::from(Error::NotFound(format!("work {id}"))))?;
    if work.kind != Kind::Comic {
        return Err(ApiError::from(Error::InvalidInput(
            "CBZ is only available for comics".to_owned(),
        )));
    }
    let version = series_page_version(&state, work_id)
        .await
        .map_err(ApiError::from)?;
    let key = cache_key("cbz", work_id, &version);
    if let Some(cached) = state.blobs.get(&key).map_err(ApiError::from)? {
        return Ok(bundle_response(CBZ_TYPE, cached, &format!("work-{id}.cbz")));
    }
    let bytes = build_series_cbz(&state, work_id, &work.title)
        .await
        .map_err(ApiError::from)?;
    let mut meta = BlobMeta::new();
    meta.set("work_id", id.to_string());
    meta.set("kind", "cbz");
    let _ = state
        .blobs
        .put_keyed(&key, BlobKind::Binary, CBZ_TYPE, &bytes, &meta);
    Ok(bundle_response(CBZ_TYPE, bytes, &format!("work-{id}.cbz")))
}

/// A change stamp over every stored page of the series.
async fn series_page_version(state: &WebState, work_id: WorkId) -> CoreResult<String> {
    let sources = state.store.sources().list_for_work(work_id).await?;
    let mut latest = Timestamp::UNIX_EPOCH;
    let mut count = 0usize;
    for source in &sources {
        for chapter in state.store.chapters().list_for_source(source.id).await? {
            for page in state.store.pages().list(chapter.id).await? {
                if page.blob_key.is_some() {
                    count += 1;
                    if let Some(fetched) = page.fetched_at
                        && fetched > latest
                    {
                        latest = fetched;
                    }
                }
            }
        }
    }
    Ok(format!("{}:{}:{}", work_id.0, count, latest.as_micros()))
}

/// Builds the whole-series CBZ: every chapter's stored pages, renumbered
/// into one sequential index space.
async fn build_series_cbz(state: &WebState, work_id: WorkId, title: &str) -> CoreResult<Vec<u8>> {
    let Some(source) = primary_source_of(state, work_id).await? else {
        return Err(Error::NotFound(format!("work {}", work_id.0)));
    };
    let chapters = state.store.chapters().list_for_source(source.id).await?;
    let mut pages: Vec<wf_content::pages::StoredPage> = Vec::new();
    let mut next_index = 0u32;
    for chapter in &chapters {
        let rows = state.store.pages().list(chapter.id).await?;
        for page in rows {
            let Some(blob_key) = page.blob_key.clone() else {
                continue;
            };
            let Some(bytes) = state.blobs.get(&blob_key)? else {
                continue;
            };
            pages.push(wf_content::pages::StoredPage {
                index: next_index,
                key: blob_key,
                width: page.width.and_then(|w| u32::try_from(w).ok()),
                height: page.height.and_then(|h| u32::try_from(h).ok()),
                content_type: leak_type(&page.content_type),
                aspect_ratio: None,
                bytes: Bytes::from(bytes),
                size: 0,
                hash: String::new(),
            });
            next_index = next_index.saturating_add(1);
        }
    }
    if pages.is_empty() {
        return Err(Error::NotFound(format!(
            "work {} has no downloaded pages",
            work_id.0
        )));
    }
    let info = wf_content::cbz::ComicInfo {
        series: title.to_owned(),
        format: Some("Web".to_owned()),
        ..wf_content::cbz::ComicInfo::default()
    };
    wf_content::cbz::build_cbz(&info, &pages)
}

/// The bundle response (strong `ETag` over the bytes, bounded caching).
fn bundle_response(content_type: &str, bytes: Vec<u8>, filename: &str) -> Response {
    let etag = format!("\"{}\"", crate::util::sha256_hex(&bytes));
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, content_type.to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{filename}\""),
            ),
            (header::ETAG, etag),
            (header::CACHE_CONTROL, "private, max-age=86400".to_owned()),
        ],
        Bytes::from(bytes),
    )
        .into_response()
}

/// `GET /opds/cover/{id}` — the work's cover blob (strong `ETag` = blob key).
async fn work_cover(
    State(state): State<Arc<WebState>>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    let work_id = WorkId(id);
    primary_source_of(&state, work_id)
        .await
        .map_err(ApiError::from)?
        .ok_or_else(|| ApiError::from(Error::NotFound(format!("work {id}"))))?;
    let covers = state
        .store
        .covers()
        .list_for_work(work_id)
        .await
        .map_err(ApiError::from)?;
    let Some(cover) = covers.first() else {
        return Err(ApiError::from(Error::NotFound(format!(
            "work {id} has no cover"
        ))));
    };
    let bytes = state
        .blobs
        .get(&cover.blob_key)
        .map_err(ApiError::from)?
        .ok_or_else(|| ApiError::from(Error::NotFound("cover blob".to_owned())))?;
    let etag = format!("\"{}\"", cover.blob_key);
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, cover.content_type.clone()),
            (header::ETAG, etag),
            (header::CACHE_CONTROL, "private, max-age=604800".to_owned()),
        ],
        Bytes::from(bytes),
    )
        .into_response())
}
