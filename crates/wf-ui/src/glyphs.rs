//! The authored glyph set.
//!
//! The world communicates in type; these marks exist only where a text
//! label cannot fit (a per-row menu trigger, a dialog close, the select
//! chevron) or where a text label needs to say it opens something (the
//! caret after a menu's name). One consistent 1.5 stroke on a 24 grid, drawn here — no icon
//! library, no emoji, no Unicode stand-ins. All are decorative: carriers of
//! an adjacent text label or `aria-label`.

use maud::{Markup, Render, html};

/// A glyph shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Glyph {
    /// Two crossed strokes — dismiss/close.
    Close,
    /// Three dots — opens a small menu.
    More,
    /// A downward angle — the select chevron.
    ChevronDown,
    /// A left angle — back / previous.
    ChevronLeft,
    /// A right angle — next.
    ChevronRight,
}

impl Glyph {
    /// The inner markup, drawn on a 24 grid with square caps.
    #[must_use]
    pub fn body(self) -> &'static str {
        match self {
            Glyph::Close => r#"<path d="M6 6l12 12"/><path d="M18 6L6 18"/>"#,
            Glyph::More => {
                r#"<circle cx="5" cy="12" r="1.4" fill="currentColor" stroke="none"/><circle cx="12" cy="12" r="1.4" fill="currentColor" stroke="none"/><circle cx="19" cy="12" r="1.4" fill="currentColor" stroke="none"/>"#
            }
            Glyph::ChevronDown => r#"<path d="m5 9 7 7 7-7"/>"#,
            Glyph::ChevronLeft => r#"<path d="M15 5l-7 7 7 7"/>"#,
            Glyph::ChevronRight => r#"<path d="m9 5 7 7-7 7"/>"#,
        }
    }

    /// Class used by the stylesheet to size the mark.
    #[must_use]
    pub const fn class(self) -> &'static str {
        match self {
            Glyph::ChevronDown => "select__glyph glyph",
            _ => "glyph",
        }
    }
}

impl Render for Glyph {
    fn render(&self) -> Markup {
        html! {
            svg class=(self.class()) viewBox="0 0 24 24" fill="none" stroke="currentColor"
                stroke-width="1.5" stroke-linecap="square" aria-hidden="true" focusable="false"
            {
                (maud::PreEscaped(self.body()))
            }
        }
    }
}

/// The downward angle that follows a menu's name, saying it opens
/// something. The select's chevron at the select's size.
pub struct Caret;

impl Render for Caret {
    fn render(&self) -> Markup {
        html! {
            svg class="glyph glyph--caret" viewBox="0 0 24 24" fill="none" stroke="currentColor"
                stroke-width="1.5" stroke-linecap="square" aria-hidden="true" focusable="false"
            {
                (maud::PreEscaped(Glyph::ChevronDown.body()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glyphs_are_aria_hidden_svg() {
        for g in [
            Glyph::Close,
            Glyph::More,
            Glyph::ChevronDown,
            Glyph::ChevronLeft,
            Glyph::ChevronRight,
        ] {
            let html = g.render().into_string();
            assert!(html.starts_with("<svg"));
            assert!(html.contains("aria-hidden=\"true\""));
            assert!(html.contains("viewBox=\"0 0 24 24\""));
            assert!(!html.contains("style="));
        }
        let caret = Caret.render().into_string();
        assert!(caret.starts_with("<svg"));
        assert!(caret.contains("glyph--caret"));
        assert!(caret.contains("aria-hidden=\"true\""));
    }
}
