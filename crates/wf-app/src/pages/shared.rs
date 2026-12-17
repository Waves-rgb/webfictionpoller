//! What the page modules share: the query every page reads, the theme,
//! the session's CSRF token, and the three shapes a page answers in.

use axum::Json;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use maud::{Markup, html};
use serde::Deserialize;
use wf_ui::shell::layout;
use wf_ui::theme::ThemePref;
use wf_web::auth::Principal;

/// The principal the session middleware resolved for this request. The
/// HTTP layer's own extractor is bound to its state type; this one is not.
pub(super) type SignedIn = axum::Extension<wf_web::middleware::Authed>;

#[derive(Debug, Default, Deserialize)]
pub(super) struct PageQuery {
    pub theme: Option<String>,
    pub q: Option<String>,
    pub source: Option<String>,
    pub unread: Option<String>,
    pub sort: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct GateForm {
    pub username: String,
    pub password: String,
}

/// The theme to render with and the cookie that records a `?theme=` choice.
pub(super) fn theme_of(query: &PageQuery, headers: &HeaderMap) -> (ThemePref, Option<HeaderValue>) {
    match query.theme.as_deref() {
        Some(value) => {
            let pref = ThemePref::from_value(value);
            let cookie = pref.set_cookie_value().parse::<HeaderValue>().ok();
            (pref, cookie)
        }
        None => (
            ThemePref::from_cookie_header(
                headers.get(header::COOKIE).and_then(|v| v.to_str().ok()),
            ),
            None,
        ),
    }
}

/// The session's CSRF token, for the page's `<meta name="csrf-token">`.
pub(super) fn csrf_of(principal: &Principal) -> String {
    match principal {
        Principal::Session { csrf_token, .. } => csrf_token.clone(),
        _ => String::new(),
    }
}

/// A page for this browser alone: it carries the owner's library and the
/// session's CSRF token, so nothing along the way may keep a copy.
pub(super) fn private(response: &mut Response) {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
}

pub(super) fn html(markup: Markup, status: StatusCode, cookie: Option<HeaderValue>) -> Response {
    let mut response = wf_ui::http::page(markup);
    private(&mut response);
    *response.status_mut() = status;
    if let Some(cookie) = cookie {
        response.headers_mut().append(header::SET_COOKIE, cookie);
    }
    response
}

/// A page that says something went wrong, without saying anything a stranger
/// should not read: the detail is in the log.
pub(super) fn gone_wrong(status: StatusCode, heading: &str, hint: &str) -> Response {
    let content = html! {
        main.gate {
            h1.gate__title { (heading) }
            p.gate__hint { (hint) }
            a.btn.btn--secondary href="/" { "Back to the issue" }
        }
    };
    let page = layout(wf_ui::shell::Shell {
        theme: ThemePref::from_cookie_header(None),
        ..wf_ui::shell::Shell::basic(heading, None, content)
    });
    let mut response = wf_ui::http::page(page);
    private(&mut response);
    *response.status_mut() = status;
    response
}

pub(super) fn json_ok(value: serde_json::Value) -> Response {
    (
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(value),
    )
        .into_response()
}

pub(super) fn json_err(err: wf_core::Error) -> Response {
    wf_web::ApiError::from(err).into_response()
}
