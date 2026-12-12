//! Overlays: dialogs, tabs, dropdown menus, tooltips, the toast region.

use maud::{Markup, Render, html};

use crate::components::button::Button;
use crate::icons::Icon;

/// A `<dialog>`-based modal: focus-trapped and `aria-modal` by the platform.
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
                    form style="display:contents" method="dialog" {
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

/// Tabs (visual + roles; switching is an island concern later).
#[derive(Debug, Clone)]
pub struct Tabs<'a> {
    items: &'a [(&'a str, bool)],
    selects: bool,
}

impl<'a> Tabs<'a> {
    /// `(label, active)` in display order.
    #[must_use]
    pub fn new(items: &'a [(&'a str, bool)]) -> Self {
        Self {
            items,
            selects: false,
        }
    }

    /// Adds badge counts: `label` should already contain markup.
    #[must_use]
    pub fn selects(mut self, on: bool) -> Self {
        self.selects = on;
        self
    }
}

impl Render for Tabs<'_> {
    fn render(&self) -> Markup {
        html! {
            div.tabs role="tablist" aria-label="Views" {
                @for (label, active) in self.items {
                    button.tab type="button" role="tab" aria-selected=(if *active { "true" } else { "false" })
                        tabindex=(if *active { "0" } else { "-1" }) {
                        (label)
                    }
                }
                @if self.selects {
                    span.faint style="align-self:center;padding:0 8px;font-size:var(--text-xs)" { "↓" }
                }
            }
        }
    }
}

/// One entry in a dropdown menu.
#[derive(Debug, Clone)]
pub struct MenuItem<'a> {
    label: &'a str,
    icon: Option<Icon>,
    shortcut: Option<&'a str>,
    danger: bool,
    href: Option<&'a str>,
}

impl<'a> MenuItem<'a> {
    #[must_use]
    pub fn new(label: &'a str) -> Self {
        Self {
            label,
            icon: None,
            shortcut: None,
            danger: false,
            href: None,
        }
    }

    #[must_use]
    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    #[must_use]
    pub fn shortcut(mut self, keys: &'a str) -> Self {
        self.shortcut = Some(keys);
        self
    }

    #[must_use]
    pub fn danger(mut self, on: bool) -> Self {
        self.danger = on;
        self
    }

    /// Renders as a link instead of a button.
    #[must_use]
    pub fn href(mut self, href: &'a str) -> Self {
        self.href = Some(href);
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
                a class=(class) href=(href) role="menuitem" {
                    @if let Some(icon) = self.icon { (icon.svg()) }
                    (self.label)
                    @if let Some(keys) = self.shortcut {
                        span.menu-item__kbd { (crate::components::controls::kbd(keys)) }
                    }
                }
            }
        } else {
            html! {
                button class=(class) type="button" role="menuitem" {
                    @if let Some(icon) = self.icon { (icon.svg()) }
                    (self.label)
                    @if let Some(keys) = self.shortcut {
                        span.menu-item__kbd { (crate::components::controls::kbd(keys)) }
                    }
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
    icon: Option<Icon>,
    items: &'a [MenuItem<'a>],
    header: Option<&'a str>,
    custom: Option<Markup>,
    right: bool,
}

impl<'a> Menu<'a> {
    /// Summary label (text button style) or `icon`-only trigger.
    #[must_use]
    pub fn new(label: &'a str, items: &'a [MenuItem<'a>]) -> Self {
        Self {
            label,
            icon: None,
            items,
            header: None,
            custom: None,
            right: false,
        }
    }

    /// Icon-only trigger (label becomes the aria-label).
    #[must_use]
    pub fn icon_trigger(icon: Icon, label: &'a str, items: &'a [MenuItem<'a>]) -> Self {
        Self::new(label, items).icon(icon)
    }

    /// Small heading above the items.
    #[must_use]
    pub fn header(mut self, header: &'a str) -> Self {
        self.header = Some(header);
        self
    }

    /// Arbitrary markup (e.g. the theme switch row) above the items.
    #[must_use]
    pub fn with_custom(mut self, custom: Markup) -> Self {
        self.custom = Some(custom);
        self
    }

    /// Icon-only trigger shorthand on the builder.
    #[must_use]
    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    /// Align the panel to the right edge.
    #[must_use]
    pub fn right(mut self, on: bool) -> Self {
        self.right = on;
        self
    }
}

impl Render for Menu<'_> {
    fn render(&self) -> Markup {
        html! {
            details data-menu style="position:relative" {
                summary
                    style="list-style:none;cursor:pointer;display:inline-flex"
                    aria-haspopup="menu"
                    aria-label=[self.icon.is_some().then_some(self.label)]
                {
                    @if let Some(icon) = self.icon {
                        span.icon-btn style="width:40px;height:40px" data-tip=(self.label) {
                            (icon.svg())
                        }
                    } @else {
                        (Button::secondary(self.label).icon(Icon::ChevronDown))
                    }
                }
                div.menu role="menu" style=(if self.right { "position:absolute;right:0;top:calc(100% + 6px);z-index:60" } else { "position:absolute;left:0;top:calc(100% + 6px);z-index:60" }) {
                    @if let Some(header) = self.header {
                        div.menu__label { (header) }
                    }
                    @if let Some(custom) = &self.custom {
                        (custom)
                    }
                    @for item in self.items {
                        (item)
                    }
                }
            }
        }
    }
}

/// CSS-only tooltip wrapper (hover and keyboard focus).
#[must_use]
pub fn tooltip(tip: &str, above: bool, inner: impl maud::Render) -> Markup {
    html! {
        span data-tip=(tip) data-tip-pos=[above.then_some("above")] {
            (inner)
        }
    }
}

/// The always-present toast region: `aria-live="polite"` and mounted by the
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
            "confirm",
            "Delete work?",
            html! { p { "This cannot be undone." } },
        )
        .trigger(Button::danger("Delete"))
        .render());
        assert!(html.contains("<dialog class=\"dialog\" id=\"confirm\""));
        assert!(html.contains("aria-modal=\"true\""));
        assert!(html.contains("aria-labelledby=\"confirm-title\""));
        assert!(html.contains("id=\"confirm-title\""));
        assert!(html.contains("data-dialog-open=\"confirm\""));
        assert!(html.contains("method=\"dialog\""));
    }

    #[test]
    fn tabs_roles() {
        let items = [("All", true), ("Unread", false)];
        let html = s(Tabs::new(&items).render());
        assert!(html.contains("role=\"tablist\""));
        assert!(html.contains("aria-selected=\"true\""));
        assert!(html.contains("aria-selected=\"false\""));
        assert!(html.contains("tabindex=\"-1\""));
    }

    #[test]
    fn menu_details_with_items() {
        let items = [
            MenuItem::new("Open").icon(Icon::BookOpen).shortcut("o"),
            MenuItem::new("Delete").danger(true).icon(Icon::Trash),
            MenuItem::new("Docs").href("/docs"),
        ];
        let html = s(Menu::icon_trigger(Icon::Ellipsis, "More", &items)
            .header("Actions")
            .render());
        assert!(html.contains("<details data-menu"));
        assert!(html.contains("aria-haspopup=\"menu\""));
        assert!(html.contains("aria-label=\"More\""));
        assert!(html.contains("menu__label\">Actions<"));
        assert!(html.contains("menu-item--danger"));
        assert!(html.contains("href=\"/docs\""));
        assert!(html.contains("<kbd"));
    }

    #[test]
    fn toast_region_is_live() {
        let html = s(toast_region().render());
        assert!(html.contains("aria-live=\"polite\""));
        assert!(html.contains("data-island=\"toasts\""));
        assert!(html.contains("data-island-target=\"toasts\""));
        assert!(html.contains("type=\"application/json\""));
    }
}
