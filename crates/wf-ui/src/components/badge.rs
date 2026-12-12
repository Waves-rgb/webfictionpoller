//! Badges, chips, source and sync indicators.

use maud::{Markup, Render, html};

use crate::icons::Icon;
use wf_core::kinds::{LibraryStatus, PublishStatus, SourceHealth};

/// Tone controls the colours; mapping lives here so pages can't invent new
/// palettes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadgeTone {
    Neutral,
    Accent,
    Unread,
    Ok,
    Warn,
    Danger,
    Info,
    Outline,
}

impl BadgeTone {
    const CLASS: fn(Self) -> &'static str = |t| match t {
        BadgeTone::Neutral => "badge--neutral",
        BadgeTone::Accent => "badge--accent",
        BadgeTone::Unread => "badge--unread",
        BadgeTone::Ok => "badge--ok",
        BadgeTone::Warn => "badge--warn",
        BadgeTone::Danger => "badge--danger",
        BadgeTone::Info => "badge--info",
        BadgeTone::Outline => "badge--outline",
    };
}

/// A pill badge. `count` renders numbers tabular and right-sized.
#[derive(Debug, Clone)]
pub struct Badge {
    text: String,
    tone: BadgeTone,
    dot: bool,
    count: bool,
}

impl Badge {
    #[must_use]
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            tone: BadgeTone::Neutral,
            dot: false,
            count: false,
        }
    }

    #[must_use]
    pub fn tone(mut self, tone: BadgeTone) -> Self {
        self.tone = tone;
        self
    }

    /// Prepends the little status dot.
    #[must_use]
    pub fn dot(mut self, on: bool) -> Self {
        self.dot = on;
        self
    }

    /// Numeric badge (tabular figures, min width for alignment).
    #[must_use]
    pub fn count(mut self, on: bool) -> Self {
        self.count = on;
        self
    }
}

impl Render for Badge {
    fn render(&self) -> Markup {
        let class = format!("badge {}", BadgeTone::CLASS(self.tone));
        let count_class = if self.count { " badge--count" } else { "" };
        html! {
            span class=(format!("{class}{count_class}")) {
                @if self.dot {
                    span.badge__dot {}
                }
                (self.text)
            }
        }
    }
}

/// The amber "N unread" pill; `99+` caps the width.
#[must_use]
pub fn unread_badge(count: u32) -> Badge {
    let text = if count > 99 {
        "99+".to_string()
    } else {
        count.to_string()
    };
    Badge::new(text).tone(BadgeTone::Unread).count(true)
}

/// A bordered chip for tags, sources, genres.
#[derive(Debug, Clone)]
pub struct Chip<'a> {
    text: &'a str,
    icon: Option<Icon>,
}

impl<'a> Chip<'a> {
    #[must_use]
    pub fn new(text: &'a str) -> Self {
        Self { text, icon: None }
    }

    #[must_use]
    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }
}

impl Render for Chip<'_> {
    fn render(&self) -> Markup {
        html! {
            span.chip {
                @if let Some(icon) = self.icon {
                    (icon.svg())
                }
                (self.text)
            }
        }
    }
}

/// A source (site) a work is tracked on: glyph with the initial, the name,
/// and the poll health as a coloured dot.
#[derive(Debug, Clone)]
pub struct SourceBadge<'a> {
    name: &'a str,
    health: SourceHealth,
}

impl<'a> SourceBadge<'a> {
    #[must_use]
    pub fn new(name: &'a str, health: SourceHealth) -> Self {
        Self { name, health }
    }
}

impl Render for SourceBadge<'_> {
    fn render(&self) -> Markup {
        let initial = self.name.chars().next().unwrap_or('?').to_ascii_uppercase();
        html! {
            span.source-badge data-health=(self.health.as_str()) {
                span.source-badge__glyph aria-hidden="true" { (initial) }
                (self.name)
                span.badge__dot style=(format!("background: {}", health_color(self.health))) title=(self.health.as_str()) {}
            }
        }
    }
}

/// OKLCH colour for the source-health dot (inline `style`; CSP allows
/// `style-src 'unsafe-inline'`).
#[must_use]
pub fn health_color(health: SourceHealth) -> &'static str {
    match health {
        SourceHealth::Ok => "var(--ok)",
        SourceHealth::Restricted => "var(--warn)",
        SourceHealth::Blocked => "var(--danger)",
        SourceHealth::RateLimited => "var(--warn)",
        SourceHealth::NotFound | SourceHealth::Gone => "var(--fg-faint)",
        SourceHealth::Error => "var(--danger)",
    }
}

/// Human label for a source health state.
#[must_use]
pub fn health_label(health: SourceHealth) -> &'static str {
    match health {
        SourceHealth::Ok => "Healthy",
        SourceHealth::Restricted => "Login required",
        SourceHealth::Blocked => "Blocked",
        SourceHealth::RateLimited => "Rate limited",
        SourceHealth::NotFound => "Not found",
        SourceHealth::Gone => "Removed",
        SourceHealth::Error => "Failing",
    }
}

/// Badge for a [`SourceHealth`].
#[must_use]
pub fn health_badge(health: SourceHealth) -> Badge {
    let tone = match health {
        SourceHealth::Ok => BadgeTone::Ok,
        SourceHealth::Restricted | SourceHealth::RateLimited => BadgeTone::Warn,
        SourceHealth::Blocked | SourceHealth::Error => BadgeTone::Danger,
        SourceHealth::NotFound | SourceHealth::Gone => BadgeTone::Neutral,
    };
    Badge::new(health_label(health)).tone(tone).dot(true)
}

/// Badge for the user's reading status.
#[must_use]
pub fn library_status_badge(status: LibraryStatus) -> Badge {
    let (tone, label) = match status {
        LibraryStatus::Reading => (BadgeTone::Accent, "Reading"),
        LibraryStatus::CaughtUp => (BadgeTone::Ok, "Caught up"),
        LibraryStatus::PlanToRead => (BadgeTone::Info, "Plan to read"),
        LibraryStatus::OnHold => (BadgeTone::Warn, "On hold"),
        LibraryStatus::Dropped => (BadgeTone::Neutral, "Dropped"),
        LibraryStatus::Completed => (BadgeTone::Outline, "Completed"),
    };
    Badge::new(label).tone(tone).dot(true)
}

/// Badge for the site-reported publication status.
#[must_use]
pub fn publish_badge(status: PublishStatus) -> Badge {
    let (tone, label) = match status {
        PublishStatus::Ongoing => (BadgeTone::Ok, "Ongoing"),
        PublishStatus::Hiatus => (BadgeTone::Warn, "Hiatus"),
        PublishStatus::Completed => (BadgeTone::Info, "Completed"),
        PublishStatus::Unknown => (BadgeTone::Neutral, "Unknown"),
    };
    Badge::new(label).tone(tone)
}

/// Live-sync indicator with a pinging dot (idle = static grey).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncState {
    Idle,
    Active,
    Error,
    Offline,
}

#[derive(Debug, Clone)]
pub struct SyncStatus<'a> {
    state: SyncState,
    label: Option<&'a str>,
}

impl<'a> SyncStatus<'a> {
    #[must_use]
    pub fn new(state: SyncState) -> Self {
        Self { state, label: None }
    }

    /// Overrides the derived label.
    #[must_use]
    pub fn label(mut self, label: &'a str) -> Self {
        self.label = Some(label);
        self
    }

    fn derived_label(&self) -> &'static str {
        match self.state {
            SyncState::Idle => "Up to date",
            SyncState::Active => "Syncing",
            SyncState::Error => "Sync failed",
            SyncState::Offline => "Offline",
        }
    }
}

impl Render for SyncStatus<'_> {
    fn render(&self) -> Markup {
        let state = match self.state {
            SyncState::Idle => "idle",
            SyncState::Active => "active",
            SyncState::Error => "error",
            SyncState::Offline => "offline",
        };
        html! {
            span class=(format!("sync-status sync-status--{state}")) role="status" {
                span.sync-status__dot aria-hidden="true" {}
                (self.label.unwrap_or_else(|| self.derived_label()))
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
    fn unread_badge_caps_at_99() {
        assert!(s(unread_badge(12).render()).contains(">12</span>"));
        assert!(s(unread_badge(250).render()).contains(">99+</span>"));
        assert!(s(unread_badge(7).render()).contains("badge--unread"));
        assert!(s(unread_badge(7).render()).contains("badge--count"));
    }

    #[test]
    fn status_badges_map_to_tones() {
        assert!(s(library_status_badge(LibraryStatus::Reading).render()).contains("badge--accent"));
        assert!(s(library_status_badge(LibraryStatus::CaughtUp).render()).contains("badge--ok"));
        assert!(s(publish_badge(PublishStatus::Hiatus).render()).contains(">Hiatus<"));
    }

    #[test]
    fn source_badge_carries_glyph_and_health() {
        let html = s(SourceBadge::new("royalroad", SourceHealth::Blocked).render());
        assert!(html.contains(">R</span>"));
        assert!(html.contains("data-health=\"blocked\""));
        assert!(html.contains("var(--danger)"));
    }

    #[test]
    fn sync_status_states() {
        assert!(s(SyncStatus::new(SyncState::Idle).render()).contains("sync-status--idle"));
        assert!(s(SyncStatus::new(SyncState::Active).render()).contains(">Syncing<"));
        assert!(s(SyncStatus::new(SyncState::Error).label(" boom").render()).contains("> boom<"));
    }
}
