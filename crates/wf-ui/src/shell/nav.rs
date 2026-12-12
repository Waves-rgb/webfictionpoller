//! Primary navigation: desktop rail (232px, collapsible) and the mobile
//! bottom bar — same five destinations, one source of truth.

use maud::{Markup, html};

use crate::SITE_NAME;
use crate::components::{Menu, MenuItem, unread_badge};
use crate::icons::Icon;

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

    /// Rail icon.
    #[must_use]
    pub const fn icon(self) -> Icon {
        match self {
            NavItem::Inbox => Icon::Inbox,
            NavItem::Library => Icon::Library,
            NavItem::Discover => Icon::Compass,
            NavItem::Sync => Icon::Refresh,
            NavItem::Admin => Icon::Settings,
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

/// Badge data the rail and bottom bar render.
#[derive(Debug, Clone, Copy, Default)]
pub struct NavCounts {
    /// Unread chapters in the inbox.
    pub inbox_unread: u32,
    /// Sync state is degraded (dot on the Sync item).
    pub sync_attention: bool,
}

/// The wordmark.
#[must_use]
pub fn wordmark() -> Markup {
    html! {
        div.rail__wordmark {
            span.rail__wordmark-mark aria-hidden="true" {
                (Icon::BookOpen.svg())
            }
            span.rail__label { (SITE_NAME) }
        }
    }
}

/// Desktop rail with primary navigation and the collapse control.
#[must_use]
pub fn rail(active: Option<NavItem>, counts: NavCounts) -> Markup {
    html! {
        aside.rail aria-label="Primary" {
            (wordmark())
            nav style="display:flex;flex-direction:column;gap:1px" aria-label="Sections" {
                div.rail__heading { "Tracking" }
                @for item in NAV_ORDER {
                    a.rail-link href=(item.href()) aria-current=[(Some(item) == active).then_some("page")] {
                        (item.icon().svg())
                        span.rail__label { (item.label()) }
                        @if item == NavItem::Inbox && counts.inbox_unread > 0 {
                            span.rail-link__badge { (unread_badge(counts.inbox_unread)) }
                        }
                        @if item == NavItem::Sync && counts.sync_attention {
                            span.rail-link__badge {
                                span.badge.badge--warn title="Needs attention" { span.badge__dot {} "!" }
                            }
                        }
                    }
                }
            }
            div.rail__spacer {}
            button.icon-btn type="button" data-action="toggle-rail" aria-label="Collapse navigation"
                data-tip="Collapse" {
                (Icon::PanelLeft.svg())
            }
            div.rail__footer {
                span.rail__footer-text { "v0.1.0" }
            }
        }
    }
}

/// Mobile bottom tab bar.
#[must_use]
pub fn bottombar(active: Option<NavItem>, counts: NavCounts) -> Markup {
    html! {
        nav.bottombar aria-label="Primary" {
            @for item in NAV_ORDER {
                a.bottombar__item href=(item.href()) aria-current=[(Some(item) == active).then_some("page")] {
                    @if item == NavItem::Inbox && counts.inbox_unread > 0 {
                        span.bottombar__badge { (unread_badge(counts.inbox_unread)) }
                    }
                    (item.icon().svg())
                    (item.label())
                }
            }
        }
    }
}

/// Top-right account menu (shared by both breakpoints), with the theme
/// switcher inline.
#[must_use]
pub fn account_menu(user: Option<&crate::shell::User<'_>>) -> Markup {
    let name = user.map_or("Account", |u| u.name);
    let items = [
        MenuItem::new("Settings")
            .icon(Icon::Sliders)
            .href("/settings"),
        MenuItem::new("API tokens")
            .icon(Icon::Key)
            .href("/admin/tokens"),
        MenuItem::new("Import / export")
            .icon(Icon::ArrowRight)
            .href("/admin/import"),
        MenuItem::new("Log out")
            .icon(Icon::LogOut)
            .danger(true)
            .href("/logout"),
    ];
    let theme_row = html! {
        div.row style="gap:4px;padding:4px 10px 6px" {
            (theme_button(Icon::Sun, "light", "Light theme"))
            (theme_button(Icon::Moon, "dark", "Dark theme"))
            (theme_button(Icon::Feather, "sepia", "Sepia theme"))
            (theme_button(Icon::Sparkles, "oled", "OLED theme"))
            span.faint style="font-size:var(--text-xs);margin-left:2px" { "Theme" }
        }
    };
    html! {
        (Menu::icon_trigger(Icon::User, "Account menu", &items)
            .header(name)
            .right(true)
            .with_custom(theme_row))
    }
}

#[must_use]
fn theme_button(icon: Icon, choice: &'static str, label: &'static str) -> Markup {
    html! {
        button.icon-btn type="button" data-theme-choice=(choice) data-tip=(label) style="width:36px;height:36px" {
            (icon.svg())
        }
    }
}
