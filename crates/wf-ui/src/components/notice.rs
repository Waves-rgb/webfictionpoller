//! Notices: bordered slips carrying a result inline. The state colour shows
//! as a 10px solid square and in the text colour, never as a fill.

use maud::{Markup, Render, html};

/// The tone of a notice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeTone {
    /// A source is slow or degraded.
    Degraded,
    /// Something failed; the copy names the problem and the recovery.
    Failure,
    /// A confirmed result (carries the interactive blue, not a new colour).
    Success,
}

impl NoticeTone {
    const CLASS: fn(Self) -> &'static str = |t| match t {
        NoticeTone::Degraded => "notice--degraded",
        NoticeTone::Failure => "notice--failure",
        NoticeTone::Success => "notice--success",
    };
}

/// A boxed notice with optional trailing actions (buttons or links).
#[derive(Debug, Clone)]
pub struct Notice<'a> {
    tone: NoticeTone,
    body: &'a str,
    actions: Option<Markup>,
    role: Option<&'a str>,
}

impl<'a> Notice<'a> {
    #[must_use]
    pub fn new(tone: NoticeTone, body: &'a str) -> Self {
        Self {
            tone,
            body,
            actions: None,
            role: None,
        }
    }

    /// Trailing action markup (rendered buttons/links).
    #[must_use]
    pub fn actions(mut self, actions: Markup) -> Self {
        self.actions = Some(actions);
        self
    }

    /// `role` for live regions ("status", "alert").
    #[must_use]
    pub fn role(mut self, role: &'a str) -> Self {
        self.role = Some(role);
        self
    }
}

impl Render for Notice<'_> {
    fn render(&self) -> Markup {
        html! {
            div class=(format!("notice {}", NoticeTone::CLASS(self.tone)))
                role=[self.role]
            {
                span.notice__sq aria-hidden="true" {}
                span.notice__body {
                    (self.body)
                    @if let Some(actions) = &self.actions {
                        div.notice__actions { (actions) }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::Button;

    #[test]
    fn notice_carries_tone_and_actions() {
        let html = Notice::new(
            NoticeTone::Failure,
            "webfictionpoller could not reach the server.",
        )
        .actions(Button::quiet("Retry").render())
        .role("alert")
        .render()
        .into_string();
        assert!(html.contains("notice--failure"));
        assert!(html.contains("role=\"alert\""));
        assert!(html.contains("notice__sq"));
        assert!(html.contains("Retry"));
    }

    #[test]
    fn tones_map_to_classes() {
        assert!(
            Notice::new(NoticeTone::Degraded, "slow")
                .render()
                .into_string()
                .contains("notice--degraded")
        );
        assert!(
            Notice::new(NoticeTone::Success, "done")
                .render()
                .into_string()
                .contains("notice--success")
        );
    }
}
