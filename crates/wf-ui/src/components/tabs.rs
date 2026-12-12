//! Text tabs: the selected tab carries a 2px ink underline. Switching views
//! is an island's concern; the markup carries the roles.

use maud::{Markup, Render, html};

/// One tab: `(label, selected)`.
#[derive(Debug, Clone)]
pub struct TabItem<'a> {
    pub label: &'a str,
    pub selected: bool,
    pub disabled: bool,
}

impl<'a> TabItem<'a> {
    #[must_use]
    pub fn new(label: &'a str) -> Self {
        Self {
            label,
            selected: false,
            disabled: false,
        }
    }

    #[must_use]
    pub fn selected(mut self, on: bool) -> Self {
        self.selected = on;
        self
    }

    #[must_use]
    pub fn disabled(mut self, on: bool) -> Self {
        self.disabled = on;
        self
    }
}

/// A tablist of text tabs.
#[derive(Debug, Clone)]
pub struct Tabs<'a> {
    items: Vec<TabItem<'a>>,
    aria_label: &'a str,
}

impl<'a> Tabs<'a> {
    #[must_use]
    pub fn new(items: Vec<TabItem<'a>>) -> Self {
        Self {
            items,
            aria_label: "Views",
        }
    }

    #[must_use]
    pub fn aria_label(mut self, label: &'a str) -> Self {
        self.aria_label = label;
        self
    }
}

impl Render for Tabs<'_> {
    fn render(&self) -> Markup {
        html! {
            div.tabs role="tablist" aria-label=(self.aria_label) {
                @for item in &self.items {
                    button.tab type="button" role="tab"
                        aria-selected=(if item.selected { "true" } else { "false" })
                        tabindex=(if item.selected { "0" } else { "-1" })
                        disabled=[item.disabled.then_some("disabled")]
                    {
                        (item.label)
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
    fn tabs_roles() {
        let html = Tabs::new(vec![
            TabItem::new("All").selected(true),
            TabItem::new("Unread"),
            TabItem::new("Done").disabled(true),
        ])
        .render()
        .into_string();
        assert!(html.contains("role=\"tablist\""));
        assert!(html.contains("aria-selected=\"true\""));
        assert!(html.contains("aria-selected=\"false\""));
        assert!(html.contains("tabindex=\"-1\""));
        assert!(html.contains("disabled"));
    }
}
