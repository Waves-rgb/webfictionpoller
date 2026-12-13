//! The text reader at `/read/{chapter_id}`: the view-model the page and
//! its island share, and the composition of the reading column around the
//! shell. The store-shaped inputs arrive from the caller (the application
//! maps its rows, the preview its demonstration data); everything the page
//! shows is computed here, and the island's JSON is the same view-model.
//!
//! Progress is a fraction plus a text anchor. The fraction is saved
//! through `POST /api/v2/chapters/{id}/progress`; the anchor travels with
//! the reader's per-browser settings (the API carries the fraction alone),
//! so the place survives a font change in the browser that made it.

use maud::{Markup, PreEscaped, html};
use serde::Serialize;

use crate::shell::{ReaderShell, reader_layout};
use crate::theme::ThemePref;

/// A neighbouring chapter (the one before or after this one).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Neighbour {
    /// Chapter id.
    pub id: i64,
    /// Title as the source reports it.
    pub title: String,
    /// Reader href (`/read/{id}` or `/comic/{id}` when that side is a
    /// comic).
    pub href: String,
}

/// One image reference inside the chapter, with the dimensions the blob
/// carries — the island reserves the boxes before the bytes arrive.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProseImage {
    /// Blob key as it appears in the sanitised `/img/{key}` src.
    pub key: String,
    /// Pixel width.
    pub width: u32,
    /// Pixel height.
    pub height: u32,
}

/// The reader's view-model: one chapter and its neighbours.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReaderVm {
    /// Chapter id.
    pub id: i64,
    /// Chapter title.
    pub title: String,
    /// Work title.
    pub work: String,
    /// Work page (`/works/{id}`) — the way out.
    pub work_href: String,
    /// The part number as the serial numbers it (`47`, `12.3`).
    pub part: Option<String>,
    /// Stored word count, when the source reported one.
    pub words: Option<u64>,
    /// Reading position, 0.0…1.0, as the store holds it.
    pub progress: f64,
    /// The first words of the passage the reader was in, as the store holds
    /// them beside the position; for a browser or device that was not the
    /// one reading.
    pub anchor: Option<String>,
    /// Whether the chapter is already marked read.
    pub read: bool,
    /// Whether the source paywalls this chapter (a fetch will be refused).
    pub premium: bool,
    /// The pixel offset an import carried for this chapter; the reader
    /// scrolls there once, saves the fraction it lands on, and from then
    /// on the fraction and anchor rule.
    pub legacy_px: Option<f64>,
    /// The chapter at the source.
    pub source_href: Option<String>,
    pub prev: Option<Neighbour>,
    pub next: Option<Neighbour>,
    /// Images in the chapter with reserved dimensions.
    pub images: Vec<ProseImage>,
    /// Whether an offline copy is stored (the page renders it; otherwise
    /// the island fetches).
    pub has_content: bool,
}

impl ReaderVm {
    /// The reading column's fact segments (`part 47`, `8,102 words`).
    #[must_use]
    pub fn facts(&self) -> Vec<String> {
        let mut facts = Vec::new();
        if let Some(part) = &self.part
            && !part.is_empty()
        {
            facts.push(format!("part {part}"));
        }
        if let Some(words) = self.words {
            facts.push(format!("{} words", crate::pages::inbox::thousands(words)));
        }
        facts
    }

    /// Serialises the view-model for the island. `preview` names the demo
    /// endpoints; the application names the API's own.
    #[must_use]
    pub fn island_json(&self, preview: bool) -> String {
        let id = self.id;
        let endpoints = if preview {
            serde_json::json!({
                "content": format!("/api/demo/content?id={id}"),
                "progress": "/api/demo/confirm",
                "read": "/api/demo/confirm",
                "unread": "/api/demo/confirm",
            })
        } else {
            serde_json::json!({
                "content": format!("/api/v2/chapters/{id}/content"),
                "progress": format!("/api/v2/chapters/{id}/progress"),
                "read": format!("/api/v2/chapters/{id}/read"),
                "unread": format!("/api/v2/chapters/{id}/unread"),
            })
        };
        let payload = serde_json::json!({
            "preview": preview,
            "chapter": {
                "id": self.id,
                "title": self.title,
                "work": self.work,
                "workHref": self.work_href,
                "part": self.part,
                "words": self.words,
                "progress": self.progress,
                "anchor": self.anchor,
                "read": self.read,
                "premium": self.premium,
                "legacyPx": self.legacy_px,
                "sourceHref": self.source_href,
                "prev": self.prev.as_ref().map(|n| serde_json::json!({
                    "id": n.id, "title": n.title, "href": n.href,
                })),
                "next": self.next.as_ref().map(|n| serde_json::json!({
                    "id": n.id, "title": n.title, "href": n.href,
                })),
                "images": self.images.iter().map(|img| serde_json::json!({
                    "key": img.key, "w": img.width, "h": img.height,
                })).collect::<Vec<_>>(),
                "hasContent": self.has_content,
            },
            "endpoints": endpoints,
        });
        payload.to_string()
    }
}

/// What the reading column holds before the island runs.
#[derive(Debug, Clone)]
pub enum ReaderContent {
    /// Sanitised chapter HTML, stored verbatim.
    Stored(String),
    /// Nothing stored yet: the fetching state the island replaces.
    Fetching,
    /// Authored markup (the preview and tests).
    Authored(Markup),
}

/// The fetching state: a breathing line, no spinner. The island swaps this
/// for the text, or for a failure slip with Retry and the source.
#[must_use]
pub fn fetching_block() -> Markup {
    html! {
        div.reader-fetch role="status" aria-live="polite" data-fetch-state="pending" {
            p.reader-fetch__line {
                span.reader-fetch__breath aria-hidden="true" { "—" }
                "Fetching the chapter…"
            }
            p.reader-fetch__hint {
                "The copy is being brought over from the source. It lands here and stays."
            }
        }
    }
}

/// Sanitised HTML into the reading column, untouched: the page puts it in
/// the DOM as it was stored and nothing else.
#[must_use]
pub fn prose_block(stored: &str) -> Markup {
    html! {
        (PreEscaped(stored))
    }
}

/// The full reading page around a view-model. `preview` names the demo
/// endpoints, as the Inbox's preview does.
#[must_use]
pub fn reader_page(
    theme: ThemePref,
    csrf: &str,
    vm: &ReaderVm,
    content: ReaderContent,
    preview: bool,
) -> Markup {
    let facts = vm.facts();
    let fact_refs: Vec<&str> = facts.iter().map(String::as_str).collect();
    let body = match content {
        ReaderContent::Stored(stored) => prose_block(&stored),
        ReaderContent::Fetching => fetching_block(),
        ReaderContent::Authored(markup) => markup,
    };
    let shell = ReaderShell {
        chapter_title: &vm.title,
        work_title: &vm.work,
        exit_href: &vm.work_href,
        progress: vm.progress,
        read: vm.read,
        prev_href: vm.prev.as_ref().map(|n| n.href.as_str()),
        next_href: vm.next.as_ref().map(|n| n.href.as_str()),
        source_href: vm.source_href.as_deref(),
        facts: &fact_refs,
        theme,
        csrf,
        island_json: &vm.island_json(preview),
        content: body,
    };
    reader_layout(shell)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Theme;

    fn vm() -> ReaderVm {
        ReaderVm {
            id: 4711,
            title: "9.4 — Interlude: The Crossing".to_string(),
            work: "Sentinel".to_string(),
            work_href: "/works/12".to_string(),
            part: Some("47".to_string()),
            words: Some(8_102),
            progress: 0.34,
            anchor: None,
            read: false,
            premium: false,
            legacy_px: None,
            source_href: Some("https://example.com/chapter".to_string()),
            prev: Some(Neighbour {
                id: 4710,
                title: "9.3 — Deluge".to_string(),
                href: "/read/4710".to_string(),
            }),
            next: Some(Neighbour {
                id: 4712,
                title: "9.5 — High Water".to_string(),
                href: "/read/4712".to_string(),
            }),
            images: vec![ProseImage {
                key: "abc123".to_string(),
                width: 800,
                height: 500,
            }],
            has_content: true,
        }
    }

    #[test]
    fn facts_are_worded_without_labels_or_colons() {
        let vm = vm();
        assert_eq!(vm.facts(), vec!["part 47", "8,102 words"]);
        let bare = ReaderVm {
            part: None,
            words: None,
            ..vm
        };
        assert!(bare.facts().is_empty());
    }

    #[test]
    fn the_island_payload_carries_the_view_model() {
        let json = vm().island_json(false);
        let payload: serde_json::Value = serde_json::from_str(&json).unwrap_or_default();
        assert_eq!(payload["preview"], false);
        assert_eq!(payload["chapter"]["id"], 4711);
        assert_eq!(payload["chapter"]["progress"], 0.34);
        assert_eq!(payload["chapter"]["anchor"], serde_json::Value::Null);
        assert_eq!(payload["chapter"]["workHref"], "/works/12");
        assert_eq!(payload["chapter"]["prev"]["href"], "/read/4710");
        assert_eq!(payload["chapter"]["images"][0]["w"], 800);
        assert_eq!(
            payload["endpoints"]["progress"],
            "/api/v2/chapters/4711/progress"
        );
        assert_eq!(
            payload["endpoints"]["content"],
            "/api/v2/chapters/4711/content"
        );

        let demo = vm().island_json(true);
        let payload: serde_json::Value = serde_json::from_str(&demo).unwrap_or_default();
        assert_eq!(payload["preview"], true);
        assert!(
            payload["endpoints"]["progress"]
                .as_str()
                .is_some_and(|p| p.starts_with("/api/demo/")),
            "{}",
            payload["endpoints"]
        );
    }

    #[test]
    fn the_page_names_the_chapter_once_and_stays_csp_clean() {
        let html = reader_page(
            ThemePref::Fixed(Theme::Night),
            "tok",
            &vm(),
            ReaderContent::Stored("<p>Rain walked across the roof.</p>".to_string()),
            false,
        )
        .into_string();
        assert!(html.contains("Rain walked across the roof."));
        assert!(html.contains("data-theme=\"night\""));
        assert!(html.contains("part 47"));
        assert!(html.contains("8,102 words"));
        assert!(html.contains("Open at the source"));
        assert_eq!(html.matches("<h1").count(), 1);
        assert!(!html.contains("style=\""), "{html}");
        assert!(html.contains("csrf-token\" content=\"tok\"") || html.contains("csrf-token"));
    }

    #[test]
    fn an_unstored_chapter_shows_the_fetching_state() {
        let mut chapter = vm();
        chapter.has_content = false;
        let html =
            reader_page(ThemePref::Auto, "", &chapter, ReaderContent::Fetching, true).into_string();
        assert!(html.contains("Fetching the chapter"));
        assert!(html.contains("data-fetch-state=\"pending\""));
    }

    /// The island re-renders nothing the server owns except the prose; the
    /// payload and the TS interface have to agree, though. This holds the
    /// two lists together in both directions.
    #[test]
    fn the_island_declares_exactly_what_the_payload_carries() {
        fn fields(source: &str, interface: &str) -> Vec<String> {
            let open = format!("interface {interface} {{");
            let Some((_, body)) = source.split_once(&open) else {
                return Vec::new();
            };
            let body = body.split_once('}').map_or("", |(body, _)| body);
            let mut names: Vec<String> = body
                .lines()
                .map(str::trim)
                .filter(|line| {
                    !line.is_empty()
                        && !line.starts_with("/**")
                        && !line.starts_with('*')
                        && !line.starts_with("//")
                })
                .map(|line| {
                    line.split_once(':')
                        .map_or(line, |(name, _)| name)
                        .trim_end_matches('?')
                        .to_string()
                })
                .collect();
            names.sort();
            names
        }

        fn keys(payload: &serde_json::Value, path: &str) -> Vec<String> {
            let mut keys: Vec<String> = payload
                .pointer(path)
                .and_then(serde_json::Value::as_object)
                .map_or_else(Vec::new, |object| object.keys().cloned().collect());
            keys.sort();
            keys
        }

        let source = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../ui/src/islands/reader.tsx"
        ))
        .unwrap_or_default();

        let payload: serde_json::Value =
            serde_json::from_str(&vm().island_json(true)).unwrap_or_default();
        assert_eq!(
            fields(&source, "ReaderData"),
            keys(&payload, ""),
            "ReaderData at the root (an empty side means it is gone)"
        );
        assert_eq!(fields(&source, "ChapterData"), keys(&payload, "/chapter"));
        assert_eq!(fields(&source, "Endpoints"), keys(&payload, "/endpoints"));
        assert_eq!(
            fields(&source, "NeighbourData"),
            keys(&payload, "/chapter/prev")
        );
        assert_eq!(
            fields(&source, "ProseImageData"),
            keys(&payload, "/chapter/images/0")
        );
    }
}
