//! The Admin preview on `127.0.0.1:4440`: the gate (sign-in and first run,
//! clean and refused) and, as the admin page grows, its sections with
//! demonstration data at a believable scale. The pages say that the data is
//! illustrative in a strip at the top.
//!
//! Routes: `/gate/login`, `/gate/setup` (`?refused=1` forces a refusal),
//! `/admin` and `/admin/{section}` (demonstration data, live actions
//! against `/api/demo` endpoints). Append `?theme=night|day|auto` to any
//! URL to set the rendition.

use axum::extract::Query;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use maud::Markup;
use serde::Deserialize;
use wf_ui::pages::admin::demo_admin_router;
use wf_ui::pages::{Gate, gate_shell};
use wf_ui::theme::ThemePref;

/// Where this preview listens.
const ADDR: &str = "127.0.0.1:4440";

#[derive(Debug, Deserialize)]
struct PageQuery {
    theme: Option<String>,
    refused: Option<String>,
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

fn finish_page(page: Markup, cookie: Option<HeaderValue>) -> Response {
    let mut response = wf_ui::http::page(page);
    if let Some(cookie) = cookie {
        response.headers_mut().append(header::SET_COOKIE, cookie);
    }
    response
}

async fn login_route(Query(query): Query<PageQuery>, headers: HeaderMap) -> Response {
    let (pref, cookie) = resolve_theme(&query, &headers);
    let refused = query.refused.as_deref() == Some("1");
    let page = gate_shell(
        pref,
        Gate::Login,
        if refused { "qed" } else { "" },
        refused.then_some("invalid credentials"),
        true,
    );
    finish_page(page, cookie)
}

async fn setup_route(Query(query): Query<PageQuery>, headers: HeaderMap) -> Response {
    let (pref, cookie) = resolve_theme(&query, &headers);
    let refused = query.refused.as_deref() == Some("1");
    let page = gate_shell(
        pref,
        Gate::Setup,
        if refused { "owner" } else { "" },
        refused.then_some("password must be at least 8 characters"),
        true,
    );
    finish_page(page, cookie)
}

async fn healthz() -> Response {
    (StatusCode::OK, Json(serde_json::json!({ "ok": true }))).into_response()
}

#[tokio::main]
async fn main() {
    let router = Router::new()
        .route("/gate/login", get(login_route))
        .route("/gate/setup", get(setup_route))
        .route("/healthz", get(healthz))
        .merge(demo_admin_router())
        .merge(wf_ui::preview::router())
        .layer(axum::middleware::from_fn(
            wf_ui::http::content_security_policy,
        ));
    match tokio::net::TcpListener::bind(ADDR).await {
        Ok(listener) => {
            println!("gate:          http://{ADDR}/gate/login  (also /gate/setup; ?refused=1)");
            println!("admin:         http://{ADDR}/admin  (also /admin/engines, /admin/jobs, …)");
            println!("themes:        append ?theme=night|day|auto (sets the cookie)");
            if let Err(err) = axum::serve(listener, router).await {
                eprintln!("the preview stopped: {err}");
                std::process::exit(1);
            }
        }
        Err(err) => {
            eprintln!("cannot bind {ADDR}: {err}");
            std::process::exit(1);
        }
    }
}
