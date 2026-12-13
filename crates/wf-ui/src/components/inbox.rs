//! The Inbox's own parts: the masthead, the part-number plate (the
//! signature move), the source square, the fact line, the row, the group
//! heading, the hiatus box, skeleton rows and the empty state.

use maud::{Markup, Render, html};
use serde::Serialize;

use crate::components::link::link_quiet_external;
use crate::glyphs::Glyph;

/// Which source a serial comes from, and therefore the lead colour of its
/// square. Custom providers draw from a fixed four-colour cycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceLead {
    RoyalRoad,
    SpaceBattles,
    SufficientVelocity,
    QuestionableQuesting,
    ArchiveOfOurOwn,
    FanFiction,
    NovelDex,
    Dreamy,
    MangaDex,
    AtsuMoe,
    /// Cycle position 0–3 for custom providers.
    Custom(u8),
}

impl SourceLead {
    /// Human label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            SourceLead::RoyalRoad => "Royal Road",
            SourceLead::SpaceBattles => "SpaceBattles",
            SourceLead::SufficientVelocity => "Sufficient Velocity",
            SourceLead::QuestionableQuesting => "Questionable Questing",
            SourceLead::ArchiveOfOurOwn => "Archive of Our Own",
            SourceLead::FanFiction => "FanFiction.net",
            SourceLead::NovelDex => "NovelDex",
            SourceLead::Dreamy => "Dreamy",
            SourceLead::MangaDex => "MangaDex",
            SourceLead::AtsuMoe => "atsu.moe",
            // The label of a custom provider is carried by the row; the
            // square only needs the cycle colour.
            SourceLead::Custom(_) => "Custom source",
        }
    }

    /// The CSS custom property holding this source's lead colour.
    #[must_use]
    pub const fn css_var(self) -> &'static str {
        match self {
            SourceLead::RoyalRoad => "--lead-royalroad",
            SourceLead::SpaceBattles => "--lead-spacebattles",
            SourceLead::SufficientVelocity => "--lead-sufficientvelocity",
            SourceLead::QuestionableQuesting => "--lead-questionablequesting",
            SourceLead::ArchiveOfOurOwn => "--lead-archiveofourown",
            SourceLead::FanFiction => "--lead-fanfiction",
            SourceLead::NovelDex => "--lead-noveldex",
            SourceLead::Dreamy => "--lead-dreamy",
            SourceLead::MangaDex => "--lead-mangadex",
            SourceLead::AtsuMoe => "--lead-atsumoe",
            SourceLead::Custom(n) => match n % 4 {
                0 => "--lead-cycle-1",
                1 => "--lead-cycle-2",
                2 => "--lead-cycle-3",
                _ => "--lead-cycle-4",
            },
        }
    }

    /// Stable identifier used by the island data and the `source` filter.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            SourceLead::RoyalRoad => "royalroad",
            SourceLead::SpaceBattles => "spacebattles",
            SourceLead::SufficientVelocity => "sufficientvelocity",
            SourceLead::QuestionableQuesting => "questionablequesting",
            SourceLead::ArchiveOfOurOwn => "archiveofourown",
            SourceLead::FanFiction => "fanfiction",
            SourceLead::NovelDex => "noveldex",
            SourceLead::Dreamy => "dreamy",
            SourceLead::MangaDex => "mangadex",
            SourceLead::AtsuMoe => "atsumoe",
            SourceLead::Custom(n) => match n % 4 {
                0 => "custom-1",
                1 => "custom-2",
                2 => "custom-3",
                _ => "custom-4",
            },
        }
    }

    /// Parses a filter key; unknown keys fall back to Royal Road.
    #[must_use]
    pub fn from_key(key: &str) -> Self {
        match key {
            "spacebattles" => SourceLead::SpaceBattles,
            "sufficientvelocity" => SourceLead::SufficientVelocity,
            "questionablequesting" => SourceLead::QuestionableQuesting,
            "archiveofourown" => SourceLead::ArchiveOfOurOwn,
            "fanfiction" => SourceLead::FanFiction,
            "noveldex" => SourceLead::NovelDex,
            "dreamy" => SourceLead::Dreamy,
            "mangadex" => SourceLead::MangaDex,
            "atsumoe" => SourceLead::AtsuMoe,
            "custom-1" => SourceLead::Custom(0),
            "custom-2" => SourceLead::Custom(1),
            "custom-3" => SourceLead::Custom(2),
            "custom-4" => SourceLead::Custom(3),
            _ => SourceLead::RoyalRoad,
        }
    }
}

impl Serialize for SourceLead {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.key())
    }
}

/// The 10px lead-colour square beside a title. The lead colour is picked by
/// a `data-lead` hook in the stylesheet — never an inline style.
#[derive(Debug, Clone, Copy)]
pub struct SourceSquare(pub SourceLead);

impl Render for SourceSquare {
    fn render(&self) -> Markup {
        html! {
            span.sq data-lead=(self.0.key()) aria-hidden="true" {}
        }
    }
}

/// The part-number plate: 56 × 40 px of solid red (44 × 34 on the phone),
/// radius 2px, the next part's number at 24px weight 700. The row's primary
/// link — it opens the next part in the reader. Read rows carry the outline.
#[derive(Debug, Clone)]
pub struct Plate<'a> {
    pub number: &'a str,
    pub href: &'a str,
    /// Accessible name: which work and what it opens.
    pub aria: &'a str,
    pub read: bool,
}

impl Render for Plate<'_> {
    fn render(&self) -> Markup {
        let class = if self.read {
            "plate plate--read"
        } else {
            "plate"
        };
        html! {
            a class=(class)
                href=(self.href)
                aria-label=(self.aria)
            {
                (self.number)
            }
        }
    }
}

/// A fact-line segment: text, or the hiatus box.
#[derive(Debug, Clone)]
pub enum FactSeg {
    Text(String),
    /// A fact that yields first on a narrow screen (the size of a part).
    Minor(String),
    Hiatus,
    /// Emphasised lead segment (`resume · 62% in`).
    Lead(String),
}

/// Joins the items of a wrapping dotted line (the fact line, a degraded
/// source line). Such a line is a wrapping flex line, which breaks only
/// between its items; an item on its own, a separator could start a row
/// (`· updated 2 h ago`). So each item carries the separator that follows
/// it, and the last item carries none. An item pairs an extra class (or an
/// empty string) with its content.
fn dotted(items: &[(&str, Markup)]) -> Markup {
    let last = items.len().saturating_sub(1);
    html! {
        @for (i, (extra, item)) in items.iter().enumerate() {
            @let class = if extra.is_empty() {
                "dotted__item".to_string()
            } else {
                format!("dotted__item {extra}")
            };
            span class=(class) {
                (item)
                @if i < last {
                    span.fact__sep aria-hidden="true" { "·" }
                }
            }
        }
    }
}

/// The fact line: 13px secondary ink, segments separated by spaced middots,
/// no repeated labels, no colons. Each segment is an item of a wrapping
/// dotted line and carries the separator that follows it, so the minor fact
/// takes its dot with it when the phone drops it.
#[derive(Debug, Clone)]
pub struct FactLine {
    pub segments: Vec<FactSeg>,
}

impl Render for FactLine {
    fn render(&self) -> Markup {
        let items = self
            .segments
            .iter()
            .map(|seg| match seg {
                FactSeg::Text(text) => ("", html! { span { (text) } }),
                FactSeg::Lead(text) => ("", html! { span.fact__lead { (text) } }),
                FactSeg::Minor(text) => ("fact__minor", html! { span { (text) } }),
                FactSeg::Hiatus => ("", html! { span.hiatus { "on hiatus" } }),
            })
            .collect::<Vec<_>>();
        html! {
            p.fact { (dotted(&items)) }
        }
    }
}

/// The masthead's figures: what landed today, and this week.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MastheadTotals {
    pub today_chapters: u32,
    pub today_stories: u32,
    pub week_chapters: u32,
    pub week_stories: u32,
}

impl MastheadTotals {
    /// The figure behind a `data-mast` hook (the names the island writes to).
    fn figure(self, hook: &'static str) -> Option<u32> {
        match hook {
            "today-chapters" => Some(self.today_chapters),
            "today-stories" => Some(self.today_stories),
            "week-chapters" => Some(self.week_chapters),
            "week-stories" => Some(self.week_stories),
            _ => None,
        }
    }
}

/// The masthead band: issue number in Archivo Black, date and totals beside
/// it, then the 3px + 1px double rule. The numeric spans carry `data-mast`
/// hooks so the island can update totals in place.
///
/// `totals` is `None` on a page rendered before the issue was counted. The
/// line then holds a dash in place of every figure — the typographic mark
/// for a figure not available — and says it is still counting. It never
/// claims zeros it does not know.
#[derive(Debug, Clone)]
pub struct Masthead<'a> {
    pub issue_no: u32,
    pub date_label: &'a str,
    pub totals: Option<MastheadTotals>,
}

impl Masthead<'_> {
    /// One figure: its count, or the dash that stands in until counted.
    fn figure(&self, hook: &'static str) -> Markup {
        html! {
            @match self.totals.and_then(|totals| totals.figure(hook)) {
                Some(count) => { span data-mast=(hook) { (count) } }
                None => { span.masthead__pending data-mast=(hook) { "—" } }
            }
        }
    }
}

impl Render for Masthead<'_> {
    fn render(&self) -> Markup {
        let pending = self.totals.is_none();
        html! {
            header.masthead {
                div.masthead__no { (format!("No. {}", self.issue_no)) }
                p.masthead__meta data-mast-pending[pending] aria-busy=[pending.then_some("true")] {
                    span { (self.date_label) }
                    span.fact__sep aria-hidden="true" { "·" }
                    span {
                        (self.figure("today-chapters"))
                        " new chapters in "
                        (self.figure("today-stories"))
                        " stories"
                    }
                    span.fact__sep aria-hidden="true" { "·" }
                    span {
                        (self.figure("week-chapters"))
                        " new in "
                        (self.figure("week-stories"))
                        " this week"
                    }
                    @if pending {
                        span.sr-only { "The totals are still being counted." }
                    }
                }
            }
            div.masthead__rule aria-hidden="true" {}
        }
    }
}

/// A day-group heading (`Continue`, `Today`, `Yesterday`, weekday names).
#[must_use]
pub fn group_heading(label: &str) -> Markup {
    html! {
        h2.grp-h { (label) }
    }
}

/// A row of the roll. The plate and the title open the next part in the
/// reader; "Open at source" and "Mark read" live at the end of the fact
/// line on desktop (hover/focus) and in a per-row menu on the phone.
#[derive(Debug, Clone)]
pub struct RowView<'a> {
    /// Stable id used by the island (`data-row-id`).
    pub id: &'a str,
    pub plate: &'a str,
    pub title: &'a str,
    pub reader_href: &'a str,
    pub source_href: &'a str,
    pub lead: SourceLead,
    /// The source's own name (custom providers carry their own label).
    pub source_label: &'a str,
    pub facts: Vec<FactSeg>,
    pub read: bool,
    pub pending: bool,
    pub resume: bool,
    /// Failure notice text; renders a failure notice with a Retry button.
    pub failed: Option<&'a str>,
}

impl RowView<'_> {
    fn classes(&self) -> String {
        let mut classes = vec!["irow"];
        if self.read {
            classes.push("irow--read");
        }
        if self.pending {
            classes.push("irow--pending");
        }
        if self.resume {
            classes.push("irow--resume");
        }
        classes.join(" ")
    }

    fn plate_classes(&self) -> String {
        let mut class = if self.read || self.pending {
            "plate plate--read".to_string()
        } else {
            "plate".to_string()
        };
        if self.plate.chars().count() > 3 {
            class.push_str(" plate--long");
        }
        class
    }
}

impl Render for RowView<'_> {
    fn render(&self) -> Markup {
        let plate_aria = format!("Open part {} of {} in the reader", self.plate, self.title);
        let menu_aria = format!("More actions for {}", self.title);
        let mark_label = if self.read || self.pending {
            "Mark unread"
        } else {
            "Mark read"
        };
        html! {
            div.irow-wrap data-row-id=(self.id) {
                div.irow-clip {
                    article class=(self.classes()) {
                        a class=(self.plate_classes()) href=(self.reader_href)
                            aria-label=[(!self.pending).then_some(plate_aria.as_str())]
                            aria-disabled=[self.pending.then_some("true")]
                        {
                            (self.plate)
                        }
                        div.irow__col {
                            div.irow__title {
                                (SourceSquare(self.lead))
                                a.irow__title-link href=(self.reader_href) {
                                    (self.title)
                                }
                            }
                            (FactLine { segments: self.facts.clone() })
                            @if let Some(message) = self.failed {
                                div.notice.notice--failure role="alert" {
                                    span.notice__sq aria-hidden="true" {}
                                    span.notice__body {
                                        (message)
                                        div.notice__actions {
                                            button.btn.btn--quiet.btn--sm type="button"
                                                data-row-action="retry" data-row-id=(self.id)
                                            {
                                                "Retry"
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        // Desktop row actions: revealed by hover or focus.
                        span.irow__actions {
                            (link_quiet_external(self.source_href, "Open at source"))
                            span.fact__sep aria-hidden="true" { "·" }
                            button.btn.btn--quiet.btn--sm type="button"
                                data-row-action=(if self.read { "mark-unread" } else { "mark-read" })
                                data-row-id=(self.id)
                            {
                                (mark_label)
                            }
                            span.fact__sep aria-hidden="true" { "·" }
                            button.btn.btn--quiet.btn--sm type="button"
                                data-row-action="drop"
                            {
                                "Drop"
                            }
                        }
                        // Phone: a per-row menu instead.
                        div.irow__menu {
                            (crate::components::Menu::icon_trigger(
                                Glyph::More,
                                &menu_aria,
                                &[
                                    crate::components::MenuItem::new("Open at source")
                                        .href(self.source_href)
                                        .external(true),
                                    crate::components::MenuItem::new(mark_label)
                                        .action(if self.read { "mark-unread" } else { "mark-read" }),
                                    crate::components::MenuItem::new("Drop from my shelves")
                                        .action("drop")
                                        .danger(true),
                                ],
                            ))
                        }
                    }
                }
            }
        }
    }
}

/// Skeleton rows shaped like real rows: plate block, title bar, fact bar.
/// No spinners.
#[must_use]
pub fn skeleton_rows(count: usize) -> Markup {
    html! {
        @for _ in 0..count {
            div.srow-wrap {
                div.srow aria-hidden="true" {
                    div.srow__plate {}
                    div.srow__col {
                        div.srow__bar.srow__bar--title {}
                        div.srow__bar.srow__bar--fact {}
                    }
                }
            }
        }
    }
}

/// The designed empty state. Copy states the facts and offers the two ways out.
#[derive(Debug, Clone)]
pub struct EmptyState {
    pub watched: u32,
    pub next_check_min: u32,
}

impl Render for EmptyState {
    fn render(&self) -> Markup {
        html! {
            div.empty role="status" {
                p.empty__title { "Nothing new." }
                p.empty__hint {
                    (format!("{} stories are being watched. The next check runs in {} minutes.", self.watched, self.next_check_min))
                }
                div.empty__actions {
                    button.btn.btn--primary type="button" data-row-action="check-now" {
                        "Check now"
                    }
                    a.link href="/library" { "Open the library" }
                }
            }
        }
    }
}

/// One degraded source: a single line in the degraded colour with a retry.
#[derive(Debug, Clone)]
pub struct DegradedLine<'a> {
    pub source: &'a str,
    pub works_waiting: u32,
}

impl Render for DegradedLine<'_> {
    fn render(&self) -> Markup {
        html! {
            div.srcline role="status" {
                (dotted(&[
                    (
                        "",
                        html! { span {
                            (format!("{} is slow · {} works waiting", self.source, self.works_waiting))
                        } },
                    ),
                    (
                        "",
                        html! { button.srcline__retry type="button" data-row-action="retry-source" {
                            "Retry"
                        } },
                    ),
                ]))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plate_reads_and_solid() {
        let solid = Plate {
            number: "47",
            href: "/read/demo",
            aria: "Open part 47 of Mother of Learning in the reader",
            read: false,
        }
        .render()
        .into_string();
        assert!(solid.contains("class=\"plate\""));
        assert!(solid.contains("aria-label=\"Open part 47 of Mother of Learning in the reader\""));
        assert!(!solid.contains("style="));

        let read = Plate {
            number: "103",
            href: "/read/demo",
            aria: "open",
            read: true,
        }
        .render()
        .into_string();
        assert!(read.contains("plate--read"));
    }

    #[test]
    fn source_square_uses_lead_hooks() {
        let rr = SourceSquare(SourceLead::RoyalRoad).render().into_string();
        assert!(rr.contains("data-lead=\"royalroad\""));
        let custom = SourceSquare(SourceLead::Custom(5)).render().into_string();
        assert!(
            custom.contains("data-lead=\"custom-2\""),
            "cycle wraps: {custom}"
        );
    }

    #[test]
    fn fact_line_joins_with_middots_and_hiatus() {
        let html = FactLine {
            segments: vec![
                FactSeg::Text("ErraticErrata".into()),
                FactSeg::Text("Royal Road".into()),
                FactSeg::Hiatus,
                FactSeg::Text("updated 3 weeks ago".into()),
                FactSeg::Lead("resume · 62% in".into()),
            ],
        }
        .render()
        .into_string();
        // Each segment is an item carrying the separator that follows it.
        assert_eq!(
            html,
            "<p class=\"fact\">\
             <span class=\"dotted__item\"><span>ErraticErrata</span><span class=\"fact__sep\" aria-hidden=\"true\">·</span></span>\
             <span class=\"dotted__item\"><span>Royal Road</span><span class=\"fact__sep\" aria-hidden=\"true\">·</span></span>\
             <span class=\"dotted__item\"><span class=\"hiatus\">on hiatus</span><span class=\"fact__sep\" aria-hidden=\"true\">·</span></span>\
             <span class=\"dotted__item\"><span>updated 3 weeks ago</span><span class=\"fact__sep\" aria-hidden=\"true\">·</span></span>\
             <span class=\"dotted__item\"><span class=\"fact__lead\">resume · 62% in</span></span>\
             </p>"
        );
        assert!(!html.contains("style="));
    }

    /// A separator that is an item of its own can start a row, so every
    /// separator sits inside the item it follows; the minor fact is that
    /// item, dot included.
    #[test]
    fn a_separator_never_stands_on_its_own() {
        let html = FactLine {
            segments: vec![
                FactSeg::Text("nobody103".into()),
                FactSeg::Minor("812,405 words".into()),
                FactSeg::Text("updated 2 h ago".into()),
            ],
        }
        .render()
        .into_string();
        assert!(
            html.contains(
                "<span class=\"dotted__item fact__minor\"><span>812,405 words</span>\
                 <span class=\"fact__sep\" aria-hidden=\"true\">·</span></span>"
            ),
            "{html}"
        );
        assert_eq!(html.matches("dotted__item").count(), 3, "{html}");
        assert_eq!(html.matches("fact__sep").count(), 2, "{html}");
    }

    #[test]
    fn a_degraded_line_keeps_its_dot_with_the_message() {
        let html = DegradedLine {
            source: "Dreamy Translations",
            works_waiting: 4,
        }
        .render()
        .into_string();
        assert!(
            html.contains(
                "<span class=\"dotted__item\"><span>Dreamy Translations is slow · 4 works waiting</span>\
                 <span class=\"fact__sep\" aria-hidden=\"true\">·</span></span>\
                 <span class=\"dotted__item\"><button class=\"srcline__retry\" type=\"button\" data-row-action=\"retry-source\">Retry</button></span>"
            ),
            "{html}"
        );
    }

    #[test]
    fn row_carries_data_hooks_and_menu() {
        let html = RowView {
            id: "mol",
            plate: "47",
            title: "Mother of Learning",
            reader_href: "/read/demo",
            source_href: "https://www.royalroad.com/fic/1",
            lead: SourceLead::RoyalRoad,
            source_label: "Royal Road",
            facts: vec![FactSeg::Text("nobody103".into())],
            read: false,
            pending: false,
            resume: false,
            failed: None,
        }
        .render()
        .into_string();
        assert!(html.contains("data-row-id=\"mol\""));
        assert!(html.contains("data-row-action=\"mark-read\""));
        assert!(html.contains("data-menu-action=\"mark-read\""));
        assert!(html.contains("irow__actions"));
        assert!(html.contains("irow__menu"));
        assert!(html.contains("aria-label=\"More actions for Mother of Learning\""));
        assert!(html.contains("target=\"_blank\""));
    }

    #[test]
    fn pending_row_is_struck_with_outlined_plate_and_no_plate_link() {
        let html = RowView {
            id: "w",
            plate: "27.4",
            title: "Worm",
            reader_href: "/read/demo",
            source_href: "https://example.com",
            lead: SourceLead::SpaceBattles,
            source_label: "SpaceBattles",
            facts: vec![],
            read: false,
            pending: true,
            resume: false,
            failed: None,
        }
        .render()
        .into_string();
        assert!(html.contains("irow--pending"));
        assert!(html.contains("plate--read"));
        assert!(html.contains("aria-disabled=\"true\""));
    }

    #[test]
    fn failed_row_renders_notice_with_retry() {
        let html = RowView {
            id: "x",
            plate: "1",
            title: "T",
            reader_href: "/read/demo",
            source_href: "https://example.com",
            lead: SourceLead::Dreamy,
            source_label: "Dreamy",
            facts: vec![],
            read: false,
            pending: false,
            resume: false,
            failed: Some("The server refused the change — nothing was lost."),
        }
        .render()
        .into_string();
        assert!(html.contains("notice--failure"));
        assert!(html.contains("data-row-action=\"retry\""));
    }

    #[test]
    fn masthead_carries_mast_hooks() {
        let html = Masthead {
            issue_no: 204,
            date_label: "Friday 11 December",
            totals: Some(MastheadTotals {
                today_chapters: 14,
                today_stories: 6,
                week_chapters: 20,
                week_stories: 9,
            }),
        }
        .render()
        .into_string();
        assert!(html.contains("No. 204"));
        assert!(html.contains("data-mast=\"today-chapters\""));
        assert!(html.contains("masthead__rule"));
        assert!(html.contains("data-mast=\"today-chapters\""));
        assert!(html.contains(">14<"));
        assert!(html.contains(">6<"));
        assert!(!html.contains("data-mast-pending"), "counted: {html}");
        assert!(!html.contains("aria-busy"), "counted: {html}");
        assert!(!html.contains("masthead__pending"), "counted: {html}");
    }

    /// A masthead rendered before the issue was counted holds a dash in
    /// every figure and says so. It must not read as an issue where nothing
    /// landed: no zero anywhere in the line.
    #[test]
    fn an_uncounted_masthead_holds_dashes_and_never_zeros() {
        let html = Masthead {
            issue_no: 204,
            date_label: "Friday 11 December",
            totals: None,
        }
        .render()
        .into_string();
        assert!(html.contains("data-mast-pending"), "{html}");
        assert!(html.contains("aria-busy=\"true\""), "{html}");
        assert!(
            html.contains("The totals are still being counted."),
            "{html}"
        );
        for hook in [
            "today-chapters",
            "today-stories",
            "week-chapters",
            "week-stories",
        ] {
            let needle = format!("data-mast=\"{hook}\">");
            let after = html.split(&needle).nth(1).unwrap_or_default();
            let figure = after.split('<').next().unwrap_or_default();
            assert_eq!(figure, "—", "{hook} shows {figure:?}: {html}");
        }
        assert_eq!(html.matches("masthead__pending").count(), 4, "{html}");
    }

    #[test]
    fn skeleton_rows_match_row_shape() {
        let html = skeleton_rows(3).into_string();
        assert_eq!(html.matches("srow__plate").count(), 3);
        assert!(html.contains("srow__bar--title"));
        assert!(html.contains("aria-hidden=\"true\""));
    }

    #[test]
    fn empty_state_copy() {
        let html = EmptyState {
            watched: 684,
            next_check_min: 4,
        }
        .render()
        .into_string();
        assert!(html.contains("Nothing new."));
        assert!(html.contains("684 stories are being watched. The next check runs in 4 minutes."));
        assert!(html.contains("Check now"));
        assert!(html.contains("href=\"/library\""));
    }

    #[test]
    fn degraded_line_names_and_retries() {
        let html = DegradedLine {
            source: "Dreamy Translations",
            works_waiting: 4,
        }
        .render()
        .into_string();
        assert!(html.contains("Dreamy Translations is slow · 4 works waiting"));
        assert!(html.contains("data-row-action=\"retry-source\""));
        assert!(html.contains("srcline__retry"));
    }

    #[test]
    fn source_keys_round_trip() {
        for key in [
            "royalroad",
            "spacebattles",
            "sufficientvelocity",
            "questionablequesting",
            "archiveofourown",
            "fanfiction",
            "noveldex",
            "dreamy",
            "mangadex",
            "atsumoe",
        ] {
            assert_eq!(SourceLead::from_key(key).key(), key);
        }
    }
}
