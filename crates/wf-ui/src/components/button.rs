//! Buttons.

use maud::{Markup, Render, html};

use crate::icons::Icon;

/// Visual weight of a button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonVariant {
    /// Filled accent — the one primary action per view.
    Primary,
    /// Raised surface with a border — everything secondary.
    Secondary,
    /// Transparent — toolbars and dense rows.
    Ghost,
    /// Destructive intent, confirmed by hover colour, not by default red.
    Danger,
}

impl ButtonVariant {
    const CLASS: fn(Self) -> &'static str = |v| match v {
        ButtonVariant::Primary => "btn--primary",
        ButtonVariant::Secondary => "btn--secondary",
        ButtonVariant::Ghost => "btn--ghost",
        ButtonVariant::Danger => "btn--danger",
    };
}

/// Physical size; on coarse pointers even `Sm` keeps the 40px floor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonSize {
    /// Dense tables and rows.
    Sm,
    /// Default.
    Medium,
    /// Hero actions.
    Large,
}

impl ButtonSize {
    const CLASS: fn(Self) -> &'static str = |s| match s {
        ButtonSize::Sm => "btn--sm",
        ButtonSize::Medium => "",
        ButtonSize::Large => "btn--lg",
    };
}

/// A button. Accessible by construction: icon-only buttons require the
/// `aria-label`, loading sets `aria-busy` and disables interaction.
#[derive(Debug, Clone)]
pub struct Button<'a> {
    label: &'a str,
    variant: ButtonVariant,
    size: ButtonSize,
    icon: Option<Icon>,
    icon_only: bool,
    loading: bool,
    disabled: bool,
    submit: bool,
    tooltip: Option<&'a str>,
    aria_label: Option<&'a str>,
    dialog_target: Option<&'a str>,
    theme_choice: Option<&'a str>,
    action: Option<&'a str>,
}

impl<'a> Button<'a> {
    /// A primary button with a text label.
    #[must_use]
    pub fn new(label: &'a str) -> Self {
        Self {
            label,
            variant: ButtonVariant::Primary,
            size: ButtonSize::Medium,
            icon: None,
            icon_only: false,
            loading: false,
            disabled: false,
            submit: false,
            tooltip: None,
            aria_label: None,
            dialog_target: None,
            theme_choice: None,
            action: None,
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

    /// Ghost — for toolbars and dense rows.
    #[must_use]
    pub fn ghost(label: &'a str) -> Self {
        Self::new(label).variant(ButtonVariant::Ghost)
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

    /// Prepends an icon.
    #[must_use]
    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    /// Icon-only button; `label` becomes the `aria-label` (required).
    #[must_use]
    pub fn icon_only(mut self, icon: Icon, label: &'a str) -> Self {
        self.icon = Some(icon);
        self.icon_only = true;
        self.aria_label = Some(label);
        self
    }

    /// Shows the spinner and blocks interaction.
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

    /// CSS-only tooltip (also applied to icon-only buttons automatically).
    #[must_use]
    pub fn tooltip(mut self, tip: &'a str) -> Self {
        self.tooltip = Some(tip);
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

    /// Chooses a theme without reload (`data-theme-choice`).
    #[must_use]
    pub fn theme_choice(mut self, choice: &'a str) -> Self {
        self.theme_choice = Some(choice);
        self
    }

    /// Shell behaviour hook (`data-action`, e.g. `"toggle-rail"`).
    #[must_use]
    pub fn action(mut self, action: &'a str) -> Self {
        self.action = Some(action);
        self
    }

    fn tooltip_value(&self) -> Option<&'a str> {
        if self.icon_only {
            self.tooltip.or(self.aria_label)
        } else {
            self.tooltip
        }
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
        let class = self.classes();
        html! {
            button class=(class) type=(if self.submit { "submit" } else { "button" })
                aria-label=[self.aria_label] aria-busy=[self.loading.then_some("true")]
                data-tip=[self.tooltip_value()] data-dialog-open=[self.dialog_target]
                data-theme-choice=[self.theme_choice] data-action=[self.action]
                disabled=[self.disabled.then_some("disabled")]
            {
                @if self.loading {
                    (Icon::Loader.svg())
                } @else if let Some(icon) = self.icon {
                    (icon.svg())
                }
                @if !self.icon_only && !self.label.is_empty() {
                    (self.label)
                }
            }
        }
    }
}

/// Ghost icon-only button — the dense-row workhorse.
#[must_use]
pub fn icon_button(icon: Icon, label: &str) -> Button<'_> {
    Button::ghost("")
        .icon_only(icon, label)
        .size(ButtonSize::Sm)
}

/// A standalone spinner (inline with text, inside status lines).
#[must_use]
pub fn spinner() -> Markup {
    html! { (Icon::Loader.svg()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn string(m: Markup) -> String {
        m.into_string()
    }

    #[test]
    fn primary_has_classes_and_label() {
        let html = string(Button::primary("Save").render());
        assert!(html.contains("btn btn--primary"));
        assert!(html.contains(">Save</button>"), "{html}");
        assert!(html.contains("type=\"button\""));
    }

    #[test]
    fn icon_only_requires_aria_label() {
        let html = string(icon_button(Icon::Trash, "Delete chapter").render());
        assert!(html.contains("aria-label=\"Delete chapter\""));
        assert!(html.contains("data-tip=\"Delete chapter\""));
        assert!(html.contains("btn--ghost"));
        assert!(!html.contains(">undefined"));
    }

    #[test]
    fn loading_sets_busy_and_spinner() {
        let html = string(Button::primary("Save").loading(true).render());
        assert!(html.contains("aria-busy=\"true\""));
        assert!(html.contains("btn--loading"));
        assert!(html.contains("data-icon=\"loader-circle\""));
    }

    #[test]
    fn disabled_and_attrs() {
        let html = string(
            Button::secondary("Delete")
                .disabled(true)
                .dialog_target("confirm-delete")
                .render(),
        );
        assert!(html.contains("disabled"));
        assert!(html.contains("data-dialog-open=\"confirm-delete\""));
    }

    #[test]
    fn submit_type() {
        let html = string(Button::primary("Go").submit().render());
        assert!(html.contains("type=\"submit\""));
    }
}
