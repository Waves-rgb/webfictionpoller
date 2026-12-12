//! Visual preview of the wf-ui world: the Inbox at `/` and `/inbox`, the
//! styleguide, and a reader sample, on `127.0.0.1:4300` with the strict CSP
//! the real app will use, plus the demo endpoints the islands talk to.
//! Append `?theme=night|day|auto` to a URL to set the theme cookie — handy
//! for screenshots. `?state=loading|empty|all-read` forces an `Inbox` state.

use axum::extract::{Path, Query};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use maud::Markup;
use serde::Deserialize;
use std::sync::Mutex;
use wf_ui::CSP;
use wf_ui::assets;
use wf_ui::pages::{InboxQuery, inbox_shell};
use wf_ui::shell::{ReaderShell, reader_layout};
use wf_ui::theme::ThemePref;

const BIND_ADDR: &str = "127.0.0.1:4300";

/// Each exchange of the event stream gets a number, and the ticks carry it
/// as their id. A client's `Last-Event-ID` therefore names the last
/// exchange it completed, which tells the server whether it was connected
/// when an arrival was queued.
static STREAM_CYCLE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The arrival the last check queued: its id, its body, and the stream
/// cycle it was queued in. It reaches every client that was connected by
/// then (several tabs may hold the stream open); a page loaded afterwards
/// renders the authored issue, as it would from the database. The
/// `EventSource` reconnects after the replayed body completes, so this
/// reaches an open page within about a second of a check.
static LAST_ARRIVAL: Mutex<Option<(u64, String, u64)>> = Mutex::new(None);

#[tokio::main]
async fn main() {
    let app = Router::new()
        .route("/", get(inbox_route))
        .route("/inbox", get(inbox_route))
        .route("/styleguide", get(styleguide_route))
        .route("/reader-demo", get(reader_route))
        .route("/assets/{*path}", get(asset_route))
        .route("/api/demo/confirm", post(demo_confirm))
        .route("/api/demo/fail", get(demo_fail).post(demo_fail))
        .route("/api/demo/check", post(demo_check))
        .route("/api/demo/events", get(demo_events))
        .layer(axum::middleware::from_fn(csp_middleware));

    let listener = tokio::net::TcpListener::bind(BIND_ADDR)
        .await
        .unwrap_or_else(|e| {
            eprintln!("cannot bind {BIND_ADDR}: {e}");
            std::process::exit(1);
        });
    println!("inbox:        http://{BIND_ADDR}/  (also /inbox; ?state=loading|empty|all-read)");
    println!("styleguide:   http://{BIND_ADDR}/styleguide");
    println!("reader demo:  http://{BIND_ADDR}/reader-demo");
    println!("themes:       append ?theme=night|day|auto (sets the cookie)");
    if let Err(e) = axum::serve(listener, app).await {
        eprintln!("server error: {e}");
        std::process::exit(1);
    }
}

#[derive(Debug, Deserialize)]
struct PageQuery {
    theme: Option<String>,
    q: Option<String>,
    source: Option<String>,
    unread: Option<String>,
    sort: Option<String>,
    state: Option<String>,
}

/// Resolves the effective theme: explicit `?theme=` (persisted via
/// `Set-Cookie`) wins, else the `wf_theme` cookie, else auto.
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

async fn inbox_route(Query(query): Query<PageQuery>, headers: HeaderMap) -> Response {
    let (pref, cookie) = resolve_theme(&query, &headers);
    let inbox_query = InboxQuery::from_params(
        query.q.as_deref(),
        query.source.as_deref(),
        query.unread.as_deref(),
        query.sort.as_deref(),
        query.state.as_deref(),
    );
    let page = inbox_shell(pref, "preview-csrf-token", &inbox_query, true);
    finish_page(page, cookie)
}

async fn styleguide_route(Query(query): Query<PageQuery>, headers: HeaderMap) -> Response {
    let (pref, cookie) = resolve_theme(&query, &headers);
    let page = wf_ui::pages::styleguide_shell(pref, "preview-csrf-token");
    finish_page(page, cookie)
}

async fn reader_route(Query(query): Query<PageQuery>, headers: HeaderMap) -> Response {
    let (pref, cookie) = resolve_theme(&query, &headers);
    let page = reader_layout(ReaderShell {
        chapter_title: "9.4 — Interlude: The Crossing",
        work_title: "Sentinel",
        progress: 0.34,
        prev_href: Some("/reader-demo"),
        next_href: Some("/reader-demo"),
        exit_href: "/inbox",
        theme: pref,
        content: maud::html! {
            p { "The ferryman did not look up when she stepped aboard. That was the first wrong thing. The second was the river itself: it ran uphill for exactly one rod, then forgot itself and resumed, like a sentence someone had edited and never reread." }
            p { "She paid in the old coin, the kind that should have stopped being legal two kings ago, and he bit it anyway — not to test the metal, she understood, but to test the " em { "year" } ". Coins remember where they have been. So did he." }
            blockquote { "You are the fifth, he said, to cross this week. The river only ever counts five." }
            p { "Rain arrived without wind, in sheets as straight as ruled lines, and somewhere behind them the tower bell counted an hour that did not exist in any almanac she had read. She pulled her collar up and decided, with the particular stubbornness of the very tired, that today was simply not the day she would die." }
            h2 { "The crossing" }
            p { "Halfway across, the water went quiet — not calm, " em { "quiet" } " — and every sound she had brought aboard with her (the creak of her pack straps, the slap of the hull, her own pulse) kept going without her, as if she had stepped out of the room while the room kept talking." }
            pre { "log 9.4.1: crossing at langford ford
log 9.4.2: bell counted 13
log 9.4.3: no wind; rain ruled" }
            p { "The far bank arrived the way a decision arrives: all at once, and obvious in hindsight. She stepped off. The ferryman was already rowing back. He had not once looked up, and the coin — she checked — was still in her palm, warm as a held hand." }
            hr;
            p { "Read on: the bell tolls thirteen again in " a href="#" { "chapter 9.5" } ", and the almanac finally explains itself." }
        },
    });
    finish_page(page, cookie)
}

fn finish_page(page: Markup, cookie: Option<HeaderValue>) -> Response {
    let mut response = Html(page).into_response();
    if let Some(cookie) = cookie {
        response.headers_mut().append(header::SET_COOKIE, cookie);
    }
    response
}

/// Serves embedded assets with immutable caching and pre-compressed variants
/// negotiated from `Accept-Encoding`.
async fn asset_route(Path(path): Path<String>, request: axum::extract::Request) -> Response {
    // axum already percent-decodes Path.
    let Some(asset) = assets::asset_by_path(&path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let accept = request
        .headers()
        .get(header::ACCEPT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();

    let logical = assets::logical_for_path(&path);
    let etag: std::borrow::Cow<'_, str> = assets::asset_etag(&logical).map_or_else(
        || assets::fallback_etag(asset.bytes).into(),
        std::borrow::Cow::Borrowed,
    );

    // Pre-compressed sidecars first (brotli preferred over zstd when the
    // client accepts both).
    let encodings = [
        ("br", assets::asset_precompressed(&logical, "br")),
        ("zstd", assets::asset_precompressed(&logical, "zstd")),
    ];
    for (encoding, variant) in encodings {
        let Some(compressed) = variant else { continue };
        if !accept
            .split(',')
            .any(|part| part.trim().starts_with(encoding))
        {
            continue;
        }
        let mut response = Response::new(axum::body::Body::from(compressed.bytes.to_vec()));
        insert_common_headers(&mut response, assets::mime_for(&path));
        response.headers_mut().insert(
            header::CONTENT_ENCODING,
            HeaderValue::from_static(compressed.encoding),
        );
        insert_etag(&mut response, &etag);
        return response;
    }

    let mut response = Response::new(axum::body::Body::from(asset.bytes.to_vec()));
    insert_common_headers(&mut response, asset.mime);
    insert_etag(&mut response, &etag);
    response
}

fn insert_common_headers(response: &mut Response, mime: &str) {
    if let Ok(value) = mime.parse() {
        response.headers_mut().insert(header::CONTENT_TYPE, value);
    }
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=31536000, immutable"),
    );
    response
        .headers_mut()
        .insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
}

fn insert_etag(response: &mut Response, etag: &str) {
    if let Ok(value) = format!("\"{etag}\"").parse() {
        response.headers_mut().insert(header::ETAG, value);
    }
}

/// CSP on every response, exactly what production will send.
async fn csp_middleware(request: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let mut response = next.run(request).await;
    response.headers_mut().insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CSP),
    );
    response
}

/// Demo endpoint for the optimistic-action island: confirms and echoes.
async fn demo_confirm() -> Response {
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({ "ok": true })),
    )
        .into_response()
}

/// Demo endpoint that always fails, so rollback + error toast are visible.
async fn demo_fail() -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        [(header::CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({
            "code": "server_error",
            "detail": "Preview endpoint fails on purpose to demo rollback."
        })),
    )
        .into_response()
}

/// The primary action's demo: after a beat, a new chapter of Mother of
/// Learning waits on the event stream for the client's next reconnect.
async fn demo_check() -> Response {
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(700)).await;
        let now = u64::try_from(wf_ui::pages::inbox::now_unix()).unwrap_or(0);
        let arrival = serde_json::json!({
            "id": format!("arrival-{now}"),
            "plate": "48",
            "title": "Mother of Learning",
            "lead": "royalroad",
            "source": "Royal Road",
            "facts": [
                "nobody103",
                "Royal Road",
                "46 of 62 read",
                "812,405 words",
                "updated just now",
                "+1 new"
            ],
            "hiatusAt": null,
            "leadAt": null,
            // The fact the phone does without (the size of a part).
            "sizeAt": 3,
            "unread": true,
            "newParts": 1,
            "readerHref": "/reader-demo",
            "sourceHref": "https://www.royalroad.com/fiction/21320",
            "resumePct": null,
            "failOnRead": false,
            "publishedAt": now
        });
        if let Ok(mut slot) = LAST_ARRIVAL.lock() {
            let cycle = STREAM_CYCLE.load(std::sync::atomic::Ordering::Relaxed);
            *slot = Some((now, arrival.to_string(), cycle));
        }
    });
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({ "ok": true })),
    )
        .into_response()
}

/// SSE fixture: the tick replay the demo islands expect, plus one pending
/// arrival if a check ran since the last delivery. The body completes, so
/// the browser's `EventSource` — and our runtime client — reconnects
/// automatically, resending `Last-Event-ID`.
async fn demo_events(Query(query): Query<std::collections::HashMap<String, String>>) -> Response {
    let replayed = query.get("last_event_id").cloned().unwrap_or_default();
    let cycle = STREAM_CYCLE.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    let mut body = String::from("retry: 1200\n\n");
    if !replayed.is_empty() {
        body.push_str(": replaying after last-event-id ");
        body.push_str(&replayed);
        body.push_str("\n\n");
    }
    for id in 1..=3u64 {
        body.push_str("id: tick-");
        body.push_str(&cycle.to_string());
        body.push_str("\nevent: tick\ndata: tick ");
        body.push_str(&id.to_string());
        body.push_str("\n\n");
    }
    // The last exchange this client completed; none on a first connection,
    // which is what a page loaded after the arrival looks like.
    let seen_cycle = replayed
        .strip_prefix("tick-")
        .and_then(|seen| seen.parse::<u64>().ok());
    if let Ok(slot) = LAST_ARRIVAL.lock()
        && let Some((id, arrival, queued_in)) = slot.as_ref()
        && let Some(seen) = seen_cycle
        && seen <= *queued_in
    {
        body.push_str("id: arrival-");
        body.push_str(&id.to_string());
        body.push('\n');
        body.push_str("event: arrival\ndata: ");
        body.push_str(&arrival.replace('\n', " "));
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
