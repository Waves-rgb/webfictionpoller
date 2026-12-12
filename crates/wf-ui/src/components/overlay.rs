//! Overlays: the dialog (destructive confirmations only), the small
//! `<details>` menu, and the toast region. Overlays escape their container;
//! the menu is native `<details>` so it works without JS.

use maud::{Markup, Render, html};

use crate::components::button::Button;
use crate::glyphs::{Caret, Glyph};

/// A `<dialog>`-based modal: focus-trapped and `aria-modal` by the platform.
/// Reserved for destructive confirmations.
///
/// Open it with a button carrying `data-dialog-open="{id}"` (the island
/// runtime wires `showModal()`); close via the footer form or `data-dialog-close`.
#[derive(Debug, Clone)]
pub struct Dialog<'a> {
    id: &'a str,
    title: &'a str,
    body: Markup,
    footer: Option<Markup>,
    trigger: Option<Button<'a>>,
}

impl<'a> Dialog<'a> {
    #[must_use]
    pub fn new(id: &'a str, title: &'a str, body: Markup) -> Self {
        Self {
            id,
            title,
            body,
            footer: None,
            trigger: None,
        }
    }

    /// Footer buttons; wrap in a `method="dialog"` form at the call site when
    /// the default wiring is wanted.
    #[must_use]
    pub fn footer(mut self, footer: Markup) -> Self {
        self.footer = Some(footer);
        self
    }

    /// Renders an opening trigger before the dialog.
    #[must_use]
    pub fn trigger(mut self, button: Button<'a>) -> Self {
        self.trigger = Some(button);
        self
    }
}

impl Render for Dialog<'_> {
    fn render(&self) -> Markup {
        html! {
            @if let Some(trigger) = &self.trigger {
                (trigger.clone().dialog_target(self.id))
            }
            dialog.dialog id=(self.id) aria-labelledby=(format!("{}-title", self.id)) aria-modal="true" {
                div.dialog__header {
                    h2.dialog__title id=(format!("{}-title", self.id)) { (self.title) }
                }
                div.dialog__body { (self.body) }
                div.dialog__footer {
                    form method="dialog" {
                        @if let Some(footer) = &self.footer {
                            (footer)
                        } @else {
                            button.btn.btn--secondary value="cancel" { "Close" }
                        }
                    }
                }
            }
        }
    }
}

/// Free function for dialog markup without a trigger.
#[must_use]
pub fn dialog(id: &str, title: &str, body: Markup) -> Markup {
    Dialog::new(id, title, body).render()
}

/// One entry in a dropdown menu.
#[derive(Debug, Clone)]
pub struct MenuItem<'a> {
    label: &'a str,
    danger: bool,
    href: Option<&'a str>,
    action: Option<&'a str>,
    theme: Option<&'a str>,
    external: bool,
}

impl<'a> MenuItem<'a> {
    #[must_use]
    pub fn new(label: &'a str) -> Self {
        Self {
            label,
            danger: false,
            href: None,
            action: None,
            theme: None,
            external: false,
        }
    }

    /// Renders as a link instead of a button.
    #[must_use]
    pub fn href(mut self, href: &'a str) -> Self {
        self.href = Some(href);
        self
    }

    /// Carries a data attribute the island listens for (`data-menu-action`).
    #[must_use]
    pub fn action(mut self, action: &'a str) -> Self {
        self.action = Some(action);
        self
    }

    /// Chooses a rendition without reload (`data-theme-choice`).
    #[must_use]
    pub fn theme(mut self, choice: &'a str) -> Self {
        self.theme = Some(choice);
        self
    }

    /// Destructive intent, in the failure colour.
    #[must_use]
    pub fn danger(mut self, on: bool) -> Self {
        self.danger = on;
        self
    }

    /// Opens in a new tab (external destinations).
    #[must_use]
    pub fn external(mut self, on: bool) -> Self {
        self.external = on;
        self
    }
}

impl Render for MenuItem<'_> {
    fn render(&self) -> Markup {
        let class = if self.danger {
            "menu-item menu-item--danger"
        } else {
            "menu-item"
        };
        if let Some(href) = self.href {
            html! {
                a class=(class) role="menuitem" href=(href)
                    target=[self.external.then_some("_blank")]
                    rel=[self.external.then_some("noopener noreferrer")]
                {
                    (self.label)
                }
            }
        } else {
            html! {
                button class=(class) type="button" role="menuitem"
                    data-menu-action=[self.action]
                    data-theme-choice=[self.theme]
                {
                    (self.label)
                }
            }
        }
    }
}

/// A dropdown menu built on `<details>`/`<summary>` — open state works
/// without JS; the runtime adds click-away and Escape.
#[derive(Debug, Clone)]
pub struct Menu<'a> {
    label: &'a str,
    glyph: Option<Glyph>,
    text_trigger: bool,
    items: &'a [MenuItem<'a>],
    align: MenuAlign,
    boxed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuAlign {
    Right,
    Left,
}

impl<'a> Menu<'a> {
    /// Glyph-trigger menu; `label` is the accessible name.
    #[must_use]
    pub fn icon_trigger(glyph: Glyph, label: &'a str, items: &'a [MenuItem<'a>]) -> Self {
        Self {
            label,
            glyph: Some(glyph),
            text_trigger: false,
            items,
            align: MenuAlign::Right,
            boxed: false,
        }
    }

    /// Text-trigger menu.
    #[must_use]
    pub fn text_trigger(label: &'a str, items: &'a [MenuItem<'a>]) -> Self {
        Self {
            label,
            glyph: None,
            text_trigger: true,
            items,
            align: MenuAlign::Right,
            boxed: false,
        }
    }

    /// Panel alignment.
    #[must_use]
    pub fn align(mut self, align: MenuAlign) -> Self {
        self.align = align;
        self
    }

    /// Gives the trigger a rule border.
    #[must_use]
    pub fn boxed(mut self, on: bool) -> Self {
        self.boxed = on;
        self
    }
}

impl Render for Menu<'_> {
    fn render(&self) -> Markup {
        let align_class = match self.align {
            MenuAlign::Right => "menu",
            MenuAlign::Left => "menu menu--left",
        };
        let trigger_class = if self.boxed {
            "icon-btn icon-btn--boxed"
        } else {
            "icon-btn"
        };
        html! {
            details.menu-host data-menu {
                summary aria-haspopup="menu" aria-label=(self.label) {
                    @if let Some(glyph) = self.glyph {
                        span class=(trigger_class) { (glyph) }
                    } @else if self.text_trigger {
                        // The caret says the name opens something; without
                        // it the trigger reads as a stray label.
                        span.btn.btn--quiet.btn--menu {
                            (self.label)
                            (Caret)
                        }
                    }
                }
                div class=(align_class) role="menu" {
                    @for item in self.items {
                        (item)
                    }
                }
            }
        }
    }
}

/// The always-present toast region: `aria-live="polite"`, mounted by the
/// `toasts` island from the app bundle.
#[must_use]
pub fn toast_region() -> Markup {
    html! {
        div.toast-region role="region" aria-live="polite" aria-label="Notifications" {
            script type="application/json" data-island="toasts" { (maud::PreEscaped("{}")) }
            div data-island-target="toasts" {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(m: Markup) -> String {
        m.into_string()
    }

    #[test]
    fn dialog_is_platform_modal() {
        let html = s(Dialog::new(
            "confirm-read-all",
            "Mark 14 chapters read?",
            html! { p { "You can undo for a few seconds." } },
        )
        .trigger(Button::primary("Mark all read"))
        .render());
        assert!(html.contains("<dialog class=\"dialog\" id=\"confirm-read-all\""));
        assert!(html.contains("aria-modal=\"true\""));
        assert!(html.contains("aria-labelledby=\"confirm-read-all-title\""));
        assert!(html.contains("data-dialog-open=\"confirm-read-all\""));
        assert!(html.contains("method=\"dialog\""));
    }

    #[test]
    fn menu_details_with_items() {
        let items = [
            MenuItem::new("Open at source")
                .href("https://example.com")
                .external(true),
            MenuItem::new("Mark read").action("mark-read"),
            MenuItem::new("Remove from inbox")
                .danger(true)
                .action("remove"),
        ];
        let html = s(Menu::icon_trigger(Glyph::More, "More actions for Worm", &items).render());
        assert!(html.contains("<details class=\"menu-host\" data-menu"));
        assert!(html.contains("aria-haspopup=\"menu\""));
        assert!(html.contains("aria-label=\"More actions for Worm\""));
        assert!(html.contains("role=\"menu\""));
        assert!(html.contains("target=\"_blank\""));
        assert!(html.contains("data-menu-action=\"mark-read\""));
        assert!(html.contains("menu-item--danger"));
    }

    #[test]
    fn toast_region_is_live() {
        let html = s(toast_region().render());
        assert!(html.contains("aria-live=\"polite\""));
        assert!(html.contains("data-island=\"toasts\""));
        assert!(html.contains("data-island-target=\"toasts\""));
        assert!(html.contains("type=\"application/json\""));
    }

    #[test]
    fn menu_items_can_switch_renditions() {
        let items = [
            MenuItem::new("Auto").theme("auto"),
            MenuItem::new("Night").theme("night"),
            MenuItem::new("Day").theme("day"),
        ];
        let html = s(Menu::text_trigger("Theme", &items).render());
        assert!(html.contains("data-theme-choice=\"night\""));
        assert!(html.contains("data-theme-choice=\"day\""));
        assert!(html.contains("data-theme-choice=\"auto\""));
        assert!(html.contains("btn btn--quiet btn--menu"));
        assert!(
            html.contains("glyph--caret"),
            "a text trigger shows a caret"
        );
    }
}
