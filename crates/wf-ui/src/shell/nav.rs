//! Primary navigation: the 220px desktop rail and the phone bottom bar —
//! the same five destinations, one source of truth. Navigation reads as
//! navigation: plain text links, current in blue.

use maud::{Markup, html};

use crate::SITE_NAME;
use crate::components::Button;
use crate::theme::ThemePref;

/// The five primary destinations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavItem {
    Inbox,
    Library,
    Discover,
    Sync,
    Admin,
}

impl NavItem {
    /// Destination path.
    #[must_use]
    pub const fn href(self) -> &'static str {
        match self {
            NavItem::Inbox => "/inbox",
            NavItem::Library => "/library",
            NavItem::Discover => "/discover",
            NavItem::Sync => "/sync",
            NavItem::Admin => "/admin",
        }
    }

    /// Human label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            NavItem::Inbox => "Inbox",
            NavItem::Library => "Library",
            NavItem::Discover => "Discover",
            NavItem::Sync => "Sync",
            NavItem::Admin => "Admin",
        }
    }
}

const NAV_ORDER: [NavItem; 5] = [
    NavItem::Inbox,
    NavItem::Library,
    NavItem::Discover,
    NavItem::Sync,
    NavItem::Admin,
];

/// Counts the rail and bottom bar render.
///
/// `None` on a page rendered before the count was taken: the rail then
/// holds a dash in place of the figure and the bottom bar carries no
/// badge. Neither claims an empty inbox it does not know about.
#[derive(Debug, Clone, Copy, Default)]
pub struct NavCounts {
    /// Unread chapters in the inbox.
    pub inbox_unread: Option<u32>,
}

/// The wordmark, set in Archivo Black.
#[must_use]
pub fn wordmark() -> Markup {
    html! {
        div.rail__wordmark { (SITE_NAME) }
    }
}

/// The rendition control: Auto, Night, Day — `aria-pressed` marks the active
/// choice and the island runtime updates it live on click.
#[must_use]
pub fn theme_control(pref: ThemePref) -> Markup {
    let pressed = |choice: &str| -> bool {
        match pref {
            ThemePref::Auto => choice == "auto",
            ThemePref::Fixed(theme) => choice == theme.as_str(),
        }
    };
    html! {
        div.theme-row {
            span.theme-row__label { "Theme" }
            (Button::quiet("Auto").size(crate::components::ButtonSize::Sm)
                .theme_choice("auto").pressed(pressed("auto")))
            (Button::quiet("Night").size(crate::components::ButtonSize::Sm)
                .theme_choice("night").pressed(pressed("night")))
            (Button::quiet("Day").size(crate::components::ButtonSize::Sm)
                .theme_choice("day").pressed(pressed("day")))
        }
    }
}

/// Desktop rail: wordmark, destinations, then the unread count and the
/// rendition control at the foot.
#[must_use]
pub fn rail(active: Option<NavItem>, counts: NavCounts, theme: ThemePref) -> Markup {
    let pending = counts.inbox_unread.is_none();
    html! {
        aside.rail aria-label="Primary" {
            (wordmark())
            nav.rail__nav aria-label="Sections" {
                @for item in NAV_ORDER {
                    a.navitem href=(item.href())
                        aria-current=[(Some(item) == active).then_some("page")]
                    {
                        (item.label())
                    }
                }
            }
            div.rail__foot {
                span.rail__unread data-rail-unread data-rail-pending[pending]
                    aria-busy=[pending.then_some("true")]
                {
                    @match counts.inbox_unread {
                        Some(unread) => { (format!("{unread} unread")) }
                        None => { "— unread" }
                    }
                }
                (theme_control(theme))
            }
        }
    }
}

/// Phone bottom bar.
#[must_use]
pub fn bottombar(active: Option<NavItem>, counts: NavCounts) -> Markup {
    html! {
        nav.bottombar aria-label="Primary" {
            @for item in NAV_ORDER {
                a.bottombar__item href=(item.href())
                    aria-current=[(Some(item) == active).then_some("page")]
                {
                    (item.label())
                    @if item == NavItem::Inbox
                        && let Some(unread) = counts.inbox_unread
                        && unread > 0
                    {
                        span.bottombar__count data-rail-unread { (unread) }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rail_marks_current_and_counts() {
        let html = rail(
            Some(NavItem::Inbox),
            NavCounts {
                inbox_unread: Some(20),
            },
            ThemePref::Auto,
        )
        .into_string();
        assert!(html.contains("class=\"rail\""));
        assert!(html.contains("aria-current=\"page\""));
        assert!(html.contains("20 unread"));
        assert!(html.contains("data-theme-choice=\"night\""));
        assert!(html.contains("data-theme-choice=\"day\""));
        assert!(html.contains("data-theme-choice=\"auto\""));
        assert!(!html.contains("<svg"), "navigation is text-only: {html}");
        assert!(!html.contains("aria-busy"), "counted: {html}");
    }

    #[test]
    fn bottombar_shows_five_destinations() {
        let html = bottombar(
            None,
            NavCounts {
                inbox_unread: Some(0),
            },
        )
        .into_string();
        for item in NAV_ORDER {
            assert!(html.contains(item.href()), "missing {}", item.href());
        }
        assert!(!html.contains("bottombar__count"), "no count when zero");
    }

    /// A page rendered before the count was taken holds a dash at the rail's
    /// foot and no badge on the bar: never a zero that says the inbox is empty.
    #[test]
    fn an_uncounted_inbox_holds_a_dash_and_no_badge() {
        let rail_html =
            rail(Some(NavItem::Inbox), NavCounts::default(), ThemePref::Auto).into_string();
        assert!(rail_html.contains("— unread"), "{rail_html}");
        assert!(rail_html.contains("aria-busy=\"true\""), "{rail_html}");
        assert!(rail_html.contains("data-rail-pending"), "{rail_html}");
        assert!(!rail_html.contains("0 unread"), "{rail_html}");

        let bar_html = bottombar(Some(NavItem::Inbox), NavCounts::default()).into_string();
        assert!(!bar_html.contains("bottombar__count"), "{bar_html}");
        assert!(!bar_html.contains("data-rail-unread"), "{bar_html}");
    }

    #[test]
    fn theme_control_pressed_follows_pref() {
        let html = theme_control(ThemePref::Fixed(crate::theme::Theme::Day)).into_string();
        for chunk in html.split("<button").skip(1) {
            let pressed_true = chunk.contains("aria-pressed=\"true\"");
            if chunk.contains("data-theme-choice=\"day\"") {
                assert!(pressed_true, "day must be pressed: {chunk}");
            } else if chunk.contains("data-theme-choice=") {
                assert!(!pressed_true, "only day is pressed: {chunk}");
            }
        }
    }
}
