//! Chrome-less comic shell: the vertical strip (or the paged view) of one
//! chapter's pages, an ink progress bar, a floating control strip and the
//! comic settings dialog. The server renders every page it knows — image
//! boxes with their dimensions reserved, and for a page not downloaded a
//! kept box that says so at its head — and the `comic` island owns
//! the behaviours: mode, zoom, paging, preloading, progress, fetching the
//! pages that are missing.

use maud::{DOCTYPE, Markup, html};

use crate::assets;
use crate::components::{Dialog, island_data, toast_region};
use crate::glyphs::Glyph;
use crate::shell::reader::setting_row;
use crate::theme::ThemePref;

/// One comic page as the shell renders it: its index, and either the
/// stored image (`/img/{key}` with its pixel dimensions, so the box is
/// reserved before the bytes arrive) or nothing — a placeholder of the
/// same intent.
#[derive(Debug, Clone)]
pub struct ComicPageView {
    /// Zero-based position.
    pub index: usize,
    /// The stored image: href, width, height. `None` when the page is not
    /// downloaded (or its dimensions are unknown).
    pub image: Option<(String, u32, u32)>,
}

impl ComicPageView {
    /// The figure for this page. The chapter's current page (per the
    /// server's guess from the stored fraction) is marked, so paged mode
    /// opens on it even before the island runs.
    #[must_use]
    pub fn render(&self, open_page: usize) -> Markup {
        let current = self.index == open_page;
        html! {
            figure.comic-page
                class=(if current { "comic-page comic-page--current" } else { "comic-page" })
                data-page=(self.index)
                aria-label=(format!("Page {}", self.index + 1))
            {
                @if let Some((href, width, height)) = &self.image {
                    img src=(href) width=(width) height=(height)
                        alt=(format!("Page {}", self.index + 1))
                        loading="lazy" decoding="async";
                } @else {
                    // The page's box, kept: it says so at its head, and the
                    // way to fetch it sits in reach. The button is inert
                    // until the island raises the strip's fetch line.
                    div.comic-page__slot {
                        span.comic-page__slot-no { (format!("Page {}", self.index + 1)) }
                        span.comic-page__slot-text { "Not downloaded yet." }
                        button.btn.btn--secondary.btn--sm type="button"
                            data-comic-fetch disabled;
                    }
                }
            }
        }
    }
}

/// Everything the comic reader needs.
#[derive(Debug, Clone)]
pub struct ComicShell<'a> {
    /// Chapter title (document `<title>` too).
    pub chapter_title: &'a str,
    /// Work title shown in the control strip.
    pub work_title: &'a str,
    /// Where the work lives (`/works/{id}`): the way out.
    pub exit_href: &'a str,
    /// Reading position, 0.0…1.0.
    pub progress: f64,
    /// Whether the chapter is already marked read.
    pub read: bool,
    /// Previous/next chapter hrefs; `None` hides the control.
    pub prev_href: Option<&'a str>,
    pub next_href: Option<&'a str>,
    /// The chapter at the source; `None` hides the link.
    pub source_href: Option<&'a str>,
    /// The pages, in order, with what is known about each.
    pub pages: &'a [ComicPageView],
    /// The position the reader opens at (page index, 0-based), derived
    /// from the stored fraction.
    pub open_page: usize,
    /// Theme preference.
    pub theme: ThemePref,
    /// The session's CSRF token, for the page's `<meta name="csrf-token">`.
    pub csrf: &'a str,
    /// The island's JSON payload (see `pages::comic`).
    pub island_json: &'a str,
}

/// Renders the comic page.
#[must_use]
#[allow(clippy::too_many_lines)] // one screen, one markup tree
pub fn comic_layout(shell: &ComicShell<'_>) -> Markup {
    let ComicShell {
        chapter_title,
        work_title,
        exit_href,
        progress,
        read,
        prev_href,
        next_href,
        source_href,
        pages,
        open_page,
        theme,
        csrf,
        island_json,
    } = shell;
    let title = format!("{chapter_title} · {work_title}");
    let pct = format!("{:.0}", progress.clamp(0.0, 1.0) * 100.0);
    let total = pages.len();
    html! {
        (DOCTYPE)
        html lang="en" data-theme=[theme.data_theme_attr()] {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                title { (title) }
                meta name="description" content=(format!("Read {chapter_title} — {work_title}"));
                meta name="csrf-token" content=(csrf);
                meta name="theme-color" content=(theme.resolved_for_chrome().chrome_color());
                meta property="og:type" content="article";
                link rel="icon" href="/assets/icons/favicon.svg" type="image/svg+xml";
                link rel="stylesheet" href=(assets::css_url()) integrity=[assets::css_integrity()] crossorigin="anonymous";
                link rel="preload" href=(assets::js_url()) as="script" crossorigin="anonymous";
                script defer src=(assets::js_url()) integrity=[assets::js_integrity()] {}
                @if let Some(url) = assets::asset_url("demo.js") {
                    script defer src=(url) {}
                }
            }
            body {
                div.reader-root.comic-root data-cmode="v" data-czoom="w"
                    data-rsize="m" data-rlead="m" data-rmeasure="m" data-rspace="m" data-rtheme="auto"
                {
                    div.reader-bar role="progressbar" aria-label="Position in the chapter"
                        aria-valuemin="0" aria-valuemax="100" aria-valuenow=(pct)
                    {
                        div.reader-bar__fill {}
                    }
                    header.reader-top {
                        a.icon-btn.icon-btn--boxed href=(exit_href)
                            aria-label=(format!("Back to {work_title}"))
                        {
                            (Glyph::ChevronLeft)
                        }
                        span.reader-top__title { (work_title) }
                        span.reader-top__spacer {}
                        span.reader-top__pct data-comic-pos { (format!("{} / {total}", open_page + 1)) }
                        @if let Some(prev) = prev_href {
                            a.icon-btn.icon-btn--boxed href=(prev) aria-label="Previous chapter (arrow left)" {
                                (Glyph::ChevronLeft)
                            }
                        }
                        @if let Some(next) = next_href {
                            a.icon-btn.icon-btn--boxed href=(next) aria-label="Next chapter (arrow right)" {
                                (Glyph::ChevronRight)
                            }
                        }
                        button.btn.btn--quiet.btn--sm.reader-top__settings type="button"
                            data-dialog-open="comic-settings" aria-haspopup="dialog"
                        {
                            "Aa"
                        }
                    }
                    main.reader-main {
                        article.comic-body {
                            h1.comic-body__title { (chapter_title) }
                            p.reader-meta {
                                @if let Some(source) = source_href {
                                    a.reader-meta__source href=(source)
                                        target="_blank" rel="noopener noreferrer"
                                        aria-label="Open at the source (opens the source site in a new tab)"
                                    {
                                        "Open at the source"
                                    }
                                }
                            }
                            (island_data("comic", island_json))
                            div.comic-strip id="comic-strip" data-island-target="comic" {
                                @for page in pages.iter() {
                                    (page.render(*open_page))
                                }
                                @if pages.is_empty() {
                                    div.comic-empty role="status" {
                                        p.comic-empty__title { "No pages of this part are known yet." }
                                        p.comic-empty__hint {
                                            "The page list is fetched from the source; try again shortly."
                                        }
                                    }
                                }
                            }
                            nav.reader-end aria-label="Chapter navigation" {
                                p.reader-end__note id="comic-end-note" role="status" {
                                    "Reading alone never marks a part read; the button below does, with undo."
                                }
                                div.reader-end__actions {
                                    @if let Some(prev) = prev_href {
                                        a.btn.btn--secondary href=(prev) { "Previous" }
                                    } @else {
                                        span {}
                                    }
                                    @if *read {
                                        button.btn.btn--quiet type="button" data-comic-action="mark-unread" {
                                            "Mark unread"
                                        }
                                    } @else {
                                        button.btn.btn--secondary type="button" data-comic-action="mark-read" {
                                            "Mark read"
                                        }
                                    }
                                    @if let Some(next) = next_href {
                                        a.btn.btn--primary href=(next) { "Next chapter" }
                                    } @else {
                                        a.btn.btn--secondary href=(exit_href) { "Back to work" }
                                    }
                                }
                            }
                        }
                    }
                    (comic_settings_dialog())
                }
                (toast_region())
            }
        }
    }
}

/// The comic settings dialog: mode and zoom, kept per browser like the
/// text reader's typographic settings.
#[must_use]
fn comic_settings_dialog() -> Markup {
    html! {
        (Dialog::new(
            "comic-settings",
            "Comic settings",
            html! {
                (setting_row(
                    "Mode",
                    "cmode",
                    &[("v", "Vertical"), ("p", "Paged — left to right"), ("r", "Paged — right to left")],
                    "v",
                ))
                (setting_row(
                    "Zoom",
                    "czoom",
                    &[("w", "Fit width"), ("h", "Fit height"), ("o", "Original size")],
                    "w",
                ))
                p.rsetting__hint {
                    "Settings stay in this browser. Your place in the chapter always comes back."
                }
            },
        )
        .footer(html! {
            button.btn.btn--secondary value="cancel" { "Cancel" }
            button.btn.btn--primary type="submit" value="done" { "Done" }
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pages() -> Vec<ComicPageView> {
        vec![
            ComicPageView {
                index: 0,
                image: Some(("/img/aa".into(), 800, 1200)),
            },
            ComicPageView {
                index: 1,
                image: Some(("/img/bb".into(), 800, 1200)),
            },
            ComicPageView {
                index: 2,
                image: Some(("/img/cc".into(), 800, 1200)),
            },
            ComicPageView {
                index: 3,
                image: None,
            },
        ]
    }

    fn shell<'a>(pages: &'a [ComicPageView], json: &'a str) -> ComicShell<'a> {
        ComicShell {
            chapter_title: "Chapter 12",
            work_title: "Kaiju No. 8",
            exit_href: "/works/3",
            progress: 0.25,
            read: false,
            prev_href: None,
            next_href: Some("/comic/9"),
            source_href: Some("https://mangadex.org/chapter/1"),
            pages,
            open_page: 1,
            theme: ThemePref::Auto,
            csrf: "tok",
            island_json: json,
        }
    }

    #[test]
    fn comic_page_is_csp_clean_and_complete() {
        let list = pages();
        let html = comic_layout(&shell(&list, r#"{"preview":true}"#)).into_string();
        assert!(html.contains("comic-strip"));
        assert!(html.contains("data-island=\"comic\""));
        assert!(html.contains("2 / 4"), "the open page is stated");
        assert!(html.contains("src=\"/img/aa\""));
        assert!(html.contains("width=\"800\" height=\"1200\""));
        assert!(html.contains("Not downloaded yet."), "{html}");
        // The missing page's way in is there, and inert until the island runs.
        assert!(html.contains("data-comic-fetch disabled"), "{html}");
        assert!(!html.contains("style=\""), "no inline styles: {html}");
        assert!(html.contains("data-comic-action=\"mark-read\""));
        assert_eq!(html.matches("<h1").count(), 1);
        assert!(html.contains("never marks a part read"));
    }

    /// The current page is marked server-side, so paged mode opens on it
    /// before any script runs.
    #[test]
    fn the_open_page_is_marked() {
        let list = pages();
        let html = comic_layout(&shell(&list, "{}")).into_string();
        assert!(html.contains("comic-page--current"));
        let marked = html.matches("comic-page--current").count();
        assert_eq!(marked, 1, "{html}");
    }

    #[test]
    fn an_empty_chapter_says_so() {
        let html = comic_layout(&shell(&[], "{}")).into_string();
        assert!(html.contains("No pages of this part are known yet."));
    }

    #[test]
    fn settings_offer_mode_and_zoom() {
        let list = pages();
        let html = comic_layout(&shell(&list, "{}")).into_string();
        assert!(html.contains("data-setting=\"cmode\""));
        assert!(html.contains("data-setting=\"czoom\""));
        assert!(html.contains("Paged — right to left"));
        assert_eq!(html.matches("aria-pressed=\"true\"").count(), 2, "{html}");
    }

    #[test]
    fn an_already_read_chapter_offers_its_undo() {
        let list = pages();
        let mut s = shell(&list, "{}");
        s.read = true;
        let html = comic_layout(&s).into_string();
        assert!(html.contains("Mark unread"));
        assert!(!html.contains("data-comic-action=\"mark-read\""));
    }
}
