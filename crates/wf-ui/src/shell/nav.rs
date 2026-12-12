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
#[derive(Debug, Clone, Copy, Default)]
pub struct NavCounts {
    /// Unread chapters in the inbox.
    pub inbox_unread: u32,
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
                span.rail__unread data-rail-unread {
                    (format!("{} unread", counts.inbox_unread))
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
                    @if item == NavItem::Inbox && counts.inbox_unread > 0 {
                        span.bottombar__count data-rail-unread { (counts.inbox_unread) }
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
            NavCounts { inbox_unread: 20 },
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
    }

    #[test]
    fn bottombar_shows_five_destinations() {
        let html = bottombar(None, NavCounts { inbox_unread: 0 }).into_string();
        for item in NAV_ORDER {
            assert!(html.contains(item.href()), "missing {}", item.href());
        }
        assert!(!html.contains("bottombar__count"), "no count when zero");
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
