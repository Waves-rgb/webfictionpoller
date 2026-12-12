//! Chrome-less reading shell: the article column in Archivo and nothing
//! else — no rail, no bottom bar, no masthead. A thin plate-coloured
//! progress bar and a floating control strip. Kept at a basic level in this
//! wave; the readers are built later.

use maud::{DOCTYPE, Markup, html};

use crate::assets;
use crate::components::toast_region;
use crate::glyphs::Glyph;
use crate::theme::ThemePref;

/// Everything the reader needs.
#[derive(Debug, Clone)]
pub struct ReaderShell<'a> {
    /// Chapter title (document `<title>` too).
    pub chapter_title: &'a str,
    /// Work title shown in the control strip.
    pub work_title: &'a str,
    /// Position in the chapter, 0.0…1.0 (shown as text by the controls).
    pub progress: f32,
    /// Previous/next chapter hrefs; `None` hides the control.
    pub prev_href: Option<&'a str>,
    pub next_href: Option<&'a str>,
    /// Exit route (work page).
    pub exit_href: &'a str,
    /// Theme preference.
    pub theme: ThemePref,
    /// Sanitised chapter HTML, wrapped by the caller in `.prose-reading`.
    pub content: Markup,
}

/// Renders the reading page.
#[must_use]
pub fn reader_layout(shell: ReaderShell<'_>) -> Markup {
    let ReaderShell {
        chapter_title,
        work_title,
        progress,
        prev_href,
        next_href,
        exit_href,
        theme,
        content,
    } = shell;
    let title = format!("{chapter_title} · {work_title}");
    let pct = format!("{:.0}%", progress * 100.0);
    html! {
        (DOCTYPE)
        html lang="en" data-theme=[theme.data_theme_attr()] {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                title { (title) }
                meta name="description" content=(format!("Read {chapter_title} — {work_title}"));
                meta name="csrf-token" content="";
                meta name="theme-color" content=(theme.resolved_for_chrome().chrome_color());
                meta property="og:type" content="article";
                link rel="icon" href="/assets/icons/favicon.svg" type="image/svg+xml";
                link rel="stylesheet" href=(assets::css_url()) integrity=[assets::css_integrity()] crossorigin="anonymous";
                link rel="preload" href=(assets::js_url()) as="script" crossorigin="anonymous";
                link rel="preload" href=(assets::asset_url("fonts/archivo-var-latin.woff2").unwrap_or_default())
                    as="font" type="font/woff2" crossorigin;
                script defer src=(assets::js_url()) integrity=[assets::js_integrity()] {}
            }
            body {
                div.reader-root {
                    header.reader-top {
                        a.icon-btn.icon-btn--boxed href=(exit_href)
                            aria-label=(format!("Back to {work_title}"))
                            data-dialog-close-none="true"
                        {
                            (Glyph::ChevronLeft)
                        }
                        span.reader-top__title { (work_title) }
                        span.reader-top__spacer {}
                        span.reader-top__title { (pct) }
                        @if let Some(prev) = prev_href {
                            a.icon-btn.icon-btn--boxed href=(prev) aria-label="Previous chapter" {
                                (Glyph::ChevronLeft)
                            }
                        }
                        @if let Some(next) = next_href {
                            a.icon-btn.icon-btn--boxed href=(next) aria-label="Next chapter" {
                                (Glyph::ChevronRight)
                            }
                        }
                    }
                    article.reader-body {
                        h1 { (chapter_title) }
                        div.prose-reading {
                            (content)
                        }
                        nav.reader-end aria-label="Chapter navigation" {
                            @if let Some(prev) = prev_href {
                                a.btn.btn--secondary href=(prev) { "Previous" }
                            } @else {
                                span {}
                            }
                            @if let Some(next) = next_href {
                                a.btn.btn--primary href=(next) { "Next chapter" }
                            } @else {
                                a.btn.btn--secondary href=(exit_href) { "Back to work" }
                            }
                        }
                    }
                }
                (toast_region())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reader_page_is_csp_clean() {
        let html = reader_layout(ReaderShell {
            chapter_title: "9.4 — Interlude",
            work_title: "Sentinel",
            progress: 0.34,
            prev_href: Some("/reader-demo"),
            next_href: None,
            exit_href: "/inbox",
            theme: ThemePref::Auto,
            content: html! { p { "Rain walked across the roof." } },
        })
        .into_string();
        assert!(html.contains("reader-body"));
        assert!(html.contains("prose-reading"));
        assert!(html.contains("aria-label=\"Back to Sentinel\""));
        assert!(html.contains("34%"));
        assert!(
            !html.contains("style=\""),
            "no inline style attributes: {html}"
        );
    }
}
