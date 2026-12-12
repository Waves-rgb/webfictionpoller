//! Chrome-less reading shell: a slim top progress bar, the article column in
//! Literata, and nothing else — no rail, no top bar, no bottom bar.

use maud::{DOCTYPE, Markup, html};

use crate::assets;
use crate::components::rows::Progress;
use crate::components::toast_region;
use crate::theme::ThemePref;

/// Everything the reader needs.
#[derive(Debug, Clone)]
pub struct ReaderShell<'a> {
    /// Chapter title (document `<title>` too).
    pub chapter_title: &'a str,
    /// Work title shown in the progress meta.
    pub work_title: &'a str,
    /// Position in the chapter, 0.0…1.0 (server-rendered initial; the
    /// island updates it live).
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
                link rel="preload" href=(assets::asset_url("fonts/literata-var-latin.woff2").unwrap_or_default())
                    as="font" type="font/woff2" crossorigin;
                script defer src=(assets::js_url()) integrity=[assets::js_integrity()] {}
            }
            body {
                (Progress::reader(progress))
                header.reader-top style="position:fixed;top:10px;left:0;right:0;z-index:49;display:flex;align-items:center;gap:6px;padding:0 14px;pointer-events:none" {
                    a.icon-btn.icon-btn--bordered href=(exit_href)
                        aria-label=(format!("Back to {work_title}"))
                        data-tip="Back" style="pointer-events:auto" {
                        (crate::icons::Icon::ChevronLeft.svg())
                    }
                    span.topbar__title style="font-size:var(--text-13);color:var(--fg-muted);pointer-events:none" {
                        (work_title)
                    }
                    span style="flex:1" {}
                    @if let Some(prev) = prev_href {
                        a.icon-btn.icon-btn--bordered href=(prev) aria-label="Previous chapter" data-tip="Previous" style="pointer-events:auto" {
                            (crate::icons::Icon::ChevronsLeft.svg())
                        }
                    }
                    @if let Some(next) = next_href {
                        a.icon-btn.icon-btn--bordered href=(next) aria-label="Next chapter" data-tip="Next" style="pointer-events:auto" {
                            (crate::icons::Icon::ChevronRight.svg())
                        }
                    }
                }
                article.reader-body {
                    h1 style="font-size:1.35rem;line-height:1.4;margin:0 0 1.2em;letter-spacing:-0.01em" {
                        (chapter_title)
                    }
                    div.prose-reading {
                        (content)
                    }
                    nav.reader-end aria-label="Chapter navigation"
                        style="display:flex;justify-content:space-between;gap:10px;margin-top:3em;padding-top:1.5em;border-top:1px solid var(--line)"
                    {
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
                (toast_region())
            }
        }
    }
}
