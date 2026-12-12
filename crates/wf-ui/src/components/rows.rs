//! Row-shaped components: chapter rows, work cards, progress, data tables.

use maud::{Markup, Render, html};

use crate::components::CoverImage;
use crate::components::CoverSize;
use crate::components::badge::{SourceBadge, library_status_badge, unread_badge};
use crate::components::button::icon_button;
use crate::components::card::Cover;
use crate::components::controls::StatusSelect;
use crate::icons::Icon;
use wf_core::kinds::LibraryStatus;

/// Reading progress: 0.0 … 1.0, clamped.
#[derive(Debug, Clone, PartialEq)]
pub struct Progress {
    value: f32,
    tone: ProgressTone,
    thin: bool,
    label: Option<String>,
    /// Accessible name for the meter.
    name: String,
}

/// Colour of the filled portion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgressTone {
    Accent,
    Unread,
    Ok,
}

impl Progress {
    /// `value` is clamped to 0.0…1.0.
    #[must_use]
    pub fn new(value: f32) -> Self {
        Self {
            value: value.clamp(0.0, 1.0),
            tone: ProgressTone::Accent,
            thin: false,
            label: None,
            name: "Progress".to_string(),
        }
    }

    #[must_use]
    pub fn tone(mut self, tone: ProgressTone) -> Self {
        self.tone = tone;
        self
    }

    /// 4px hairline variant (reader top bar).
    #[must_use]
    pub fn thin(mut self, on: bool) -> Self {
        self.thin = on;
        self
    }

    /// Caption below the bar.
    #[must_use]
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Accessible name (defaults to "Progress").
    #[must_use]
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// The reader chrome bar: absolutely-positioned thin bar, no label.
    #[must_use]
    pub fn reader(value: f32) -> Markup {
        let pct = format!("{:.0}", value.clamp(0.0, 1.0) * 100.0)
            .parse::<u32>()
            .unwrap_or(0);
        html! {
            div.reader-bar role="progressbar" aria-label="Reading progress"
                aria-valuemin="0" aria-valuemax="100" aria-valuenow=(pct) {
                div.reader-bar__fill style=(format!("width:{pct}%")) {}
                span.reader-bar__meta { (format!("{pct}%")) }
            }
        }
    }
}

impl Render for Progress {
    fn render(&self) -> Markup {
        let pct = format!("{:.0}", self.value * 100.0)
            .parse::<u32>()
            .unwrap_or(0);
        let tone = match self.tone {
            ProgressTone::Accent => "",
            ProgressTone::Unread => " progress--unread",
            ProgressTone::Ok => " progress--ok",
        };
        let shape = if self.thin { " progress--thin" } else { "" };
        html! {
            div {
                div
                    class=(format!("progress{tone}{shape}"))
                    role="progressbar"
                    aria-label=(self.name)
                    aria-valuemin="0" aria-valuemax="100" aria-valuenow=(pct)
                {
                    div.progress__fill style=(format!("width:{pct}%")) {}
                }
                @if let Some(label) = &self.label {
                    div.progress__label { (label) }
                }
            }
        }
    }
}

/// Visual state of a chapter row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChapterState {
    /// Amber bar + bright title.
    Unread,
    /// Dimmed.
    Read,
    /// Content is being fetched from the source.
    Fetching,
    /// The fetch failed.
    Failed,
}

impl ChapterState {
    const CLASS: fn(Self) -> &'static str = |s| match s {
        ChapterState::Unread => "chapter-row--unread",
        ChapterState::Read => "chapter-row--read",
        ChapterState::Fetching => "",
        ChapterState::Failed => "",
    };
}

/// One row in a chapter table.
#[derive(Debug, Clone)]
pub struct ChapterRow<'a> {
    index: u32,
    title: &'a str,
    href: &'a str,
    meta: &'a str,
    state: ChapterState,
    actions: Option<Markup>,
}

impl<'a> ChapterRow<'a> {
    #[must_use]
    pub fn new(index: u32, title: &'a str, href: &'a str) -> Self {
        Self {
            index,
            title,
            href,
            meta: "",
            state: ChapterState::Unread,
            actions: None,
        }
    }

    /// Secondary line: date, word count, …
    #[must_use]
    pub fn meta(mut self, meta: &'a str) -> Self {
        self.meta = meta;
        self
    }

    #[must_use]
    pub fn state(mut self, state: ChapterState) -> Self {
        self.state = state;
        self
    }

    /// Right-aligned controls (open-at-source, mark read, …).
    #[must_use]
    pub fn actions(mut self, actions: Markup) -> Self {
        self.actions = Some(actions);
        self
    }
}

impl Render for ChapterRow<'_> {
    fn render(&self) -> Markup {
        let state_class = ChapterState::CLASS(self.state);
        html! {
            div class=(format!("chapter-row {state_class}")) {
                span.chapter-row__num { (self.index) }
                div style="min-width:0" {
                    a.chapter-row__title href=(self.href) { (self.title) }
                    @if !self.meta.is_empty() {
                        div.chapter-row__meta { (self.meta) }
                    }
                }
                div.chapter-row__actions {
                    @if self.state == ChapterState::Fetching {
                        span.badge.badge--info {
                            (Icon::Loader.svg())
                            "Fetching…"
                        }
                    } @else if self.state == ChapterState::Failed {
                        span.badge.badge--danger {
                            (Icon::Alert.svg())
                            "Fetch failed"
                        }
                    }
                    @if let Some(actions) = &self.actions {
                        (actions)
                    }
                }
            }
        }
    }
}

/// A work in the library grid.
#[derive(Debug, Clone)]
pub struct WorkCard<'a> {
    title: &'a str,
    author: &'a str,
    href: &'a str,
    cover: CoverImage<'a>,
    progress: f32,
    progress_label: &'a str,
    unread: u32,
    status: LibraryStatus,
    sources: Vec<SourceBadge<'a>>,
    status_control: bool,
    quick_actions: Option<Markup>,
}

impl<'a> WorkCard<'a> {
    #[must_use]
    pub fn new(title: &'a str, author: &'a str, href: &'a str) -> Self {
        Self {
            title,
            author,
            href,
            cover: CoverImage::Placeholder {
                initial: title.chars().next().unwrap_or('?'),
            },
            progress: 0.0,
            progress_label: "",
            unread: 0,
            status: LibraryStatus::Reading,
            sources: Vec::new(),
            status_control: true,
            quick_actions: None,
        }
    }

    #[must_use]
    pub fn cover(mut self, cover: CoverImage<'a>) -> Self {
        self.cover = cover;
        self
    }

    #[must_use]
    pub fn progress(mut self, value: f32, label: &'a str) -> Self {
        self.progress = value;
        self.progress_label = label;
        self
    }

    #[must_use]
    pub fn unread(mut self, count: u32) -> Self {
        self.unread = count;
        self
    }

    #[must_use]
    pub fn status(mut self, status: LibraryStatus) -> Self {
        self.status = status;
        self
    }

    #[must_use]
    pub fn source(mut self, source: SourceBadge<'a>) -> Self {
        self.sources.push(source);
        self
    }

    /// Hides the status select (e.g. in search results).
    #[must_use]
    pub fn no_status_control(mut self) -> Self {
        self.status_control = false;
        self
    }

    /// Icon row at the bottom (sync, archive, delete, …).
    #[must_use]
    pub fn quick_actions(mut self, actions: Markup) -> Self {
        self.quick_actions = Some(actions);
        self
    }
}

impl Render for WorkCard<'_> {
    fn render(&self) -> Markup {
        html! {
            article.work-card {
                div.work-card__head {
                    a.work-card__cover-wrap href=(self.href) aria-label=(format!("Open {}", self.title)) {
                        (Cover::new(self.cover.clone()).size(CoverSize::Fill))
                    }
                    div style="min-width:0;flex:1" {
                        a.work-card__title href=(self.href) { (self.title) }
                        p.work-card__author { (self.author) }
                        div.work-card__badges {
                            (library_status_badge(self.status))
                            @if self.unread > 0 {
                                (unread_badge(self.unread))
                            }
                            @for source in &self.sources {
                                (source)
                            }
                        }
                    }
                }
                (Progress::new(self.progress)
                    .label(self.progress_label)
                    .name(format!("{} progress", self.title)))
                div.work-card__foot {
                    @if self.status_control {
                        div style="min-width:150px" {
                            (StatusSelect::new("status", self.status))
                        }
                    }
                    div.row style="margin-left:auto;gap:2px" {
                        @if let Some(actions) = &self.quick_actions {
                            (actions)
                        } @else {
                            (icon_button(Icon::Refresh, "Sync now"))
                            (icon_button(Icon::Download, "Download for offline"))
                            (icon_button(Icon::Ellipsis, "More actions"))
                        }
                    }
                }
            }
        }
    }
}

/// Data table with a sticky header.
///
/// `numeric_cols` lists the indexes of right-aligned columns; `rows` are
/// pre-rendered `<tr>` contents.
#[derive(Debug, Clone)]
pub struct DataTable<'a> {
    headers: &'a [&'a str],
    rows: &'a [Markup],
    caption: Option<&'a str>,
    numeric_cols: &'a [usize],
}

impl<'a> DataTable<'a> {
    #[must_use]
    pub fn new(headers: &'a [&'a str], rows: &'a [Markup]) -> Self {
        Self {
            headers,
            rows,
            caption: None,
            numeric_cols: &[],
        }
    }

    #[must_use]
    pub fn caption(mut self, caption: &'a str) -> Self {
        self.caption = Some(caption);
        self
    }

    #[must_use]
    pub fn numeric_cols(mut self, cols: &'a [usize]) -> Self {
        self.numeric_cols = cols;
        self
    }
}

impl Render for DataTable<'_> {
    fn render(&self) -> Markup {
        html! {
            div.table-wrap {
                table.table {
                    @if let Some(caption) = self.caption {
                        caption.sr-only { (caption) }
                    }
                    thead {
                        tr {
                            @for (i, header) in self.headers.iter().enumerate() {
                                th scope="col" class=[self.numeric_cols.contains(&i).then_some("num")] { (header) }
                            }
                        }
                    }
                    tbody {
                        @for row in self.rows {
                            (row)
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maud::html;

    fn s(m: Markup) -> String {
        m.into_string()
    }

    #[test]
    fn progress_clamps_and_labels() {
        let html = s(Progress::new(1.7).label("7 of 10").render());
        assert!(html.contains("width:100%"));
        assert!(html.contains("aria-valuenow=\"100\""));
        assert!(html.contains("7 of 10"));
        let html = s(Progress::new(0.25).render());
        assert!(html.contains("width:25%"));
    }

    #[test]
    fn chapter_row_states() {
        let unread = s(ChapterRow::new(12, "Chapter 12", "/reader/1").render());
        assert!(unread.contains("chapter-row--unread"));
        assert!(unread.contains("href=\"/reader/1\""));
        assert!(unread.contains(">12</span>"));

        let read = s(ChapterRow::new(11, "Chapter 11", "/r")
            .state(ChapterState::Read)
            .render());
        assert!(read.contains("chapter-row--read"));

        let fetching = s(ChapterRow::new(13, "C", "/r")
            .state(ChapterState::Fetching)
            .render());
        assert!(fetching.contains("Fetching…"));
        let failed = s(ChapterRow::new(14, "C", "/r")
            .state(ChapterState::Failed)
            .render());
        assert!(failed.contains("Fetch failed"));
    }

    #[test]
    fn work_card_defaults_and_parts() {
        let html = s(WorkCard::new("Worm", "Wildbow", "/work/1")
            .progress(0.4, "42 of 100 read")
            .unread(9)
            .source(SourceBadge::new(
                "parahumans",
                wf_core::kinds::SourceHealth::Ok,
            ))
            .render());
        assert!(html.contains(">Worm<"));
        assert!(html.contains(">Wildbow<"));
        assert!(html.contains("badge--unread"));
        assert!(html.contains(">9<"));
        assert!(html.contains("aria-label=\"Open Worm\""));
        assert!(html.contains("aria-label=\"Worm progress\""));
        assert!(html.contains("aria-label=\"Sync now\""));
    }

    #[test]
    fn data_table_numeric_alignment() {
        let rows = [html! { tr { td { "a" } td.num { "3" } } }];
        let html = s(DataTable::new(&["Name", "N"], &rows)
            .numeric_cols(&[1])
            .caption("demo")
            .render());
        assert!(html.contains("<caption class=\"sr-only\">demo</caption>"));
        assert!(html.contains("class=\"num\""));
        assert!(html.contains("<thead>"));
    }
}
