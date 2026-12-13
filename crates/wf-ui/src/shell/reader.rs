//! Chrome-less reading shell: the article column in Archivo and nothing
//! else — no rail, no bottom bar, no masthead. An ink progress bar, a
//! floating control strip, the reading settings dialog, and the chapter
//! itself. The `reader` island takes the behaviours over (progress,
//! settings, fetch, keyboard); the server renders the complete page.
//!
//! The reading column measures 68ch at 1.0625rem/1.65 (DESIGN.md, Layout):
//! the one place measure and leading leave the newsprint grid. The
//! chapter's title is the page's only `h1`; section headings inside
//! sanitised prose sit below it, and nothing in the column out-sizes it.

use maud::{DOCTYPE, Markup, html};

use crate::assets;
use crate::components::{Dialog, island_data, toast_region};
use crate::glyphs::Glyph;
use crate::theme::ThemePref;

/// Everything the text reader needs.
#[derive(Debug, Clone)]
pub struct ReaderShell<'a> {
    /// Chapter title (document `<title>` too).
    pub chapter_title: &'a str,
    /// Work title shown in the control strip.
    pub work_title: &'a str,
    /// Where the work lives (`/works/{id}`): the way out.
    pub exit_href: &'a str,
    /// Position in the chapter, 0.0…1.0 (the bar and the percent readout).
    pub progress: f64,
    /// Whether the chapter is already marked read.
    pub read: bool,
    /// Previous/next chapter hrefs; `None` hides the control.
    pub prev_href: Option<&'a str>,
    pub next_href: Option<&'a str>,
    /// The chapter at the source; `None` hides the link.
    pub source_href: Option<&'a str>,
    /// Fact segments between the title and the prose (`part 47`,
    /// `8,102 words`), joined by spaced middots.
    pub facts: &'a [&'a str],
    /// Theme preference.
    pub theme: ThemePref,
    /// The session's CSRF token, for the page's `<meta name="csrf-token">`.
    pub csrf: &'a str,
    /// The island's JSON payload (see `pages::reader`).
    pub island_json: &'a str,
    /// Sanitised chapter HTML (or the fetching state), which the caller
    /// wraps for `.prose-reading`.
    pub content: Markup,
}

/// Renders the reading page.
#[must_use]
#[allow(clippy::too_many_lines)] // one screen, one markup tree
pub fn reader_layout(shell: ReaderShell<'_>) -> Markup {
    let ReaderShell {
        chapter_title,
        work_title,
        exit_href,
        progress,
        read,
        prev_href,
        next_href,
        source_href,
        facts,
        theme,
        csrf,
        island_json,
        content,
    } = shell;
    let title = format!("{chapter_title} · {work_title}");
    let now_pct = format!("{:.0}", progress.clamp(0.0, 1.0) * 100.0);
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
                link rel="preload" href=(assets::asset_url("fonts/archivo-var-latin.woff2").unwrap_or_default())
                    as="font" type="font/woff2" crossorigin;
                script defer src=(assets::js_url()) integrity=[assets::js_integrity()] {}
                @if let Some(url) = assets::asset_url("demo.js") {
                    script defer src=(url) {}
                }
            }
            body {
                div.reader-root data-rsize="m" data-rlead="m" data-rmeasure="m" data-rspace="m" data-rtheme="auto" {
                    div.reader-bar role="progressbar" aria-label="Position in the chapter"
                        aria-valuemin="0" aria-valuemax="100" aria-valuenow=(now_pct) {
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
                        span.reader-top__pct data-reader-pct { (format!("{now_pct}%")) }
                        @if let Some(prev) = prev_href {
                            a.icon-btn.icon-btn--boxed href=(prev) aria-label="Previous chapter (arrow left, k)" {
                                (Glyph::ChevronLeft)
                            }
                        }
                        @if let Some(next) = next_href {
                            a.icon-btn.icon-btn--boxed href=(next) aria-label="Next chapter (arrow right, j)" {
                                (Glyph::ChevronRight)
                            }
                        }
                        button.btn.btn--quiet.btn--sm.reader-top__settings type="button"
                            data-dialog-open="reader-settings" aria-haspopup="dialog"
                        {
                            "Aa"
                        }
                    }
                    main.reader-main {
                        article.reader-body {
                            h1.reader-body__title { (chapter_title) }
                            p.reader-meta {
                                @for fact in facts {
                                    span.reader-meta__fact { (fact) }
                                    span.reader-meta__sep aria-hidden="true" { "·" }
                                }
                                @if let Some(source) = source_href {
                                    a.reader-meta__source href=(source)
                                        target="_blank" rel="noopener noreferrer"
                                        aria-label="Open at the source (opens the source site in a new tab)"
                                    {
                                        "Open at the source"
                                    }
                                }
                            }
                            (island_data("reader", island_json))
                            div.prose-reading id="reader-prose" data-island-target="reader" {
                                (content)
                            }
                            nav.reader-end aria-label="Chapter navigation" {
                                p.reader-end__note id="reader-end-note" role="status" {
                                    "Reading alone never marks a part read; the button below does, with undo."
                                }
                                div.reader-end__actions {
                                    @if let Some(prev) = prev_href {
                                        a.btn.btn--secondary href=(prev) { "Previous" }
                                    } @else {
                                        span {}
                                    }
                                    @if read {
                                        button.btn.btn--quiet type="button" data-reader-action="mark-unread" {
                                            "Mark unread"
                                        }
                                    } @else {
                                        button.btn.btn--secondary type="button" data-reader-action="mark-read" {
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
                    (reading_settings_dialog())
                }
                (toast_region())
            }
        }
    }
}

/// One segmented row of the settings dialog: a label and a group of
/// choices. The server marks the designed default; the island re-syncs
/// from the browser's saved settings.
pub(crate) fn setting_row(
    label: &str,
    name: &str,
    choices: &[(&str, &str)],
    default: &str,
) -> Markup {
    html! {
        div.rsetting {
            span.rsetting__label { (label) }
            div.rsetting__choices role="group" aria-label=(label) {
                @for (value, text) in choices {
                    button.segbtn type="button"
                        data-setting=(name) data-value=(value)
                        aria-pressed=[(*value == default).then_some("true")]
                    {
                        (text)
                    }
                }
            }
        }
    }
}

/// The reading settings dialog. Choices travel as `data-setting` /
/// `data-value` pairs; the island applies them as `data-*` attributes on
/// the reader root and stores them per browser. No inline styles, no
/// inline scripts.
#[must_use]
fn reading_settings_dialog() -> Markup {
    html! {
        (Dialog::new(
            "reader-settings",
            "Reading settings",
            html! {
                div.rsetting {
                    span.rsetting__label { "Typeface" }
                    span.rsetting__value { "Archivo" }
                }
                (setting_row("Text size", "rsize", &[("s", "Small"), ("m", "Medium"), ("l", "Large")], "m"))
                (setting_row("Line height", "rlead", &[("t", "Tight"), ("m", "Medium"), ("l", "Loose")], "m"))
                (setting_row("Measure", "rmeasure", &[("n", "Narrow"), ("m", "Medium"), ("w", "Wide")], "m"))
                (setting_row("Paragraph space", "rspace", &[("t", "Tight"), ("m", "Medium"), ("l", "Loose")], "m"))
                (setting_row("Column", "rtheme", &[("auto", "Match page"), ("night", "Night"), ("day", "Day")], "auto"))
                p.rsetting__hint {
                    "Settings stay in this browser. The column keeps your place when the type changes."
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

    fn shell<'a>(chapter_title: &'a str, content: Markup, island_json: &'a str) -> ReaderShell<'a> {
        ReaderShell {
            chapter_title,
            work_title: "Sentinel",
            exit_href: "/works/7",
            progress: 0.34,
            read: false,
            prev_href: Some("/read/9"),
            next_href: Some("/read/11"),
            source_href: Some("https://example.com/chapter"),
            facts: &["part 10", "8,102 words"],
            theme: ThemePref::Auto,
            csrf: "tok",
            island_json,
            content,
        }
    }

    #[test]
    fn reader_page_is_csp_clean() {
        let html = reader_layout(shell(
            "9.4 — Interlude",
            html! { p { "Rain walked across the roof." } },
            r#"{"preview":false}"#,
        ))
        .into_string();
        assert!(html.contains("reader-body"));
        assert!(html.contains("prose-reading"));
        assert!(html.contains("aria-label=\"Back to Sentinel\""));
        assert!(html.contains("34%"));
        assert!(html.contains("data-island=\"reader\""));
        assert!(html.contains("data-reader-action=\"mark-read\""));
        assert!(
            !html.contains("style=\""),
            "no inline style attributes: {html}"
        );
        for tag in html.split("<script").skip(1) {
            let attrs = tag.split('>').next().unwrap_or("");
            let is_json = attrs.contains("type=\"application/json\"");
            let is_external = attrs.contains("src=\"");
            assert!(
                is_json || is_external,
                "script tag must be a JSON slot or external: <script{attrs}"
            );
        }
    }

    /// The chapter title is the page's only `h1` and the first heading on
    /// the page; prose sections and the dialog's own title sit below it.
    #[test]
    fn the_reading_column_has_one_heading_of_each_level_in_order() {
        let html = reader_layout(shell(
            "9.4 — Interlude",
            html! { h2 { "The crossing" } p { "Rain." } },
            "{}",
        ))
        .into_string();
        assert_eq!(html.matches("<h1").count(), 1, "{html}");
        let first_heading = html.find("<h1").unwrap_or(0);
        let first_h2 = html.find("<h2").unwrap_or(usize::MAX);
        assert!(
            first_heading < first_h2,
            "the chapter title leads; prose and dialog headings follow"
        );
        assert!(html.contains("<main"), "the column is the main landmark");
        assert!(html.contains("reader-body__title"));
    }

    #[test]
    fn an_already_read_chapter_offers_its_undo() {
        let mut s = shell("9.4", html! { p { "Rain." } }, "{}");
        s.read = true;
        let html = reader_layout(s).into_string();
        assert!(html.contains("Mark unread"));
        assert!(!html.contains("data-reader-action=\"mark-read\""));
    }

    #[test]
    fn the_progress_bar_is_ink_not_red() {
        let css =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../ui/src/app.css"))
                .unwrap_or_default();
        assert!(
            css.contains(".reader-bar__fill {\n    width: var(--reader-progress, 0%);\n    height: 100%;\n    background: var(--ink);"),
            "the bar wears ink; red is reserved for part plates"
        );
    }

    #[test]
    fn settings_offer_every_knob_with_a_default_pressed() {
        let html = reader_layout(shell("9.4", html! { p { "Rain." } }, "{}")).into_string();
        for setting in ["rsize", "rlead", "rmeasure", "rspace", "rtheme"] {
            assert!(
                html.contains(&format!("data-setting=\"{setting}\"")),
                "{setting} missing"
            );
        }
        assert_eq!(html.matches("aria-pressed=\"true\"").count(), 5, "{html}");
        assert!(html.contains("data-dialog-open=\"reader-settings\""));
        assert!(html.contains("Typeface"));
        assert!(html.contains("Archivo"));
    }

    #[test]
    fn the_end_says_what_marking_means() {
        let html = reader_layout(shell("9.4", html! { p { "Rain." } }, "{}")).into_string();
        assert!(html.contains("never marks a part read"));
    }
}
