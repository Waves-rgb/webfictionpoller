//! The preview: the reference surfaces and the fixtures their islands talk
//! to, with the strict CSP the application serves them under.
//!
//! `cargo run -p wf-ui --example preview` serves them on `127.0.0.1:4300`
//! (`WFP_PREVIEW_ADDR` moves it) beside every other surface's demonstration
//! (`examples/demo`). An example that shows one surface hands its own demo
//! routes to [`app`] and calls [`serve_or`], so every page is looked at
//! beside the Inbox, under the same policy.
//!
//! Append `?theme=night|day|auto` to a URL to set the theme cookie. On the
//! Inbox, `?state=loading|empty|all-read` forces a state.

use crate::pages::{InboxQuery, inbox_shell};
use crate::theme::ThemePref;
use axum::extract::Query;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use maud::Markup;
use serde::Deserialize;
use std::sync::Mutex;

/// Where the preview listens unless `WFP_PREVIEW_ADDR` says otherwise.
pub const DEFAULT_ADDR: &str = "127.0.0.1:4300";

/// The address the preview binds.
#[must_use]
pub fn addr() -> String {
    std::env::var("WFP_PREVIEW_ADDR")
        .ok()
        .filter(|addr| !addr.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_ADDR.to_owned())
}

/// The reference surfaces, their fixtures and the assets, under the policy.
pub fn router() -> Router {
    Router::new()
        .route("/", get(inbox_route))
        .route("/inbox", get(inbox_route))
        .route("/styleguide", get(styleguide_route))
        .merge(crate::http::assets_router())
        .route("/api/demo/confirm", post(demo_confirm))
        .route("/api/demo/fail", get(demo_fail).post(demo_fail))
        .route("/api/demo/check", post(demo_check))
        .route("/api/demo/events", get(demo_events))
        .layer(axum::middleware::from_fn(
            crate::http::content_security_policy,
        ))
}

/// `extra` (a surface's own pages and demo endpoints) beside the reference
/// surfaces, all under the policy.
pub fn app(extra: Router) -> Router {
    extra.merge(router()).layer(axum::middleware::from_fn(
        crate::http::content_security_policy,
    ))
}

/// Serves `router` on the default address until the process is stopped.
///
/// # Errors
/// When the address cannot be bound, or serving fails.
pub async fn serve(router: Router) -> std::io::Result<()> {
    serve_on(&addr(), router).await
}

/// Serves `router` on `WFP_PREVIEW_ADDR`, or on `default_addr` when the
/// environment does not move it.
///
/// # Errors
/// When the address cannot be bound, or serving fails.
pub async fn serve_or(default_addr: &str, router: Router) -> std::io::Result<()> {
    serve_on(&addr_or(default_addr), router).await
}

fn addr_or(default_addr: &str) -> String {
    std::env::var("WFP_PREVIEW_ADDR")
        .ok()
        .filter(|addr| !addr.trim().is_empty())
        .unwrap_or_else(|| default_addr.to_owned())
}

async fn serve_on(addr: &str, router: Router) -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::bind(addr).await?;
    println!("inbox:        http://{addr}/  (also /inbox; ?state=loading|empty|all-read)");
    println!("library:      http://{addr}/library   (the Work page at /works/42)");
    println!("readers:      http://{addr}/read/demo  (the comic at /comic/demo)");
    println!("discover:     http://{addr}/discover   (sync at /sync)");
    println!("admin:        http://{addr}/admin   (the gate at /gate/login)");
    println!("styleguide:   http://{addr}/styleguide");
    println!("themes:       append ?theme=night|day|auto (sets the cookie)");
    axum::serve(listener, router).await
}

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
    let page = crate::pages::styleguide_shell(pref, "preview-csrf-token");
    finish_page(page, cookie)
}

fn finish_page(page: Markup, cookie: Option<HeaderValue>) -> Response {
    let mut response = crate::http::page(page);
    if let Some(cookie) = cookie {
        response.headers_mut().append(header::SET_COOKIE, cookie);
    }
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
        let now = u64::try_from(crate::pages::inbox::now_unix()).unwrap_or(0);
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
            "readerHref": "/read/demo",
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
