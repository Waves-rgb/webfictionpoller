//! The Inbox at `/` and `/inbox`: the current issue of a magazine that
//! contains only what the owner follows.
//!
//! This module owns the view-model ([`InboxVm`], groups, rows, counts,
//! filters, the issue number) and the maud rendering. The data is
//! demonstration data — real endpoints arrive in a later wave — so the
//! view-model is deliberately independent of where the data comes from: it
//! takes instants and arrivals, and computes everything the page shows.
//! The `inbox` island (see `ui/src/islands/inbox.tsx`) takes over the roll
//! from a JSON serialisation of the same view-model.

use maud::{Markup, html};
use serde::Serialize;

use crate::components::button::Button;
use crate::components::{
    Checkbox, DegradedLine, Dialog, EmptyState, FactSeg, Masthead, MastheadTotals, Menu, MenuItem,
    RowView, Select, SelectOption, SourceLead, TextInput, group_heading, island_data,
    skeleton_rows,
};
use crate::shell::{NavCounts, NavItem, Shell, layout};
use crate::theme::ThemePref;

const DAY: i64 = 86_400;
const HOUR: i64 = 3_600;

// ---------------------------------------------------------------- dates ---
// Pure integer civil-date math (Howard Hinnant's algorithm); no chrono
// dependency at this wave.

/// Days since the Unix epoch for a timestamp.
#[must_use]
pub fn day_index(ts: i64) -> i64 {
    ts.div_euclid(DAY)
}

/// Weekday of a day index, Monday = 0 … Sunday = 6 (1970-01-01 was a
/// Thursday).
#[must_use]
pub fn weekday_mon0(days: i64) -> i64 {
    (days + 3).rem_euclid(7)
}

/// Index of the Monday-start week containing `days`.
#[must_use]
pub fn week_index(days: i64) -> i64 {
    (days - weekday_mon0(days)).div_euclid(7)
}

const WEEKDAYS: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// Civil (year, month, day) from days since the epoch.
#[must_use]
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = u32::try_from(doy - (153 * mp + 2) / 5 + 1).unwrap_or(1);
    let m = u32::try_from(if mp < 10 { mp + 3 } else { mp - 9 }).unwrap_or(1);
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Weekday name of a day index.
#[must_use]
fn weekday_name(days: i64) -> &'static str {
    let idx = usize::try_from(weekday_mon0(days)).unwrap_or(0);
    WEEKDAYS[idx]
}

/// The masthead date label: `Friday 11 December`.
#[must_use]
pub fn date_label(days: i64) -> String {
    let (_, month, day) = civil_from_days(days);
    let month_name = MONTHS[usize::try_from(month - 1).unwrap_or(0)];
    format!("{} {day} {month_name}", weekday_name(days))
}

/// The issue number: calendar weeks (Monday start) since the first tracked
/// chapter, counting the current week, at least 1.
#[must_use]
pub fn issue_number(now: i64, first_tracked: i64) -> u32 {
    let weeks = week_index(day_index(now)) - week_index(day_index(first_tracked));
    u32::try_from(weeks.saturating_add(1)).unwrap_or(1).max(1)
}

/// Relative time for a fact line: `2 h ago`, `5 d ago`, `3 weeks ago`.
#[must_use]
pub fn relative_time(now: i64, ts: i64) -> String {
    let dt = (now - ts).max(0);
    let minutes = dt / 60;
    if minutes < 1 {
        return "just now".to_string();
    }
    if minutes < 60 {
        return format!("{minutes} min ago");
    }
    let hours = dt / HOUR;
    if hours < 48 {
        return format!("{hours} h ago");
    }
    let days = dt / DAY;
    if days < 7 {
        return format!("{days} d ago");
    }
    let weeks = days / 7;
    if weeks == 1 {
        "1 week ago".to_string()
    } else {
        format!("{weeks} weeks ago")
    }
}

/// Thousands-separated integer: `812,405`.
#[must_use]
pub fn thousands(n: u64) -> String {
    let raw = n.to_string();
    let (first, rest) = raw.split_at(raw.len() % 3);
    let mut out = String::with_capacity(raw.len() + raw.len() / 3);
    out.push_str(first);
    for (i, chunk) in rest.as_bytes().chunks(3).enumerate() {
        if i > 0 || !first.is_empty() {
            out.push(',');
        }
        out.push_str(std::str::from_utf8(chunk).unwrap_or(""));
    }
    out
}

// ----------------------------------------------------------- view model ---

/// Totals for a span: new chapters and the stories they belong to.
#[derive(Debug, Clone, Serialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct Counts {
    pub chapters: u32,
    pub stories: u32,
}

/// A day group of the roll.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupVm {
    pub label: String,
    pub rows: Vec<RowVm>,
}

/// One serial in the roll.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RowVm {
    pub id: String,
    pub plate: String,
    pub title: String,
    pub lead: SourceLead,
    /// The source's display name (custom providers carry their own).
    pub source_label: String,
    /// Fact segments in order; `hiatus_at` marks where the hiatus box sits,
    /// `lead_at` marks the emphasised segment (`resume · 62% in`) and
    /// `size_at` the one that yields first on a narrow screen (the size of a
    /// part).
    pub facts: Vec<String>,
    pub hiatus_at: Option<usize>,
    pub lead_at: Option<usize>,
    pub size_at: Option<usize>,
    pub unread: bool,
    pub new_parts: u32,
    pub reader_href: String,
    pub source_href: String,
    pub resume_pct: Option<u8>,
    /// Demonstration hook: marking this row read always fails, so the
    /// failure path stays visible.
    pub fail_on_read: bool,
    #[serde(skip)]
    pub published_at: i64,
}

/// A degraded source line above the roll.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DegradedVm {
    pub source: String,
    pub works_waiting: u32,
}

/// The full Inbox view-model.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InboxVm {
    pub issue_no: u32,
    pub date_label: String,
    pub today: Counts,
    pub week: Counts,
    pub watched: u32,
    pub next_check_min: u32,
    pub unread_total: u32,
    pub resume: Option<RowVm>,
    pub groups: Vec<GroupVm>,
    pub degraded: Option<DegradedVm>,
}

impl InboxVm {
    /// The masthead's figures: what landed today, and this week.
    #[must_use]
    pub fn masthead_totals(&self) -> MastheadTotals {
        MastheadTotals {
            today_chapters: self.today.chapters,
            today_stories: self.today.stories,
            week_chapters: self.week.chapters,
            week_stories: self.week.stories,
        }
    }

    /// Every row of the roll, grouped and in page order (no resume row).
    #[must_use]
    pub fn all_rows(&self) -> Vec<&RowVm> {
        self.groups.iter().flat_map(|g| g.rows.iter()).collect()
    }
}

/// Sort orders for the roll.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Sort {
    /// Newest arrival first (the designed default).
    #[default]
    Newest,
    /// Title, A to Z.
    Title,
    /// Source name, then title.
    Source,
}

impl Sort {
    /// Parses a `sort` query value; unknown values fall back to newest.
    #[must_use]
    pub fn parse(value: &str) -> Self {
        match value {
            "title" => Sort::Title,
            "source" => Sort::Source,
            _ => Sort::Newest,
        }
    }

    /// Stable key for the query string and the select.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Sort::Newest => "newest",
            Sort::Title => "title",
            Sort::Source => "source",
        }
    }
}

/// Toolbar filters. The island applies the same semantics client-side; the
/// server applies them for the no-JS render.
#[derive(Debug, Clone, Default)]
pub struct Filters {
    pub q: String,
    pub source: Option<SourceLead>,
    pub unread_only: bool,
    pub sort: Sort,
}

impl Filters {
    /// True when any filter (not the sort) is active.
    #[must_use]
    pub fn active(&self) -> bool {
        !self.q.trim().is_empty() || self.source.is_some() || self.unread_only
    }

    /// Parses query values (`q`, `source`, `unread`, `sort`).
    #[must_use]
    pub fn from_query(
        q: Option<&str>,
        source: Option<&str>,
        unread: Option<&str>,
        sort: Option<&str>,
    ) -> Self {
        Self {
            q: q.unwrap_or_default().to_string(),
            source: source
                .filter(|s| !s.is_empty() && *s != "all")
                .map(SourceLead::from_key),
            unread_only: matches!(unread, Some("1" | "true")),
            sort: sort.map_or(Sort::Newest, Sort::parse),
        }
    }
}

fn sort_rows(rows: &mut [RowVm], sort: Sort) {
    match sort {
        Sort::Newest => rows.sort_by_key(|r| std::cmp::Reverse(r.published_at)),
        Sort::Title => rows.sort_by_key(|r| r.title.to_lowercase()),
        Sort::Source => rows.sort_by(|a, b| {
            a.source_label
                .cmp(&b.source_label)
                .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
        }),
    }
}

impl InboxVm {
    /// Applies toolbar filters and a sort. The resume row stays put: it is
    /// where the owner stopped, not an arrival. The masthead totals are the
    /// issue's record — filters narrow the view, not the numbers. Empty
    /// groups drop out.
    #[must_use]
    pub fn filtered(&self, f: &Filters) -> InboxVm {
        let q = f.q.trim().to_lowercase();
        let mut out = self.clone();
        for group in &mut out.groups {
            group.rows.retain(|row| {
                let matches_q = q.is_empty()
                    || row.title.to_lowercase().contains(&q)
                    || row.source_label.to_lowercase().contains(&q);
                let matches_source = f.source.is_none_or(|s| s == row.lead);
                let matches_unread = !f.unread_only || row.unread;
                matches_q && matches_source && matches_unread
            });
            sort_rows(&mut group.rows, f.sort);
        }
        out.groups.retain(|g| !g.rows.is_empty());
        out
    }

    /// Serialises the view-model for the island (the TS side owns the row
    /// shape after this handoff). The preview names its own fixtures; a page
    /// served by the application names what it serves.
    #[must_use]
    pub fn island_json(&self, preview: bool) -> String {
        let endpoints = if preview {
            serde_json::json!({
                "confirm": "/api/demo/confirm",
                "fail": "/api/demo/fail",
                "check": "/api/demo/check",
                "events": "/api/demo/events",
                "retrySource": "/api/demo/confirm",
                "works": "/api/demo/works/",
                "data": serde_json::Value::Null,
            })
        } else {
            serde_json::json!({
                "confirm": "/inbox/read",
                "check": "/api/v2/poll",
                "events": "/api/v2/events",
                "retrySource": "/inbox/retry-source",
                "works": "/api/v2/works/",
                "data": "/inbox/data",
            })
        };
        let payload = serde_json::json!({
            "preview": preview,
            "issue": {
                "no": self.issue_no,
                "dateLabel": self.date_label,
                "todayChapters": self.today.chapters,
                "todayStories": self.today.stories,
                "weekChapters": self.week.chapters,
                "weekStories": self.week.stories,
                "watched": self.watched,
                "nextCheckMin": self.next_check_min,
                "unread": self.unread_total,
            },
            "resume": self.resume.as_ref().map(row_json),
            "groups": self.groups.iter().map(|g| serde_json::json!({
                "label": g.label,
                "rows": g.rows.iter().map(row_json).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "degraded": self.degraded.as_ref().map(|d| serde_json::json!({
                "source": d.source,
                "works": d.works_waiting,
            })),
            "endpoints": endpoints,
        });
        payload.to_string()
    }
}

fn row_json(row: &RowVm) -> serde_json::Value {
    serde_json::json!({
        "id": row.id,
        "plate": row.plate,
        "title": row.title,
        "lead": row.lead,
        "source": row.source_label,
        "facts": row.facts,
        "hiatusAt": row.hiatus_at,
        "leadAt": row.lead_at,
        "sizeAt": row.size_at,
        "unread": row.unread,
        "newParts": row.new_parts,
        "readerHref": row.reader_href,
        "sourceHref": row.source_href,
        "resumePct": row.resume_pct,
        "failOnRead": row.fail_on_read,
        "publishedAt": row.published_at,
    })
}

/// A raw arrival fed into [`build_inbox`]. One serial's newest state.
#[derive(Debug, Clone)]
pub struct Arrival {
    pub id: &'static str,
    pub plate: &'static str,
    pub title: &'static str,
    pub author: &'static str,
    pub lead: SourceLead,
    /// Overrides [`SourceLead::label`] for custom providers.
    pub source_label: Option<&'static str>,
    /// Progress fact, already worded (`46 of 62 read`, `61% in`,
    /// `chapter 44 read`).
    pub progress_text: Option<&'static str>,
    /// Size fact (`812,405 words`, `19 pages`).
    pub size_text: Option<&'static str>,
    pub new_parts: u32,
    pub unread: bool,
    pub hiatus: bool,
    pub published_at: i64,
    pub resume_pct: Option<u8>,
    pub reader_href: &'static str,
    pub source_href: &'static str,
    pub fail_on_read: bool,
}

/// One serial as the library reports it. Owned, so it can come from the
/// store as readily as from a constant table; [`Serial::row`] words it.
#[derive(Debug, Clone)]
pub struct Serial {
    /// What the island sends back to act on this serial.
    pub id: String,
    /// The plate: the number of the newest part.
    pub plate: String,
    pub title: String,
    pub author: String,
    pub lead: SourceLead,
    /// Overrides [`SourceLead::label`] for custom providers.
    pub source_label: Option<String>,
    /// Progress fact, already worded (`46 of 62 read`, `chapter 44 read`).
    pub progress_text: Option<String>,
    /// Size fact (`812,405 words`, `19 pages`).
    pub size_text: Option<String>,
    pub new_parts: u32,
    pub unread: bool,
    pub hiatus: bool,
    /// When the newest part arrived.
    pub published_at: i64,
    /// How far in the owner is, for the one serial they stopped reading.
    pub resume_pct: Option<u8>,
    pub reader_href: String,
    pub source_href: String,
}

impl Serial {
    /// Builds the row's display facts against a clock. Fact lines carry no
    /// repeated labels and no colons.
    #[must_use]
    pub fn row(&self, now: i64) -> RowVm {
        let source_label = self
            .source_label
            .clone()
            .unwrap_or_else(|| self.lead.label().to_string());
        let mut facts: Vec<String> = vec![self.author.clone(), source_label.clone()];
        let mut hiatus_at = None;
        let mut lead_at = None;
        let mut size_at = None;
        if let Some(resume_pct) = self.resume_pct {
            lead_at = Some(facts.len());
            facts.push(format!("resume · {resume_pct}% in"));
        }
        if let Some(progress) = &self.progress_text {
            facts.push(progress.clone());
        }
        if let Some(size) = &self.size_text {
            size_at = Some(facts.len());
            facts.push(size.clone());
        }
        if self.hiatus {
            hiatus_at = Some(facts.len());
            facts.push(relative_time(now, self.published_at));
            facts.push("no new chapters".to_string());
        } else {
            facts.push(format!("updated {}", relative_time(now, self.published_at)));
        }
        if self.unread && self.new_parts > 0 {
            facts.push(format!("+{} new", self.new_parts));
        }
        RowVm {
            id: self.id.clone(),
            plate: self.plate.clone(),
            title: self.title.clone(),
            lead: self.lead,
            source_label,
            facts,
            hiatus_at,
            lead_at,
            size_at,
            unread: self.unread,
            new_parts: self.new_parts,
            reader_href: self.reader_href.clone(),
            source_href: self.source_href.clone(),
            resume_pct: self.resume_pct,
            fail_on_read: false,
            published_at: self.published_at,
        }
    }
}

impl Arrival {
    /// The same serial as the library would report it, plus the
    /// demonstration's failure hook.
    fn row(self, now: i64) -> RowVm {
        let serial = Serial {
            id: self.id.to_string(),
            plate: self.plate.to_string(),
            title: self.title.to_string(),
            author: self.author.to_string(),
            lead: self.lead,
            source_label: self.source_label.map(ToOwned::to_owned),
            progress_text: self.progress_text.map(ToOwned::to_owned),
            size_text: self.size_text.map(ToOwned::to_owned),
            new_parts: self.new_parts,
            unread: self.unread,
            hiatus: self.hiatus,
            published_at: self.published_at,
            resume_pct: self.resume_pct,
            reader_href: self.reader_href.to_string(),
            source_href: self.source_href.to_string(),
        };
        let mut row = serial.row(now);
        row.fail_on_read = self.fail_on_read;
        row
    }
}

/// Builds the view-model from the demonstration's arrivals.
#[must_use]
pub fn build_inbox(
    now: i64,
    first_tracked: i64,
    watched: u32,
    next_check_min: u32,
    degraded: Option<DegradedVm>,
    arrivals: Vec<Arrival>,
) -> InboxVm {
    let rows = arrivals
        .into_iter()
        .map(|arrival| arrival.row(now))
        .collect();
    assemble_inbox(now, first_tracked, watched, next_check_min, degraded, rows)
}

/// Builds the view-model from rows as the library reports them, each worded
/// by [`Serial::row`]. The resume row (one with `resume_pct`) moves out of
/// the day groups into `resume`; every other row takes the day its newest
/// part arrived.
#[must_use]
pub fn assemble_inbox(
    now: i64,
    first_tracked: i64,
    watched: u32,
    next_check_min: u32,
    degraded: Option<DegradedVm>,
    rows: Vec<RowVm>,
) -> InboxVm {
    let today_days = day_index(now);
    let this_week = week_index(today_days);

    let mut resume: Option<RowVm> = None;
    let mut buckets: Vec<(String, Vec<RowVm>)> = Vec::new();
    for row in rows {
        if row.resume_pct.is_some() {
            if resume.is_none() {
                resume = Some(row);
            }
            continue;
        }
        let diff = today_days - day_index(row.published_at);
        let label = if diff <= 0 {
            "Today".to_string()
        } else if diff == 1 {
            "Yesterday".to_string()
        } else if week_index(day_index(row.published_at)) == this_week {
            weekday_name(day_index(row.published_at)).to_string()
        } else {
            "Earlier".to_string()
        };
        match buckets.iter_mut().find(|(l, _)| *l == label) {
            Some((_, list)) => list.push(row),
            None => buckets.push((label, vec![row])),
        }
    }

    // Fixed group order: Today, Yesterday, then the weekday names of the
    // issue week in reverse-chronological order, then Earlier.
    let mut order: Vec<String> = vec!["Today".to_string(), "Yesterday".to_string()];
    for d in 2..7 {
        let name = weekday_name(today_days - d).to_string();
        if !order.contains(&name) {
            order.push(name);
        }
    }
    order.push("Earlier".to_string());

    let mut groups: Vec<GroupVm> = Vec::new();
    for label in &order {
        let Some((_, list)) = buckets.iter_mut().find(|(l, _)| l == label) else {
            continue;
        };
        let mut rows = std::mem::take(list);
        sort_rows(&mut rows, Sort::Newest);
        if !rows.is_empty() {
            groups.push(GroupVm {
                label: label.clone(),
                rows,
            });
        }
    }

    let count = |rows: &[RowVm]| Counts {
        chapters: rows.iter().map(|r| r.new_parts).sum(),
        stories: u32::try_from(rows.iter().filter(|r| r.new_parts > 0).count()).unwrap_or(u32::MAX),
    };
    let today = groups
        .iter()
        .find(|g| g.label == "Today")
        .map(|g| count(&g.rows))
        .unwrap_or_default();
    let issue_rows: Vec<&RowVm> = groups
        .iter()
        .filter(|g| g.label != "Earlier")
        .flat_map(|g| g.rows.iter())
        .collect();
    let week = Counts {
        chapters: issue_rows.iter().map(|r| r.new_parts).sum(),
        stories: u32::try_from(issue_rows.iter().filter(|r| r.new_parts > 0).count())
            .unwrap_or(u32::MAX),
    };
    let unread_total = issue_rows
        .iter()
        .filter(|r| r.unread)
        .map(|r| r.new_parts)
        .sum();

    InboxVm {
        issue_no: issue_number(now, first_tracked),
        date_label: date_label(today_days),
        today,
        week,
        watched,
        next_check_min,
        unread_total,
        resume,
        groups,
        degraded,
    }
}

// --------------------------------------------------------- demo data ------

/// Seconds back from `now`, never crossing midnight into yesterday: the
/// demonstration issue must read as one issue at any wall-clock time.
fn today_back(now: i64, seconds: i64) -> i64 {
    let day_start = day_index(now) * DAY;
    (now - seconds).max(day_start)
}

/// The demonstration issue: realistic titles and numbers, labelled as
/// illustrative by the preview note. First tracked sits 203 weeks back so
/// the issue number lands on No. 204 like the approved sketch.
#[must_use]
#[allow(clippy::too_many_lines)] // demonstration data, one entry per row
pub fn demonstration_inbox(now: i64) -> InboxVm {
    let week = 7 * DAY;
    let first_tracked = now - 203 * week - 3 * DAY;
    let arrivals = vec![
        // — Today: 14 new chapters in 6 stories —
        Arrival {
            id: "mol",
            plate: "47",
            title: "Mother of Learning",
            author: "nobody103",
            lead: SourceLead::RoyalRoad,
            source_label: None,
            progress_text: Some("46 of 62 read"),
            size_text: Some("812,405 words"),
            new_parts: 1,
            unread: true,
            hiatus: false,
            published_at: today_back(now, 2 * HOUR),
            resume_pct: None,
            reader_href: "/read/demo",
            source_href: "https://www.royalroad.com/fiction/21320",
            fail_on_read: false,
        },
        Arrival {
            id: "sea",
            plate: "12.3",
            title: "A Sea of Questions (quest)",
            author: "Hartline",
            lead: SourceLead::SufficientVelocity,
            source_label: None,
            progress_text: Some("61% in"),
            size_text: Some("214,630 words"),
            new_parts: 2,
            unread: true,
            hiatus: false,
            published_at: today_back(now, 3 * HOUR),
            resume_pct: None,
            reader_href: "/read/demo",
            source_href: "https://forums.sufficientvelocity.com/threads/1",
            fail_on_read: false,
        },
        Arrival {
            id: "heretic",
            plate: "31",
            title: "The Medieval Heretic King Develops Way Too Well and Poses Assiduously",
            author: "KO",
            lead: SourceLead::NovelDex,
            source_label: None,
            progress_text: Some("30 of 31 read"),
            size_text: Some("96,400 words"),
            new_parts: 1,
            unread: true,
            hiatus: false,
            published_at: today_back(now, 4 * HOUR),
            resume_pct: None,
            reader_href: "/read/demo",
            source_href: "https://noveldex.com/novel/1",
            fail_on_read: false,
        },
        Arrival {
            id: "kaiju",
            plate: "48",
            title: "Kaiju No. 8",
            author: "Naoya Matsumoto",
            lead: SourceLead::MangaDex,
            source_label: None,
            progress_text: Some("chapter 47 read"),
            size_text: Some("19 pages"),
            new_parts: 3,
            unread: true,
            hiatus: false,
            published_at: today_back(now, 6 * HOUR),
            resume_pct: None,
            reader_href: "/read/demo",
            source_href: "https://mangadex.org/title/1",
            fail_on_read: false,
        },
        Arrival {
            id: "opm",
            plate: "260",
            title: "One Punch Man",
            author: "ONE",
            lead: SourceLead::AtsuMoe,
            source_label: None,
            progress_text: Some("chapter 259 read"),
            size_text: Some("24 pages"),
            new_parts: 1,
            unread: true,
            hiatus: false,
            published_at: today_back(now, 7 * HOUR),
            resume_pct: None,
            reader_href: "/read/demo",
            source_href: "https://atsu.moe/series/1",
            fail_on_read: false,
        },
        Arrival {
            id: "shadow",
            plate: "1096",
            title: "Shadow Slave",
            author: "Guiltythree",
            lead: SourceLead::Dreamy,
            source_label: None,
            progress_text: Some("chapter 1095 read"),
            size_text: None,
            new_parts: 6,
            unread: true,
            hiatus: false,
            published_at: today_back(now, 8 * HOUR),
            resume_pct: None,
            reader_href: "/read/demo",
            source_href: "https://dreamy.example.com/novel/shadow-slave",
            fail_on_read: false,
        },
        // — Yesterday —
        Arrival {
            id: "tgab",
            plate: "214",
            title: "The Gods Are Bastards",
            author: "Domovi",
            lead: SourceLead::QuestionableQuesting,
            source_label: None,
            progress_text: Some("63% in"),
            size_text: Some("1,120,000 words"),
            new_parts: 3,
            unread: true,
            hiatus: false,
            published_at: today_back(now - DAY, 2 * HOUR),
            resume_pct: None,
            reader_href: "/read/demo",
            source_href: "https://questionablequesting.com/threads/1",
            // The failure path needs a live demonstration; this row fails
            // its mark-read on purpose.
            fail_on_read: true,
        },
        Arrival {
            id: "worm-yesterday",
            plate: "27.3",
            title: "Worm",
            author: "Wildbow",
            lead: SourceLead::SpaceBattles,
            source_label: None,
            progress_text: Some("62% in"),
            size_text: Some("1,680,000 words"),
            new_parts: 1,
            unread: false,
            hiatus: false,
            published_at: today_back(now - DAY, 5 * HOUR),
            resume_pct: None,
            reader_href: "/read/demo",
            source_href: "https://parahumans.wordpress.com",
            fail_on_read: false,
        },
        Arrival {
            id: "hpmor",
            plate: "103",
            title: "Harry Potter and the Methods of Rationality",
            author: "Less Wrong",
            lead: SourceLead::FanFiction,
            source_label: None,
            progress_text: Some("complete · 102 chapters"),
            size_text: None,
            new_parts: 0,
            unread: false,
            hiatus: false,
            published_at: today_back(now - DAY, 7 * HOUR),
            resume_pct: None,
            reader_href: "/read/demo",
            source_href: "https://www.fanfiction.net/s/1",
            fail_on_read: false,
        },
        // — Wednesday —
        Arrival {
            id: "supportive",
            plate: "91",
            title: "Super Supportive",
            author: "Sleyca",
            lead: SourceLead::RoyalRoad,
            source_label: None,
            progress_text: Some("90 of 91 read"),
            size_text: Some("2,401,885 words"),
            new_parts: 2,
            unread: true,
            hiatus: false,
            published_at: today_back(now - 2 * DAY, 3 * HOUR),
            resume_pct: None,
            reader_href: "/read/demo",
            source_href: "https://www.royalroad.com/fiction/2",
            fail_on_read: false,
        },
        // — on hiatus, three weeks quiet —
        Arrival {
            id: "apgte",
            plate: "160",
            title: "A Practical Guide to Evil",
            author: "ErraticErrata",
            lead: SourceLead::RoyalRoad,
            source_label: None,
            progress_text: None,
            size_text: Some("950,113 words"),
            new_parts: 0,
            unread: false,
            hiatus: true,
            published_at: today_back(now - DAY, 9 * HOUR),
            resume_pct: None,
            reader_href: "/read/demo",
            source_href: "https://www.royalroad.com/fiction/3",
            fail_on_read: false,
        },
    ];
    let resume = Arrival {
        id: "worm",
        plate: "27.4",
        title: "Worm",
        author: "Wildbow",
        lead: SourceLead::SpaceBattles,
        source_label: None,
        progress_text: None,
        size_text: Some("1,680,000 words"),
        new_parts: 0,
        unread: false,
        hiatus: false,
        published_at: today_back(now, 6 * HOUR),
        resume_pct: Some(62),
        reader_href: "/read/demo",
        source_href: "https://parahumans.wordpress.com",
        fail_on_read: false,
    };
    let mut all = arrivals;
    all.push(resume);
    build_inbox(
        now,
        first_tracked,
        684,
        4,
        Some(DegradedVm {
            source: "Dreamy Translations".to_string(),
            works_waiting: 4,
        }),
        all,
    )
}

/// The states the styleguide (and the preview's `?state=`) can show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboxState {
    /// The designed default: arrivals, the degraded line, the hiatus row.
    Default,
    /// Skeleton rows while the issue is being fetched.
    Loading,
    /// Nothing waiting.
    Empty,
    /// Everything read: the roll shows the empty state at zero.
    AllRead,
}

// ------------------------------------------------------------- rendering --

/// Query values the toolbar understands (also the island's initial state).
#[derive(Debug, Clone, Default)]
pub struct InboxQuery {
    pub q: String,
    pub source: String,
    pub unread: bool,
    pub sort: String,
    pub state: Option<InboxState>,
}

impl InboxQuery {
    /// Parses query parameters.
    #[must_use]
    pub fn from_params(
        q: Option<&str>,
        source: Option<&str>,
        unread: Option<&str>,
        sort: Option<&str>,
        state: Option<&str>,
    ) -> Self {
        Self {
            q: q.unwrap_or_default().to_string(),
            source: source.unwrap_or_default().to_string(),
            unread: matches!(unread, Some("1" | "true")),
            sort: sort.unwrap_or_default().to_string(),
            state: match state {
                Some("empty") => Some(InboxState::Empty),
                Some("loading") => Some(InboxState::Loading),
                Some("all-read") => Some(InboxState::AllRead),
                _ => Some(InboxState::Default),
            },
        }
    }

    #[must_use]
    pub fn filters(&self) -> Filters {
        Filters::from_query(
            Some(&self.q),
            Some(&self.source),
            Some(if self.unread { "1" } else { "" }),
            Some(&self.sort),
        )
    }

    /// The query string reflecting the current filters.
    #[must_use]
    pub fn to_query_string(&self) -> String {
        let mut params: Vec<(String, String)> = Vec::new();
        if !self.q.is_empty() {
            params.push(("q".into(), self.q.clone()));
        }
        if !self.source.is_empty() && self.source != "all" {
            params.push(("source".into(), self.source.clone()));
        }
        if self.unread {
            params.push(("unread".into(), "1".into()));
        }
        if !self.sort.is_empty() && self.sort != "newest" {
            params.push(("sort".into(), self.sort.clone()));
        }
        params
            .iter()
            .map(|(k, v)| format!("{k}={}", urlencode(v)))
            .collect::<Vec<_>>()
            .join("&")
    }
}

#[must_use]
fn urlencode(value: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => {
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
    out
}

/// The full Inbox page wrapped in the shell. `now` defaults to the system
/// clock; [`inbox_shell_at`] takes an explicit one.
#[must_use]
pub fn inbox_shell(theme: ThemePref, csrf: &str, query: &InboxQuery, preview: bool) -> Markup {
    inbox_shell_at(theme, csrf, query, preview, now_unix())
}

/// Seconds since the Unix epoch, saturating at 0 on clock oddities.
#[must_use]
pub fn now_unix() -> i64 {
    match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(duration) => i64::try_from(duration.as_secs()).unwrap_or(0),
        Err(_) => 0,
    }
}

/// [`inbox_shell`] with an explicit clock, for tests and the styleguide.
#[must_use]
pub fn inbox_shell_at(
    theme: ThemePref,
    csrf: &str,
    query: &InboxQuery,
    preview: bool,
    now: i64,
) -> Markup {
    let vm = demonstration_inbox(now);
    inbox_layout(theme, csrf, query, preview, now, &vm)
}

/// Renders the Inbox page around an explicit view-model (the styleguide
/// reuses this for its state tour).
#[must_use]
pub fn inbox_layout(
    theme: ThemePref,
    csrf: &str,
    query: &InboxQuery,
    preview: bool,
    now: i64,
    vm: &InboxVm,
) -> Markup {
    let state = query.state.unwrap_or(InboxState::Default);
    // The rail's count is not known on a page rendered before the issue was
    // counted; it says so rather than showing a zero.
    let inbox_unread = match state {
        InboxState::Loading => None,
        InboxState::Empty | InboxState::AllRead => Some(0),
        InboxState::Default => Some(vm.unread_total),
    };
    layout(Shell {
        title: "Inbox",
        active: Some(NavItem::Inbox),
        theme,
        counts: NavCounts { inbox_unread },
        csrf,
        content: html! {
            @if preview {
                div.preview-note {
                    span {
                        "Demonstration data — the real endpoints arrive in a later wave."
                    }
                    button.btn.btn--quiet.btn--sm type="button" data-row-action="simulate-arrival" {
                        "Send a test arrival"
                    }
                }
            }
            (inbox_state_block(vm, query, state, true, preview, now))
            (read_all_dialog(vm.unread_total))
        },
        extra_scripts: &["demo.js"],
    })
}

/// One Inbox state as a page block: masthead, rule, toolbar, the degraded
/// line when this state shows it, and the roll. `live` mounts the island
/// (only one Inbox per page may be live).
#[must_use]
pub fn inbox_state_block(
    vm: &InboxVm,
    query: &InboxQuery,
    state: InboxState,
    live: bool,
    preview: bool,
    _now: i64,
) -> Markup {
    let quiet = matches!(
        state,
        InboxState::Empty | InboxState::AllRead | InboxState::Loading
    );
    let filtered = vm.filtered(&query.filters());
    // The issue's record. The empty states have counted and found nothing;
    // a page rendered before the count came in has no figures yet, and the
    // masthead then holds dashes instead of claiming zeros.
    let totals = match state {
        InboxState::Default => Some(vm.masthead_totals()),
        InboxState::Empty | InboxState::AllRead => Some(MastheadTotals::default()),
        InboxState::Loading => None,
    };
    html! {
        (Masthead {
            issue_no: vm.issue_no,
            date_label: &vm.date_label,
            totals,
        })
        (toolbar(query, if quiet { 0 } else { vm.unread_total }))
        @if let Some(d) = &vm.degraded {
            @if state == InboxState::Default {
                (DegradedLine {
                    source: &d.source,
                    works_waiting: d.works_waiting,
                })
            }
        }
        @if live {
            div.roll id="inbox-roll-root" {
                (island_data("inbox", &vm.island_json(preview)))
                div data-island-target="inbox" {
                    (roll_state(vm, &filtered, query, state))
                }
            }
        } @else {
            div.roll {
                (roll_state(vm, &filtered, query, state))
            }
        }
    }
}

/// The roll content for one state (no island slot; see [`inbox_state_block`]).
#[must_use]
fn roll_state(vm: &InboxVm, filtered: &InboxVm, query: &InboxQuery, state: InboxState) -> Markup {
    html! {
        @match state {
            InboxState::Loading => {
                (skeleton_rows(9))
            }
            InboxState::Empty | InboxState::AllRead => {
                (EmptyState {
                    watched: vm.watched,
                    next_check_min: vm.next_check_min,
                })
            }
            InboxState::Default => {
                (roll_content(filtered, query))
                // An issue with nothing waiting says so before the island
                // runs, with the same words it draws after.
                @if vm.groups.is_empty() {
                    (EmptyState {
                        watched: vm.watched,
                        next_check_min: vm.next_check_min,
                    })
                }
            }
        }
    }
}

/// The server-rendered roll: resume row first, then the day groups. When
/// filters narrow everything away, a no-match state explains itself.
#[must_use]
fn roll_content(filtered: &InboxVm, query: &InboxQuery) -> Markup {
    html! {
        @if filtered.groups.is_empty() {
            @if query.filters().active() {
                div.empty role="status" {
                    p.empty__title { "No stories match." }
                    p.empty__hint { "The filters are narrowing the issue to nothing." }
                    div.empty__actions {
                        a.btn.btn--secondary href="/inbox" { "Clear filters" }
                    }
                }
            }
        } @else {
            @if let Some(resume) = &filtered.resume {
                (group_heading("Continue"))
                (row_view(resume, false))
            }
            @for group in &filtered.groups {
                (group_heading(&group.label))
                @for row in &group.rows {
                    (row_view(row, false))
                }
            }
        }
    }
}

/// Maps a [`RowVm`] to the presentational [`RowView`].
#[must_use]
fn row_view(row: &RowVm, pending: bool) -> Markup {
    let mut segments: Vec<FactSeg> = Vec::new();
    for (i, fact) in row.facts.iter().enumerate() {
        if row.hiatus_at == Some(i) {
            segments.push(FactSeg::Hiatus);
        }
        if row.lead_at == Some(i) {
            segments.push(FactSeg::Lead(fact.clone()));
        } else if row.size_at == Some(i) {
            segments.push(FactSeg::Minor(fact.clone()));
        } else {
            segments.push(FactSeg::Text(fact.clone()));
        }
    }
    if row.hiatus_at == Some(row.facts.len()) {
        segments.push(FactSeg::Hiatus);
    }
    html! {
        (RowView {
            id: &row.id,
            plate: &row.plate,
            title: &row.title,
            reader_href: &row.reader_href,
            source_href: &row.source_href,
            lead: row.lead,
            source_label: &row.source_label,
            facts: segments,
            // The resume row is the next part to open; its plate stays solid.
            read: !row.unread && row.resume_pct.is_none(),
            pending,
            resume: row.resume_pct.is_some(),
            failed: None,
        })
    }
}

/// The toolbar: search, source, unread only, sort, and the primary action.
/// A GET form for the no-JS path; the island intercepts and reflects the
/// filters into the URL without reloading.
#[must_use]
fn toolbar(query: &InboxQuery, unread: u32) -> Markup {
    let sources: [(&str, &str); 11] = [
        ("all", "All sources"),
        ("royalroad", "Royal Road"),
        ("spacebattles", "SpaceBattles"),
        ("sufficientvelocity", "Sufficient Velocity"),
        ("questionablequesting", "Questionable Questing"),
        ("archiveofourown", "Archive of Our Own"),
        ("fanfiction", "FanFiction.net"),
        ("noveldex", "NovelDex"),
        ("dreamy", "Dreamy"),
        ("mangadex", "MangaDex"),
        ("atsumoe", "atsu.moe"),
    ];
    let selected_source = if query.source.is_empty() {
        "all"
    } else {
        query.source.as_str()
    };
    let selected_sort = if query.sort.is_empty() {
        "newest"
    } else {
        query.sort.as_str()
    };
    html! {
        form.toolbar id="inbox-toolbar" method="get" action="/inbox" {
            span.toolbar__search {
                (TextInput::new("inbox-q", "q")
                    .placeholder("Search the inbox")
                    .search()
                    .value(&query.q)
                    .aria_label("Search the inbox"))
            }
            // The wrappers carry the phone row order (see `.toolbar`).
            span.toolbar__source {
                (Select::new(
                    "inbox-source",
                    "source",
                    sources
                        .iter()
                        .map(|(value, label)| {
                            SelectOption::new(value, label).selected(*value == selected_source)
                        })
                        .collect(),
                )
                .aria_label("Source"))
            }
            span.toolbar__unread {
                (Checkbox::new("inbox-unread", "unread", "Unread only")
                    .checked(query.unread)
                    .large(true))
            }
            span.toolbar__sort {
                (Select::new("inbox-sort", "sort", {
                    vec![
                        SelectOption::new("newest", "Newest").selected(selected_sort == "newest"),
                        SelectOption::new("title", "Title A to Z").selected(selected_sort == "title"),
                        SelectOption::new("source", "Source").selected(selected_sort == "source"),
                    ]
                })
                .aria_label("Sort"))
            }
            span.toolbar__spacer {}
            span.toolbar__mark { (mark_all_read_trigger(unread)) }
            span.toolbar__check {
                (Button::primary("Check now").loading_label("Checking…").submit())
            }
            // Phone rendition control: the desktop rail carries the same
            // three choices at its foot.
            div.phone-only.toolbar__theme {
                (Menu::text_trigger(
                    "Theme",
                    &[
                        MenuItem::new("Auto").theme("auto"),
                        MenuItem::new("Night").theme("night"),
                        MenuItem::new("Day").theme("day"),
                    ],
                ))
            }
        }
    }
}

/// The destructive-confirmation dialog for the bulk action.
#[must_use]
fn read_all_dialog(unread: u32) -> Markup {
    html! {
        (Dialog::new(
            "confirm-read-all",
            "Mark everything read?",
            html! {
                p {
                    "All "
                    span data-dialog-count { (unread) }
                    " unread chapters file out of the issue. You can undo for a few seconds."
                }
            },
        )
        .footer(html! {
            button.btn.btn--secondary value="cancel" { "Cancel" }
            // A submit button: answering closes the dialog, whose form is
            // `method="dialog"`, as the rows begin to file out. A plain
            // button leaves it open over an inert page.
            button.btn.btn--primary type="submit" value="confirm"
                data-menu-action="confirm-read-all"
            {
                "Mark all read"
            }
        }))
    }
}

// Where is the mark-all-read trigger? A quiet action at the end of the
// Today heading — rendered inside the roll by the island once it owns the
// data; server-side it sits here as part of the toolbar region.
#[must_use]
fn mark_all_read_trigger(unread: u32) -> Markup {
    html! {
        button.btn.btn--quiet.btn--sm type="button" data-dialog-open="confirm-read-all"
            disabled=[(unread == 0).then_some("disabled")]
        {
            "Mark all read"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Theme;

    /// Noon on Friday, 11 December 2026 — the week the owner chose this
    /// direction. Epoch days computed with Hinnant's inverse.
    fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
        let y = if m <= 2 { y - 1 } else { y };
        let era = y.div_euclid(400);
        let yoe = y.rem_euclid(400);
        let mp = i64::from(if m > 2 { m - 3 } else { m + 9 });
        let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146_097 + doe - 719_468
    }

    fn friday_noon() -> i64 {
        days_from_civil(2026, 12, 11) * DAY + 12 * HOUR
    }

    #[test]
    fn weekday_math_matches_the_calendar() {
        let days = days_from_civil(2026, 12, 11);
        assert_eq!(weekday_mon0(days), 4, "2026-12-11 is a Friday");
        assert_eq!(date_label(days), "Friday 11 December");
        // 1970-01-01 was a Thursday.
        assert_eq!(weekday_mon0(0), 3);
        assert_eq!(date_label(0), "Thursday 1 January");
        // Monday-start weeks: Sunday and its Monday share an index.
        let sunday = days_from_civil(2026, 12, 13);
        let monday = days_from_civil(2026, 12, 7);
        assert_eq!(week_index(sunday), week_index(monday));
    }

    #[test]
    fn issue_number_counts_monday_weeks_since_first_tracked() {
        let now = friday_noon();
        let week = 7 * DAY;
        // First tracked 203 weeks ago this same weekday → week 204.
        assert_eq!(issue_number(now, now - 203 * week), 204);
        // Same week as first tracked → 1.
        assert_eq!(issue_number(now, now - 2 * DAY), 1);
        // Before the week of first tracked (e.g. first tracked tomorrow) → 1.
        assert_eq!(issue_number(now, now + 3 * DAY), 1);
        // A first tracked late last week still counts this week as the second.
        assert_eq!(issue_number(now, now - 6 * DAY), 2);
    }

    #[test]
    fn relative_time_and_thousands() {
        let now = friday_noon();
        assert_eq!(relative_time(now, now - 30), "just now");
        assert_eq!(relative_time(now, now - 5 * 60), "5 min ago");
        assert_eq!(relative_time(now, now - 2 * HOUR), "2 h ago");
        assert_eq!(relative_time(now, now - 30 * HOUR), "30 h ago");
        assert_eq!(relative_time(now, now - 5 * DAY), "5 d ago");
        assert_eq!(relative_time(now, now - 3 * 7 * DAY), "3 weeks ago");
        assert_eq!(relative_time(now, now - 7 * DAY), "1 week ago");
        assert_eq!(thousands(812_405), "812,405");
        assert_eq!(thousands(19), "19");
        assert_eq!(thousands(1_000_000), "1,000,000");
    }

    fn arrival(id: &'static str, published_at: i64, unread: bool, new_parts: u32) -> Arrival {
        Arrival {
            id,
            plate: "1",
            title: "Title",
            author: "Author",
            lead: SourceLead::RoyalRoad,
            source_label: None,
            progress_text: Some("1 of 2 read"),
            size_text: Some("10,000 words"),
            new_parts,
            unread,
            hiatus: false,
            published_at,
            resume_pct: None,
            reader_href: "/read/demo",
            source_href: "https://example.com",
            fail_on_read: false,
        }
    }

    #[test]
    fn day_grouping_uses_the_issue_calendar() {
        let now = friday_noon();
        let week = 7 * DAY;
        let vm = build_inbox(
            now,
            now - 203 * week,
            684,
            4,
            None,
            vec![
                arrival("a", now - 2 * HOUR, true, 1),           // Today
                arrival("b", now - 26 * HOUR, true, 2),          // Yesterday (Thursday)
                arrival("c", now - 2 * DAY - 3 * HOUR, true, 3), // Wednesday
                arrival("d", now - 4 * DAY, true, 4),            // Monday
                arrival("e", now - 10 * DAY, true, 5),           // before the issue week
            ],
        );
        let labels: Vec<&str> = vm.groups.iter().map(|g| g.label.as_str()).collect();
        assert_eq!(
            labels,
            vec!["Today", "Yesterday", "Wednesday", "Monday", "Earlier"]
        );
        // Newest first inside a group.
        let first_today = &vm.groups[0].rows[0];
        assert_eq!(first_today.id, "a");
    }

    #[test]
    fn resume_row_moves_into_continue() {
        let now = friday_noon();
        let mut resume = arrival("r", now - HOUR, false, 0);
        resume.resume_pct = Some(62);
        let vm = build_inbox(
            now,
            now - 10,
            1,
            1,
            None,
            vec![resume, arrival("a", now - HOUR, true, 1)],
        );
        let resume = vm.resume.expect("resume row present");
        assert!(resume.facts.iter().any(|f| f.contains("resume · 62% in")));
        assert!(vm.groups.iter().all(|g| g.rows.iter().all(|r| r.id != "r")));
    }

    #[test]
    fn counts_are_truthful() {
        let now = friday_noon();
        let vm = build_inbox(
            now,
            now - 10,
            1,
            1,
            None,
            vec![
                arrival("a", now - HOUR, true, 3),
                arrival("b", now - 2 * HOUR, true, 1),
                arrival("c", now - 26 * HOUR, true, 2),
                arrival("d", now - 30 * HOUR, false, 1), // read, still counts as an arrival
            ],
        );
        assert_eq!(
            vm.today,
            Counts {
                chapters: 4,
                stories: 2
            }
        );
        assert_eq!(
            vm.week,
            Counts {
                chapters: 7,
                stories: 4
            }
        );
        assert_eq!(vm.unread_total, 6);
    }

    #[test]
    fn filters_narrow_and_sorts_reorder() {
        let now = friday_noon();
        let mut read_row = arrival("read", now - HOUR, false, 1);
        read_row.title = "Aardvark";
        let mut worm = arrival("worm", now - 2 * HOUR, true, 2);
        worm.title = "Worm";
        worm.lead = SourceLead::ArchiveOfOurOwn;
        let vm = build_inbox(now, now - 10, 1, 1, None, vec![read_row, worm]);

        let by_q = vm.filtered(&Filters {
            q: "worm".into(),
            ..Filters::default()
        });
        let rows: Vec<&RowVm> = by_q.all_rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "worm");

        let unread_only = vm.filtered(&Filters {
            unread_only: true,
            ..Filters::default()
        });
        assert_eq!(unread_only.all_rows().len(), 1);

        let by_source = vm.filtered(&Filters {
            source: Some(SourceLead::ArchiveOfOurOwn),
            ..Filters::default()
        });
        assert_eq!(by_source.all_rows().len(), 1);

        // Sort by title pulls the read Aardvark ahead despite newer Worm.
        let by_title = vm.filtered(&Filters {
            sort: Sort::Title,
            ..Filters::default()
        });
        assert_eq!(by_title.all_rows()[0].id, "read");

        // Sort by source puts the SpaceBattles row first.
        let by_source_sort = vm.filtered(&Filters {
            sort: Sort::Source,
            ..Filters::default()
        });
        assert_eq!(by_source_sort.all_rows()[0].id, "worm");

        // Filters never touch the masthead record or the resume row.
        assert_eq!(by_q.week, vm.week);
    }

    #[test]
    fn query_parsing_round_trips() {
        let f = Filters::from_query(Some("worm"), Some("royalroad"), Some("1"), Some("title"));
        assert_eq!(f.q, "worm");
        assert_eq!(f.source, Some(SourceLead::RoyalRoad));
        assert!(f.unread_only);
        assert_eq!(f.sort, Sort::Title);
        let plain = Filters::from_query(None, Some("all"), None, None);
        assert_eq!(plain.source, None);
        assert_eq!(plain.sort, Sort::Newest);

        let query =
            InboxQuery::from_params(Some("a b"), Some("dreamy"), Some("1"), Some("source"), None);
        assert_eq!(
            query.to_query_string(),
            "q=a%20b&source=dreamy&unread=1&sort=source"
        );
        let state = InboxQuery::from_params(None, None, None, None, Some("loading"));
        assert_eq!(state.state, Some(InboxState::Loading));
    }

    #[test]
    fn demo_issue_matches_the_contract() {
        let now = friday_noon();
        let vm = demonstration_inbox(now);
        assert_eq!(vm.issue_no, 204);
        assert_eq!(vm.date_label, "Friday 11 December");
        assert_eq!(
            vm.today,
            Counts {
                chapters: 14,
                stories: 6
            }
        );
        assert_eq!(vm.week.stories, 9);
        assert_eq!(vm.week.chapters, 20);
        assert_eq!(vm.unread_total, 19);
        assert!(vm.resume.is_some());
        let labels: Vec<&str> = vm.groups.iter().map(|g| g.label.as_str()).collect();
        // The hiatus row sits in Yesterday so the state is visible without
        // hunting; nothing falls outside the issue week.
        assert_eq!(labels, vec!["Today", "Yesterday", "Wednesday"]);
        // The degraded source is visible without hunting.
        assert_eq!(
            vm.degraded.as_ref().map(|d| d.source.as_str()),
            Some("Dreamy Translations")
        );
    }

    /// Answering the confirmation has to close it. The button submits the
    /// dialog's own form; as a plain button it left the modal open, reading
    /// "All 0 unread chapters", over a page that could no longer be clicked.
    #[test]
    fn confirming_closes_the_dialog() {
        let html = read_all_dialog(19).into_string();
        assert!(html.contains("<form method=\"dialog\">"), "{html}");
        assert!(
            html.contains(
                "<button class=\"btn btn--primary\" type=\"submit\" value=\"confirm\" \
                 data-menu-action=\"confirm-read-all\">Mark all read</button>"
            ),
            "{html}"
        );
        assert!(
            html.contains("All <span data-dialog-count>19</span>"),
            "{html}"
        );
    }

    #[test]
    fn rendered_page_has_the_issue_structure_and_is_csp_clean() {
        let now = friday_noon();
        let query = InboxQuery::default();
        let html = inbox_shell_at(ThemePref::Auto, "tok", &query, true, now).into_string();

        // Structure.
        assert!(html.contains("No. 204"));
        assert!(html.contains("masthead__rule"));
        assert!(html.contains("Dreamy Translations is slow · 4 works waiting"));
        assert!(html.contains("on hiatus"));
        assert!(html.contains("Continue"));
        assert!(html.contains("resume · 62% in"));
        assert!(html.contains("data-island=\"inbox\""));
        assert!(html.contains("data-row-action=\"mark-read\""));
        assert!(html.contains("data-dialog-open=\"confirm-read-all\""));
        assert!(html.contains("aria-label=\"Search the inbox\""));
        assert!(html.contains("Check now"));
        assert!(html.contains("Demonstration data"));

        // No inline style attributes, no inline scripts: every script tag is
        // either an inert JSON island slot or an external src bundle.
        assert!(!html.contains("style=\""), "no inline styles: {html}");
        for tag in html.split("<script").skip(1) {
            let attrs = tag.split('>').next().unwrap_or("");
            let is_json = attrs.contains("type=\"application/json\"");
            let is_external = attrs.contains("src=\"");
            assert!(
                is_json || is_external,
                "script tag must be a JSON slot or external: <script{attrs}"
            );
        }

        // Every source square has its lead hook.
        assert!(html.contains("data-lead=\"royalroad\""));
        assert!(html.contains("data-lead=\"atsumoe\""));
    }

    #[test]
    fn an_issue_with_nothing_waiting_says_so_before_the_island_runs() {
        let now = friday_noon();
        let vm = assemble_inbox(now, now - 10, 3, 5, None, Vec::new());
        let page = inbox_layout(
            ThemePref::from_cookie_header(None),
            "token",
            &InboxQuery::default(),
            false,
            now,
            &vm,
        )
        .into_string();
        assert!(
            page.contains("Nothing new."),
            "the empty state is server-rendered"
        );
        assert!(page.contains("3 stories are being watched"), "{page}");
        assert!(page.contains("5 minutes"), "{page}");
        assert!(!page.contains("preview-note"));
    }

    #[test]
    fn preview_states_render_their_shape() {
        let now = friday_noon();
        let empty = InboxQuery::from_params(None, None, None, None, Some("empty"));
        let html = inbox_shell_at(ThemePref::Auto, "", &empty, false, now).into_string();
        assert!(html.contains("Nothing new."));
        assert!(html.contains("684 stories are being watched. The next check runs in 4 minutes."));
        assert!(html.contains("data-mast=\"today-chapters\""));
        // Counted, and nothing landed: zeros are the truth here.
        assert!(html.contains("<span data-mast=\"today-chapters\">0</span> new chapters"));
        assert!(!html.contains("data-mast-pending"), "{html}");
        assert!(html.contains("0 unread"), "{html}");

        let loading = InboxQuery::from_params(None, None, None, None, Some("loading"));
        let html = inbox_shell_at(ThemePref::Auto, "", &loading, false, now).into_string();
        assert!(html.contains("srow__plate"));
        assert!(!html.contains("data-row-action=\"mark-read\""));
        // Not counted yet: the masthead and the rail hold dashes, never zeros.
        assert!(html.contains("data-mast-pending"), "{html}");
        assert!(html.contains("aria-busy=\"true\""), "{html}");
        assert!(!html.contains("0 unread"), "{html}");
        assert!(!html.contains(">0</span> new chapters"), "{html}");

        let all_read = InboxQuery::from_params(None, None, None, None, Some("all-read"));
        let html =
            inbox_shell_at(ThemePref::Fixed(Theme::Day), "", &all_read, false, now).into_string();
        assert!(html.contains("data-theme=\"day\""));
        assert!(html.contains("0</span> stories"));
    }

    /// The masthead draws its own double rule (3 px and 1 px); the page
    /// must not draw a second one under it.
    #[test]
    fn the_page_draws_the_masthead_rule_once() {
        for state in [None, Some("loading"), Some("empty"), Some("all-read")] {
            let query = InboxQuery::from_params(None, None, None, None, state);
            let html =
                inbox_shell_at(ThemePref::Auto, "", &query, false, friday_noon()).into_string();
            assert_eq!(
                html.matches("masthead__rule").count(),
                1,
                "state {state:?}: {} rules",
                html.matches("masthead__rule").count()
            );
        }
    }

    /// The island re-renders the roll from `island_json`, so a field it
    /// declares that the payload leaves out comes back `undefined` — the
    /// phone showed word counts again that way. Both lists are written by
    /// hand; this holds them together, in both directions.
    #[test]
    fn the_island_declares_exactly_what_the_payload_carries() {
        /// The field names of one `interface` in the island source, or none
        /// when the island no longer declares it.
        fn fields(source: &str, interface: &str) -> Vec<String> {
            let open = format!("interface {interface} {{");
            let Some((_, body)) = source.split_once(&open) else {
                return Vec::new();
            };
            let body = body.split_once('}').map_or("", |(body, _)| body);
            let mut names: Vec<String> = body
                .lines()
                .map(str::trim)
                .filter(|line| {
                    !line.is_empty()
                        && !line.starts_with("/**")
                        && !line.starts_with('*')
                        && !line.starts_with("//")
                })
                .map(|line| {
                    line.split_once(':')
                        .map_or(line, |(name, _)| name)
                        .trim_end_matches('?')
                        .to_string()
                })
                .collect();
            names.sort();
            names
        }

        /// The keys of one object in the payload, or none when the payload
        /// has no object there.
        fn keys(payload: &serde_json::Value, path: &str) -> Vec<String> {
            let mut keys: Vec<String> = payload
                .pointer(path)
                .and_then(serde_json::Value::as_object)
                .map_or_else(Vec::new, |object| object.keys().cloned().collect());
            keys.sort();
            keys
        }

        let source = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../ui/src/islands/inbox.tsx"
        ))
        .expect("the island source sits beside the crate");

        let payload: serde_json::Value =
            serde_json::from_str(&demonstration_inbox(friday_noon()).island_json(true))
                .expect("the payload is JSON");
        for (interface, path) in [
            ("InboxData", ""),
            ("IssueData", "/issue"),
            ("RowData", "/resume"),
            ("GroupData", "/groups/0"),
            ("DegradedData", "/degraded"),
            ("Endpoints", "/endpoints"),
        ] {
            assert_eq!(
                fields(&source, interface),
                keys(&payload, path),
                "{interface} at `{path}` (an empty side means it is gone)"
            );
        }
        assert_eq!(
            fields(&source, "RowData"),
            keys(&payload, "/groups/0/rows/0"),
            "a roll row carries what the resume row carries"
        );
    }

    /// Render cost of a full 60-row issue. Target: under 2 ms per render.
    /// Run with `cargo test -p wf-ui --locked -- --ignored --nocapture inbox_render_time`.
    #[test]
    #[ignore = "performance print, not an assertion"]
    fn inbox_render_time_sixty_rows() {
        let now = friday_noon();
        let mut vm = demonstration_inbox(now);
        // Grow the roll to 60 rows by cycling clones of the demo rows.
        let seed: Vec<RowVm> = vm.all_rows().into_iter().cloned().collect();
        let mut i = 0;
        while vm.all_rows().len() < 60 {
            let mut row = seed[i % seed.len()].clone();
            row.id = format!("bench-{i}");
            row.title = format!("{} (copy {i})", row.title);
            let target = i % vm.groups.len();
            vm.groups[target].rows.push(row);
            i += 1;
        }
        for group in &mut vm.groups {
            group
                .rows
                .sort_by_key(|r| std::cmp::Reverse(r.published_at));
        }

        let query = InboxQuery::default();
        // Warm render (first call includes asset manifest parsing).
        let _ = inbox_layout(ThemePref::Auto, "", &query, true, now, &vm);
        let runs: u32 = 100;
        let start = std::time::Instant::now();
        let mut bytes = 0usize;
        for _ in 0..runs {
            bytes = bytes.saturating_add(
                inbox_layout(ThemePref::Auto, "", &query, true, now, &vm)
                    .into_string()
                    .len(),
            );
        }
        let per_render = start.elapsed().as_secs_f64() * 1000.0 / f64::from(runs);
        println!(
            "inbox render: {per_render:.3} ms per render ({runs} runs, ~{} bytes per page)",
            bytes / usize::try_from(runs).unwrap_or(1)
        );
        assert!(
            per_render < 10.0,
            "render time exploded: {per_render:.3} ms"
        );
    }
}
