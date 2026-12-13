//! The Admin and gate demonstration (served on `127.0.0.1:4440` by
//! `cargo run -p wf-ui --example preview_admin --locked`, and beside every
//! other surface by the `preview` example): the gate, sign-in and first run,
//! clean and refused, and the admin page's sections with demonstration data
//! at a believable scale. The pages say that the data is illustrative in a
//! strip at the top.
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
/// The gate, the admin page and the endpoints its islands talk to.
pub fn routes() -> Router {
    Router::new()
        .route("/gate/login", get(login_route))
        .route("/gate/setup", get(setup_route))
        .route("/healthz", get(healthz))
        .merge(demo_admin_router())
}
