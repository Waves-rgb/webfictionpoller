//! The Discover and Sync demonstration (served on `127.0.0.1:4430` by
//! `cargo run -p wf-ui --example preview_discover --locked`, and beside
//! every other surface by the `preview` example): the two pages,
//! with demonstration data and scripted endpoints, under the strict CSP the
//! application serves them under.
//!
//! Discover: `/discover` (empty, `?q=` live against `/api/demo/search`),
//! `?state=address` (the query is a story's address), `?state=library`
//! (library hits only). The stream's frames are the real shapes: one
//! `hits` per engine (an engine failing among them), then `cards`, then
//! `done`. Tracking a card runs against the demo `POST /api/v2/library`,
//! `/api/v2/jobs/{id}`, `/api/v2/works/{id}` fixtures.
//!
//! Sync: `/sync` in `?state=not-configured|ready|failed-sync|locked`.
//!
//! Everything here is demonstration data; the page says so.

use std::sync::atomic::{AtomicU8, Ordering};

use axum::extract::{Path, Query};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use wf_ui::pages::{
    DiscoverEndpoints, DiscoverVm, EngineVm, LibHit, SyncDemoState, UrlTarget, demonstration_sync,
    discover_layout, sync_layout,
};
use wf_ui::theme::ThemePref;

/// Cover images, as data URIs (the demo loads nothing from the network):
/// drawn covers in line and neutral wash — ruled panels and wash blocks,
/// never a picture — one per work that has one. A result without a cover
/// is not given one: the island draws the page's fill and a 10px square in
/// the first engine's lead colour (DESIGN.md's rule for a state colour),
/// which is the one stand-in the page knows.
const COVERS: [&str; 3] = [
    // A mountain under a ring of a moon: "A Fire Endless".
    "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='120' height='160'%3E\
     %3Crect width='120' height='160' fill='%231d1a17'/%3E\
     %3Ccircle cx='86' cy='42' r='11' fill='none' stroke='%23d9d2c0' stroke-width='1.5'/%3E\
     %3Cpath d='M8 96 L34 68 L58 92 L84 60 L112 94 L112 126 L8 126 Z' fill='%233a352d'/%3E\
     %3Cpath d='M8 126 L112 126' stroke='%23d9d2c0' stroke-width='1.5'/%3E\
     %3Crect x='18' y='136' width='72' height='5' fill='%23d9d2c0'/%3E\
     %3Crect x='18' y='146' width='44' height='4' fill='%23b3ab97'/%3E%3C/svg%3E",
    // A stack of wash blocks under a rule: "Kaiju No. 8".
    "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='120' height='160'%3E\
     %3Crect width='120' height='160' fill='%231a1815'/%3E\
     %3Crect x='14' y='14' width='92' height='46' fill='%233a352d'/%3E\
     %3Crect x='14' y='66' width='92' height='30' fill='%232b2823'/%3E\
     %3Crect x='14' y='102' width='60' height='22' fill='%2324211d'/%3E\
     %3Crect x='14' y='14' width='92' height='110' fill='none' stroke='%23d9d2c0' stroke-width='1.5'/%3E\
     %3Crect x='18' y='136' width='60' height='5' fill='%23d9d2c0'/%3E\
     %3Crect x='18' y='146' width='70' height='4' fill='%23b3ab97'/%3E%3C/svg%3E",
    // A sail over water: the translated edition.
    "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='120' height='160'%3E\
     %3Crect width='120' height='160' fill='%23211e1a'/%3E\
     %3Cpath d='M8 76 q12 -10 24 0 t24 0 t24 0 t24 0 t8 0 M8 92 q12 -10 24 0 t24 0 t24 0 t24 0 t8 0 M8 108 q12 -10 24 0 t24 0 t24 0 t24 0 t8 0' fill='none' stroke='%23d9d2c0' stroke-width='1.5'/%3E\
     %3Cpath d='M62 108 L62 40' stroke='%23d9d2c0' stroke-width='2'/%3E\
     %3Cpath d='M65 44 L98 80 L65 80 Z' fill='%233a352d' stroke='%23d9d2c0' stroke-width='1.5'/%3E\
     %3Crect x='18' y='136' width='84' height='5' fill='%23d9d2c0'/%3E\
     %3Crect x='18' y='146' width='52' height='4' fill='%23b3ab97'/%3E%3C/svg%3E",
];
/// The Discover and Sync pages and the endpoints their islands talk to.
pub fn routes() -> Router {
    Router::new()
        .route("/discover", get(discover))
        .route("/sync", get(sync))
        .route("/api/demo/search", get(demo_search))
        .route("/api/demo/discover/library", get(demo_library))
        .route("/api/demo/resolve", get(demo_resolve))
        .route("/api/v2/library", post(demo_track))
        .route("/api/v2/jobs/{id}", get(demo_job))
        .route("/api/v2/works/{id}", get(demo_work))
        .route("/api/demo/sync/settings", post(demo_settings))
        .route("/api/demo/sync/connect", post(demo_connect))
        .route("/api/demo/sync/{id}/sync", post(demo_sync_now))
        .route("/api/demo/sync/{id}/disconnect", post(demo_disconnect))
}

#[derive(Debug, serde::Deserialize)]
struct PageQuery {
    theme: Option<String>,
    q: Option<String>,
    ao3: Option<String>,
    state: Option<String>,
    atsu: Option<String>,
}

fn resolve_theme(query: &PageQuery, headers: &HeaderMap) -> (ThemePref, Option<HeaderValue>) {
    if let Some(value) = query.theme.as_deref() {
        let pref = ThemePref::from_value(value);
        let cookie = pref.set_cookie_value().parse::<HeaderValue>().ok();
        (pref, cookie)
    } else {
        let cookie_header = headers.get(header::COOKIE).and_then(|v| v.to_str().ok());
        (ThemePref::from_cookie_header(cookie_header), None)
    }
}

fn finish_page(page: maud::Markup, cookie: Option<HeaderValue>) -> Response {
    let mut response = wf_ui::http::page(page);
    if let Some(cookie) = cookie {
        response.headers_mut().append(header::SET_COOKIE, cookie);
    }
    response
}

/// The demonstration engines, in registry order: AO3 on request, one off.
fn demo_engines() -> Vec<EngineVm> {
    vec![
        EngineVm {
            provider: "royalroad".into(),
            name: "Royal Road".into(),
            disabled: false,
            on_request: false,
        },
        EngineVm {
            provider: "spacebattles".into(),
            name: "SpaceBattles".into(),
            disabled: false,
            on_request: false,
        },
        EngineVm {
            provider: "noveldex".into(),
            name: "NovelDex".into(),
            disabled: false,
            on_request: false,
        },
        EngineVm {
            provider: "mangadex".into(),
            name: "MangaDex".into(),
            disabled: false,
            on_request: false,
        },
        EngineVm {
            provider: "ao3".into(),
            name: "Archive of Our Own".into(),
            disabled: false,
            on_request: true,
        },
        EngineVm {
            provider: "dreamytranslations".into(),
            name: "Dreamy Translations".into(),
            disabled: true,
            on_request: false,
        },
    ]
}

fn demo_endpoints() -> DiscoverEndpoints {
    DiscoverEndpoints {
        search: "/api/demo/search".to_owned(),
        resolve: "/api/demo/resolve".to_owned(),
        track: "/discover/track".to_owned(),
        library: "/api/demo/discover/library".to_owned(),
    }
}

/// `GET /api/demo/discover/library` — the shelf's half of a search typed
/// into the page, as the real route answers it: the fixture's two titles
/// answer a query that begins like theirs, nothing else does.
async fn demo_library(Query(query): Query<PageQuery>) -> Response {
    let q = query.q.unwrap_or_default();
    let hits: Vec<_> = if q.trim().to_lowercase().starts_with("mother") {
        library_hits()
    } else {
        Vec::new()
    };
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        serde_json::json!({
            "q": q,
            "hits": hits.iter().map(LibHit::as_json).collect::<Vec<_>>(),
            "more": false,
        })
        .to_string(),
    )
        .into_response()
}

async fn discover(Query(query): Query<PageQuery>, headers: HeaderMap) -> Response {
    let (pref, cookie) = resolve_theme(&query, &headers);
    let q = query.q.clone().unwrap_or_default();
    let vm = if query.state.as_deref() == Some("address") {
        DiscoverVm {
            q: "https://www.royalroad.com/fiction/21220".to_owned(),
            ao3: false,
            library: Vec::new(),
            engines: demo_engines(),
            url_target: Some(UrlTarget {
                provider: "royalroad".to_owned(),
                engine: "Royal Road".to_owned(),
                ext_id: "21220".to_owned(),
                url: "https://www.royalroad.com/fiction/21220".to_owned(),
            }),
            started: false,
            library_more: false,
            endpoints: demo_endpoints(),
        }
    } else {
        DiscoverVm {
            q,
            ao3: matches!(query.ao3.as_deref(), Some("1" | "true")),
            library: library_hits(),
            engines: demo_engines(),
            url_target: None,
            started: false,
            library_more: true,
            endpoints: demo_endpoints(),
        }
    };
    finish_page(
        discover_layout(pref, "preview-csrf-token", &vm, true),
        cookie,
    )
}

fn library_hits() -> Vec<LibHit> {
    vec![
        LibHit {
            work_id: 41,
            title: "Mother of Learning".to_owned(),
            author: "nobody103".to_owned(),
            kind: "text".to_owned(),
        },
        LibHit {
            work_id: 87,
            title: "Mother of Learning: Remix".to_owned(),
            author: "nobody103, Xamjed".to_owned(),
            kind: "comic".to_owned(),
        },
    ]
}

async fn sync(Query(query): Query<PageQuery>, headers: HeaderMap) -> Response {
    let (pref, cookie) = resolve_theme(&query, &headers);
    let state = match query.state.as_deref() {
        Some("ready" | "fresh") => SyncDemoState::Ready,
        Some("failed-sync") => SyncDemoState::FailedSync,
        Some("locked") => SyncDemoState::Locked,
        _ => SyncDemoState::NotConfigured,
    };
    let vm = demonstration_sync(state);
    let mut vm = vm;
    // `fresh`: the app is set up and no account is connected yet — the one
    // thing to do is to connect.
    if query.state.as_deref() == Some("fresh") {
        vm.accounts.clear();
    }
    vm.outcome = match query.atsu.as_deref() {
        Some("connected") => Some(wf_ui::pages::SyncOutcome::Connected),
        Some("refused") => Some(wf_ui::pages::SyncOutcome::Refused),
        _ => None,
    };
    finish_page(sync_layout(pref, "preview-csrf-token", &vm, true), cookie)
}

// ------------------------------------------------------- the search stream

/// One frame every beat, in the shapes `/api/v2/search` really sends: one
/// `hits` per engine — an engine failing among them — then `cards`, then
/// `done`. Written as one event-stream body, like the Inbox preview's own
/// fixtures; the timed mid-search states come from the island's recorded
/// fixture (`?state=mid`), which stages these same frames through the same
/// parse path a browser's stream takes.
async fn demo_search() -> Response {
    let mut body = String::new();
    for (event, data) in search_frames() {
        body.push_str("event: ");
        body.push_str(event);
        body.push_str("\ndata: ");
        body.push_str(&data);
        body.push_str("\n\n");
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

/// The frames of one demonstration search: two engines answer, one fails
/// with its reason, two more answer late, then the merged cards — a story
/// on three sites, one already tracked, one single-site with nothing to
/// say — and `done`.
#[allow(clippy::too_many_lines)] // one frame per engine, written in full
fn search_frames() -> Vec<(&'static str, String)> {
    vec![
        ("hits", serde_json::json!({
            "provider": "royalroad",
            "hits": [
                {
                    "provider": "royalroad", "ext_id": "21220",
                    "url": "https://www.royalroad.com/fiction/21220",
                    "title": "Mother of Learning", "author": "nobody103",
                    "cover_url": "", "kind": "text",
                    "description": "College student metaphorically dies..."
                },
                {
                    "provider": "royalroad", "ext_id": "50915",
                    "url": "https://www.royalroad.com/fiction/50915",
                    "title": "A Fire Endless", "author": "Sara Horn",
                    "cover_url": COVERS[0], "kind": "text",
                    "description": "The mountain keeps its own calendar..."
                }
            ],
            "error": null
        }).to_string()),
        ("hits", serde_json::json!({
            "provider": "spacebattles",
            "hits": [],
            "error": "timed out after 6s: forums.spacebattles.com did not answer"
        }).to_string()),
        ("hits", serde_json::json!({
            "provider": "noveldex",
            "hits": [
                {
                    "provider": "noveldex", "ext_id": "a-fire-endless",
                    "url": "https://noveldex.com/novel/a-fire-endless",
                    "title": "A Fire Endless (Novel)", "author": "Sara Horn",
                    "cover_url": COVERS[2], "kind": "text",
                    "description": "The translated edition, 213 chapters."
                }
            ],
            "error": null
        }).to_string()),
        ("hits", serde_json::json!({
            "provider": "mangadex",
            "hits": [
                {
                    "provider": "mangadex", "ext_id": "9e1a2f44-1234",
                    "url": "https://mangadex.org/title/9e1a2f44",
                    "title": "A Fire Endless (Comic)", "author": "Sara Horn; art by Kite",
                    "cover_url": "", "kind": "comic",
                    "description": "The adaptation."
                }
            ],
            "error": null
        }).to_string()),
        ("cards", serde_json::json!({
            "cards": [
                {
                    "title": "A Fire Endless",
                    "author": "Sara Horn",
                    "cover_url": COVERS[0],
                    "kind": "text",
                    "sources": [
                        { "provider": "royalroad", "ext_id": "50915", "url": "https://www.royalroad.com/fiction/50915" },
                        { "provider": "noveldex", "ext_id": "a-fire-endless", "url": "https://noveldex.com/novel/a-fire-endless" },
                        { "provider": "mangadex", "ext_id": "9e1a2f44-1234", "url": "https://mangadex.org/title/9e1a2f44" }
                    ],
                    "ext_ids": {},
                    "summary": "The mountain keeps its own calendar, and every year it sends one letter down to the valley. This year the letter names a name.",
                    "chapter_count": 213,
                    "updated_at": "2026-12-10T09:00:00Z",
                    "tracked": null
                },
                {
                    "title": "Mother of Learning",
                    "author": "nobody103",
                    "cover_url": "",
                    "kind": "text",
                    "sources": [
                        { "provider": "royalroad", "ext_id": "21220", "url": "https://www.royalroad.com/fiction/21220" }
                    ],
                    "ext_ids": {},
                    "summary": "College student metaphorically dies, finds himself two months in the past, and decides to use the repetition well.",
                    "chapter_count": 62,
                    "updated_at": "2026-12-11T14:00:00Z",
                    "tracked": { "work_id": 41, "by": "source_id" }
                },
                {
                    "title": "Kaiju No. 8",
                    "author": "Naoya Matsumoto",
                    "cover_url": COVERS[1],
                    "kind": "comic",
                    "sources": [
                        { "provider": "mangadex", "ext_id": "kaiju-8", "url": "https://mangadex.org/title/kaiju-8" }
                    ],
                    "ext_ids": {},
                    "summary": null,
                    "chapter_count": null,
                    "updated_at": null,
                    "tracked": null
                }
            ]
        }).to_string()),
        ("done", "{}".to_owned()),
    ]
}

// ------------------------------------------------------------ track fixtures

/// How many times each job has been asked for: the stages go by for real.
static TRACK_POLLS: AtomicU8 = AtomicU8::new(0);
static SYNC_POLLS: AtomicU8 = AtomicU8::new(0);

fn job_state(job_id: i64) -> (String, Option<String>, bool) {
    let counter = if job_id == 7 {
        &TRACK_POLLS
    } else {
        &SYNC_POLLS
    };
    let seen = counter.fetch_add(1, Ordering::Relaxed) + 1;
    match seen {
        1 => ("queued".to_owned(), None, false),
        2 => ("running".to_owned(), None, false),
        _ => ("done".to_owned(), None, true),
    }
}

/// `POST /api/v2/library` — the demo answers like the API: `202` with a
/// job, and `409` with the work's id for the story that is tracked.
async fn demo_track(Json(body): Json<serde_json::Value>) -> Response {
    let provider = body["provider"].as_str().unwrap_or_default().to_owned();
    if provider == "royalroad" && body["ext_id"].as_str() == Some("21220") {
        return (
            StatusCode::CONFLICT,
            [(header::CACHE_CONTROL, "no-store")],
            Json(serde_json::json!({
                "error": {
                    "code": "conflict",
                    "message": "this location is tracked already",
                    "details": { "work_id": 41, "source_id": 3 }
                }
            })),
        )
            .into_response();
    }
    (
        StatusCode::ACCEPTED,
        [(header::CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({ "ok": true, "job_id": 7 })),
    )
        .into_response()
}

/// `GET /api/v2/jobs/{id}` — queued, running, done, in that order.
async fn demo_job(Path(id): Path<i64>) -> Response {
    let (state, last_error, finished) = job_state(id);
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({
            "job": { "id": id, "kind": "track_source", "state": state, "last_error": last_error },
            "finished": finished
        })),
    )
        .into_response()
}

/// `GET /api/v2/works/{id}` — the real chapter count the library counts.
async fn demo_work(Path(id): Path<i64>) -> Response {
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({
            "work": { "id": id },
            "library": { "counters": { "chapter_count": 1, "unread_count": 1 } }
        })),
    )
        .into_response()
}

/// `GET /api/demo/resolve` — the work tracking has made of a location.
async fn demo_resolve(Query(query): Query<std::collections::HashMap<String, String>>) -> Response {
    let work_id = if query.get("provider").map(String::as_str) == Some("royalroad")
        && query.get("ext_id").map(String::as_str) == Some("21220")
    {
        serde_json::json!(41)
    } else {
        serde_json::json!(9)
    };
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({ "work_id": work_id })),
    )
        .into_response()
}

// ------------------------------------------------------------- sync fixtures

/// `POST /api/demo/sync/settings` — the saved field and the app as it now
/// stands: the same shape the application answers.
async fn demo_settings(Json(body): Json<serde_json::Value>) -> Response {
    let field = body["field"].as_str().unwrap_or_default().to_owned();
    let value = body["value"].as_str().unwrap_or_default().trim().to_owned();
    let app = match field.as_str() {
        "client_id" => serde_json::json!({
            "client_id": if value.is_empty() { serde_json::Value::Null } else { serde_json::json!(value) },
            "client_secret": true,
            "session_cookie": false,
            "redirect_uri": "https://wfp.example.org/sync/atsu/callback",
            "ready": !value.is_empty(),
            "locked": { "client_id": false, "client_secret": false, "session_cookie": false }
        }),
        "client_secret" => serde_json::json!({
            "client_id": "wfp-dev-app",
            "client_secret": !value.is_empty(),
            "session_cookie": false,
            "redirect_uri": "https://wfp.example.org/sync/atsu/callback",
            "ready": true,
            "locked": { "client_id": false, "client_secret": false, "session_cookie": false }
        }),
        _ => serde_json::json!({
            "client_id": "wfp-dev-app",
            "client_secret": true,
            "session_cookie": !value.is_empty(),
            "redirect_uri": "https://wfp.example.org/sync/atsu/callback",
            "ready": true,
            "locked": { "client_id": false, "client_secret": false, "session_cookie": false }
        }),
    };
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({ "ok": true, "forgotten": 2, "app": app })),
    )
        .into_response()
}

/// `POST /api/demo/sync/connect` — the trip comes back connected.
async fn demo_connect() -> Response {
    Redirect::to("/sync?state=ready&atsu=connected").into_response()
}

/// `POST /api/demo/sync/{id}/sync` — a `sync_account` job, followed on
/// `/api/v2/jobs/9`.
async fn demo_sync_now(Path(id): Path<i64>) -> Response {
    let _ = id;
    (
        StatusCode::ACCEPTED,
        [(header::CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({ "ok": true, "job_id": 9 })),
    )
        .into_response()
}

/// `POST /api/demo/sync/{id}/disconnect` — gone, without undo.
async fn demo_disconnect(Path(id): Path<i64>) -> Response {
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({ "ok": true, "removed": id > 0 })),
    )
        .into_response()
}
