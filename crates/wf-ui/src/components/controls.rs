//! Form controls: selects, the status select, the 0–10 rating, inputs.

use maud::{Markup, Render, html};

use wf_core::kinds::LibraryStatus;

/// Generic `<select>` with styled chevron.
#[derive(Debug, Clone)]
pub struct Select<'a> {
    name: &'a str,
    id: Option<&'a str>,
    options: Vec<(String, String)>,
    current: Option<String>,
    disabled: bool,
    compact: bool,
}

impl<'a> Select<'a> {
    /// `options` is `(value, label)` in display order.
    #[must_use]
    pub fn new(name: &'a str, options: Vec<(String, String)>) -> Self {
        Self {
            name,
            id: None,
            options,
            current: None,
            disabled: false,
            compact: false,
        }
    }

    #[must_use]
    pub fn id(mut self, id: &'a str) -> Self {
        self.id = Some(id);
        self
    }

    /// Pre-selected value.
    #[must_use]
    pub fn current(mut self, value: impl Into<String>) -> Self {
        self.current = Some(value.into());
        self
    }

    #[must_use]
    pub fn disabled(mut self, on: bool) -> Self {
        self.disabled = on;
        self
    }

    #[must_use]
    pub fn compact(mut self, on: bool) -> Self {
        self.compact = on;
        self
    }
}

impl Render for Select<'_> {
    fn render(&self) -> Markup {
        html! {
            span.select-wrap {
                select class="select" name=(self.name) id=[self.id]
                    disabled=[self.disabled.then_some("disabled")]
                {
                    @for (value, label) in &self.options {
                        @let is_current = value.as_str() == self.current.as_deref().unwrap_or("");
                        option value=(value) selected=[is_current.then_some("selected")] {
                            (label)
                        }
                    }
                }
                svg.select__chev viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"
                    stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" {
                    path d="m6 9 6 6 6-6";
                }
            }
        }
    }
}

/// The user's reading status for a work. Colours per status via
/// `select--status`; posts the `snake_case` value.
#[derive(Debug, Clone)]
pub struct StatusSelect {
    name: String,
    current: LibraryStatus,
    disabled: bool,
    unlabeled: bool,
}

impl StatusSelect {
    /// `name` is the form field name (usually `"status"`).
    #[must_use]
    pub fn new(name: impl Into<String>, current: LibraryStatus) -> Self {
        Self {
            name: name.into(),
            current,
            disabled: false,
            unlabeled: false,
        }
    }

    #[must_use]
    pub fn disabled(mut self, on: bool) -> Self {
        self.disabled = on;
        self
    }

    /// Adds an empty first option (for "no status" filters).
    #[must_use]
    pub fn unlabeled(mut self, on: bool) -> Self {
        self.unlabeled = on;
        self
    }

    fn options(&self) -> Vec<(String, String)> {
        let all = [
            (LibraryStatus::Reading, "Reading"),
            (LibraryStatus::CaughtUp, "Caught up"),
            (LibraryStatus::PlanToRead, "Plan to read"),
            (LibraryStatus::OnHold, "On hold"),
            (LibraryStatus::Dropped, "Dropped"),
            (LibraryStatus::Completed, "Completed"),
        ];
        let mut options: Vec<_> = all
            .iter()
            .map(|(status, label)| (status.as_str().to_string(), label.to_string()))
            .collect();
        if self.unlabeled {
            options.insert(0, (String::new(), "Any status".to_string()));
        }
        options
    }
}

impl Render for StatusSelect {
    fn render(&self) -> Markup {
        let current = self.current.as_str();
        html! {
            span.select-wrap {
                select class="select select--status" name=(self.name)
                    aria-label="Reading status"
                    data-status=(current)
                    disabled=[self.disabled.then_some("disabled")]
                {
                    @for (value, label) in self.options() {
                        @let is_current = value == current;
                        option value=(value) selected=[is_current.then_some("selected")] { (label) }
                    }
                }
                svg.select__chev viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"
                    stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" {
                    path d="m6 9 6 6 6-6";
                }
            }
        }
    }
}

/// Rating 0–10 with an explicit "unrated" state.
///
/// Implemented with native radio inputs (visually hidden, labels styled as
/// the pill buttons) so the whole 0–10 scale is keyboard operable out of the
/// box — arrow keys move, space selects. `None` = unrated, nothing checked.
#[derive(Debug, Clone)]
pub struct Rating {
    name: String,
    value: Option<u8>,
    /// Show the numeric readout after the pills.
    with_value: bool,
}

impl Rating {
    /// `name` is the radio group name; `value` outside 0..=10 counts as unrated.
    #[must_use]
    pub fn new(name: impl Into<String>, value: Option<u8>) -> Self {
        let value = value.filter(|v| *v <= 10);
        Self {
            name: name.into(),
            value,
            with_value: true,
        }
    }

    /// Hides the numeric readout (dense rows).
    #[must_use]
    pub fn no_value(mut self) -> Self {
        self.with_value = false;
        self
    }
}

impl Render for Rating {
    fn render(&self) -> Markup {
        html! {
            fieldset.rating data-rating=(self.name) {
                legend.sr-only { "Rating out of 10" }
                @let is_clear = self.value.is_none();
                @for n in 0..=10u8 {
                    @let is_checked = self.value == Some(n);
                    input.sr-only type="radio" name=(self.name) value=(n.to_string())
                        id=(format!("{}-{n}", self.name))
                        checked=[is_checked.then_some("checked")];
                    label.rating__btn for=(format!("{}-{n}", self.name)) { (n.to_string()) }
                }
                input.sr-only type="radio" name=(self.name) value="" id=(format!("{}-clear", self.name))
                    checked=[is_clear.then_some("checked")];
                label.rating__btn.rating__btn--clear for=(format!("{}-clear", self.name))
                    title="Unrated" { "—" }
                @if self.with_value {
                    span class=(if self.value.is_some() { "rating__value" } else { "rating__value rating__value--none" }) {
                        @if let Some(v) = self.value {
                            (v.to_string())
                        } @else {
                            "unrated"
                        }
                    }
                }
            }
        }
    }
}

/// Text input with optional leading icon.
#[derive(Debug, Clone)]
pub struct TextInput<'a> {
    name: &'a str,
    id: Option<&'a str>,
    placeholder: &'a str,
    value: &'a str,
    icon: Option<crate::icons::Icon>,
    disabled: bool,
    input_type: &'static str,
}

impl<'a> TextInput<'a> {
    #[must_use]
    pub fn new(name: &'a str, placeholder: &'a str) -> Self {
        Self {
            name,
            id: None,
            placeholder,
            value: "",
            icon: None,
            disabled: false,
            input_type: "text",
        }
    }

    #[must_use]
    pub fn id(mut self, id: &'a str) -> Self {
        self.id = Some(id);
        self
    }

    #[must_use]
    pub fn value(mut self, value: &'a str) -> Self {
        self.value = value;
        self
    }

    #[must_use]
    pub fn icon(mut self, icon: crate::icons::Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    #[must_use]
    pub fn search(mut self) -> Self {
        self.input_type = "search";
        self
    }

    #[must_use]
    pub fn disabled(mut self, on: bool) -> Self {
        self.disabled = on;
        self
    }
}

impl Render for TextInput<'_> {
    fn render(&self) -> Markup {
        html! {
            span class=(if self.icon.is_some() { "row" } else { "" }) style="position:relative;width:100%" {
                @if let Some(icon) = self.icon {
                    span style="position:absolute;left:10px;top:50%;translate:0 -50%;color:var(--fg-faint);display:inline-flex" {
                        (icon.svg())
                    }
                }
                input.input
                    type=(self.input_type)
                    name=(self.name)
                    id=[self.id]
                    placeholder=(self.placeholder)
                    value=(self.value)
                    style=[self.icon.map(|_| "padding-left:34px")]
                    disabled=[self.disabled.then_some("disabled")];
            }
        }
    }
}

/// Label + control + hint stack.
#[derive(Debug, Clone)]
pub struct Field<'a, C: Render> {
    label: &'a str,
    control: C,
    hint: Option<&'a str>,
    for_id: Option<&'a str>,
}

impl<'a, C: Render> Field<'a, C> {
    #[must_use]
    pub fn new(label: &'a str, control: C) -> Self {
        Self {
            label,
            control,
            hint: None,
            for_id: None,
        }
    }

    #[must_use]
    pub fn hint(mut self, hint: &'a str) -> Self {
        self.hint = Some(hint);
        self
    }

    /// `for=` target of the label.
    #[must_use]
    pub fn for_id(mut self, id: &'a str) -> Self {
        self.for_id = Some(id);
        self
    }
}

impl<C: Render> Render for Field<'_, C> {
    fn render(&self) -> Markup {
        html! {
            div.field {
                label.field__label for=[self.for_id] { (self.label) }
                (self.control)
                @if let Some(hint) = self.hint {
                    span.field__hint { (hint) }
                }
            }
        }
    }
}

/// A keyboard key cap.
#[must_use]
pub fn kbd(text: &str) -> Markup {
    html! { kbd.kbd { (text) } }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(m: Markup) -> String {
        m.into_string()
    }

    #[test]
    fn status_select_marks_current() {
        let html = s(StatusSelect::new("status", LibraryStatus::OnHold).render());
        assert!(html.contains("aria-label=\"Reading status\""));
        assert!(html.contains("data-status=\"on_hold\""));
        assert!(html.contains("value=\"on_hold\" selected"));
        assert!(html.contains(">On hold<"));
    }

    #[test]
    fn status_select_unlabeled_option() {
        let html = s(StatusSelect::new("f", LibraryStatus::Reading)
            .unlabeled(true)
            .render());
        assert!(html.contains("value=\"\" >Any status<") || html.contains("Any status"));
    }

    #[test]
    fn rating_checks_value_and_offers_clear() {
        let html = s(Rating::new("rating", Some(7)).render());
        assert!(html.contains("checked=\"checked\""));
        assert!(html.contains("rating__value\">7<"));
        assert!(html.contains("rating-7"));

        let unrated = s(Rating::new("r2", None).render());
        assert!(unrated.contains("rating__value rating__value--none"));
        assert!(unrated.contains(">unrated<"));
    }

    #[test]
    fn rating_clamps_out_of_range() {
        let html = s(Rating::new("r", Some(250)).render());
        assert!(html.contains(">unrated<"));
    }

    #[test]
    fn text_input_with_icon_offsets_padding() {
        let html = s(TextInput::new("q", "Search library…")
            .search()
            .icon(crate::icons::Icon::Search)
            .render());
        assert!(html.contains("placeholder=\"Search library…\""));
        assert!(html.contains("padding-left:34px"));
        assert!(html.contains("type=\"search\""));
    }
}
