//! One serial at `/works/{id}`: where it lives, how far in the owner is,
//! and its chapters.
//!
//! This module owns the view-model ([`WorkVm`]) and the maud rendering.
//! The data is owned, as the Library's `LibrarySerial` is: the application
//! maps store rows in, the view-model words them. The `work` island (see
//! `ui/src/islands/work.tsx`) takes the page over from a JSON
//! serialisation of the same view-model: every control is optimistic with
//! rollback and a toast, the chapter list pages in place from
//! `/api/v2/works/{id}/chapters`, and marking read (one chapter or
//! everything up to one) never reloads.

use maud::{Markup, html};
use serde::Serialize;

use crate::components::{
    ChapterRow, Checkbox, Dialog, Menu, MenuItem, Select, SelectOption, SourceLead, TextInput,
    fact_segments, island_data,
};
use crate::shell::{NavCounts, NavItem, Shell, layout};
use crate::theme::ThemePref;

/// Chapters rendered with the page; "More" appends from the API.
pub const CHAPTERS_PAGE: usize = 60;

// ----------------------------------------------------------- view model ---

/// The work's own metadata, as the masthead and the description say it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkHeadVm {
    /// The work id as the island addresses it.
    pub id: String,
    pub title: String,
    pub author: String,
    pub description: String,
    /// `text` or `comic`.
    pub kind: String,
    /// `ongoing`, `hiatus`, `completed`, `unknown`.
    pub publish_status: String,
}

/// The owner's tracking state and the derived figures, as the controls wear
/// them.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryStateVm {
    pub status: String,
    pub status_label: String,
    /// `-1` is unrated.
    pub rating: f64,
    pub pinned: bool,
    pub notes: String,
    /// `none`, `new` or `all`.
    pub archive_policy: String,
    pub read_count: i64,
    pub chapter_count: i64,
    pub unread_count: i64,
    /// Chapters with an offline copy stored.
    pub cached_count: i64,
    /// Dropped from the shelves: not checked for updates, on no shelf and
    /// in no Inbox — and everything kept, for when it is restored.
    pub dropped: bool,
}

/// Where the owner stopped, when they stopped part-way.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResumeVm {
    /// Opens the current chapter in the reader.
    pub href: String,
    /// The chapter's title, when the store knows it.
    pub chapter_title: Option<String>,
    /// The part label the plate prints (`27.3`).
    pub part: String,
    /// How far into that chapter, as a percentage.
    pub pct: u8,
}

/// One hosting location, as "Also on" says it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceVm {
    /// `s<source id>`.
    pub id: String,
    pub lead: SourceLead,
    /// The provider's display name (custom providers carry their own).
    pub label: String,
    pub url: String,
    pub is_primary: bool,
    pub enabled: bool,
    /// `ok`, `degraded` or `failure` — the tone the square and the fact
    /// wear.
    pub tone: String,
    /// The health fact (`rate limited`, `blocked`, …); empty when fine.
    pub health: String,
    /// The last error, when the last poll failed.
    pub error: String,
}

/// One chapter row, worded.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChapterRowVm {
    /// `c<chapter id>`.
    pub id: String,
    /// The part number as the serial numbers it (position when unnumbered).
    pub plate: String,
    pub title: String,
    /// Opens in the text or comic reader.
    pub href: String,
    pub read: bool,
    /// An offline copy is stored.
    pub cached: bool,
    /// Facts: when it was published, its size, its offline copy.
    pub facts: Vec<String>,
    /// The fact the phone drops first (the size).
    pub minor_at: Option<usize>,
    /// Demonstration hook: marking this row read always fails, so the
    /// failure path stays visible in the preview.
    pub fail_on_read: bool,
}

/// The chapter list: the rows the page carries, and the totals.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChaptersVm {
    pub rows: Vec<ChapterRowVm>,
    /// All chapters of the primary source.
    pub total: usize,
    /// How many rows the page itself renders (the island appends the rest).
    pub shown: usize,
}

/// The full Work view-model.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkVm {
    pub work: WorkHeadVm,
    pub library: LibraryStateVm,
    pub resume: Option<ResumeVm>,
    pub sources: Vec<SourceVm>,
    pub chapters: ChaptersVm,
}

impl WorkVm {
    /// The work's reading route prefix (`/read` or `/comic`).
    #[must_use]
    pub fn reader_base(&self) -> &'static str {
        if self.work.kind == "comic" {
            "/comic"
        } else {
            "/read"
        }
    }

    /// Serialises the view-model for the island. The endpoints are the
    /// `/api/v2` routes the controls post to; the preview names its demo
    /// fixtures instead.
    #[must_use]
    pub fn island_json(&self, preview: bool) -> String {
        let id = &self.work.id;
        let base = format!("/api/v2/works/{id}");
        let endpoints = if preview {
            serde_json::json!({
                "base": format!("/api/demo/works/{id}"),
                "chapters": format!("/api/demo/works/{id}/chapters"),
                "readThrough": format!("/api/demo/works/{id}/read-through"),
                "sources": format!("/api/demo/works/{id}/sources"),
                "sourceBase": "/api/demo/sources",
                "chapterBase": "/api/demo/chapters",
                "archive": "/api/demo/confirm",
                "remove": "/api/demo/fail",
                "drop": format!("/api/demo/works/{id}/drop"),
                "restore": format!("/api/demo/works/{id}/restore"),
                "events": "/api/demo/shelf-events",
            })
        } else {
            serde_json::json!({
                "base": base,
                "chapters": format!("{base}/chapters"),
                "readThrough": format!("{base}/read-through"),
                "sources": format!("{base}/sources"),
                "sourceBase": "/api/v2/sources",
                "chapterBase": "/api/v2/chapters",
                "archive": format!("{base}/archive"),
                "drop": format!("{base}/drop"),
                "restore": format!("{base}/restore"),
                "remove": base,
                "events": "/api/v2/events",
            })
        };
        let payload = serde_json::json!({
            "preview": preview,
            "work": {
                "id": self.work.id,
                "title": self.work.title,
                "author": self.work.author,
                "description": self.work.description,
                "kind": self.work.kind,
                "publishStatus": self.work.publish_status,
            },
            "library": {
                "status": self.library.status,
                "rating": self.library.rating,
                "pinned": self.library.pinned,
                "notes": self.library.notes,
                "archivePolicy": self.library.archive_policy,
                "readCount": self.library.read_count,
                "chapterCount": self.library.chapter_count,
                "unreadCount": self.library.unread_count,
                "cachedCount": self.library.cached_count,
                "dropped": self.library.dropped,
            },
            "resume": self.resume.as_ref().map(|resume| serde_json::json!({
                "href": resume.href,
                "chapterTitle": resume.chapter_title,
                "part": resume.part,
                "pct": resume.pct,
            })),
            "sources": self.sources.iter().map(source_json).collect::<Vec<_>>(),
            "chapters": {
                "rows": self.chapters.rows.iter().map(chapter_json).collect::<Vec<_>>(),
                "total": self.chapters.total,
                "shown": self.chapters.shown,
            },
            "endpoints": endpoints,
        });
        payload.to_string()
    }
}

/// One source as the island receives it.
#[must_use]
pub fn source_json(source: &SourceVm) -> serde_json::Value {
    serde_json::json!({
        "id": source.id,
        "lead": source.lead,
        "label": source.label,
        "url": source.url,
        "primary": source.is_primary,
        "enabled": source.enabled,
        "tone": source.tone,
        "health": source.health,
        "error": source.error,
    })
}

/// One chapter row as the island receives it (and as it maps the API's
/// chapter items for the rows it appends itself).
#[must_use]
pub fn chapter_json(row: &ChapterRowVm) -> serde_json::Value {
    serde_json::json!({
        "id": row.id,
        "plate": row.plate,
        "title": row.title,
        "href": row.href,
        "read": row.read,
        "cached": row.cached,
        "facts": row.facts,
        "minorAt": row.minor_at,
        "failOnRead": row.fail_on_read,
    })
}

// ------------------------------------------------------------- wording ---

/// The label of a library status key; unknown keys read as Reading.
#[must_use]
pub fn status_label_of(key: &str) -> &'static str {
    match key {
        "reading" => "Reading",
        "caught_up" => "Caught up",
        "plan_to_read" => "Plan to read",
        "on_hold" => "On hold",
        "dropped" => "Dropped",
        "finished" | "completed" => "Finished",
        _ => "Reading",
    }
}

/// The label of an archive policy key.
#[must_use]
pub fn policy_label_of(key: &str) -> &'static str {
    match key {
        "new" => "New chapters",
        "all" => "Everything",
        _ => "Nothing",
    }
}

/// The publish-status fact; `None` when the source does not say.
#[must_use]
pub fn publish_label_of(key: &str) -> Option<&'static str> {
    match key {
        "ongoing" => Some("ongoing"),
        "hiatus" => Some("on hiatus"),
        "completed" => Some("complete"),
        _ => None,
    }
}

/// A source health as the fact line and its square wear it:
/// `(fact, tone)`; `None` when the last poll was fine.
#[must_use]
pub fn health_of(health: &str) -> Option<(&'static str, &'static str)> {
    match health {
        "restricted" => Some(("login required", "degraded")),
        "blocked" => Some(("blocked", "degraded")),
        "rate_limited" => Some(("rate limited", "degraded")),
        "not_found" => Some(("missing", "failure")),
        "gone" => Some(("gone", "failure")),
        "error" => Some(("failing", "failure")),
        _ => None,
    }
}

/// A part label from a chapter number, or the row's position when the
/// source does not number its parts.
#[must_use]
pub fn part_or_position(number: Option<f64>, ord: i64) -> String {
    match number {
        Some(number) if number.fract() == 0.0 => format!("{number:.0}"),
        Some(number) => format!("{number:.1}"),
        None => (ord + 1).to_string(),
    }
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// `Mar 2024` — the compact imprint date of a chapter row.
#[must_use]
pub fn month_year(ts: Option<i64>) -> Option<String> {
    let micros = ts?;
    let days = micros.div_euclid(86_400_000_000);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = usize::try_from(if mp < 10 { mp + 3 } else { mp - 9 }).unwrap_or(1);
    let year = yoe + era * 400 + i64::from(month <= 2);
    let name = MONTHS[month.saturating_sub(1).min(11)];
    Some(format!("{name} {year}"))
}

/// How far in the owner is, as a percentage. A chapter part-way through is
/// never shown as finished, so the figure stops at 99.
#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // clamped to 0..=99
pub fn resume_percent(progress: f64) -> u8 {
    ((progress.clamp(0.0, 1.0) * 100.0).round().clamp(0.0, 99.0)) as u8
}

/// Builds a chapter row from the parts the store and the API both give:
/// id, number, position, title, read and cached state, instants, size.
#[must_use]
pub fn chapter_row(chapter: &ChapterInput) -> ChapterRowVm {
    let mut facts: Vec<String> = Vec::new();
    if let Some(date) = month_year(chapter.published_at_micros) {
        facts.push(date);
    }
    let mut minor_at = None;
    if let Some(words) = chapter.word_count.filter(|w| *w > 0) {
        minor_at = Some(facts.len());
        facts.push(format!(
            "{} words",
            crate::pages::library::thousands(u64::try_from(words).unwrap_or(0),)
        ));
    }
    if let Some(pages) = chapter.page_count.filter(|p| *p > 0) {
        minor_at = Some(facts.len());
        facts.push(format!("{pages} pages"));
    }
    if chapter.cached {
        facts.push("offline copy".to_owned());
    }
    ChapterRowVm {
        id: format!("c{}", chapter.id),
        plate: part_or_position(chapter.number, chapter.ord),
        title: chapter
            .title
            .clone()
            .unwrap_or_else(|| format!("Part {}", part_or_position(chapter.number, chapter.ord))),
        href: format!("{}/{}", chapter.reader_base, chapter.id),
        read: chapter.read,
        cached: chapter.cached,
        facts,
        minor_at,
        fail_on_read: false,
    }
}

/// The parts of a chapter the row needs — the store's row and the API's
/// chapter item both carry them.
#[derive(Debug, Clone)]
pub struct ChapterInput {
    pub id: i64,
    pub number: Option<f64>,
    pub ord: i64,
    pub title: Option<String>,
    pub read: bool,
    pub cached: bool,
    pub published_at_micros: Option<i64>,
    pub word_count: Option<i64>,
    pub page_count: Option<i64>,
    pub reader_base: &'static str,
}

// ----------------------------------------------------------- rendering ----

/// The Work page wrapped in the shell. `preview` names the demo endpoints
/// in the island payload; the application passes `false`.
#[must_use]
pub fn work_shell(theme: ThemePref, csrf: &str, vm: &WorkVm, preview: bool) -> Markup {
    layout(Shell {
        title: &vm.work.title,
        active: Some(NavItem::Library),
        theme,
        counts: NavCounts::default(),
        csrf,
        content: html! {
            @if preview {
                div.preview-note {
                    span { "Demonstration data — the controls land in the fixture, so a reload shows what the island changed; the endpoints are fixtures." }
                }
            }
            (masthead(vm))
            div.roll id="work-roll-root" {
                (island_data("work", &vm.island_json(preview)))
                div data-island-target="work" {
                    (work_content(vm))
                }
            }
        },
        extra_scripts: &["demo.js"],
    })
}

/// The page's body: the dropped band, resume band, reading band, sources,
/// chapters, about, and the removal dialog. The island re-renders exactly
/// this from the payload, so taking over is invisible.
#[must_use]
pub fn work_content(vm: &WorkVm) -> Markup {
    html! {
        @if vm.library.dropped {
            (dropped_band())
        }
        @if let Some(resume) = &vm.resume {
            (resume_band(vm, resume))
        }
        (reading_section(vm))
        (sources_section(vm))
        (chapters_section(vm))
        (tracking_section(vm))
        (remove_dialog(vm))
    }
}

/// The masthead: the title in the display voice, the facts beside it, the
/// double rule.
#[must_use]
pub fn masthead(vm: &WorkVm) -> Markup {
    let mut meta: Vec<String> = Vec::new();
    if !vm.work.author.trim().is_empty() {
        meta.push(vm.work.author.clone());
    }
    if let Some(primary) = vm.sources.iter().find(|source| source.is_primary) {
        meta.push(primary.label.clone());
    } else if let Some(first) = vm.sources.first() {
        meta.push(first.label.clone());
    }
    if let Some(publish) = publish_label_of(&vm.work.publish_status) {
        meta.push(publish.to_owned());
    }
    if vm.work.kind == "comic" {
        meta.push("comic".to_owned());
    }
    let last = meta.len();
    html! {
        header.masthead {
            h1.masthead__no.masthead__no--wrap { (vm.work.title) }
            p.masthead__meta {
                @for (i, fact) in meta.iter().enumerate() {
                    @if i + 1 == last {
                        span { (fact) }
                    } @else {
                        (dotted(fact.clone()))
                    }
                }
            }
        }
        div.masthead__rule aria-hidden="true" {}
    }
}

/// The continue band: where the owner stopped, and the part to open.
#[must_use]
fn resume_band(vm: &WorkVm, resume: &ResumeVm) -> Markup {
    let aria = format!("Continue {} — part {}", vm.work.title, resume.part);
    let mut facts = vec![
        html! { span.resume-band__lead { "Continue reading" } },
        html! { span { (format!("part {}", resume.part)) } },
    ];
    if let Some(title) = &resume.chapter_title {
        facts.push(html! { span.resume-band__title { (title) } });
    }
    facts.push(html! { span.resume-band__pct { (format!("{}% in", resume.pct)) } });
    let last = facts.len();
    html! {
        div.sect {
            div.resume-band {
                @for (i, fact) in facts.iter().enumerate() {
                    @if i + 1 == last {
                        (fact.clone())
                    } @else {
                        (dotted(fact.clone()))
                    }
                }
                a.btn.btn--primary href=(resume.href) aria-label=(aria) { "Open part" }
            }
        }
    }
}

/// One fact of a dotted line, carrying the dot that follows it inside the
/// same element: a line that wraps never opens with the dot (the Inbox's
/// rows do the same). An inline element, so it sits in a line of text and
/// in a wrapping row alike.
fn dotted(text: impl maud::Render) -> Markup {
    html! { span { (text) span.fact__sep aria-hidden="true" { "·" } } }
}

/// One labelled control row of the reading band.
#[must_use]
fn fieldrow(label: &str, control: &Markup) -> Markup {
    html! {
        div.fieldrow {
            span.fieldrow__label { (label) }
            div.fieldrow__control { (control) }
        }
    }
}

/// The reading band: status, rating, pinned, archive policy, notes — every
/// control the owner's housekeeping needs, each posting to its
/// `/api/v2/works/{id}/…` route from the island.
#[must_use]
fn reading_section(vm: &WorkVm) -> Markup {
    let statuses = [
        ("reading", "Reading"),
        ("caught_up", "Caught up"),
        ("plan_to_read", "Plan to read"),
        ("on_hold", "On hold"),
        ("dropped", "Dropped"),
        ("finished", "Finished"),
    ];
    let status_options = statuses
        .iter()
        .map(|(key, label)| SelectOption::new(key, label).selected(vm.library.status == *key))
        .collect::<Vec<_>>();
    let mut rating_options =
        vec![SelectOption::new("-1", "Unrated").selected(vm.library.rating < 0.0)];
    let mut halves: Vec<String> = Vec::new();
    let mut value = 1.0;
    while value <= 10.0 {
        halves.push(crate::pages::library::trim_rating(value));
        value += 0.5;
    }
    for half in &halves {
        let numeric: f64 = half.parse().unwrap_or(0.0);
        rating_options.push(
            SelectOption::new(half, half).selected((vm.library.rating - numeric).abs() < 0.01),
        );
    }
    let policies = [
        ("none", "Nothing"),
        ("new", "New chapters"),
        ("all", "Everything"),
    ];
    let policy_options = policies
        .iter()
        .map(|(key, label)| {
            SelectOption::new(key, label).selected(vm.library.archive_policy == *key)
        })
        .collect::<Vec<_>>();
    html! {
        div.sect {
            h2.grp-h { "Your reading" }
            div.fieldrows {
                (fieldrow(
                    "Status",
                    &html! {
                        span.select-wrap {
                            (Select::new("work-status", "status", status_options)
                                .aria_label("Reading status"))
                        }
                    },
                ))
                (fieldrow(
                    "Rating",
                    &html! {
                        span.select-wrap {
                            (Select::new("work-rating", "rating", rating_options)
                                .aria_label("Rating"))
                        }
                    },
                ))
                (fieldrow(
                    "Pinned",
                    &html! {
                        (Checkbox::new("work-pinned", "pinned", "Pinned to the top")
                            .checked(vm.library.pinned)
                            .large(true))
                    },
                ))
                (fieldrow(
                    "Keep offline",
                    &html! {
                        span.select-wrap {
                            (Select::new("work-policy", "policy", policy_options)
                                .aria_label("Offline archive policy"))
                        }
                        button.btn.btn--secondary.btn--sm type="button"
                            data-work-action="archive-now"
                            disabled=[(vm.library.archive_policy == "none").then_some("disabled")]
                        {
                            "Download what is missing"
                        }
                        @if vm.library.cached_count > 0 {
                            button.btn.btn--quiet.btn--sm type="button"
                                data-work-action="cache-device"
                            {
                                "Save to this device"
                            }
                        }
                    },
                ))
                (fieldrow("Notes", &notes_block(&vm.library.notes)))
            }
        }
    }
}

/// The notes control: the text as the shelf keeps it, its inline editor,
/// and the actions that move between them.
#[must_use]
fn notes_block(notes: &str) -> Markup {
    let empty = notes.trim().is_empty();
    html! {
        div.notes data-notes-root {
            p.notes__text data-notes-text hidden=[empty.then_some("hidden")] {
                (notes)
            }
            span.notes__empty data-notes-empty hidden=[(!empty).then_some("hidden")] {
                "—"
            }
            div.notes__actions {
                button.btn.btn--quiet.btn--sm type="button"
                    data-work-action="notes-edit" { "Edit" }
            }
            div.notes__editor data-notes-editor hidden="hidden" {
                textarea.textarea id="work-notes" name="notes"
                    aria-label="Notes" maxlength="10240"
                {
                    (notes)
                }
                div.notes__buttons {
                    button.btn.btn--primary.btn--sm type="button"
                        data-work-action="notes-save" { "Save" }
                    button.btn.btn--quiet.btn--sm type="button"
                        data-work-action="notes-cancel" { "Cancel" }
                }
            }
        }
    }
}

/// The "Also on" band: where the work lives, and how each location is.
#[must_use]
fn sources_section(vm: &WorkVm) -> Markup {
    html! {
        div.sect {
            h2.grp-h { "Also on" }
            div.sources {
                @for source in &vm.sources {
                    (source_row(source))
                }
                @if vm.sources.is_empty() {
                    p.fact { "Nowhere yet — the first check has not come back." }
                }
            }
            form.addsource method="post" action="#" data-add-source {
                span.addline__field {
                    (TextInput::new("source-url", "url")
                        .placeholder("Paste another location of this work")
                        .aria_label("Address of an alternate source"))
                }
                button.btn.btn--secondary type="submit" { "Add a source" }
            }
        }
    }
}

/// One source row: lead square, name, health, its actions.
#[must_use]
fn source_row(source: &SourceVm) -> Markup {
    let menu_aria = format!("Actions for the {} location", source.label);
    let open_aria = format!(
        "Open {} at source (opens the source site in a new tab)",
        source.label
    );
    let items = [
        MenuItem::new("Open at source")
            .href(&source.url)
            .external(true),
        MenuItem::new(if source.is_primary {
            "Primary"
        } else {
            "Make primary"
        })
        .action("source-promote"),
        MenuItem::new(if source.enabled { "Disable" } else { "Enable" }).action("source-toggle"),
        MenuItem::new("Remove").danger(true).action("source-remove"),
    ];
    html! {
        div.src-row data-source-id=(source.id) {
            span.sq data-lead=(source.lead.key()) aria-hidden="true" {}
            span.src-row__label {
                (source.label)
                @if source.is_primary {
                    span.src-row__primary { "primary" }
                }
            }
            @if !source.health.is_empty() {
                span.src-row__health data-tone=(source.tone) {
                    (source.health)
                }
            }
            @if !source.enabled {
                span.src-row__health { "not checked" }
            }
            span.src-row__actions {
                a.link--quiet href=(source.url) target="_blank"
                    rel="noopener noreferrer"
                    aria-label=(open_aria)
                {
                    "Open at source"
                }
                div.src-row__menu {
                    (Menu::icon_trigger(
                        crate::glyphs::Glyph::More,
                        &menu_aria,
                        &items,
                    ))
                }
            }
        }
    }
}

/// The chapters band: the count line, the unread filter, the rows, More.
#[must_use]
fn chapters_section(vm: &WorkVm) -> Markup {
    let read = vm.library.read_count.max(0);
    let total = vm.library.chapter_count.max(0);
    html! {
        div.sect {
            h2.grp-h { "Chapters" }
            p.fact.chap-count data-chap-count {
                (dotted(format!("{read} of {total} read")))
                span data-chap-cached {
                    (format!("{} offline", vm.library.cached_count.max(0)))
                }
            }
            span.chap-filter {
                (Checkbox::new("work-unread", "unread", "Unread only").large(true))
            }
            div.chapters id="work-chapters" {
                @for row in &vm.chapters.rows {
                    (chapter_row_view(row, false))
                }
                @if vm.chapters.rows.is_empty() {
                    div.empty role="status" {
                        p.empty__title { "No chapters yet." }
                        p.empty__hint {
                            "The first check is still fetching the serial's contents."
                        }
                    }
                }
            }
            @if vm.chapters.shown < vm.chapters.total {
                div.more-line {
                    button.btn.btn--secondary type="button" data-more-chapters="1"
                        data-shown=(vm.chapters.shown)
                    {
                        "Show more"
                    }
                }
            }
        }
    }
}

/// One chapter row in the roll's vocabulary: the part plate (solid where
/// unread), the title, the facts, the row actions.
#[must_use]
fn chapter_row_view(row: &ChapterRowVm, pending: bool) -> Markup {
    let segments = fact_segments(&row.facts, row.minor_at);
    let plate_aria = format!("Open part {} of {}", row.plate, row.title);
    html! {
        (ChapterRow {
            id: &row.id,
            plate: &row.plate,
            plate_aria: &plate_aria,
            title: &row.title,
            href: &row.href,
            read: row.read,
            facts: segments,
            minor_at: row.minor_at,
            pending,
        })
    }
}

/// The dropped band: the serial is off the shelves. Nothing of it is lost
/// — the place and the copies are kept — and it is not checked for updates;
/// the button brings it back.
#[must_use]
fn dropped_band() -> Markup {
    html! {
        div.sect {
            div.notice.notice--degraded role="status" data-work-dropped {
                span.notice__sq aria-hidden="true" {}
                span.notice__body {
                    "Dropped — this serial is not checked for updates, and is off your shelves. \
                     Your place and what was downloaded are kept."
                    span.notice__actions {
                        button.btn.btn--secondary.btn--sm type="button" data-work-action="restore" {
                            "Restore to my shelves"
                        }
                    }
                }
            }
        }
    }
}

/// The "About" section, with the two ways a shelf can let a serial go:
/// dropping it (nothing lost, and it can be restored) and stopping
/// tracking, which deletes and is confirmed by a dialog — the data cannot
/// be restored, so there is no undo; the dialog is the guard.
#[must_use]
fn tracking_section(vm: &WorkVm) -> Markup {
    html! {
        div.sect {
            h2.grp-h { "About this serial" }
            @if !vm.work.description.trim().is_empty() {
                p.work-desc { (vm.work.description) }
            }
            div.about-actions {
                @if !vm.library.dropped {
                    button.btn.btn--quiet type="button" data-work-action="drop" {
                        "Drop from my shelves"
                    }
                }
                button.btn.btn--danger type="button" data-dialog-open="confirm-remove" {
                    "Stop tracking"
                }
            }
        }
    }
}

/// The destructive-confirmation dialog for stopping tracking.
#[must_use]
fn remove_dialog(vm: &WorkVm) -> Markup {
    html! {
        (Dialog::new(
            "confirm-remove",
            "Stop tracking this serial?",
            html! {
                p {
                    (format!(
                        "{} leaves the library. Its chapters, reading progress and offline copies are deleted. This cannot be undone.",
                        vm.work.title
                    ))
                }
            },
        )
        .footer(html! {
            button.btn.btn--secondary value="cancel" { "Keep it" }
            button.btn.btn--danger type="submit" value="confirm"
                data-work-action="remove"
            {
                "Stop tracking"
            }
        }))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn vm() -> WorkVm {
        WorkVm {
            work: WorkHeadVm {
                id: "7".to_owned(),
                title: "Worm".to_owned(),
                author: "Wildbow".to_owned(),
                description: "An introverted teenage girl with parahuman powers.".to_owned(),
                kind: "text".to_owned(),
                publish_status: "completed".to_owned(),
            },
            library: LibraryStateVm {
                status: "reading".to_owned(),
                status_label: "Reading".to_owned(),
                rating: 4.5,
                pinned: false,
                notes: "The S9 arc is the peak.".to_owned(),
                archive_policy: "new".to_owned(),
                read_count: 46,
                chapter_count: 62,
                unread_count: 16,
                cached_count: 30,
                dropped: false,
            },
            resume: Some(ResumeVm {
                href: "/read/918".to_owned(),
                chapter_title: Some("Sentinel 27.3".to_owned()),
                part: "27.3".to_owned(),
                pct: 62,
            }),
            sources: vec![SourceVm {
                id: "s12".to_owned(),
                lead: SourceLead::SpaceBattles,
                label: "SpaceBattles".to_owned(),
                url: "https://parahumans.wordpress.com".to_owned(),
                is_primary: true,
                enabled: true,
                tone: String::new(),
                health: String::new(),
                error: String::new(),
            }],
            chapters: ChaptersVm {
                rows: vec![
                    chapter_row(&ChapterInput {
                        id: 918,
                        number: Some(27.3),
                        ord: 46,
                        title: Some("Sentinel 27.3".to_owned()),
                        read: false,
                        cached: true,
                        published_at_micros: Some(1_700_000_000_000_000),
                        word_count: Some(4_120),
                        page_count: None,
                        reader_base: "/read",
                    }),
                    chapter_row(&ChapterInput {
                        id: 919,
                        number: None,
                        ord: 46,
                        title: None,
                        read: true,
                        cached: false,
                        published_at_micros: None,
                        word_count: None,
                        page_count: Some(19),
                        reader_base: "/read",
                    }),
                ],
                total: 62,
                shown: 2,
            },
        }
    }

    #[test]
    fn wording_helpers_say_what_the_rows_need() {
        assert_eq!(status_label_of("reading"), "Reading");
        assert_eq!(status_label_of("caught_up"), "Caught up");
        assert_eq!(status_label_of("finished"), "Finished");
        assert_eq!(status_label_of("zzz"), "Reading");
        assert_eq!(policy_label_of("none"), "Nothing");
        assert_eq!(policy_label_of("new"), "New chapters");
        assert_eq!(policy_label_of("all"), "Everything");
        assert_eq!(publish_label_of("ongoing"), Some("ongoing"));
        assert_eq!(publish_label_of("hiatus"), Some("on hiatus"));
        assert_eq!(publish_label_of("completed"), Some("complete"));
        assert_eq!(publish_label_of("unknown"), None);
        assert_eq!(health_of("ok"), None);
        assert_eq!(
            health_of("rate_limited"),
            Some(("rate limited", "degraded"))
        );
        assert_eq!(health_of("error"), Some(("failing", "failure")));
        assert_eq!(part_or_position(Some(27.0), 5), "27");
        assert_eq!(part_or_position(Some(27.3), 5), "27.3");
        assert_eq!(part_or_position(None, 5), "6", "position, one-based");
        assert_eq!(resume_percent(0.0), 0);
        assert_eq!(resume_percent(0.621), 62);
        assert_eq!(resume_percent(1.0), 99);
    }

    #[test]
    fn imprint_dates_and_rows_word_themselves() {
        // 2023-11-14 is 19610 days after the epoch.
        assert_eq!(
            month_year(Some(1_700_000_000_000_000)),
            Some("Nov 2023".to_owned())
        );
        assert_eq!(month_year(None), None);

        let row = chapter_row(&ChapterInput {
            id: 918,
            number: Some(27.3),
            ord: 46,
            title: Some("Sentinel 27.3".to_owned()),
            read: false,
            cached: true,
            published_at_micros: Some(1_700_000_000_000_000),
            word_count: Some(4_120),
            page_count: None,
            reader_base: "/read",
        });
        assert_eq!(row.id, "c918");
        assert_eq!(row.plate, "27.3");
        assert_eq!(row.href, "/read/918");
        assert_eq!(row.facts, vec!["Nov 2023", "4,120 words", "offline copy"]);
        assert_eq!(row.minor_at, Some(1), "the size yields first on the phone");

        // An unnumbered, untitled chapter falls back to its position.
        let row = chapter_row(&ChapterInput {
            id: 919,
            number: None,
            ord: 46,
            title: None,
            read: true,
            cached: false,
            published_at_micros: None,
            word_count: None,
            page_count: Some(19),
            reader_base: "/comic",
        });
        assert_eq!(row.plate, "47");
        assert_eq!(row.title, "Part 47");
        assert_eq!(row.facts, vec!["19 pages"]);
        assert_eq!(row.href, "/comic/919");
    }

    #[test]
    fn the_payload_carries_the_page_and_its_endpoints() {
        let payload: serde_json::Value =
            serde_json::from_str(&vm().island_json(false)).expect("the payload is JSON");
        assert_eq!(payload["work"]["id"], "7");
        assert_eq!(payload["library"]["rating"], 4.5);
        assert_eq!(payload["library"]["cachedCount"], 30);
        assert_eq!(payload["resume"]["part"], "27.3");
        assert_eq!(payload["sources"][0]["id"], "s12");
        assert_eq!(payload["chapters"]["total"], 62);
        assert_eq!(payload["chapters"]["rows"][0]["plate"], "27.3");
        assert_eq!(
            payload["endpoints"]["readThrough"],
            "/api/v2/works/7/read-through"
        );
        assert_eq!(payload["endpoints"]["chapterBase"], "/api/v2/chapters");
        assert_eq!(payload["endpoints"]["drop"], "/api/v2/works/7/drop");
        assert_eq!(payload["endpoints"]["restore"], "/api/v2/works/7/restore");
        assert_eq!(payload["library"]["dropped"], false);

        let preview: serde_json::Value =
            serde_json::from_str(&vm().island_json(true)).expect("the payload is JSON");
        assert_eq!(
            preview["endpoints"]["chapters"],
            "/api/demo/works/7/chapters"
        );
        assert_eq!(preview["endpoints"]["drop"], "/api/demo/works/7/drop");
        assert_eq!(preview["endpoints"]["restore"], "/api/demo/works/7/restore");
    }

    #[test]
    fn a_dropped_work_shows_the_restore_band_instead_of_the_drop_button() {
        let active = work_shell(ThemePref::Auto, "tok", &vm(), false).into_string();
        assert!(!active.contains("data-work-dropped"));
        assert!(active.contains("data-work-action=\"drop\""));
        assert!(active.contains("Drop from my shelves"));

        let mut model = vm();
        model.library.dropped = true;
        let dropped = work_shell(ThemePref::Auto, "tok", &model, false).into_string();
        assert!(dropped.contains("data-work-dropped"));
        assert!(dropped.contains("data-work-action=\"restore\""));
        assert!(dropped.contains("Restore to my shelves"));
        assert!(!dropped.contains("data-work-action=\"drop\""));
        let payload: serde_json::Value =
            serde_json::from_str(&model.island_json(false)).expect("the payload is JSON");
        assert_eq!(payload["library"]["dropped"], true);
    }

    #[test]
    fn rendered_page_has_the_work_structure_and_is_csp_clean() {
        let html = work_shell(ThemePref::Auto, "tok", &vm(), false).into_string();

        // Structure.
        assert!(html.contains("masthead__no--wrap"));
        assert!(html.contains("Continue reading"));
        assert!(html.contains("62% in"));
        assert!(html.contains("Open part"));
        assert!(html.contains("Your reading"));
        assert!(html.contains("Also on"));
        assert!(html.contains("data-source-id=\"s12\""));
        assert!(
            html.contains(">Primary</button>"),
            "the primary location says so: {html}"
        );
        assert!(html.contains("Paste another location of this work"));
        assert!(html.contains("Chapters"));
        assert!(html.contains("46 of 62 read"));
        assert!(html.contains("30 offline"));
        assert!(html.contains("offline copy"));
        assert!(html.contains("data-chapter-id=\"c918\""));
        assert!(html.contains("Mark everything up to here read"));
        assert!(html.contains("data-dialog-open=\"confirm-remove\""));
        assert!(html.contains("This cannot be undone."), "{html}");

        // No inline style attributes, no inline scripts.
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
        assert!(
            html.contains("data-island=\"work\""),
            "the island slot is mounted"
        );
        assert!(html.contains("data-island-target=\"work\""));
    }

    #[test]
    fn a_work_without_progress_has_no_resume_band() {
        let mut model = vm();
        model.resume = None;
        let html = work_shell(ThemePref::Auto, "", &model, false).into_string();
        assert!(!html.contains("Continue reading"), "{html}");
    }

    #[test]
    fn an_empty_chapter_list_says_the_first_check_is_out() {
        let mut model = vm();
        model.chapters.rows.clear();
        model.chapters.total = 0;
        let html = work_shell(ThemePref::Auto, "", &model, false).into_string();
        assert!(html.contains("No chapters yet."), "{html}");
    }

    /// The island re-renders the page from `island_json`, so a field it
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
            "/../../ui/src/islands/work.tsx"
        ))
        .expect("the island source sits beside the crate");

        let payload: serde_json::Value =
            serde_json::from_str(&vm().island_json(true)).expect("the payload is JSON");
        for (interface, path) in [
            ("WorkData", ""),
            ("WorkHead", "/work"),
            ("LibraryState", "/library"),
            ("ResumeData", "/resume"),
            ("SourceData", "/sources/0"),
            ("ChapterList", "/chapters"),
            ("ChapterData", "/chapters/rows/0"),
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
