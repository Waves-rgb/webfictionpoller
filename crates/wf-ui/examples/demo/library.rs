//! The Library and Work demonstration (served on `127.0.0.1:4410` by
//! `cargo run -p wf-ui --example preview_library --locked`, and beside
//! every other surface by the `preview` example): demonstration data at the shelf's real shape — a
//! pool of 84 serials the shelf pages through, one work with 96 chapters
//! whose controls land in the fixture (a reload shows what the island
//! changed), and an add flow that walks the real stages: resolving,
//! fetching chapters, done with the real count. A URL containing `fail`
//! dies on purpose, so the Retry is live.

use std::sync::Mutex;

use axum::extract::{Path, Query};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use maud::Markup;
use serde::Deserialize;
use serde_json::{Value, json};
use wf_ui::components::SourceLead;
use wf_ui::pages::library::{
    KindFilter, LibraryFilters, LibrarySerial, LibraryVm, PAGE, PinnedFilter, ProviderOption, Sort,
    StatusFilter, TotalsVm,
};
use wf_ui::pages::work::{
    ChapterInput, ChapterRowVm, ChaptersVm, LibraryStateVm, ResumeVm, SourceVm, WorkHeadVm, WorkVm,
    chapter_row, part_or_position, status_label_of,
};
use wf_ui::theme::ThemePref;

/// The demonstration work (the URL is `/works/42`).
const DEMO_WORK: i64 = 42;
/// The work the add flow creates (the fixtures give it 42 chapters).
const ADDED_WORK: i64 = 99;
/// The simulated add's job id.
const DEMO_JOB: i64 = 777;

// ------------------------------------------------------------- fixtures ---

/// A serial in the demonstration shelf.
struct Demo {
    id: i64,
    title: &'static str,
    author: &'static str,
    lead: SourceLead,
    source_label: Option<&'static str>,
    status: StatusFilter,
    kind: KindFilter,
    read: i64,
    chapters: i64,
    unread: i64,
    rating: f64,
    pinned: bool,
    hiatus: bool,
    updated_secs_ago: i64,
    resume_pct: Option<u8>,
    url: &'static str,
}

/// One source of the demonstration work, mutable so the island's changes
/// land.
#[derive(Clone)]
struct DemoSource {
    id: i64,
    provider: String,
    url: String,
    primary: bool,
    enabled: bool,
    health: &'static str,
}

/// The mutable fixture behind `/works/42`.
struct WorkState {
    status: String,
    rating: f64,
    pinned: bool,
    notes: String,
    policy: String,
    dropped: bool,
    reads: std::collections::BTreeSet<i64>,
    sources: Vec<DemoSource>,
}

fn demo_work_state() -> WorkState {
    WorkState {
        status: "reading".to_owned(),
        rating: 4.5,
        pinned: false,
        notes: "Start the rewind arc after 26.8 — the interludes interleave.".to_owned(),
        policy: "new".to_owned(),
        dropped: false,
        reads: (1001..=1046).collect(),
        sources: vec![
            DemoSource {
                id: 12,
                provider: "spacebattles".to_owned(),
                url: "https://parahumans.wordpress.com/".to_owned(),
                primary: true,
                enabled: true,
                health: "ok",
            },
            DemoSource {
                id: 13,
                provider: "fanfictionnet".to_owned(),
                url: "https://www.fanfiction.net/s/6327973".to_owned(),
                primary: false,
                enabled: true,
                health: "ok",
            },
            DemoSource {
                id: 14,
                provider: "dreamytranslations".to_owned(),
                url: "https://dreamy.example.com/worm".to_owned(),
                primary: false,
                enabled: false,
                health: "error",
            },
        ],
    }
}

/// The mutable fixture behind `/works/42`, initialised on first touch.
fn work() -> &'static Mutex<WorkState> {
    static WORK: std::sync::OnceLock<Mutex<WorkState>> = std::sync::OnceLock::new();
    WORK.get_or_init(|| Mutex::new(demo_work_state()))
}

/// The fixture's lock, held for the duration of one request's work.
fn work_state() -> std::sync::MutexGuard<'static, WorkState> {
    work()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

const TITLES: [&str; 26] = [
    "Mother of Learning",
    "Shadow Slave",
    "Super Supportive",
    "The Gods Are Bastards",
    "Worm",
    "Worth the Candle",
    "A Practical Guide to Evil",
    "Kaiju No. 8",
    "One Punch Man",
    "Beware of Chicken",
    "He Who Fights With Monsters",
    "The Wandering Inn",
    "Azarinth Healer",
    "Defiance of the Fall",
    "Primal Hunter",
    "Harry Potter and the Methods of Rationality",
    "El-Melloi II Case Files",
    "Delve",
    "Industrial Magic",
    "Vainqueur the Dragon",
    "Salvage",
    "Nether. Mis.translation",
    "All the Dust That Fits",
    "There Is No Epic Loot Here, Only Puns",
    "The Medieval Heretic King",
    "A Sea of Questions",
];

const AUTHORS: [&str; 26] = [
    "nobody103",
    "Guiltythree",
    "Sleyca",
    "Domovi",
    "Wildbow",
    "Alexander Wales",
    "ErraticErrata",
    "Naoya Matsumoto",
    "ONE",
    "Fruitfly",
    "Shmergar",
    "pirateaba",
    "Rhaegar",
    "Actus",
    "Zogarth",
    "Less Wrong",
    "Type-MOON",
    "Sentels",
    "Fernwise",
    "StagWarrior",
    "Hartline",
    "KO",
    "MetroDawn",
    "Trilogy",
    "Adastra",
    "CrimsonWhale",
];

/// The pool: 84 serials across every source, status and state the shelf
/// filters and sorts.
#[must_use]
fn pool() -> Vec<Demo> {
    let leads = [
        SourceLead::RoyalRoad,
        SourceLead::SpaceBattles,
        SourceLead::SufficientVelocity,
        SourceLead::QuestionableQuesting,
        SourceLead::ArchiveOfOurOwn,
        SourceLead::FanFiction,
        SourceLead::NovelDex,
        SourceLead::Dreamy,
        SourceLead::MangaDex,
        SourceLead::AtsuMoe,
        SourceLead::Custom(0),
        SourceLead::Custom(1),
    ];
    let statuses = [
        StatusFilter::Reading,
        StatusFilter::CaughtUp,
        StatusFilter::PlanToRead,
        StatusFilter::OnHold,
        StatusFilter::Dropped,
        StatusFilter::Completed,
    ];
    let mut pool = Vec::with_capacity(84);
    for i in 0..84usize {
        let lead = leads[i % leads.len()];
        let status = statuses[i % statuses.len()];
        let kind = if i % 7 == 3 {
            KindFilter::Comic
        } else {
            KindFilter::Text
        };
        let chapters = 8 + i64::try_from(i * 37 % 600).unwrap_or(0);
        let read = match status {
            StatusFilter::Completed | StatusFilter::CaughtUp => chapters,
            _ => chapters * i64::try_from(i % 10).unwrap_or(0) / 10,
        };
        let rating = match i % 5 {
            0 => -1.0,
            1 => 4.5,
            2 => 3.0,
            _ => f64::from(u32::try_from(i % 8).unwrap_or(1)) + 0.5,
        };
        pool.push(Demo {
            id: i64::try_from(200 + i).unwrap_or(1),
            title: TITLES[i % TITLES.len()],
            author: AUTHORS[i % AUTHORS.len()],
            lead,
            source_label: matches!(lead, SourceLead::Custom(_)).then_some("Wandering Inn Mirror"),
            status,
            kind,
            read,
            chapters,
            unread: chapters - read,
            rating,
            pinned: i % 17 == 2,
            hiatus: i % 23 == 11,
            updated_secs_ago: i64::try_from(i * 5_400 % (86_400 * 30)).unwrap_or(0),
            // One part-way serial, so the resume lead is visible.
            resume_pct: (i == 5).then_some(62),
            url: "https://example.com/demo",
        });
    }
    pool
}

/// A serial of the pool as the view-model takes it.
fn serial_of(demo: &Demo, now: i64) -> LibrarySerial {
    LibrarySerial {
        id: format!("w{}", demo.id),
        title: demo.title.to_owned(),
        author: demo.author.to_owned(),
        lead: demo.lead,
        source_label: demo.source_label.map(ToOwned::to_owned),
        status: demo.status.key().to_owned(),
        resume_pct: demo.resume_pct,
        read_count: demo.read,
        chapter_count: demo.chapters,
        unread_count: demo.unread,
        rating: demo.rating,
        pinned: demo.pinned,
        hiatus: demo.hiatus,
        last_update_at: Some(now - demo.updated_secs_ago),
        added_at: now - 90 * 86_400,
        resume_chapter_href: demo.resume_pct.map(|_| format!("/read/{}", demo.id * 10)),
        kind_is_comic: demo.kind == KindFilter::Comic,
        work_href: format!("/works/{}", demo.id),
        source_href: demo.url.to_owned(),
    }
}

/// The shelf's demonstration totals: the masthead says what a full
/// instance says, whatever the page holds.
fn demo_totals() -> TotalsVm {
    TotalsVm {
        works: 684,
        unread: 5_204,
        read: 26_810,
        by_status: vec![
            ("reading".to_owned(), 412),
            ("caught_up".to_owned(), 104),
            ("plan_to_read".to_owned(), 88),
            ("on_hold".to_owned(), 43),
            ("dropped".to_owned(), 21),
            ("finished".to_owned(), 16),
        ],
    }
}

fn providers() -> Vec<ProviderOption> {
    [
        ("royalroad", "Royal Road"),
        ("spacebattles", "SpaceBattles"),
        ("sufficientvelocity", "Sufficient Velocity"),
        ("questionablequesting", "Questionable Questing"),
        ("archiveofourown", "Archive of Our Own"),
        ("fanfictionnet", "FanFiction.net"),
        ("noveldex", "NovelDex"),
        ("dreamytranslations", "Dreamy"),
        ("mangadex", "MangaDex"),
        ("atsu", "atsu.moe"),
        ("wanderinginn", "Wandering Inn Mirror"),
    ]
    .into_iter()
    .map(|(key, label)| ProviderOption {
        key: key.to_owned(),
        label: label.to_owned(),
    })
    .collect()
}

/// The provider filter key a lead stands for.
fn provider_of(lead: SourceLead) -> &'static str {
    match lead {
        SourceLead::RoyalRoad => "royalroad",
        SourceLead::SpaceBattles => "spacebattles",
        SourceLead::SufficientVelocity => "sufficientvelocity",
        SourceLead::QuestionableQuesting => "questionablequesting",
        SourceLead::ArchiveOfOurOwn => "archiveofourown",
        SourceLead::FanFiction => "fanfictionnet",
        SourceLead::NovelDex => "noveldex",
        SourceLead::Dreamy => "dreamytranslations",
        SourceLead::MangaDex => "mangadex",
        SourceLead::AtsuMoe => "atsu",
        SourceLead::Custom(_) => "wanderinginn",
    }
}

/// Applies the toolbar to the pool (the same semantics the application
/// applies through the store).
fn filtered_pool(filters: &LibraryFilters) -> Vec<Demo> {
    let q = filters.q.trim().to_lowercase();
    let mut rows: Vec<Demo> = pool()
        .into_iter()
        .filter(|demo| {
            let q_ok = q.is_empty()
                || demo.title.to_lowercase().contains(&q)
                || demo.author.to_lowercase().contains(&q);
            // "Dropped" is the shelf's view of the works dropped from it:
            // they are on that view alone.
            let status_ok = if filters.dropped_view() {
                demo.status == StatusFilter::Dropped
            } else {
                (filters.status == StatusFilter::All || filters.status == demo.status)
                    && demo.status != StatusFilter::Dropped
            };
            let kind_ok = filters.kind == KindFilter::All || filters.kind == demo.kind;
            let source_ok =
                filters.provider.is_empty() || filters.provider == provider_of(demo.lead);
            let pinned_ok = filters.pinned != PinnedFilter::Pinned || demo.pinned;
            q_ok && status_ok && kind_ok && source_ok && pinned_ok
        })
        .collect();
    match filters.sort {
        Sort::Title => rows.sort_by_key(|demo| demo.title.to_lowercase()),
        Sort::Unread => rows.sort_by_key(|demo| std::cmp::Reverse(demo.unread)),
        Sort::Rating => rows.sort_by(|a, b| b.rating.total_cmp(&a.rating)),
        Sort::RecentlyRead => rows.sort_by_key(|demo| std::cmp::Reverse(demo.read)),
        Sort::RecentlyUpdated => rows.sort_by_key(|demo| std::cmp::Reverse(demo.updated_secs_ago)),
    }
    rows
}

/// One page of the pool, worded.
fn page_of(rows: &[Demo], page: usize, now: i64) -> (Vec<wf_ui::pages::library::RowVm>, bool) {
    let start = page.saturating_mul(PAGE);
    let worded: Vec<wf_ui::pages::library::RowVm> = rows
        .iter()
        .skip(start)
        .take(PAGE)
        .map(|demo| serial_of(demo, now).row(now))
        .collect();
    let has_more = rows.len() > start + PAGE;
    (worded, has_more)
}

/// The work's chapters: 96 of them, numbered like a forum serial
/// (1 … 27.3 … 96), the fixture's reads applied, the first 30 cached.
fn demo_chapters(state: &WorkState) -> Vec<(i64, Option<f64>, i64, bool)> {
    (1..=96usize)
        .map(|i| {
            let id = i64::try_from(1000 + i).unwrap_or(1);
            let number = match i {
                27 => Some(27.3),
                30 => Some(30.5),
                n => Some(f64::from(u32::try_from(n).unwrap_or(1))),
            };
            (
                id,
                number,
                i64::try_from(i - 1).unwrap_or(0),
                state.reads.contains(&id),
            )
        })
        .collect()
}

/// `/works/42`, built from the fixture.
fn work_vm() -> WorkVm {
    let state = work_state();
    let chapters = demo_chapters(&state);
    let total = chapters.len();
    let read_count = chapters.iter().filter(|(.., read)| *read).count();
    let cached_count = 30;
    let sources = state
        .sources
        .iter()
        .map(|source| {
            let health = match source.health {
                "error" => ("failing", "failure"),
                _ => ("", ""),
            };
            SourceVm {
                id: format!("s{}", source.id),
                lead: lead_of(&source.provider),
                label: label_of(&source.provider),
                url: source.url.clone(),
                is_primary: source.primary,
                enabled: source.enabled,
                tone: health.1.to_owned(),
                health: health.0.to_owned(),
                error: String::new(),
            }
        })
        .collect();
    let resume = ResumeVm {
        href: "/read/1047".to_owned(),
        chapter_title: Some("Sentinel 27.3".to_owned()),
        part: "27.3".to_owned(),
        pct: 62,
    };
    let rows: Vec<ChapterRowVm> = chapters
        .iter()
        .take(wf_ui::pages::work::CHAPTERS_PAGE)
        .map(|(id, number, ord, read)| {
            chapter_row(&ChapterInput {
                id: *id,
                number: *number,
                ord: *ord,
                title: Some(format!("Sentinel {}", part_or_position(*number, *ord))),
                read: *read,
                cached: *ord < 30,
                published_at_micros: Some(1_600_000_000_000_000 + *ord * 86_400_000_000),
                word_count: Some(3_800 + *ord * 11),
                page_count: None,
                reader_base: "/read",
            })
        })
        .collect();
    WorkVm {
        work: WorkHeadVm {
            id: DEMO_WORK.to_string(),
            title: "Worm".to_owned(),
            author: "Wildbow".to_owned(),
            description: "An introverted teenage girl has an unconventional superpower, and the city — and then the world — gives her every reason to use it. A superhero serial in thirty arcs.".to_owned(),
            kind: "text".to_owned(),
            publish_status: "completed".to_owned(),
        },
        library: LibraryStateVm {
            status: state.status.clone(),
            status_label: status_label_of(&state.status).to_owned(),
            rating: state.rating,
            pinned: state.pinned,
            notes: state.notes.clone(),
            archive_policy: state.policy.clone(),
            read_count: i64::try_from(read_count).unwrap_or(i64::MAX),
            chapter_count: i64::try_from(total).unwrap_or(i64::MAX),
            unread_count: i64::try_from(total - read_count).unwrap_or(i64::MAX),
            cached_count,
            dropped: state.dropped,
        },
        resume: Some(resume),
        sources,
        chapters: ChaptersVm {
            rows,
            total,
            shown: total.min(wf_ui::pages::work::CHAPTERS_PAGE),
        },
    }
}

fn lead_of(provider: &str) -> SourceLead {
    match provider {
        "spacebattles" => SourceLead::SpaceBattles,
        "fanfictionnet" => SourceLead::FanFiction,
        "noveldex" => SourceLead::NovelDex,
        _ => SourceLead::Dreamy,
    }
}

fn label_of(provider: &str) -> String {
    match provider {
        "spacebattles" => "SpaceBattles",
        "fanfictionnet" => "FanFiction.net",
        "noveldex" => "NovelDex",
        _ => "Dreamy",
    }
    .to_owned()
}

/// The chapters fixture the island's API calls read: aggregate-shaped for
/// `/works/{id}`, `{items,total}` for `/works/{id}/chapters`.
fn chapters_json(aggregate: bool) -> Value {
    let state = work_state();
    let chapters = demo_chapters(&state);
    let items: Vec<Value> = chapters
        .iter()
        .map(|(id, number, ord, read)| {
            json!({
                "id": id,
                "source_id": 12,
                "ch_key": format!("ch-{id}"),
                "title": format!("Sentinel {}", part_or_position(*number, *ord)),
                "ch_number": number,
                "ord": ord,
                "published_at": "2020-09-15T12:00:00+00:00",
                "word_count": 3_800 + ord * 11,
                "page_count": Value::Null,
                "read": read,
                "has_content": *ord < 30,
                "is_backlog": true,
            })
        })
        .collect();
    if aggregate {
        let sources: Vec<Value> = state
            .sources
            .iter()
            .map(|source| {
                json!({
                    "id": source.id,
                    "work_id": DEMO_WORK,
                    "provider": source.provider,
                    "ext_id": format!("ext-{}", source.id),
                    "url": source.url,
                    "is_primary": source.primary,
                    "enabled": source.enabled,
                    "health": source.health,
                    "last_error": "",
                })
            })
            .collect();
        json!({
            "work": { "id": DEMO_WORK },
            "library": {
                "status": state.status,
                "rating": state.rating,
                "pinned": state.pinned,
                "notes": state.notes,
                "archive_policy": state.policy,
                "dropped_at": state.dropped.then_some("2026-12-13T00:00:00+00:00"),
                "counters": {
                    "chapter_count": chapters.len(),
                    "unread_count": chapters.iter().filter(|(.., read)| !read).count(),
                    "read_count": chapters.iter().filter(|(.., read)| *read).count(),
                },
            },
            "sources": sources,
            "chapters": { "items": items, "total": chapters.len() },
            "next_chapter_id": 1047,
        })
    } else {
        json!({ "items": items, "total": chapters.len() })
    }
}

// --------------------------------------------------------- the add flow ---

/// The simulated track job: 0 queued, 1 work created, 2 chapters counted,
/// 3 done, 4 dead (the `fail` URL dies).
static ADD_STAGE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
/// The SSE cycle each stage was announced in, so a reconnecting client
/// does not hear an event twice (the Inbox demo's pattern).
static EVENT_CYCLE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static LAST_EVENT: Mutex<Option<(u64, &'static str, String)>> = Mutex::new(None);

fn announce(name: &'static str, payload: &Value) {
    let cycle = EVENT_CYCLE.load(std::sync::atomic::Ordering::Relaxed);
    if let Ok(mut slot) = LAST_EVENT.lock() {
        *slot = Some((cycle, name, payload.to_string()));
    }
}

async fn demo_add(Json(payload): Json<Value>) -> Response {
    ADD_STAGE.store(0, std::sync::atomic::Ordering::Relaxed);
    if let Ok(mut slot) = LAST_EVENT.lock() {
        *slot = None;
    }
    // A URL containing `fail` dies, so the failure stage and its Retry are
    // live (as the demonstration note promises).
    let fails = payload
        .get("url")
        .and_then(Value::as_str)
        .is_some_and(|url| url.to_lowercase().contains("fail"));
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(1_100)).await;
        EVENT_CYCLE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        ADD_STAGE.store(1, std::sync::atomic::Ordering::Relaxed);
        announce(
            "library_changed",
            &json!({ "kind": "library_changed", "work_id": ADDED_WORK, "data": { "reason": "tracked" } }),
        );
        tokio::time::sleep(std::time::Duration::from_millis(if fails {
            1_400
        } else {
            1_100
        }))
        .await;
        if fails {
            ADD_STAGE.store(4, std::sync::atomic::Ordering::Relaxed);
            return;
        }
        EVENT_CYCLE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        ADD_STAGE.store(2, std::sync::atomic::Ordering::Relaxed);
        announce(
            "chapters_added",
            &json!({ "kind": "chapters_added", "work_id": ADDED_WORK, "data": { "count": 42, "titles": ["Part 1", "Part 2"] } }),
        );
        tokio::time::sleep(std::time::Duration::from_millis(900)).await;
        EVENT_CYCLE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        ADD_STAGE.store(3, std::sync::atomic::Ordering::Relaxed);
        announce(
            "job_changed",
            &json!({ "kind": "job_changed", "data": { "job_id": DEMO_JOB, "kind": "track_source", "state": "done", "error": Value::Null } }),
        );
    });
    (
        StatusCode::ACCEPTED,
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({ "ok": true, "job_id": DEMO_JOB, "detail": { "provider": "royalroad", "ext_id": "21320" } })),
    )
        .into_response()
}

async fn demo_job(Path(id): Path<i64>) -> Response {
    if id != DEMO_JOB {
        return (StatusCode::NOT_FOUND, "no such job").into_response();
    }
    let stage = ADD_STAGE.load(std::sync::atomic::Ordering::Relaxed);
    let (job_state, error, finished) = match stage {
        4 => ("dead", Some("the site refused the listing (blocked)"), true),
        3 => ("done", None, true),
        _ => ("running", None, false),
    };
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({ "job": { "state": job_state, "last_error": error }, "finished": finished })),
    )
        .into_response()
}

async fn demo_shelf_events(
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let replayed = query.get("last_event_id").cloned().unwrap_or_default();
    let _ = EVENT_CYCLE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut body = String::from("retry: 1200\n\n");
    let seen = replayed
        .strip_prefix("shelf-")
        .and_then(|cycle| cycle.parse::<u64>().ok());
    if let Ok(slot) = LAST_EVENT.lock()
        && let Some((queued_cycle, name, payload)) = slot.as_ref()
    {
        // A client that has not yet completed the cycle the event was
        // queued in hears it now; one that has, moves on.
        if seen.is_none_or(|seen| seen <= *queued_cycle) {
            body.push_str("id: shelf-");
            body.push_str(&queued_cycle.to_string());
            body.push('\n');
            body.push_str("event: ");
            body.push_str(name);
            body.push_str("\ndata: ");
            body.push_str(payload);
            body.push_str("\n\n");
        }
    }
    (
        [
            (header::CONTENT_TYPE, "text/event-stream; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        body,
    )
        .into_response()
}

fn added_work_chapters() -> Response {
    let items: Vec<Value> = (1..=42usize)
        .map(|i| {
            json!({
                "id": 2000 + i,
                "title": format!("Part {i}"),
                "ch_number": i,
                "ord": i - 1,
                "read": false,
                "has_content": false,
                "published_at": "2026-12-12T00:00:00+00:00",
                "word_count": 2_400 + i * 9,
            })
        })
        .collect();
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({ "items": items, "total": 42 })),
    )
        .into_response()
}

// ------------------------------------------------------------ mutations ---

fn json_ok() -> Response {
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({ "ok": true })),
    )
        .into_response()
}

/// The work-level actions of the demonstration work land in the fixture.
async fn demo_work_action(
    Path((id, action)): Path<(String, String)>,
    Json(payload): Json<Value>,
) -> Response {
    let parsed = id.parse::<i64>().ok();
    if parsed == Some(ADDED_WORK) || parsed != Some(DEMO_WORK) {
        return json_ok();
    }
    let mut state = work_state();
    match action.as_str() {
        "drop" => state.dropped = true,
        "restore" => state.dropped = false,
        "status" => {
            if let Some(value) = payload.get("status").and_then(Value::as_str) {
                value.clone_into(&mut state.status);
            }
        }
        "rating" => {
            if let Some(value) = payload.get("rating").and_then(Value::as_f64) {
                state.rating = value;
            }
        }
        "pinned" => {
            if let Some(value) = payload.get("pinned").and_then(Value::as_bool) {
                state.pinned = value;
            }
        }
        "archive-policy" => {
            if let Some(value) = payload.get("policy").and_then(Value::as_str) {
                value.clone_into(&mut state.policy);
            }
        }
        "notes" => {
            if let Some(value) = payload.get("notes").and_then(Value::as_str) {
                value.clone_into(&mut state.notes);
            }
        }
        "read-through" => {
            if let Some(chapter) = payload.get("chapter_id").and_then(Value::as_i64) {
                let up_to = demo_chapters(&state)
                    .into_iter()
                    .find(|(cid, ..)| *cid == chapter)
                    .map(|(.., ord)| ord);
                if let Some(ord) = up_to {
                    for (cid, .., cord) in demo_chapters(&state) {
                        if cord <= ord {
                            state.reads.insert(cid);
                        }
                    }
                }
            }
        }
        "sources" => {
            let url = payload
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or("https://noveldex.example.com/worm")
                .to_owned();
            let next = state.sources.iter().map(|s| s.id).max().unwrap_or(10) + 1;
            state.sources.push(DemoSource {
                id: next,
                provider: "noveldex".to_owned(),
                url,
                primary: false,
                enabled: true,
                health: "ok",
            });
        }
        _ => {}
    }
    json_ok()
}

/// The chapter-level actions (read, unread) land in the fixture.
async fn demo_chapter_action(Path((id, action)): Path<(i64, String)>) -> Response {
    let mut state = work_state();
    match action.as_str() {
        "read" => {
            state.reads.insert(id);
        }
        "unread" => {
            state.reads.remove(&id);
        }
        _ => {}
    }
    json_ok()
}

/// The source-level actions (promote, enable, disable) land in the fixture.
async fn demo_source_action(Path((id, action)): Path<(i64, String)>) -> Response {
    let mut state = work_state();
    for source in &mut state.sources {
        if source.id != id {
            continue;
        }
        match action.as_str() {
            "promote" => source.primary = true,
            "enable" => source.enabled = true,
            "disable" => source.enabled = false,
            _ => {}
        }
    }
    if action == "promote" {
        for source in &mut state.sources {
            if source.id != id {
                source.primary = false;
            }
        }
    }
    json_ok()
}

async fn demo_source_delete(Path(id): Path<i64>) -> Response {
    let mut state = work_state();
    state.sources.retain(|source| source.id != id);
    json_ok()
}

// ---------------------------------------------------------------- routes ---

#[derive(Debug, Default, Deserialize)]
struct ShelfQuery {
    theme: Option<String>,
    q: Option<String>,
    status: Option<String>,
    kind: Option<String>,
    source: Option<String>,
    pinned: Option<String>,
    sort: Option<String>,
}

fn theme_of(query: &ShelfQuery, headers: &HeaderMap) -> (ThemePref, Option<header::HeaderValue>) {
    if let Some(value) = query.theme.as_deref() {
        let pref = ThemePref::from_value(value);
        let cookie = pref.set_cookie_value().parse::<header::HeaderValue>().ok();
        (pref, cookie)
    } else {
        let raw = headers.get(header::COOKIE).and_then(|v| v.to_str().ok());
        (ThemePref::from_cookie_header(raw), None)
    }
}

fn page(markup: Markup, cookie: Option<header::HeaderValue>) -> Response {
    let mut response = wf_ui::http::page(markup);
    if let Some(cookie) = cookie {
        response.headers_mut().append(header::SET_COOKIE, cookie);
    }
    response
}

async fn library_route(Query(query): Query<ShelfQuery>, headers: HeaderMap) -> Response {
    let (theme, cookie) = theme_of(&query, &headers);
    let filters = LibraryFilters::from_params(
        query.q.as_deref(),
        query.status.as_deref(),
        query.kind.as_deref(),
        query.source.as_deref(),
        query.pinned.as_deref(),
        query.sort.as_deref(),
    );
    let now = wf_ui::pages::inbox::now_unix();
    let searched = (!filters.q.trim().is_empty()).then(|| filters.q.trim().to_owned());
    let (rows, cursor, has_more) = if searched.is_some() {
        // Searches read in title order and do not page, like the real one.
        let mut rows = filtered_pool(&filters);
        rows.sort_by_key(|demo| demo.title.to_lowercase());
        let worded = rows
            .iter()
            .map(|demo| serial_of(demo, now).row(now))
            .collect();
        (worded, None, false)
    } else {
        let (worded, more) = page_of(&filtered_pool(&filters), 0, now);
        (worded, more.then(|| "demo-p1".to_owned()), more)
    };
    let vm = LibraryVm {
        totals: demo_totals(),
        providers: providers(),
        rows,
        cursor,
        has_more,
        searched,
        dropped: u32::try_from(
            pool()
                .iter()
                .filter(|demo| demo.status == StatusFilter::Dropped)
                .count(),
        )
        .unwrap_or(u32::MAX),
        added: None,
    };
    page(
        wf_ui::pages::library::library_shell_at(
            theme,
            "preview-csrf-token",
            &filters,
            &vm,
            true,
            now,
        ),
        cookie,
    )
}

async fn library_more(Query(query): Query<std::collections::HashMap<String, String>>) -> Response {
    let get = |key: &str| query.get(key).map(String::as_str);
    let filters = LibraryFilters::from_params(
        get("q"),
        get("status"),
        get("kind"),
        get("source"),
        get("pinned"),
        get("sort"),
    );
    let now = wf_ui::pages::inbox::now_unix();
    let rows = filtered_pool(&filters);
    let dropped = u32::try_from(
        pool()
            .iter()
            .filter(|demo| demo.status == StatusFilter::Dropped)
            .count(),
    )
    .unwrap_or(u32::MAX);
    let works = demo_totals().works;
    if !filters.q.trim().is_empty() {
        let mut rows = rows;
        rows.sort_by_key(|demo| demo.title.to_lowercase());
        let worded = rows
            .iter()
            .map(|demo| serial_of(demo, now).row(now))
            .collect::<Vec<_>>();
        return (
            [(header::CACHE_CONTROL, "no-store")],
            Json(json!({
                "rows": worded.iter().map(wf_ui::pages::library::row_json).collect::<Vec<_>>(),
                "cursor": Value::Null,
                "hasMore": false,
                "dropped": dropped,
                "works": works,
            })),
        )
            .into_response();
    }
    let page_no = query
        .get("cursor")
        .and_then(|cursor| cursor.strip_prefix("demo-p"))
        .and_then(|number| number.parse().ok())
        .unwrap_or(0);
    let (worded, has_more) = page_of(&rows, page_no, now);
    let next = has_more.then(|| format!("demo-p{}", page_no + 1));
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({
            "rows": worded.iter().map(wf_ui::pages::library::row_json).collect::<Vec<_>>(),
            "cursor": next,
            "hasMore": has_more,
            "dropped": dropped,
            "works": works,
        })),
    )
        .into_response()
}

async fn work_route(Query(query): Query<ShelfQuery>, headers: HeaderMap) -> Response {
    let (theme, cookie) = theme_of(&query, &headers);
    let vm = work_vm();
    page(
        wf_ui::pages::work::work_shell(theme, "preview-csrf-token", &vm, true),
        cookie,
    )
}

/// The Library and Work pages and the endpoints their islands talk to.
pub fn routes() -> Router {
    Router::new()
        .route("/library", get(library_route))
        .route("/works/{id}", get(work_route))
        .route("/api/demo/library/more", get(library_more))
        .route("/api/demo/add", post(demo_add))
        .route("/api/demo/job/{id}", get(demo_job))
        .route("/api/demo/shelf-events", get(demo_shelf_events))
        .route(
            "/api/demo/works/{id}",
            get(work_aggregate_or_added_chapters),
        )
        .route("/api/demo/works/{id}/chapters", get(demo_work_chapters))
        .route("/api/demo/works/{id}/{action}", post(demo_work_action))
        .route(
            "/api/demo/chapters/{id}/{action}",
            post(demo_chapter_action),
        )
        .route("/api/demo/sources/{id}/{action}", post(demo_source_action))
        .route("/api/demo/sources/{id}", delete(demo_source_delete))
}

/// `/api/demo/works/{id}`: the aggregate for the demonstration work (the
/// island re-reads it after source changes), the chapter list for the
/// freshly added one (the add flow ends by asking for the real count).
async fn work_aggregate_or_added_chapters(Path(id): Path<i64>) -> Response {
    if id == ADDED_WORK {
        return added_work_chapters();
    }
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(chapters_json(true)),
    )
        .into_response()
}

async fn demo_work_chapters(Path(id): Path<i64>) -> Response {
    if id == ADDED_WORK {
        return added_work_chapters();
    }
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(chapters_json(false)),
    )
        .into_response()
}
