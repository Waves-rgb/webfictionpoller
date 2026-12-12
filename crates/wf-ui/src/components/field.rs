//! Fields: the standard web controls, dressed in the paper's vocabulary —
//! fill ground, 1px rule border, 2px radius. No reinvented affordances.

use maud::{Markup, Render, html};

use crate::glyphs::Glyph;

/// A text input (`type="text"` or `"search"`).
#[derive(Debug, Clone)]
pub struct TextInput<'a> {
    id: &'a str,
    name: &'a str,
    placeholder: &'a str,
    value: &'a str,
    search: bool,
    disabled: bool,
    aria_label: Option<&'a str>,
}

impl<'a> TextInput<'a> {
    #[must_use]
    pub fn new(id: &'a str, name: &'a str) -> Self {
        Self {
            id,
            name,
            placeholder: "",
            value: "",
            search: false,
            disabled: false,
            aria_label: None,
        }
    }

    #[must_use]
    pub fn placeholder(mut self, placeholder: &'a str) -> Self {
        self.placeholder = placeholder;
        self
    }

    #[must_use]
    pub fn value(mut self, value: &'a str) -> Self {
        self.value = value;
        self
    }

    /// `type="search"`.
    #[must_use]
    pub fn search(mut self) -> Self {
        self.search = true;
        self
    }

    #[must_use]
    pub fn disabled(mut self, on: bool) -> Self {
        self.disabled = on;
        self
    }

    /// Accessible name when no `<label for>` accompanies the input.
    #[must_use]
    pub fn aria_label(mut self, label: &'a str) -> Self {
        self.aria_label = Some(label);
        self
    }
}

impl Render for TextInput<'_> {
    fn render(&self) -> Markup {
        html! {
            input.input id=(self.id) name=(self.name)
                type=(if self.search { "search" } else { "text" })
                placeholder=[(!self.placeholder.is_empty()).then_some(self.placeholder)]
                value=[(!self.value.is_empty()).then_some(self.value)]
                aria-label=[self.aria_label]
                autocomplete="off"
                disabled=[self.disabled.then_some("disabled")];
        }
    }
}

/// One `<option>` of a [`Select`].
#[derive(Debug, Clone)]
pub struct SelectOption<'a> {
    pub value: &'a str,
    pub label: &'a str,
    pub selected: bool,
}

impl<'a> SelectOption<'a> {
    #[must_use]
    pub fn new(value: &'a str, label: &'a str) -> Self {
        Self {
            value,
            label,
            selected: false,
        }
    }

    #[must_use]
    pub fn selected(mut self, on: bool) -> Self {
        self.selected = on;
        self
    }
}

/// A native `<select>` in a positioned wrapper carrying the authored
/// chevron. Provide an accessible name via `<label for>` or `aria_label`.
#[derive(Debug, Clone)]
pub struct Select<'a> {
    id: &'a str,
    name: &'a str,
    options: Vec<SelectOption<'a>>,
    disabled: bool,
    aria_label: Option<&'a str>,
}

impl<'a> Select<'a> {
    #[must_use]
    pub fn new(id: &'a str, name: &'a str, options: Vec<SelectOption<'a>>) -> Self {
        Self {
            id,
            name,
            options,
            disabled: false,
            aria_label: None,
        }
    }

    #[must_use]
    pub fn disabled(mut self, on: bool) -> Self {
        self.disabled = on;
        self
    }

    #[must_use]
    pub fn aria_label(mut self, label: &'a str) -> Self {
        self.aria_label = Some(label);
        self
    }
}

impl Render for Select<'_> {
    fn render(&self) -> Markup {
        html! {
            span.select-wrap {
                select.select id=(self.id) name=(self.name) aria-label=[self.aria_label]
                    disabled=[self.disabled.then_some("disabled")]
                {
                    @for option in &self.options {
                        option value=(option.value) selected=[option.selected.then_some("selected")] {
                            (option.label)
                        }
                    }
                }
                (Glyph::ChevronDown)
            }
        }
    }
}

/// A native checkbox with its visible label.
#[derive(Debug, Clone)]
pub struct Checkbox<'a> {
    id: &'a str,
    name: &'a str,
    label: &'a str,
    checked: bool,
    disabled: bool,
    large: bool,
}

impl<'a> Checkbox<'a> {
    #[must_use]
    pub fn new(id: &'a str, name: &'a str, label: &'a str) -> Self {
        Self {
            id,
            name,
            label,
            checked: false,
            disabled: false,
            large: false,
        }
    }

    #[must_use]
    pub fn checked(mut self, on: bool) -> Self {
        self.checked = on;
        self
    }

    #[must_use]
    pub fn disabled(mut self, on: bool) -> Self {
        self.disabled = on;
        self
    }

    /// Toolbar-sized label (15px).
    #[must_use]
    pub fn large(mut self, on: bool) -> Self {
        self.large = on;
        self
    }
}

impl Render for Checkbox<'_> {
    fn render(&self) -> Markup {
        let class = if self.large {
            "checkbox checkbox--lg"
        } else {
            "checkbox"
        };
        html! {
            label class=(class) for=(self.id) {
                input.checkbox__box id=(self.id) name=(self.name) type="checkbox"
                    checked=[self.checked.then_some("checked")]
                    disabled=[self.disabled.then_some("disabled")];
                (self.label)
            }
        }
    }
}

/// A flat rectangular switch (`role="switch"`), labelled by adjacent text or
/// `aria-label`.
#[derive(Debug, Clone)]
pub struct Toggle<'a> {
    id: &'a str,
    label: &'a str,
    checked: bool,
    disabled: bool,
}

impl<'a> Toggle<'a> {
    #[must_use]
    pub fn new(id: &'a str, label: &'a str) -> Self {
        Self {
            id,
            label,
            checked: false,
            disabled: false,
        }
    }

    #[must_use]
    pub fn checked(mut self, on: bool) -> Self {
        self.checked = on;
        self
    }

    #[must_use]
    pub fn disabled(mut self, on: bool) -> Self {
        self.disabled = on;
        self
    }
}

impl Render for Toggle<'_> {
    fn render(&self) -> Markup {
        html! {
            button.toggle id=(self.id) type="button" role="switch"
                aria-label=(self.label)
                aria-checked=(if self.checked { "true" } else { "false" })
                disabled=[self.disabled.then_some("disabled")]
            {
                span.toggle__knob aria-hidden="true" {}
            }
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
    fn input_renders_placeholder_and_type() {
        let html = s(TextInput::new("q", "q")
            .placeholder("Search the inbox")
            .search()
            .render());
        assert!(html.contains("type=\"search\""));
        assert!(html.contains("placeholder=\"Search the inbox\""));
        assert!(html.contains("class=\"input\""));
        assert!(!html.contains("style="));
    }

    #[test]
    fn select_wraps_options_with_chevron() {
        let html = s(Select::new(
            "source",
            "source",
            vec![
                SelectOption::new("all", "All sources").selected(true),
                SelectOption::new("royalroad", "Royal Road"),
            ],
        )
        .aria_label("Source")
        .render());
        assert!(html.contains("aria-label=\"Source\""));
        assert!(html.contains("selected"));
        assert!(html.contains("select__glyph"));
        assert!(html.contains(">Royal Road<"));
    }

    #[test]
    fn checkbox_label_binds() {
        let html = s(Checkbox::new("unread", "unread", "Unread only")
            .checked(true)
            .large(true)
            .render());
        assert!(html.contains("for=\"unread\""));
        assert!(html.contains("checked"));
        assert!(html.contains("checkbox--lg"));
    }

    #[test]
    fn toggle_is_a_switch() {
        let html = s(Toggle::new("autocheck", "Check automatically")
            .checked(true)
            .render());
        assert!(html.contains("role=\"switch\""));
        assert!(html.contains("aria-checked=\"true\""));
        assert!(html.contains("toggle__knob"));
    }
}
