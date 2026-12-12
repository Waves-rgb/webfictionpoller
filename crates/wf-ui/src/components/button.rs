//! Buttons: flat rectangles in the paper's own voice.
//!
//! Primary fills with ink, secondary carries a rule border, quiet is type
//! only, danger borrows the failure colour. Loading swaps the label (this
//! world has no spinners); disabled drops to half ink.

use maud::{Markup, Render, html};

use crate::glyphs::Glyph;

/// Visual weight of a button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonVariant {
    /// Filled with ink — the one primary action per view.
    Primary,
    /// Rule border on the fill ground — everything secondary.
    Secondary,
    /// Type only — toolbars, dense rows, low-stakes actions.
    Quiet,
    /// Destructive intent; carries the failure colour.
    Danger,
}

impl ButtonVariant {
    const CLASS: fn(Self) -> &'static str = |v| match v {
        ButtonVariant::Primary => "btn--primary",
        ButtonVariant::Secondary => "btn--secondary",
        ButtonVariant::Quiet => "btn--quiet",
        ButtonVariant::Danger => "btn--danger",
    };
}

/// Physical size; on phone widths every control clears 44px.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonSize {
    /// Dense rows and menus.
    Sm,
    /// Default.
    Medium,
}

impl ButtonSize {
    const CLASS: fn(Self) -> &'static str = |s| match s {
        ButtonSize::Sm => "btn--sm",
        ButtonSize::Medium => "",
    };
}

/// A button. Accessible by construction: icon-only buttons require the
/// `aria-label`, loading sets `aria-busy` and blocks interaction.
#[derive(Debug, Clone)]
pub struct Button<'a> {
    label: &'a str,
    loading_label: &'a str,
    variant: ButtonVariant,
    size: ButtonSize,
    loading: bool,
    disabled: bool,
    submit: bool,
    aria_label: Option<&'a str>,
    dialog_target: Option<&'a str>,
    theme_choice: Option<&'a str>,
    menu_action: Option<&'a str>,
    pressed: Option<bool>,
}

impl<'a> Button<'a> {
    /// A primary button with a text label.
    #[must_use]
    pub fn new(label: &'a str) -> Self {
        Self {
            label,
            loading_label: "",
            variant: ButtonVariant::Primary,
            size: ButtonSize::Medium,
            loading: false,
            disabled: false,
            submit: false,
            aria_label: None,
            dialog_target: None,
            theme_choice: None,
            menu_action: None,
            pressed: None,
        }
    }

    /// Primary — use once per view for the main action.
    #[must_use]
    pub fn primary(label: &'a str) -> Self {
        Self::new(label)
    }

    /// Secondary.
    #[must_use]
    pub fn secondary(label: &'a str) -> Self {
        Self::new(label).variant(ButtonVariant::Secondary)
    }

    /// Quiet — type only.
    #[must_use]
    pub fn quiet(label: &'a str) -> Self {
        Self::new(label).variant(ButtonVariant::Quiet)
    }

    /// Dangerous action (still needs a confirm or undo downstream).
    #[must_use]
    pub fn danger(label: &'a str) -> Self {
        Self::new(label).variant(ButtonVariant::Danger)
    }

    /// Overrides the variant.
    #[must_use]
    pub fn variant(mut self, variant: ButtonVariant) -> Self {
        self.variant = variant;
        self
    }

    /// Sets the size.
    #[must_use]
    pub fn size(mut self, size: ButtonSize) -> Self {
        self.size = size;
        self
    }

    /// Label shown while `loading` is on (e.g. "Checking…"). Required for a
    /// truthful loading state; falls back to `label` when empty.
    #[must_use]
    pub fn loading_label(mut self, label: &'a str) -> Self {
        self.loading_label = label;
        self
    }

    /// Shows the loading state: `aria-busy`, non-interactive, swapped label.
    #[must_use]
    pub fn loading(mut self, on: bool) -> Self {
        self.loading = on;
        self
    }

    /// Disables the button.
    #[must_use]
    pub fn disabled(mut self, on: bool) -> Self {
        self.disabled = on;
        self
    }

    /// `type="submit"` (inside a `<form>`).
    #[must_use]
    pub fn submit(mut self) -> Self {
        self.submit = true;
        self
    }

    /// Opens the `<dialog>` with this id on click (`data-dialog-open`).
    #[must_use]
    pub fn dialog_target(mut self, id: &'a str) -> Self {
        self.dialog_target = Some(id);
        self
    }

    /// Chooses a rendition without reload (`data-theme-choice`).
    #[must_use]
    pub fn theme_choice(mut self, choice: &'a str) -> Self {
        self.theme_choice = Some(choice);
        self
    }

    /// Carries a `data-menu-action` hook the demo islands listen for.
    #[must_use]
    pub fn data_menu_action(mut self, action: &'a str) -> Self {
        self.menu_action = Some(action);
        self
    }

    /// `aria-pressed` for toggle-shaped buttons (e.g. the theme control).
    #[must_use]
    pub fn pressed(mut self, pressed: bool) -> Self {
        self.pressed = Some(pressed);
        self
    }

    fn classes(&self) -> String {
        let mut classes = vec!["btn", ButtonVariant::CLASS(self.variant)];
        let size_class = ButtonSize::CLASS(self.size);
        if !size_class.is_empty() {
            classes.push(size_class);
        }
        if self.loading {
            classes.push("btn--loading");
        }
        classes.join(" ")
    }
}

impl Render for Button<'_> {
    fn render(&self) -> Markup {
        let label = if self.loading && !self.loading_label.is_empty() {
            self.loading_label
        } else {
            self.label
        };
        html! {
            button class=(self.classes()) type=(if self.submit { "submit" } else { "button" })
                aria-label=[self.aria_label] aria-busy=[self.loading.then_some("true")]
                aria-pressed=[self.pressed.map(|p| if p { "true" } else { "false" })]
                data-dialog-open=[self.dialog_target]
                data-theme-choice=[self.theme_choice]
                data-menu-action=[self.menu_action]
                disabled=[(self.disabled || self.loading).then_some("disabled")]
            {
                (label)
            }
        }
    }
}

/// A square quiet button hosting an authored glyph. `label` is the required
/// accessible name; nothing visual depends on the glyph alone.
#[derive(Debug, Clone)]
pub struct IconButton<'a> {
    glyph: Glyph,
    label: &'a str,
    boxed: bool,
    loading: bool,
    disabled: bool,
    dialog_target: Option<&'a str>,
    menu_target: bool,
}

impl<'a> IconButton<'a> {
    #[must_use]
    pub fn new(glyph: Glyph, label: &'a str) -> Self {
        Self {
            glyph,
            label,
            boxed: false,
            loading: false,
            disabled: false,
            dialog_target: None,
            menu_target: false,
        }
    }

    /// Adds the rule border (for icon buttons sitting on bare ground).
    #[must_use]
    pub fn boxed(mut self, on: bool) -> Self {
        self.boxed = on;
        self
    }

    #[must_use]
    pub fn loading(mut self, on: bool) -> Self {
        self.loading = on;
        self
    }

    #[must_use]
    pub fn disabled(mut self, on: bool) -> Self {
        self.disabled = on;
        self
    }

    /// Opens the `<dialog>` with this id on click.
    #[must_use]
    pub fn dialog_target(mut self, id: &'a str) -> Self {
        self.dialog_target = Some(id);
        self
    }

    /// Marks the button as a `<details>` menu trigger summary content.
    #[must_use]
    pub fn menu_trigger(mut self) -> Self {
        self.menu_target = true;
        self
    }

    fn classes(&self) -> String {
        let mut classes = vec!["icon-btn"];
        if self.boxed {
            classes.push("icon-btn--boxed");
        }
        if self.loading {
            classes.push("btn--loading");
        }
        classes.join(" ")
    }
}

impl Render for IconButton<'_> {
    fn render(&self) -> Markup {
        html! {
            button class=(self.classes()) type="button" aria-label=(self.label)
                aria-busy=[self.loading.then_some("true")]
                data-dialog-open=[self.dialog_target]
                disabled=[(self.disabled || self.loading).then_some("disabled")]
            {
                (self.glyph)
            }
        }
    }
}

/// A glyph-only trigger rendered as `<summary>` content (see [`crate::components::Menu`]).
#[must_use]
pub fn glyph(g: Glyph) -> Markup {
    g.render()
}

/// Renders an arbitrary button-shaped anchor (a link that must look like a
/// button). Links that are actions stay buttons; this is for navigation.
#[must_use]
pub fn button_link(href: &str, variant: ButtonVariant, label: &str) -> Markup {
    let class = format!("btn {}", ButtonVariant::CLASS(variant));
    html! {
        a class=(class) href=(href) { (label) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(m: Markup) -> String {
        m.into_string()
    }

    #[test]
    fn primary_has_classes_and_label() {
        let html = s(Button::primary("Check now").render());
        assert!(html.contains("btn btn--primary"));
        assert!(html.contains(">Check now</button>"), "{html}");
        assert!(html.contains("type=\"button\""));
    }

    #[test]
    fn quiet_and_danger_variants() {
        assert!(s(Button::quiet("Mark read").render()).contains("btn--quiet"));
        assert!(s(Button::danger("Remove").render()).contains("btn--danger"));
    }

    #[test]
    fn loading_swaps_label_and_sets_busy() {
        let html = s(Button::primary("Check now")
            .loading_label("Checking…")
            .loading(true)
            .render());
        assert!(html.contains("aria-busy=\"true\""));
        assert!(html.contains("btn--loading"));
        assert!(html.contains(">Checking…</button>"));
        assert!(!html.contains(">Check now<"));
        assert!(html.contains("disabled"));
    }

    #[test]
    fn disabled_and_attrs() {
        let html = s(Button::secondary("Delete")
            .disabled(true)
            .dialog_target("confirm-delete")
            .render());
        assert!(html.contains("disabled"));
        assert!(html.contains("data-dialog-open=\"confirm-delete\""));
    }

    #[test]
    fn theme_choice_and_pressed() {
        let html = s(Button::quiet("Night")
            .theme_choice("night")
            .pressed(true)
            .render());
        assert!(html.contains("data-theme-choice=\"night\""));
        assert!(html.contains("aria-pressed=\"true\""));
    }

    #[test]
    fn icon_button_requires_label() {
        let html = s(IconButton::new(Glyph::More, "More actions for Mother of Learning").render());
        assert!(html.contains("aria-label=\"More actions for Mother of Learning\""));
        assert!(html.contains("icon-btn"));
        assert!(html.contains("<svg"));
    }

    #[test]
    fn submit_type() {
        let html = s(Button::primary("Go").submit().render());
        assert!(html.contains("type=\"submit\""));
    }
}
