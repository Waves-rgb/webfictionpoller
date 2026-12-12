//! The full application shell: `<head>`, desktop rail, mobile bottom bar,
//! account menu, toast region and the content column.

use maud::{DOCTYPE, Markup, html};

use crate::SITE_NAME;
use crate::assets;
use crate::components::toast_region;
use crate::shell::nav::{NavCounts, NavItem, account_menu, bottombar, rail};
use crate::theme::ThemePref;

/// How wide the content column may get, per page type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PageWidth {
    /// Forms, settings.
    Narrow,
    /// Default listing pages.
    #[default]
    Regular,
    /// Dense admin tables.
    Wide,
}

impl PageWidth {
    const CLASS: fn(Self) -> &'static str = |w| match w {
        PageWidth::Narrow => "page--narrow",
        PageWidth::Regular => "",
        PageWidth::Wide => "page--wide",
    };
}

/// The signed-in identity for the account menu.
#[derive(Debug, Clone, Copy)]
pub struct User<'a> {
    pub name: &'a str,
    pub is_admin: bool,
}

/// Everything the shell needs from the route handler.
#[derive(Debug, Clone)]
pub struct Shell<'a> {
    /// Page title (also `<og:title>`); use [`page_title`] to compose.
    pub title: &'a str,
    /// Highlighted nav destination; `None` on pages outside the primary nav.
    pub active: Option<NavItem>,
    /// Theme preference from the `wf_theme` cookie.
    pub theme: ThemePref,
    /// Signed-in user, if any.
    pub user: Option<User<'a>>,
    /// Badge counts for the nav.
    pub counts: NavCounts,
    /// CSRF token for `<meta name="csrf-token">`.
    pub csrf: &'a str,
    /// Content column width.
    pub width: PageWidth,
    /// Page content.
    pub content: Markup,
    /// Extra script bundle logical names (e.g. `["demo.js"]` on the
    /// styleguide).
    pub extra_scripts: &'a [&'a str],
}

impl<'a> Shell<'a> {
    /// Minimal shell: title, active nav, user, content — everything else
    /// defaulted.
    #[must_use]
    pub fn basic(
        title: &'a str,
        active: Option<NavItem>,
        user: Option<User<'a>>,
        content: Markup,
    ) -> Self {
        Self {
            title,
            active,
            theme: ThemePref::Auto,
            user,
            counts: NavCounts::default(),
            csrf: "",
            width: PageWidth::default(),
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

/// Renders the complete page.
#[must_use]
pub fn layout(shell: Shell<'_>) -> Markup {
    let Shell {
        title,
        active,
        theme,
        user,
        counts,
        csrf,
        width,
        content,
        extra_scripts,
    } = shell;
    let title = page_title(title);
    html! {
        (DOCTYPE)
        html lang="en" data-theme=[theme.data_theme_attr()] {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                title { (title) }
                meta name="description" content="Track and read web fiction and comics.";
                meta name="csrf-token" content=(csrf);
                meta name="theme-color" content=(theme.resolved_for_chrome().chrome_color());
                meta property="og:site_name" content=(SITE_NAME);
                meta property="og:title" content=(title);
                meta property="og:type" content="website";
                link rel="icon" href="/assets/icons/favicon.svg" type="image/svg+xml";
                link rel="manifest" href="/assets/manifest.webmanifest";
                (asset_preloads())
                (asset_scripts(extra_scripts))
            }
            body {
                a.skip-link href="#main" { "Skip to content" }
                div.app-shell data-shell data-rail="expanded" {
                    (rail(active, counts))
                    div.main-col {
                        header.topbar {
                            span.topbar__title { (title) }
                            span.topbar__spacer {}
                            (account_menu(user.as_ref()))
                        }
                        main id="main" {
                            div class=(format!("page {}", PageWidth::CLASS(width))) {
                                (content)
                            }
                        }
                    }
                }
                (bottombar(active, counts))
                (toast_region())
            }
        }
    }
}

/// Preloads the stylesheet, runtime script and the two fonts.
#[must_use]
fn asset_preloads() -> Markup {
    let css = assets::css_url();
    let js = assets::js_url();
    html! {
        link rel="stylesheet" href=(css) integrity=[assets::css_integrity()] crossorigin="anonymous";
        link rel="preload" href=(js) as="script" crossorigin="anonymous";
        link rel="preload" href=(assets::asset_url("fonts/inter-var-latin.woff2").unwrap_or_default())
            as="font" type="font/woff2" crossorigin;
        link rel="preload" href=(assets::asset_url("fonts/literata-var-latin.woff2").unwrap_or_default())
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
