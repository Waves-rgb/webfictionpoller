//! The application shell: `<head>`, the desktop rail, the phone bottom bar,
//! the skip link, the toast region and the content column. The masthead and
//! toolbars belong to pages; the shell stays out of the way.

use maud::{DOCTYPE, Markup, html};

use crate::SITE_NAME;
use crate::assets;
use crate::components::toast_region;
use crate::shell::nav::{NavCounts, NavItem, bottombar, rail};
use crate::theme::ThemePref;

/// Everything the shell needs from the route handler.
#[derive(Debug, Clone)]
pub struct Shell<'a> {
    /// Page title (also `<og:title>`); use [`page_title`] to compose.
    pub title: &'a str,
    /// Highlighted nav destination; `None` on pages outside the primary nav.
    pub active: Option<NavItem>,
    /// Theme preference from the `wf_theme` cookie.
    pub theme: ThemePref,
    /// Badge counts for the nav.
    pub counts: NavCounts,
    /// CSRF token for `<meta name="csrf-token">`.
    pub csrf: &'a str,
    /// Page content.
    pub content: Markup,
    /// Extra script bundle logical names (e.g. `["demo.js"]` on pages with
    /// page islands).
    pub extra_scripts: &'a [&'a str],
}

impl<'a> Shell<'a> {
    /// Minimal shell: title, active nav, content — everything else defaulted.
    #[must_use]
    pub fn basic(title: &'a str, active: Option<NavItem>, content: Markup) -> Self {
        Self {
            title,
            active,
            theme: ThemePref::Auto,
            counts: NavCounts::default(),
            csrf: "",
            content,
            extra_scripts: &[],
        }
    }
}

/// `<title>` per page: `"<page> · <site>"`.
#[must_use]
pub fn page_title(page: &str) -> String {
    format!("{page} · {SITE_NAME}")
}

/// Shared mobile/iOS PWA `<head>` tags: full-bleed viewport (`viewport-fit=cover`),
/// dynamic theme colour, iOS Home Screen standalone flags, apple-touch-icon PNG
/// (iOS ignores SVG icons) and the web app manifest.
#[must_use]
pub(crate) fn pwa_head(theme: ThemePref) -> Markup {
    html! {
        meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover";
        meta name="theme-color" content=(theme.resolved_for_chrome().chrome_color());
        meta name="apple-mobile-web-app-capable" content="yes";
        meta name="mobile-web-app-capable" content="yes";
        meta name="apple-mobile-web-app-title" content=(SITE_NAME);
        meta name="apple-mobile-web-app-status-bar-style" content="black-translucent";
        link rel="icon" href="/assets/icons/favicon.svg" type="image/svg+xml";
        link rel="apple-touch-icon" sizes="180x180" href="/assets/icons/apple-touch-icon.png";
        link rel="manifest" href="/manifest.webmanifest";
    }
}

/// Renders the complete page.
#[must_use]
pub fn layout(shell: Shell<'_>) -> Markup {
    let Shell {
        title,
        active,
        theme,
        counts,
        csrf,
        content,
        extra_scripts,
    } = shell;
    let title = page_title(title);
    html! {
        (DOCTYPE)
        html lang="en" data-theme=[theme.data_theme_attr()] {
            head {
                meta charset="utf-8";
                (pwa_head(theme))
                title { (title) }
                meta name="description" content="The current issue of everything you follow — web fiction and comics.";
                meta name="csrf-token" content=(csrf);
                meta property="og:site_name" content=(SITE_NAME);
                meta property="og:title" content=(title);
                meta property="og:type" content="website";
                (asset_preloads())
                (asset_scripts(extra_scripts))
            }
            body {
                a.skip-link href="#main" { "Skip to content" }
                div.app-shell data-shell {
                    (rail(active, counts, theme))
                    div.main-col {
                        main id="main" {
                            (content)
                        }
                    }
                }
                (bottombar(active, counts))
                (toast_region())
            }
        }
    }
}

/// Preloads the stylesheet, the runtime script and both faces of Archivo.
#[must_use]
fn asset_preloads() -> Markup {
    let css = assets::css_url();
    let js = assets::js_url();
    html! {
        link rel="stylesheet" href=(css) integrity=[assets::css_integrity()] crossorigin="anonymous";
        link rel="preload" href=(js) as="script" crossorigin="anonymous";
        link rel="preload" href=(assets::asset_url("fonts/archivo-var-latin.woff2").unwrap_or_default())
            as="font" type="font/woff2" crossorigin;
        link rel="preload" href=(assets::asset_url("fonts/archivo-black-latin.woff2").unwrap_or_default())
            as="font" type="font/woff2" crossorigin;
    }
}

/// Deferred script tags: runtime first, then extras (integrity where known).
#[must_use]
fn asset_scripts(extra: &[&str]) -> Markup {
    html! {
        script defer src=(assets::js_url()) integrity=[assets::js_integrity()] {}
        @for name in extra {
            @if let Some(url) = assets::asset_url(name) {
                script defer src=(url) {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::{FactSeg, Masthead, MastheadTotals, RowView, SourceLead};

    #[test]
    fn layout_has_shell_landmarks_and_no_inline_styles() {
        let content = html! {
            (Masthead {
                issue_no: 1,
                date_label: "Friday 11 December",
                totals: Some(MastheadTotals::default()),
            })
        };
        let html = layout(Shell {
            title: "Inbox",
            active: Some(NavItem::Inbox),
            theme: ThemePref::Fixed(crate::theme::Theme::Night),
            counts: NavCounts {
                inbox_unread: Some(3),
            },
            csrf: "tok",
            content,
            extra_scripts: &["demo.js"],
        })
        .into_string();
        assert!(html.contains("data-theme=\"night\""));
        assert!(html.contains("<main id=\"main\">"));
        assert!(html.contains("skip-link"));
        assert!(html.contains("aria-label=\"Primary\""));
        assert!(html.contains("data-island=\"toasts\""));
        assert!(html.contains("demo."));
        assert!(
            !html.contains("style=\""),
            "no inline style attributes: {html}"
        );
        assert!(html.contains("integrity="));
    }

    #[test]
    fn page_title_composes() {
        assert_eq!(page_title("Inbox"), "Inbox · webfictionpoller");
    }

    #[test]
    fn page_content_survives_the_shell() {
        let content = html! {
            (RowView {
                id: "r",
                plate: "1",
                title: "T",
                reader_href: "/read/demo",
                source_href: "https://example.com",
                lead: SourceLead::RoyalRoad,
                source_label: "Royal Road",
                facts: vec![FactSeg::Text("a".into())],
                read: false,
                pending: false,
                resume: false,
                failed: None,
            })
        };
        let html = layout(Shell::basic("X", None, content)).into_string();
        assert!(html.contains("data-row-id=\"r\""));
    }
}
