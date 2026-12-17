//! The gate: `/login` and `/setup`. The forms post here; the work is the
//! HTTP layer's own (`auth_routes`), so a password is verified, throttled
//! and hashed in one place. Neither form carries a CSRF token: no session
//! exists yet to double-submit one.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Form;
use axum::Router;
use axum::extract::{ConnectInfo, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use wf_ui::pages::{Gate, gate_shell};
use wf_web::api::v2::auth_routes::{self, LoginBody, SetupBody};
use wf_web::web_json;

use super::Pages;
use super::shared::{GateForm, PageQuery, html, theme_of};

/// The two forms, open to everyone.
pub(super) fn open_routes(pages: &Arc<Pages>) -> Router {
    Router::new()
        .route("/login", get(login_form).post(login_submit))
        .route("/setup", get(setup_form).post(setup_submit))
        .with_state(Arc::clone(pages))
}

async fn login_form(
    State(pages): State<Arc<Pages>>,
    Query(query): Query<PageQuery>,
    headers: HeaderMap,
) -> Response {
    if !pages.web.users_exist() {
        return Redirect::to("/setup").into_response();
    }
    let (theme, cookie) = theme_of(&query, &headers);
    html(
        gate_shell(theme, Gate::Login, "", None, false),
        StatusCode::OK,
        cookie,
    )
}

async fn setup_form(
    State(pages): State<Arc<Pages>>,
    Query(query): Query<PageQuery>,
    headers: HeaderMap,
) -> Response {
    if pages.web.users_exist() {
        return Redirect::to("/login").into_response();
    }
    let (theme, cookie) = theme_of(&query, &headers);
    html(
        gate_shell(theme, Gate::Setup, "", None, false),
        StatusCode::OK,
        cookie,
    )
}

/// A refused gate: the same form again, with what went wrong and the
/// account refilled, under the refusal's own status.
fn refused(
    query: &PageQuery,
    headers: &HeaderMap,
    gate: Gate,
    username: &str,
    err: &wf_web::ApiError,
) -> Response {
    let (theme, cookie) = theme_of(query, headers);
    html(
        gate_shell(theme, gate, username, Some(err.message.as_str()), false),
        err.status,
        cookie,
    )
}

async fn login_submit(
    State(pages): State<Arc<Pages>>,
    connect: Option<axum::Extension<ConnectInfo<SocketAddr>>>,
    Query(query): Query<PageQuery>,
    headers: HeaderMap,
    Form(form): Form<GateForm>,
) -> Response {
    let attempt = auth_routes::login(
        State(Arc::clone(&pages.web)),
        connect,
        headers.clone(),
        web_json::Json(LoginBody {
            username: form.username.clone(),
            password: form.password,
        }),
    )
    .await;
    match attempt {
        Ok(response) => response,
        Err(err) => refused(&query, &headers, Gate::Login, &form.username, &err),
    }
}

async fn setup_submit(
    State(pages): State<Arc<Pages>>,
    connect: Option<axum::Extension<ConnectInfo<SocketAddr>>>,
    Query(query): Query<PageQuery>,
    headers: HeaderMap,
    Form(form): Form<GateForm>,
) -> Response {
    let attempt = auth_routes::setup(
        State(Arc::clone(&pages.web)),
        connect,
        headers.clone(),
        web_json::Json(SetupBody {
            username: form.username.clone(),
            password: form.password,
        }),
    )
    .await;
    match attempt {
        Ok(response) => response,
        Err(err) => refused(&query, &headers, Gate::Setup, &form.username, &err),
    }
}
