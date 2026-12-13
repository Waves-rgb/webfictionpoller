//! The comic reader at `/comic/{chapter_id}`: the view-model the page and
//! its island share, and the composition of the strip around the shell.
//! Progress restores as a page position in paged mode and a scroll
//! fraction in vertical mode — the fraction the store holds decides where
//! the reader opens, server-side, before any script runs.

use maud::Markup;
use serde::Serialize;

use crate::shell::{ComicPageView, ComicShell, comic_layout};
use crate::theme::ThemePref;

/// One page of the chapter's manifest, as the store knows it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ComicPageVm {
    /// Zero-based position.
    pub index: i64,
    /// The stored image href (`/img/{key}`); `None` when not downloaded.
    pub href: Option<String>,
    /// Pixel width, when known.
    pub width: Option<u32>,
    /// Pixel height, when known.
    pub height: Option<u32>,
}

/// The comic reader's view-model: one chapter, its pages and neighbours.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ComicVm {
    /// Chapter id.
    pub id: i64,
    /// Chapter title.
    pub title: String,
    /// Work title.
    pub work: String,
    /// Work page (`/works/{id}`) — the way out.
    pub work_href: String,
    /// The part number as the serial numbers it.
    pub part: Option<String>,
    /// Reading position, 0.0…1.0, as the store holds it.
    pub progress: f64,
    /// Whether the chapter is already marked read.
    pub read: bool,
    /// The chapter at the source.
    pub source_href: Option<String>,
    pub prev: Option<crate::pages::reader::Neighbour>,
    pub next: Option<crate::pages::reader::Neighbour>,
    /// The pages, in order.
    pub pages: Vec<ComicPageVm>,
    /// The page count the chapter row reports, when larger than the
    /// manifest (pages still being listed).
    pub known_pages: Option<u64>,
}

impl ComicVm {
    /// Where the reader opens: in paged terms, the page the stored
    /// fraction names. A fraction of the last page never opens past it.
    #[must_use]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // clamped to 0..=total-1
    pub fn open_page(&self) -> usize {
        let total = self.page_total().max(1);
        let total_f = f64::from(u32::try_from(total).unwrap_or(u32::MAX));
        let position = (self.progress.clamp(0.0, 1.0) * total_f).round();
        let index = (position as i64).saturating_sub(1);
        usize::try_from(index).unwrap_or(0).min(total - 1)
    }

    /// The page count the reader stands for: the manifest's length, or the
    /// chapter's own (larger) figure while pages are still listed.
    #[must_use]
    pub fn page_total(&self) -> usize {
        let listed = self.pages.len();
        let known = self
            .known_pages
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(0);
        listed.max(known)
    }

    /// How many pages exist only as placeholders.
    #[must_use]
    pub fn missing(&self) -> usize {
        self.pages.iter().filter(|p| p.href.is_none()).count()
    }

    /// Serialises the view-model for the island. `preview` names demo
    /// endpoints; the application names its own routes and the API's.
    #[must_use]
    pub fn island_json(&self, preview: bool) -> String {
        let id = self.id;
        let endpoints = if preview {
            serde_json::json!({
                "pages": format!("/api/demo/pages?id={id}"),
                "progress": "/api/demo/confirm",
                "read": "/api/demo/confirm",
                "unread": "/api/demo/confirm",
                "fetch": "/api/demo/confirm",
            })
        } else {
            serde_json::json!({
                "pages": format!("/api/v2/chapters/{id}/pages"),
                "progress": format!("/api/v2/chapters/{id}/progress"),
                "read": format!("/api/v2/chapters/{id}/read"),
                "unread": format!("/api/v2/chapters/{id}/unread"),
                "fetch": format!("/comic/{id}/fetch"),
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
                "progress": self.progress,
                "read": self.read,
                "sourceHref": self.source_href,
                "prev": self.prev.as_ref().map(|n| serde_json::json!({
                    "id": n.id, "title": n.title, "href": n.href,
                })),
                "next": self.next.as_ref().map(|n| serde_json::json!({
                    "id": n.id, "title": n.title, "href": n.href,
                })),
                "pages": self.pages.iter().map(|p| serde_json::json!({
                    "i": p.index,
                    "href": p.href,
                    "w": p.width,
                    "h": p.height,
                })).collect::<Vec<_>>(),
                "knownPages": self.known_pages,
            },
            "endpoints": endpoints,
        });
        payload.to_string()
    }
}

/// The full comic page around a view-model. `preview` names the demo
/// endpoints, as the Inbox's preview does.
#[must_use]
pub fn comic_page(theme: ThemePref, csrf: &str, vm: &ComicVm, preview: bool) -> Markup {
    let views: Vec<ComicPageView> = vm
        .pages
        .iter()
        .map(|p| ComicPageView {
            index: usize::try_from(p.index.max(0)).unwrap_or(0),
            image: p
                .href
                .clone()
                .zip(p.width.zip(p.height))
                .map(|(href, (width, height))| (href, width, height)),
        })
        .collect();
    let shell = ComicShell {
        chapter_title: &vm.title,
        work_title: &vm.work,
        exit_href: &vm.work_href,
        progress: vm.progress,
        read: vm.read,
        prev_href: vm.prev.as_ref().map(|n| n.href.as_str()),
        next_href: vm.next.as_ref().map(|n| n.href.as_str()),
        source_href: vm.source_href.as_deref(),
        pages: &views,
        open_page: vm.open_page(),
        theme,
        csrf,
        island_json: &vm.island_json(preview),
    };
    comic_layout(&shell)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pages::reader::Neighbour;
    use crate::theme::{Theme, ThemePref};

    fn page(index: i64, href: Option<&str>) -> ComicPageVm {
        ComicPageVm {
            index,
            href: href.map(ToOwned::to_owned),
            width: if href.is_some() { Some(800) } else { None },
            height: if href.is_some() { Some(1200) } else { None },
        }
    }

    fn vm() -> ComicVm {
        ComicVm {
            id: 900,
            title: "Chapter 48".to_string(),
            work: "Kaiju No. 8".to_string(),
            work_href: "/works/3".to_string(),
            part: Some("48".to_string()),
            progress: 0.5,
            read: false,
            source_href: Some("https://mangadex.org/chapter/1".to_string()),
            prev: Some(Neighbour {
                id: 899,
                title: "Chapter 47".to_string(),
                href: "/comic/899".to_string(),
            }),
            next: Some(Neighbour {
                id: 901,
                title: "Chapter 49".to_string(),
                href: "/comic/901".to_string(),
            }),
            pages: vec![
                page(0, Some("/img/p0")),
                page(1, Some("/img/p1")),
                page(2, Some("/img/p2")),
                page(3, Some("/img/p3")),
                page(4, None),
            ],
            known_pages: None,
        }
    }

    #[test]
    fn the_open_page_comes_from_the_stored_fraction() {
        let mut chapter = vm();
        assert_eq!(chapter.open_page(), 2, "half of five pages is page 3");
        chapter.progress = 0.0;
        assert_eq!(chapter.open_page(), 0);
        chapter.progress = 1.0;
        assert_eq!(chapter.open_page(), 4, "never past the last page");
        chapter.progress = 0.99;
        assert_eq!(chapter.open_page(), 4);
        chapter.pages.clear();
        chapter.known_pages = None;
        assert_eq!(chapter.open_page(), 0, "an empty chapter opens at the top");
    }

    #[test]
    fn known_pages_can_exceed_the_manifest() {
        let mut chapter = vm();
        assert_eq!(chapter.page_total(), 5);
        assert_eq!(chapter.missing(), 1);
        chapter.known_pages = Some(24);
        assert_eq!(chapter.page_total(), 24, "the listing is still running");
        assert_eq!(chapter.missing(), 1, "only the manifest is countable");
    }

    #[test]
    fn the_island_payload_carries_the_view_model() {
        let payload: serde_json::Value =
            serde_json::from_str(&vm().island_json(false)).unwrap_or_default();
        assert_eq!(payload["preview"], false);
        assert_eq!(payload["chapter"]["id"], 900);
        assert_eq!(payload["chapter"]["progress"], 0.5);
        assert_eq!(
            payload["chapter"]["pages"][4]["href"],
            serde_json::Value::Null
        );
        assert_eq!(payload["endpoints"]["pages"], "/api/v2/chapters/900/pages");
        assert_eq!(payload["endpoints"]["fetch"], "/comic/900/fetch");

        let demo: serde_json::Value =
            serde_json::from_str(&vm().island_json(true)).unwrap_or_default();
        assert_eq!(demo["preview"], true);
    }

    #[test]
    fn the_page_renders_the_strip_and_stays_csp_clean() {
        let html = comic_page(ThemePref::Fixed(Theme::Day), "tok", &vm(), false).into_string();
        assert!(html.contains("data-theme=\"day\""));
        assert!(html.contains("src=\"/img/p0\""));
        assert!(html.contains("Not downloaded yet."), "{html}");
        assert_eq!(html.matches("<h1").count(), 1);
        assert!(!html.contains("style=\""), "{html}");
        assert!(html.contains("3 / 5"), "the stored fraction names page 3");
    }
}
