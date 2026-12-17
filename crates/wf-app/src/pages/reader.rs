//! `/read/{chapter_id}`: the text reader. The page reads the store for its
//! first render — chapter, neighbours, the stored copy with the images'
//! dimensions — and the island takes the behaviours over, talking to the
//! API's chapter routes (content, progress, read, unread). A comic chapter
//! hands over to `/comic/{id}`; opening never marks anything read.

use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use wf_content::BlobStore;
use wf_content::image::image_dimensions;
use wf_core::ids::ChapterId;
use wf_store::{Chapter, Source, Work};

use super::Pages;
use super::shared::{PageQuery, SignedIn, csrf_of, gone_wrong, html, theme_of};
use wf_ui::pages::{Neighbour, ProseImage, ReaderContent, ReaderVm};

/// The reader, for a signed-in browser.
pub(super) fn routes() -> Router<Arc<Pages>> {
    Router::new().route("/read/{id}", get(reader_view))
}

/// One chapter loaded with everything the reader names.
pub(super) struct Loaded {
    pub chapter: Chapter,
    pub source: Source,
    pub work: Work,
}

pub(super) async fn loaded(state: &Pages, id: ChapterId) -> Result<Loaded, Response> {
    let store = &state.web.store;
    let chapter = store
        .chapters()
        .get(id)
        .await
        .map_err(|err| wrong(&err.to_string()))?
        .ok_or_else(|| {
            gone_wrong(
                StatusCode::NOT_FOUND,
                "No such chapter",
                "Nothing is tracked under that id.",
            )
        })?;
    let source = store
        .sources()
        .get(chapter.source_id)
        .await
        .map_err(|err| wrong(&err.to_string()))?
        .ok_or_else(|| wrong(&format!("source {} is gone", chapter.source_id.0)))?;
    let work = store
        .works()
        .get(source.work_id)
        .await
        .map_err(|err| wrong(&err.to_string()))?
        .ok_or_else(|| wrong(&format!("work {} is gone", source.work_id.0)))?;
    Ok(Loaded {
        chapter,
        source,
        work,
    })
}

pub(super) fn wrong(detail: &str) -> Response {
    tracing::error!(error = %detail, "the chapter could not be read");
    gone_wrong(
        StatusCode::INTERNAL_SERVER_ERROR,
        "The chapter could not be read",
        "The library did not answer. The log says why; nothing was lost.",
    )
}

/// The chapter's display title: the source's own, or a plain part name.
pub(super) fn display_title(chapter: &Chapter) -> String {
    let own = chapter
        .title
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty());
    if let Some(title) = own {
        return title.to_owned();
    }
    let part = crate::inbox::part_label(chapter.ch_number);
    if part.is_empty() {
        format!("Part {}", chapter.ord + 1)
    } else {
        format!("Part {part}")
    }
}

pub(super) fn neighbour(chapter: &Chapter, href_of: fn(i64) -> String) -> Neighbour {
    Neighbour {
        id: chapter.id.0,
        title: display_title(chapter),
        href: href_of(chapter.id.0),
    }
}

/// Every image key the sanitised copy references (`/img/{key}`), in order.
fn image_keys(html: &str) -> Vec<String> {
    let mut keys = Vec::new();
    let mut rest = html;
    while let Some(pos) = rest.find("/img/") {
        let after = &rest[pos + "/img/".len()..];
        let key: String = after.chars().take_while(char::is_ascii_hexdigit).collect();
        if !key.is_empty() && !keys.contains(&key) {
            keys.push(key);
        }
        rest = after;
    }
    keys.truncate(200);
    keys
}

/// The dimensions of each referenced image, from the stored bytes, so the
/// island can reserve the boxes before anything loads.
fn prose_images(blobs: &BlobStore, html: &str) -> Vec<ProseImage> {
    let mut images = Vec::new();
    for key in image_keys(html) {
        let Ok(Some(bytes)) = blobs.get(&key) else {
            continue;
        };
        if let Some((width, height)) = image_dimensions(&bytes) {
            images.push(ProseImage { key, width, height });
        }
    }
    images
}

async fn reader_view(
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
    // Comics are first-class: the reader hands a comic chapter over.
    if source.kind == wf_core::kinds::Kind::Comic {
        return Redirect::to(&format!("/comic/{}", id.0)).into_response();
    }

    let store = &pages.web.store;
    let (prev, next) = (
        store.chapters().prev(id).await,
        store.chapters().next(id).await,
    );
    let (prev, next) = match (prev, next) {
        (Ok(prev), Ok(next)) => (
            prev.map(|c| neighbour(&c, |id| format!("/read/{id}"))),
            next.map(|c| neighbour(&c, |id| format!("/read/{id}"))),
        ),
        (Err(err), _) | (_, Err(err)) => return wrong(&err.to_string()),
    };

    let stored = match chapter.content_key.as_deref() {
        Some(key) => match pages.web.blobs.get(key) {
            Ok(Some(bytes)) => Some(String::from_utf8_lossy(&bytes).into_owned()),
            Ok(None) => None,
            Err(err) => return wrong(&err.to_string()),
        },
        None => None,
    };
    let images = match &stored {
        Some(html) => prose_images(&pages.web.blobs, html),
        None => Vec::new(),
    };

    let vm = ReaderVm {
        id: id.0,
        title: display_title(&chapter),
        work: work.title.clone(),
        work_href: format!("/works/{}", work.id.0),
        part: {
            let label = crate::inbox::part_label(chapter.ch_number);
            (!label.is_empty()).then_some(label)
        },
        words: u64::try_from(chapter.word_count.unwrap_or(0))
            .ok()
            .filter(|w| *w > 0),
        progress: chapter.progress,
        anchor: chapter.progress_anchor.clone(),
        read: chapter.read_at.is_some(),
        premium: chapter
            .extras
            .get("premium")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        legacy_px: chapter
            .extras
            .get("legacy_scroll_px")
            .and_then(serde_json::Value::as_f64),
        source_href: chapter.url.clone().or_else(|| Some(source.url.clone())),
        prev,
        next,
        images,
        has_content: stored.is_some(),
    };
    let content = match stored {
        Some(stored) => ReaderContent::Stored(stored),
        None => ReaderContent::Fetching,
    };
    let (theme, cookie) = theme_of(&query, &headers);
    let csrf = csrf_of(&auth.0.0);
    html(
        wf_ui::pages::reader_page(theme, &csrf, &vm, content, false),
        StatusCode::OK,
        cookie,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_keys_reads_only_local_references() {
        let html = r#"<p>x</p><img src="/img/abc123def4567890" alt="a"><img src="/img/abc123def4567890"><a href="https://example.com/img/not-a-key">y</a>"#;
        assert_eq!(image_keys(html), vec!["abc123def4567890"]);
        assert!(image_keys("<p>no images</p>").is_empty());
    }

    #[test]
    fn a_chapter_without_a_title_is_named_by_its_part() {
        let mut chapter = sample_chapter();
        chapter.title = Some("9.4 — Interlude".to_owned());
        assert_eq!(display_title(&chapter), "9.4 — Interlude");
        chapter.title = None;
        chapter.ch_number = Some(12.5);
        assert_eq!(display_title(&chapter), "Part 12.5");
        chapter.ch_number = None;
        assert_eq!(display_title(&chapter), "Part 3", "the position names it");
    }

    fn sample_chapter() -> Chapter {
        Chapter {
            id: ChapterId(7),
            source_id: wf_core::ids::SourceId(1),
            ch_key: "ch-3".to_owned(),
            url: None,
            title: None,
            ch_number: None,
            volume: None,
            published_at: None,
            word_count: None,
            page_count: None,
            ord: 2,
            progress: 0.0,
            progress_at: None,
            read_at: None,
            progress_origin: None,
            progress_anchor: None,
            content_key: None,
            content_hash: None,
            content_at: None,
            content_error: None,
            extras: serde_json::Value::Null,
            first_seen_at: wf_core::time::Timestamp::from_secs(0),
            is_backlog: false,
        }
    }
}
