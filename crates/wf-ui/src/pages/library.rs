//! The Library at `/library`: every tracked serial on the shelf, one row
//! each, in the paper's vocabulary.
//!
//! This module owns the view-model ([`LibraryVm`], [`LibraryRowVm`], the
//! filters and sorts) and the maud rendering. The data is owned, as the
//! Inbox's `Serial` is: the application maps store rows into
//! [`LibrarySerial`] and hands them over, so the view-model stays
//! independent of where the data comes from. The `library` island (see
//! `ui/src/islands/library.tsx`) takes over the list from a JSON
//! serialisation of the same view-model: filters reflected into the URL
//! without a reload, "Show more" appending the next keyset page, and the
//! paste-a-URL add flow with live stages.

use maud::{Markup, html};
use serde::Serialize;

use crate::components::{
    Checkbox, FactSeg, Select, SelectOption, ShelfRow, SourceLead, TextInput, island_data,
    skeleton_rows,
};
use crate::shell::{NavCounts, NavItem, Shell, layout};
use crate::theme::ThemePref;

const DAY: i64 = 86_400;
const HOUR: i64 = 3_600;

/// Rows per page of the shelf. A list of 700 rows must not be one page;
/// "Show more" appends the next keyset page in place.
pub const PAGE: usize = 50;

// ------------------------------------------------------------- filters ----

/// Reading-status filter of the toolbar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StatusFilter {
    #[default]
    All,
    Reading,
    CaughtUp,
    PlanToRead,
    OnHold,
    Dropped,
    Completed,
}

impl StatusFilter {
    /// Parses a `status` query value; unknown values fall back to all.
    /// The store spells the finished status `completed`; the shelf says
    /// `finished` — both parse.
    #[must_use]
    pub fn parse(value: &str) -> Self {
        match value {
            "reading" => Self::Reading,
            "caught_up" => Self::CaughtUp,
            "plan_to_read" => Self::PlanToRead,
            "on_hold" => Self::OnHold,
            "dropped" => Self::Dropped,
            "finished" | "completed" => Self::Completed,
            _ => Self::All,
        }
    }

    /// Stable key for the query string and the select.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Reading => "reading",
            Self::CaughtUp => "caught_up",
            Self::PlanToRead => "plan_to_read",
            Self::OnHold => "on_hold",
            Self::Dropped => "dropped",
            Self::Completed => "finished",
        }
    }

    /// The fact-line label of this status.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All statuses",
            Self::Reading => "Reading",
            Self::CaughtUp => "Caught up",
            Self::PlanToRead => "Plan to read",
            Self::OnHold => "On hold",
            Self::Dropped => "Dropped",
            Self::Completed => "Finished",
        }
    }
}

/// Prose-or-comics filter of the toolbar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KindFilter {
    #[default]
    All,
    Text,
    Comic,
}

impl KindFilter {
    /// Parses a `kind` query value; unknown values fall back to all.
    #[must_use]
    pub fn parse(value: &str) -> Self {
        match value {
            "text" => Self::Text,
            "comic" => Self::Comic,
            _ => Self::All,
        }
    }

    /// Stable key for the query string and the select.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Text => "text",
            Self::Comic => "comic",
        }
    }

    /// Select label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "Prose & comics",
            Self::Text => "Prose",
            Self::Comic => "Comics",
        }
    }
}

/// Pinned filter of the toolbar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PinnedFilter {
    #[default]
    All,
    Pinned,
}

impl PinnedFilter {
    /// Parses a `pinned` query value.
    #[must_use]
    pub fn parse(value: Option<&str>) -> Self {
        match value {
            Some("1" | "true") => Self::Pinned,
            _ => Self::All,
        }
    }

    /// The store's boolean, or `None` for all.
    #[must_use]
    pub const fn opt(self) -> Option<bool> {
        match self {
            Self::All => None,
            Self::Pinned => Some(true),
        }
    }
}

/// Sort orders of the shelf, mirroring the store's keyset sorts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Sort {
    /// Touched most recently first (the designed default).
    #[default]
    RecentlyUpdated,
    /// Read most recently first (never-read last).
    RecentlyRead,
    /// Title, A to Z.
    Title,
    /// Most unread parts first.
    Unread,
    /// Highest rating first (unrated last).
    Rating,
}

impl Sort {
    /// Parses a `sort` query value; unknown values fall back to
    /// recently updated.
    #[must_use]
    pub fn parse(value: &str) -> Self {
        match value {
            "recently_read" => Self::RecentlyRead,
            "title" => Self::Title,
            "unread" => Self::Unread,
            "rating" => Self::Rating,
            _ => Self::RecentlyUpdated,
        }
    }

    /// Stable key for the query string, the select and the API.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::RecentlyUpdated => "recently_updated",
            Self::RecentlyRead => "recently_read",
            Self::Title => "title",
            Self::Unread => "unread",
            Self::Rating => "rating",
        }
    }

    /// Select label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::RecentlyUpdated => "Recently updated",
            Self::RecentlyRead => "Recently read",
            Self::Title => "Title A to Z",
            Self::Unread => "Unread first",
            Self::Rating => "Rating",
        }
    }
}

/// The toolbar's filters, as the URL carries them and the server applies
/// them for the no-JS render.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LibraryFilters {
    pub q: String,
    pub status: StatusFilter,
    pub kind: KindFilter,
    /// Provider id (`royalroad`, a custom engine's id), or empty for all.
    pub provider: String,
    pub pinned: PinnedFilter,
    pub sort: Sort,
}

impl LibraryFilters {
    /// The shelf's "Dropped" view: the works dropped from the shelves,
    /// which is what "Dropped" means on this page (the reading status of
    /// that name is a label a carried-over or synced work may wear).
    #[must_use]
    pub fn dropped_view(&self) -> bool {
        self.status == StatusFilter::Dropped
    }

    /// True when any filter (not the sort) narrows the shelf.
    #[must_use]
    pub fn active(&self) -> bool {
        !self.q.trim().is_empty()
            || self.status != StatusFilter::All
            || self.kind != KindFilter::All
            || !self.provider.is_empty()
            || self.pinned == PinnedFilter::Pinned
    }

    /// Parses query parameters (`q`, `status`, `kind`, `source`, `pinned`,
    /// `sort`).
    #[must_use]
    pub fn from_params(
        q: Option<&str>,
        status: Option<&str>,
        kind: Option<&str>,
        provider: Option<&str>,
        pinned: Option<&str>,
        sort: Option<&str>,
    ) -> Self {
        Self {
            q: q.unwrap_or_default().to_owned(),
            status: status.map_or(StatusFilter::All, StatusFilter::parse),
            kind: kind.map_or(KindFilter::All, KindFilter::parse),
            provider: match provider {
                Some(value) if !value.is_empty() && value != "all" => value.to_owned(),
                _ => String::new(),
            },
            pinned: PinnedFilter::parse(pinned),
            sort: sort.map_or(Sort::RecentlyUpdated, Sort::parse),
        }
    }

    /// The query string reflecting the filters (empty when defaults).
    #[must_use]
    pub fn to_query_string(&self) -> String {
        let mut params: Vec<(&str, String)> = Vec::new();
        let q = self.q.trim();
        if !q.is_empty() {
            params.push(("q", q.to_owned()));
        }
        if self.status != StatusFilter::All {
            params.push(("status", self.status.key().to_owned()));
        }
        if self.kind != KindFilter::All {
            params.push(("kind", self.kind.key().to_owned()));
        }
        if !self.provider.is_empty() {
            params.push(("source", self.provider.clone()));
        }
        if self.pinned == PinnedFilter::Pinned {
            params.push(("pinned", "1".to_owned()));
        }
        if self.sort != Sort::RecentlyUpdated {
            params.push(("sort", self.sort.key().to_owned()));
        }
        params
            .iter()
            .map(|(k, v)| format!("{k}={}", urlencode(v)))
            .collect::<Vec<_>>()
            .join("&")
    }
}

/// Percent-encodes a query value (everything outside the unreserved set).
#[must_use]
pub fn urlencode(value: &str) -> String {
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

// ----------------------------------------------------------- view model ---

/// The store's library-wide counters, as the masthead states them. The
/// counts are the store's own, never the number of rows on the page.
#[derive(Debug, Clone, Serialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct TotalsVm {
    pub works: u32,
    pub unread: u32,
    pub read: u32,
    /// Works per reading status, every status present (zero when none).
    pub by_status: Vec<(String, u32)>,
}

/// One source option of the toolbar's source select: the providers actually
/// tracked, named as the pages name them.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProviderOption {
    pub key: String,
    pub label: String,
}

/// The one-shot state of an add that was posted without JavaScript: the
/// page enqueued the job and came back to report once.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AddedVm {
    /// `pending`, `done` or `failed`.
    pub state: String,
    pub text: String,
    /// The work's page, when the add finished.
    pub href: Option<String>,
}

/// One serial on the shelf as the library reports it. Owned, so it can come
/// from the store as readily as from a demonstration table.
#[derive(Debug, Clone)]
pub struct LibrarySerial {
    /// What the island addresses this row by (`w<work id>`).
    pub id: String,
    pub title: String,
    pub author: String,
    pub lead: SourceLead,
    /// Overrides [`SourceLead::label`] for custom providers.
    pub source_label: Option<String>,
    /// Library status key (`reading`, `caught_up`, …).
    pub status: String,
    /// How far in, as a percentage, when the owner stopped part-way.
    pub resume_pct: Option<u8>,
    pub read_count: i64,
    pub chapter_count: i64,
    pub unread_count: i64,
    pub rating: f64,
    pub pinned: bool,
    pub hiatus: bool,
    /// When a new part last arrived; falls back to `added_at` for the
    /// updated fact.
    pub last_update_at: Option<i64>,
    pub added_at: i64,
    /// The chapter to open (the reader's current one), or `None` to open
    /// the work page.
    pub resume_chapter_href: Option<String>,
    pub kind_is_comic: bool,
    pub work_href: String,
    pub source_href: String,
}

/// One row of the shelf, worded for the page.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RowVm {
    pub id: String,
    pub title: String,
    pub lead: SourceLead,
    pub source_label: String,
    /// Status key (`reading`, …) — the island wears it as a fact and the
    /// work page carries the control.
    pub status: String,
    pub status_label: String,
    /// Fact segments in order; `lead_at` marks the emphasised segment
    /// (`resume · 62% in`), `hiatus_at` the hiatus box, `minor_at` the one
    /// the phone drops first (the rating).
    pub facts: Vec<String>,
    pub hiatus_at: Option<usize>,
    pub lead_at: Option<usize>,
    pub minor_at: Option<usize>,
    /// The plate: parts waiting when there are any, the work's whole count
    /// when everything is read, a dash while the first check still runs.
    pub plate: String,
    pub plate_solid: bool,
    /// How the plate opens the next part.
    pub reader_href: String,
    pub work_href: String,
    pub source_href: String,
    pub unread: bool,
    pub pinned: bool,
    pub resume_pct: Option<u8>,
    pub rating: f64,
    pub unread_count: i64,
    pub chapter_count: i64,
    /// Sort key for the island's client-side resort (touched-at instant).
    pub updated_at: i64,
}

impl LibrarySerial {
    /// Builds the row's display facts against a clock. Fact lines carry no
    /// repeated labels and no colons.
    #[must_use]
    pub fn row(&self, now: i64) -> RowVm {
        let source_label = self
            .source_label
            .clone()
            .unwrap_or_else(|| self.lead.label().to_owned());
        let status = StatusFilter::parse(&self.status);
        let status_label = if status == StatusFilter::All {
            "Reading".to_owned()
        } else {
            status.label().to_owned()
        };

        let mut facts: Vec<String> = vec![self.author.clone(), source_label.clone()];
        let mut hiatus_at = None;
        let mut lead_at = None;
        let mut minor_at = None;
        facts.push(status_label.clone());
        // The hiatus box takes the slot before the next fact (the Inbox's
        // convention: `hiatus_at` is the index the box precedes, or the
        // length when it goes last).
        if self.hiatus {
            hiatus_at = Some(facts.len());
        }
        if let Some(pct) = self.resume_pct {
            lead_at = Some(facts.len());
            facts.push(format!("resume · {pct}% in"));
        }
        if self.chapter_count > 0 {
            facts.push(format!(
                "{} of {} read",
                self.read_count, self.chapter_count
            ));
        }
        if self.rating >= 0.0 {
            minor_at = Some(facts.len());
            facts.push(format!("rated {}", trim_rating(self.rating)));
        }
        let touched = self.last_update_at.unwrap_or(self.added_at);
        let verb = if self.last_update_at.is_some() {
            "updated"
        } else {
            "added"
        };
        facts.push(format!("{verb} {}", relative_time(now, touched)));

        // The plate: waiting parts, or the work's whole count when done.
        let (plate, plate_solid) = if self.unread_count > 0 {
            (self.unread_count.to_string(), true)
        } else if self.chapter_count > 0 {
            (self.chapter_count.to_string(), false)
        } else {
            ("—".to_owned(), false)
        };
        // The plate opens where the owner stopped; with no chapter to
        // resume it opens the work, where "Continue reading" resolves.
        let reader_href = self
            .resume_chapter_href
            .clone()
            .unwrap_or_else(|| self.work_href.clone());

        RowVm {
            id: self.id.clone(),
            title: self.title.clone(),
            lead: self.lead,
            source_label,
            status: self.status.clone(),
            status_label,
            facts,
            hiatus_at,
            lead_at,
            minor_at,
            plate,
            plate_solid,
            reader_href,
            work_href: self.work_href.clone(),
            source_href: self.source_href.clone(),
            unread: self.unread_count > 0,
            pinned: self.pinned,
            resume_pct: self.resume_pct,
            rating: self.rating,
            unread_count: self.unread_count,
            chapter_count: self.chapter_count,
            updated_at: touched,
        }
    }
}

/// A rating as the fact line prints it: halves, no trailing `.0`.
#[must_use]
pub fn trim_rating(rating: f64) -> String {
    let rounded = (rating * 2.0).round() / 2.0;
    if rounded.fract() == 0.0 {
        format!("{rounded:.0}")
    } else {
        format!("{rounded:.1}")
    }
}

/// Relative time for a fact line: `2 h ago`, `5 d ago`, `3 weeks ago`.
#[must_use]
pub fn relative_time(now: i64, ts: i64) -> String {
    let dt = (now - ts).max(0);
    let minutes = dt / 60;
    if minutes < 1 {
        return "just now".to_owned();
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
        "1 week ago".to_owned()
    } else {
        format!("{weeks} weeks ago")
    }
}

/// The full Library view-model: the store's totals, the providers actually
/// tracked, and one page of rows with the cursor to the next.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryVm {
    pub totals: TotalsVm,
    pub providers: Vec<ProviderOption>,
    pub rows: Vec<RowVm>,
    /// Opaque keyset cursor of the page's last row; `None` when the shelf
    /// — or the search showing — is exhausted.
    pub cursor: Option<String>,
    pub has_more: bool,
    /// The search the page was built for, when it was a search.
    pub searched: Option<String>,
    /// How many works are dropped from the shelves. They are in none of
    /// the totals; the status menu says how many, beside "Dropped".
    pub dropped: u32,
    /// The one-shot report of an add posted without JavaScript.
    pub added: Option<AddedVm>,
}

impl LibraryVm {
    /// Serialises the view-model for the island (the TS side owns the row
    /// shape after this handoff). The preview names its own endpoints; a
    /// page served by the application names the real ones.
    #[must_use]
    pub fn island_json(&self, preview: bool) -> String {
        let endpoints = if preview {
            serde_json::json!({
                "more": "/api/demo/library/more",
                "add": "/api/demo/add",
                "addFallback": "",
                "job": "/api/demo/job/",
                "events": "/api/demo/shelf-events",
                "chapters": "/api/demo/works/",
                "works": "/api/demo/works/",
            })
        } else {
            serde_json::json!({
                "more": "/library/more",
                "add": "/api/v2/library",
                "addFallback": "/library/add",
                "job": "/api/v2/jobs/",
                "events": "/api/v2/events",
                "chapters": "/api/v2/works/",
                "works": "/api/v2/works/",
            })
        };
        let payload = serde_json::json!({
            "preview": preview,
            "totals": {
                "works": self.totals.works,
                "unread": self.totals.unread,
                "read": self.totals.read,
                "byStatus": self.totals.by_status.iter().map(|(k, n)|
                    serde_json::json!({"key": k, "works": n})).collect::<Vec<_>>(),
            },
            "providers": self.providers.iter().map(|p| serde_json::json!({
                "key": p.key, "label": p.label,
            })).collect::<Vec<_>>(),
            "rows": self.rows.iter().map(row_json).collect::<Vec<_>>(),
            "cursor": self.cursor,
            "hasMore": self.has_more,
            "searched": self.searched,
            "dropped": self.dropped,
            "added": self.added.as_ref().map(|added| serde_json::json!({
                "state": added.state,
                "text": added.text,
                "href": added.href,
            })),
            "endpoints": endpoints,
        });
        payload.to_string()
    }
}

/// One row as the island receives it.
#[must_use]
pub fn row_json(row: &RowVm) -> serde_json::Value {
    serde_json::json!({
        "id": row.id,
        "title": row.title,
        "lead": row.lead,
        "source": row.source_label,
        "status": row.status,
        "statusLabel": row.status_label,
        "facts": row.facts,
        "hiatusAt": row.hiatus_at,
        "leadAt": row.lead_at,
        "minorAt": row.minor_at,
        "plate": row.plate,
        "plateSolid": row.plate_solid,
        "readerHref": row.reader_href,
        "workHref": row.work_href,
        "sourceHref": row.source_href,
        "unread": row.unread,
        "pinned": row.pinned,
        "resumePct": row.resume_pct,
        "rating": row.rating,
        "unreadCount": row.unread_count,
        "chapterCount": row.chapter_count,
        "updatedAt": row.updated_at,
    })
}

// ----------------------------------------------------------- rendering ----

/// The Library page wrapped in the shell. `now` defaults to the system
/// clock; [`library_shell_at`] takes an explicit one.
#[must_use]
pub fn library_shell(
    theme: ThemePref,
    csrf: &str,
    filters: &LibraryFilters,
    vm: &LibraryVm,
    preview: bool,
) -> Markup {
    library_shell_at(
        theme,
        csrf,
        filters,
        vm,
        preview,
        crate::pages::inbox::now_unix(),
    )
}

/// [`library_shell`] with an explicit clock, for tests and the preview.
#[must_use]
pub fn library_shell_at(
    theme: ThemePref,
    csrf: &str,
    filters: &LibraryFilters,
    vm: &LibraryVm,
    preview: bool,
    now: i64,
) -> Markup {
    layout(Shell {
        title: "Library",
        active: Some(NavItem::Library),
        theme,
        counts: NavCounts::default(),
        csrf,
        content: html! {
            @if preview {
                div.preview-note {
                    span { "Demonstration data — the shelf holds 84 fixture serials of the 684 the masthead counts; every endpoint here is a fixture. A URL containing \u{201c}fail\u{201d} dies on purpose, so the Retry is live." }
                }
            }
            (masthead(vm))
            (toolbar(filters, vm))
            (add_line(vm, csrf))
            div.roll id="library-roll-root" {
                (island_data("library", &vm.island_json(preview)))
                div data-island-target="library" {
                    (shelf(vm, filters, now))
                }
            }
        },
        extra_scripts: &["demo.js"],
    })
}

/// The masthead: the shelf's name in the display voice, the store's own
/// totals beside it, then the double rule.
#[must_use]
pub fn masthead(vm: &LibraryVm) -> Markup {
    html! {
        header.masthead {
            h1.masthead__no { "Library" }
            p.masthead__meta {
                span data-mast="lib-works" { (vm.totals.works) }
                " stories · "
                span data-mast="lib-unread" { (thousands(u64::from(vm.totals.unread))) }
                " parts to read · "
                span data-mast="lib-read" { (thousands(u64::from(vm.totals.read))) }
                " read"
            }
        }
        div.masthead__rule aria-hidden="true" {}
    }
}

const TOOLBAR_STATUSES: [StatusFilter; 6] = [
    StatusFilter::Reading,
    StatusFilter::CaughtUp,
    StatusFilter::PlanToRead,
    StatusFilter::OnHold,
    StatusFilter::Dropped,
    StatusFilter::Completed,
];

fn status_labels(vm: &LibraryVm) -> Vec<String> {
    let count = |key: &str| -> Option<u32> {
        vm.totals
            .by_status
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, n)| *n)
    };
    TOOLBAR_STATUSES
        .iter()
        .map(|status| {
            // "Dropped" is not a reading status here but the shelf's
            // view of the works dropped from it, so it counts those.
            let n = if *status == StatusFilter::Dropped {
                (vm.dropped > 0).then_some(vm.dropped)
            } else {
                count(status.key())
            };
            match n {
                Some(n) => format!("{} — {}", status.label(), thousands(u64::from(n))),
                None => status.label().to_owned(),
            }
        })
        .collect()
}

/// The toolbar: search, status, kind, source, pinned, sort — a GET form for
/// the no-JS path; the island intercepts and reflects the filters into the
/// URL without reloading.
#[must_use]
fn toolbar(filters: &LibraryFilters, vm: &LibraryVm) -> Markup {
    // The option labels borrow these strings; they live for the render.
    let labels = status_labels(vm);
    let mut status_options = vec![
        SelectOption::new("all", "All statuses").selected(filters.status == StatusFilter::All),
    ];
    for (status, label) in TOOLBAR_STATUSES.iter().zip(&labels) {
        status_options
            .push(SelectOption::new(status.key(), label).selected(filters.status == *status));
    }
    let kind_options = [
        (KindFilter::All, "all"),
        (KindFilter::Text, "text"),
        (KindFilter::Comic, "comic"),
    ]
    .into_iter()
    .map(|(kind, key)| SelectOption::new(key, kind.label()).selected(filters.kind == kind))
    .collect();

    let mut source_options =
        vec![SelectOption::new("all", "All sources").selected(filters.provider.is_empty())];
    for provider in &vm.providers {
        source_options.push(
            SelectOption::new(&provider.key, &provider.label)
                .selected(filters.provider == provider.key),
        );
    }

    let sort_options = [
        Sort::RecentlyUpdated,
        Sort::RecentlyRead,
        Sort::Title,
        Sort::Unread,
        Sort::Rating,
    ]
    .into_iter()
    .map(|sort| SelectOption::new(sort.key(), sort.label()).selected(filters.sort == sort))
    .collect();

    html! {
        form.toolbar id="library-toolbar" method="get" action="/library" {
            span.toolbar__search {
                (TextInput::new("library-q", "q")
                    .placeholder("Search the shelf")
                    .search()
                    .value(filters.q.trim())
                    .aria_label("Search titles and authors"))
            }
            span.toolbar__status {
                (Select::new("library-status", "status", status_options).aria_label("Status"))
            }
            span.toolbar__kind {
                (Select::new("library-kind", "kind", kind_options).aria_label("Kind"))
            }
            span.toolbar__source {
                (Select::new("library-source", "source", source_options).aria_label("Source"))
            }
            span.toolbar__pinned {
                (Checkbox::new("library-pinned", "pinned", "Pinned")
                    .checked(filters.pinned == PinnedFilter::Pinned)
                    .large(true))
            }
            span.toolbar__sort {
                (Select::new("library-sort", "sort", sort_options).aria_label("Sort"))
            }
            span.toolbar__spacer {}
            span.toolbar__apply {
                button.btn.btn--quiet type="submit" { "Apply" }
            }
        }
    }
}

/// The paste-a-URL line: one field and the view's primary action, with the
/// stage line under it. The island intercepts the submit and runs the job
/// with live stages; without JavaScript the form posts to the page, which
/// enqueues the same job and reports one state back in the stage line.
#[must_use]
fn add_line(vm: &LibraryVm, csrf: &str) -> Markup {
    let empty = vm.totals.works == 0;
    html! {
        form.addline id="library-add" method="post" action="/library/add" {
            // The token rides in the body for the no-JS path; the island's
            // fetches carry the header instead.
            input type="hidden" name="csrf_token" value=(csrf);
            span.addline__field {
                (TextInput::new("library-url", "url")
                    .placeholder(if empty {
                        "Paste the address of a story to follow it"
                    } else {
                        "Paste a story's address to follow it"
                    })
                    .aria_label("Address of the story to follow"))
            }
            button.btn.btn--primary type="submit" data-add-submit {
                "Add"
            }
        }
        div.stage-slot data-add-stage {
            @if let Some(added) = &vm.added {
                @match added.state.as_str() {
                    "failed" => {
                        p.addstage.addstage--failed role="alert" { (added.text) }
                    }
                    "done" => {
                        p.addstage.addstage--ok role="status" {
                            (added.text)
                            @if let Some(href) = &added.href {
                                " "
                                a.link href=(href) { "Open the work" }
                            }
                        }
                    }
                    _ => {
                        p.addstage role="status" aria-busy="true" { (added.text) }
                    }
                }
            }
        }
    }
}

/// The shelf content for one state (no island slot; see
/// [`library_shell_at`]). Server-rendered rows for the first paint; the
/// island replaces them with the same markup.
#[must_use]
pub fn shelf(vm: &LibraryVm, filters: &LibraryFilters, now: i64) -> Markup {
    let dropped_view = filters.dropped_view();
    let other_filters = vm.searched.is_some()
        || filters.kind != KindFilter::All
        || !filters.provider.is_empty()
        || filters.pinned == PinnedFilter::Pinned;
    if vm.rows.is_empty() {
        return if dropped_view && vm.dropped == 0 && !other_filters {
            html! {
                div.empty role="status" {
                    p.empty__title { "Nothing is dropped." }
                    p.empty__hint {
                        "A story dropped from the shelf is no longer checked for updates and is \
                         not shown — and nothing of it is lost. It is listed here, and restoring \
                         it brings it back as it was."
                    }
                }
            }
        } else if !dropped_view && vm.totals.works == 0 {
            html! {
                div.empty role="status" {
                    p.empty__title { "The shelf is empty." }
                    p.empty__hint {
                        "Paste the address of a story above; it joins the shelf as soon as its first check comes back."
                    }
                }
            }
        } else if filters.active() || vm.searched.is_some() {
            html! {
                div.empty role="status" {
                    p.empty__title { "No stories match." }
                    p.empty__hint {
                        @if let Some(q) = &vm.searched {
                            (format!("Nothing on the shelf matches \u{201c}{q}\u{201d}."))
                        } @else {
                            "The filters are narrowing the shelf to nothing."
                        }
                    }
                    div.empty__actions {
                        a.btn.btn--secondary href="/library" { "Clear filters" }
                    }
                }
            }
        } else {
            html! {}
        };
    }
    html! {
        @if dropped_view {
            div.notice.notice--degraded role="status" data-shelf-dropped-note {
                span.notice__sq aria-hidden="true" {}
                span.notice__body {
                    "Dropped: no longer checked for updates, and off your shelves. Everything \
                     is kept — restore one and it is back as it was."
                }
            }
        }
        @for row in &vm.rows {
            (row_view(row, now, false, dropped_view))
        }
        @if vm.has_more
            && let Some(cursor) = vm.cursor.as_deref()
        {
            div.more-line {
                // A link, so that the next page is reachable without
                // JavaScript; with it, the island takes the click and
                // appends the page in place.
                a.btn.btn--secondary data-more="1" href=(more_href(filters, cursor)) {
                    "Show more"
                }
            }
        }
    }
}

/// Where the next page of the shelf — or of a search — lives: the same
/// filters, after the cursor. A search is the shelf narrowed by its words,
/// so it pages the same way.
#[must_use]
pub fn more_href(filters: &LibraryFilters, cursor: &str) -> String {
    let query = filters.to_query_string();
    let (head, joiner) = if query.is_empty() {
        (String::new(), "?")
    } else {
        (format!("?{query}"), "&")
    };
    format!("/library{head}{joiner}cursor={}", urlencode(cursor))
}

/// Maps a [`RowVm`] to the presentational [`ShelfRow`].
#[must_use]
fn row_view(row: &RowVm, _now: i64, pending: bool, dropped_view: bool) -> Markup {
    let mut segments: Vec<FactSeg> = Vec::new();
    for (i, fact) in row.facts.iter().enumerate() {
        if row.hiatus_at == Some(i) {
            segments.push(FactSeg::Hiatus);
        }
        if fact.is_empty() {
            continue;
        }
        if row.lead_at == Some(i) {
            segments.push(FactSeg::Lead(fact.clone()));
        } else if row.minor_at == Some(i) {
            segments.push(FactSeg::Minor(fact.clone()));
        } else {
            segments.push(FactSeg::Text(fact.clone()));
        }
    }
    let plate_aria = if row.plate_solid {
        format!(
            "Open {} — {} parts waiting",
            row.title,
            thousands(u64::try_from(row.unread_count.max(0)).unwrap_or(0))
        )
    } else if row.chapter_count > 0 {
        format!(
            "Open {} — {} parts, all read",
            row.title,
            thousands(u64::try_from(row.chapter_count.max(0)).unwrap_or(0))
        )
    } else {
        format!("Open {} — the first check is still counting", row.title)
    };
    html! {
        (ShelfRow {
            id: &row.id,
            plate: &row.plate,
            plate_aria: &plate_aria,
            title: &row.title,
            reader_href: &row.reader_href,
            work_href: &row.work_href,
            source_href: &row.source_href,
            lead: row.lead,
            source_label: &row.source_label,
            facts: segments,
            plate_read: !row.plate_solid,
            pending,
            resume: row.resume_pct.is_some(),
            dropped_view,
        })
    }
}

// The plate the shelf renders sits in the RowView grid like the Inbox's;
// its `read` state is the plate outline (nothing waiting), not the row's
// dimmed voice — a read serial keeps its ink.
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

/// Loading state: skeleton rows shaped like shelf rows.
#[must_use]
pub fn shelf_loading() -> Markup {
    skeleton_rows(9)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn serial(id: &str, title: &str) -> LibrarySerial {
        let work_id = id.trim_start_matches('w').to_owned();
        LibrarySerial {
            id: id.to_owned(),
            title: title.to_owned(),
            author: "Wildbow".to_owned(),
            lead: SourceLead::SpaceBattles,
            source_label: None,
            status: "reading".to_owned(),
            resume_pct: None,
            read_count: 46,
            chapter_count: 62,
            unread_count: 16,
            rating: -1.0,
            pinned: false,
            hiatus: false,
            last_update_at: None,
            added_at: 0,
            resume_chapter_href: None,
            kind_is_comic: false,
            work_href: format!("/works/{work_id}"),
            source_href: "https://parahumans.wordpress.com".to_owned(),
        }
    }

    #[test]
    fn filters_parse_and_round_trip() {
        let f = LibraryFilters::from_params(
            Some("worm"),
            Some("reading"),
            Some("comic"),
            Some("royalroad"),
            Some("1"),
            Some("title"),
        );
        assert_eq!(f.q, "worm");
        assert_eq!(f.status, StatusFilter::Reading);
        assert_eq!(f.kind, KindFilter::Comic);
        assert_eq!(f.provider, "royalroad");
        assert_eq!(f.pinned, PinnedFilter::Pinned);
        assert_eq!(f.sort, Sort::Title);
        assert!(f.active());
        assert_eq!(
            f.to_query_string(),
            "q=worm&status=reading&kind=comic&source=royalroad&pinned=1&sort=title"
        );
        let plain =
            LibraryFilters::from_params(None, Some("all"), Some(""), Some("all"), None, None);
        assert_eq!(plain, LibraryFilters::default());
        assert!(!plain.active());
        assert_eq!(plain.to_query_string(), "");
        // An unknown status or sort falls back, never errors.
        let odd = LibraryFilters::from_params(None, Some("zzz"), None, None, None, Some("zzz"));
        assert_eq!(odd.status, StatusFilter::All);
        assert_eq!(odd.sort, Sort::RecentlyUpdated);
    }

    #[test]
    fn a_row_words_its_facts_in_order() {
        let now = 1_800_000_000;
        let mut s = serial("w7", "Worm");
        s.author = "Wildbow".to_owned();
        s.last_update_at = Some(now - 2 * HOUR);
        let row = s.row(now);
        assert_eq!(
            row.facts,
            vec![
                "Wildbow".to_owned(),
                "SpaceBattles".to_owned(),
                "Reading".to_owned(),
                "46 of 62 read".to_owned(),
                "updated 2 h ago".to_owned(),
            ]
        );
        assert_eq!(row.minor_at, None, "unrated rows carry no rating fact");
        assert_eq!(row.lead_at, None);
        assert!(row.plate_solid);
        assert_eq!(row.plate, "16", "the plate counts the parts waiting");
        assert!(row.unread);
    }

    #[test]
    fn a_resume_row_leads_with_where_the_owner_stopped() {
        let now = 1_800_000_000;
        let mut s = serial("w7", "Worm");
        s.resume_pct = Some(62);
        s.resume_chapter_href = Some("/read/918".to_owned());
        let row = s.row(now);
        let at = row.lead_at.expect("a lead segment");
        assert_eq!(row.facts[at], "resume · 62% in");
        assert_eq!(row.reader_href, "/read/918");
        assert!(row.unread, "part-way through means parts waiting");
    }

    #[test]
    fn a_read_row_outlines_its_plate_with_the_whole_count() {
        let now = 1_800_000_000;
        let mut s = serial("w7", "Worm");
        s.read_count = 62;
        s.unread_count = 0;
        s.rating = 4.5;
        let row = s.row(now);
        assert!(!row.plate_solid);
        assert_eq!(row.plate, "62");
        assert!(!row.unread);
        let at = row.minor_at.expect("a rating fact");
        assert_eq!(row.facts[at], "rated 4.5");
    }

    #[test]
    fn a_work_still_counting_holds_a_dash_plate() {
        let now = 1_800_000_000;
        let mut s = serial("w1", "Just added");
        s.read_count = 0;
        s.chapter_count = 0;
        s.unread_count = 0;
        s.last_update_at = None;
        s.added_at = now - 5 * 60;
        let row = s.row(now);
        assert_eq!(row.plate, "—");
        assert!(!row.plate_solid);
        assert!(
            row.facts.iter().any(|f| f == "added 5 min ago"),
            "{:?}",
            row.facts
        );
        assert!(!row.unread);
    }

    #[test]
    fn hiatus_and_status_wear_their_marks() {
        let now = 1_800_000_000;
        let mut s = serial("w7", "A Practical Guide to Evil");
        s.status = "caught_up".to_owned();
        s.hiatus = true;
        s.last_update_at = Some(now - 3 * 7 * DAY);
        let row = s.row(now);
        assert_eq!(row.status_label, "Caught up");
        let at = row.hiatus_at.expect("a hiatus segment");
        assert_eq!(
            row.facts[at], "46 of 62 read",
            "the box precedes the next fact"
        );
        let html = row_view(&row, now, false, false).into_string();
        assert!(html.contains("on hiatus"), "{html}");
    }

    #[test]
    fn comic_rows_open_the_work_until_a_chapter_is_current() {
        let mut s = serial("w9", "Kaiju No. 8");
        s.kind_is_comic = true;
        s.resume_chapter_href = Some("/comic/44".to_owned());
        assert_eq!(s.row(0).reader_href, "/comic/44");
        s.resume_chapter_href = None;
        assert_eq!(s.row(0).reader_href, "/works/9");
    }

    #[test]
    fn ratings_print_as_halves() {
        assert_eq!(trim_rating(4.0), "4");
        assert_eq!(trim_rating(4.5), "4.5");
        assert_eq!(trim_rating(4.24), "4");
        assert_eq!(trim_rating(4.26), "4.5");
        assert_eq!(trim_rating(10.0), "10");
    }

    #[test]
    fn relative_time_and_thousands_match_the_issue() {
        let now = 1_800_000_000;
        assert_eq!(relative_time(now, now - 30), "just now");
        assert_eq!(relative_time(now, now - 5 * 60), "5 min ago");
        assert_eq!(relative_time(now, now - 2 * HOUR), "2 h ago");
        assert_eq!(relative_time(now, now - 30 * HOUR), "30 h ago");
        assert_eq!(relative_time(now, now - 5 * DAY), "5 d ago");
        assert_eq!(relative_time(now, now - 7 * DAY), "1 week ago");
        assert_eq!(relative_time(now, now - 3 * 7 * DAY), "3 weeks ago");
        assert_eq!(thousands(812_405), "812,405");
        assert_eq!(thousands(19), "19");
        assert_eq!(thousands(32_014), "32,014");
    }

    fn vm(rows: Vec<RowVm>) -> LibraryVm {
        LibraryVm {
            totals: TotalsVm {
                works: 684,
                unread: 5_204,
                read: 26_810,
                by_status: vec![("reading".to_owned(), 412)],
            },
            providers: vec![ProviderOption {
                key: "royalroad".to_owned(),
                label: "Royal Road".to_owned(),
            }],
            rows,
            cursor: Some("abc".to_owned()),
            has_more: true,
            searched: Some("worm".to_owned()),
            dropped: 0,
            added: Some(AddedVm {
                state: "done".to_owned(),
                text: "Added — 62 chapters.".to_owned(),
                href: Some("/works/7".to_owned()),
            }),
        }
    }

    #[test]
    fn the_payload_and_the_url_agree_with_the_filters() {
        let now = 1_800_000_000;
        let mut model = vm(vec![serial("w7", "Worm").row(now)]);
        model.searched = Some("worm".to_owned());
        let payload: serde_json::Value =
            serde_json::from_str(&model.island_json(true)).expect("the payload is JSON");
        assert_eq!(payload["totals"]["works"], 684);
        assert_eq!(payload["rows"][0]["id"], "w7");
        assert_eq!(payload["endpoints"]["more"], "/api/demo/library/more");
        let real: serde_json::Value =
            serde_json::from_str(&model.island_json(false)).expect("the payload is JSON");
        assert_eq!(real["endpoints"]["add"], "/api/v2/library");
        assert_eq!(real["endpoints"]["more"], "/library/more");
        assert_eq!(real["cursor"], "abc");
        assert_eq!(real["hasMore"], true);
    }

    #[test]
    fn show_more_leads_to_the_next_page_of_the_same_shelf_or_search() {
        let now = 1_800_000_000;
        let model = vm(vec![serial("w7", "Worm").row(now)]);

        // Without JavaScript "Show more" is a link: the filters, then the
        // cursor. A search pages like the shelf does.
        let filters = LibraryFilters {
            q: "worm cyoa".to_owned(),
            status: StatusFilter::Reading,
            ..LibraryFilters::default()
        };
        let html = shelf(&model, &filters, now).into_string();
        assert!(
            html.contains(
                r#"data-more="1" href="/library?q=worm%20cyoa&amp;status=reading&amp;cursor=abc""#
            ),
            "{html}"
        );
        let plain = shelf(&model, &LibraryFilters::default(), now).into_string();
        assert!(plain.contains(r#"href="/library?cursor=abc""#), "{plain}");

        // With nothing more to show there is no link at all.
        let mut done = vm(vec![serial("w7", "Worm").row(now)]);
        done.has_more = false;
        assert!(
            !shelf(&done, &filters, now)
                .into_string()
                .contains("data-more")
        );
    }

    #[test]
    fn rendered_page_has_the_shelf_structure_and_is_csp_clean() {
        let now = 1_800_000_000;
        let model = vm(vec![serial("w7", "Worm").row(now)]);
        let filters = LibraryFilters::default();
        let html =
            library_shell_at(ThemePref::Auto, "tok", &filters, &model, false, now).into_string();

        // Structure.
        assert!(html.contains("Library"), "the masthead names the shelf");
        assert!(html.contains("data-mast=\"lib-works\""));
        assert!(html.contains(">684</span> stories"), "{html}");
        assert!(html.contains("masthead__rule"));
        assert!(html.contains("data-island=\"library\""));
        assert!(html.contains("data-island-target=\"library\""));
        assert!(html.contains("data-row-id=\"w7\""));
        assert!(html.contains("Show more"), "{html}");
        assert!(html.contains("action=\"/library/add\""));
        assert!(html.contains("Paste a story's address"));
        assert!(html.contains("aria-label=\"Search titles and authors\""));
        assert!(html.contains("Reading — 412"));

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

        // The source square has its lead hook.
        assert!(html.contains("data-lead=\"spacebattles\""));
    }

    #[test]
    fn an_empty_shelf_says_so_and_offers_the_add_field() {
        let now = 1_800_000_000;
        let mut model = vm(Vec::new());
        model.totals = TotalsVm::default();
        model.cursor = None;
        model.has_more = false;
        let filters = LibraryFilters::default();
        let html =
            library_shell_at(ThemePref::Auto, "", &filters, &model, false, now).into_string();
        assert!(html.contains("The shelf is empty."), "{html}");
        assert!(
            html.contains("Paste the address of a story to follow it"),
            "{html}"
        );
        assert!(!html.contains("Show more"), "nothing to page: {html}");

        // Filters that match nothing explain themselves.
        let mut model = vm(Vec::new());
        model.totals.works = 3;
        let filters = LibraryFilters {
            status: StatusFilter::OnHold,
            ..LibraryFilters::default()
        };
        let html =
            library_shell_at(ThemePref::Auto, "", &filters, &model, false, now).into_string();
        assert!(html.contains("No stories match."), "{html}");
        assert!(html.contains("Clear filters"), "{html}");

        // The dropped view has its own empty state when nothing is dropped,
        // and its notice and Restore action when dropped works are listed.
        let mut empty_dropped = vm(Vec::new());
        empty_dropped.searched = None;
        empty_dropped.dropped = 0;
        let dropped_filters = LibraryFilters {
            status: StatusFilter::Dropped,
            ..LibraryFilters::default()
        };
        let html = library_shell_at(
            ThemePref::Auto,
            "",
            &dropped_filters,
            &empty_dropped,
            false,
            now,
        )
        .into_string();
        assert!(html.contains("Nothing is dropped."), "{html}");

        let mut with_dropped = vm(vec![serial("w7", "Worm").row(now)]);
        with_dropped.searched = None;
        with_dropped.dropped = 1;
        let html = library_shell_at(
            ThemePref::Auto,
            "",
            &dropped_filters,
            &with_dropped,
            false,
            now,
        )
        .into_string();
        assert!(html.contains("data-shelf-dropped-note"), "{html}");
        assert!(html.contains("Dropped — 1"), "{html}");
        assert!(html.contains("data-menu-action=\"restore\""), "{html}");
        assert!(html.contains("data-row-action=\"restore\""), "{html}");
    }

    /// The island re-renders the shelf from `island_json`, so a field it
    /// declares that the payload leaves out comes back `undefined`. Both
    /// lists are written by hand; this holds them together, in both
    /// directions.
    #[test]
    fn the_island_declares_exactly_what_the_payload_carries() {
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
            "/../../ui/src/islands/library.tsx"
        ))
        .expect("the island source sits beside the crate");

        let now = 1_800_000_000;
        let mut model = vm(vec![serial("w7", "Worm").row(now)]);
        model.searched = Some("worm".to_owned());
        let payload: serde_json::Value =
            serde_json::from_str(&model.island_json(true)).expect("the payload is JSON");
        for (interface, path) in [
            ("LibraryData", ""),
            ("TotalsData", "/totals"),
            ("ProviderData", "/providers/0"),
            ("RowData", "/rows/0"),
            ("AddedData", "/added"),
            ("Endpoints", "/endpoints"),
        ] {
            assert_eq!(
                fields(&source, interface),
                keys(&payload, path),
                "{interface} at `{path}` (an empty side means it is gone)"
            );
        }
    }
}
