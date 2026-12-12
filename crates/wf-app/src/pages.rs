//! The pages: the Inbox, the gate (sign-in and first run), the atsu.moe
//! round trip and the assets. [`crate::app`] merges this router with the
//! HTTP layer's.
//!
//! A page is served to a session; the middleware that asks for one is the
//! HTTP layer's, so an unsigned browser is sent to `/login` with the same
//! rules the JSON API applies (the first-run gate included). What the page's
//! islands post comes back here with the session's CSRF token.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::{ConnectInfo, Form, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use maud::{Markup, html};
use serde::Deserialize;
use wf_core::time::Timestamp;
use wf_sync::Sync;
use wf_ui::pages::{Gate, InboxQuery, gate_shell, inbox_layout, styleguide_shell};
use wf_ui::shell::{ReaderShell, layout, reader_layout};
use wf_ui::theme::ThemePref;
use wf_web::WebState;
use wf_web::api::v2::auth_routes::{self, LoginBody, SetupBody};
use wf_web::auth::Principal;
use wf_web::web_json;

/// The principal the session middleware resolved for this request. The
/// HTTP layer's own extractor is bound to its state type; this one is not.
type SignedIn = axum::Extension<wf_web::middleware::Authed>;

use crate::atsu::Atsu;
use crate::inbox;

/// What the page handlers need.
pub struct Pages {
    /// The HTTP layer's state: the store, the engines, the configuration.
    pub web: Arc<WebState>,
    /// The queue, for what a page asks to have done.
    pub sync: Sync,
    /// atsu.moe sync, when the deployment configured it.
    pub atsu: Option<Arc<Atsu>>,
}

impl std::fmt::Debug for Pages {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pages")
            .field("atsu", &self.atsu.is_some())
            .finish_non_exhaustive()
    }
}

/// The pages and the assets, layered: the session middleware on what is
/// private, the policy on everything.
pub fn router(pages: &Arc<Pages>) -> Router {
    let web = Arc::clone(&pages.web);
    let open = Router::new()
        .route("/login", get(login_form).post(login_submit))
        .route("/setup", get(setup_form).post(setup_submit))
        .fallback(not_found)
        .with_state(Arc::clone(pages));
    let private = Router::new()
        .route("/", get(inbox_page))
        .route("/inbox", get(inbox_page))
        .route("/inbox/data", get(inbox_data))
        .route("/inbox/read", post(inbox_read))
        .route("/inbox/retry-source", post(inbox_retry_source))
        .route("/styleguide", get(styleguide))
        .route("/reader-demo", get(reader_demo))
        .route("/sync/atsu/connect", get(atsu_connect))
        .route("/sync/atsu/callback", get(atsu_callback))
        .layer(axum::middleware::from_fn_with_state(
            Arc::clone(&web),
            wf_web::middleware::require_auth,
        ))
        .with_state(Arc::clone(pages));
    open.merge(private)
        .merge(wf_ui::http::assets_router())
        .layer(axum::middleware::from_fn_with_state(
            web,
            wf_web::middleware::track,
        ))
        .layer(axum::middleware::from_fn(
            wf_ui::http::content_security_policy,
        ))
}

// ------------------------------------------------------------------ shared ---

#[derive(Debug, Default, Deserialize)]
struct PageQuery {
    theme: Option<String>,
    q: Option<String>,
    source: Option<String>,
    unread: Option<String>,
    sort: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct GateForm {
    username: String,
    password: String,
}

/// The theme to render with and the cookie that records a `?theme=` choice.
fn theme_of(query: &PageQuery, headers: &HeaderMap) -> (ThemePref, Option<HeaderValue>) {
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
fn csrf_of(principal: &Principal) -> String {
    match principal {
        Principal::Session { csrf_token, .. } => csrf_token.clone(),
        _ => String::new(),
    }
}

/// A page for this browser alone: it carries the owner's library and the
/// session's CSRF token, so nothing along the way may keep a copy.
fn private(response: &mut Response) {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
}

fn html(markup: Markup, status: StatusCode, cookie: Option<HeaderValue>) -> Response {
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
fn gone_wrong(status: StatusCode, heading: &str, hint: &str) -> Response {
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

fn json_ok(value: serde_json::Value) -> Response {
    (
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(value),
    )
        .into_response()
}

fn json_err(err: wf_core::Error) -> Response {
    wf_web::ApiError::from(err).into_response()
}

// -------------------------------------------------------------------- gate ---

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
        gate_shell(theme, Gate::Login, "", None),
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
        gate_shell(theme, Gate::Setup, "", None),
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
        gate_shell(theme, gate, username, Some(err.message.as_str())),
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

// ------------------------------------------------------------------ inbox ---

async fn inbox_page(
    State(pages): State<Arc<Pages>>,
    auth: SignedIn,
    Query(query): Query<PageQuery>,
    headers: HeaderMap,
) -> Response {
    let (theme, cookie) = theme_of(&query, &headers);
    let issue = inbox::load(&pages.web.store, &pages.web.registry, now()).await;
    match issue {
        Ok(vm) => {
            let csrf = csrf_of(&auth.0.0);
            let inbox_query = InboxQuery::from_params(
                query.q.as_deref(),
                query.source.as_deref(),
                query.unread.as_deref(),
                query.sort.as_deref(),
                None,
            );
            html(
                inbox_layout(theme, &csrf, &inbox_query, false, now(), &vm),
                StatusCode::OK,
                cookie,
            )
        }
        Err(err) => {
            tracing::error!(error = %err, "the issue could not be read");
            gone_wrong(
                StatusCode::INTERNAL_SERVER_ERROR,
                "The issue could not be read",
                "The library did not answer. The log says why; nothing was lost.",
            )
        }
    }
}

fn now() -> i64 {
    Timestamp::now().as_secs()
}

async fn inbox_data(State(pages): State<Arc<Pages>>, _auth: SignedIn) -> Response {
    match inbox::load(&pages.web.store, &pages.web.registry, now()).await {
        Ok(vm) => match vm.island_json(false).parse::<serde_json::Value>() {
            Ok(value) => json_ok(value),
            Err(err) => json_err(wf_core::Error::Parse(err.to_string())),
        },
        Err(err) => json_err(err),
    }
}

#[derive(Debug, Deserialize)]
struct ReadBody {
    id: String,
    read: bool,
}

async fn inbox_read(
    State(pages): State<Arc<Pages>>,
    _auth: SignedIn,
    Json(body): Json<ReadBody>,
) -> Response {
    match inbox::set_read(&pages.web.store, &body.id, body.read, Timestamp::now()).await {
        Ok(change) => json_ok(serde_json::json!({ "ok": true, "changed": change.chapters })),
        Err(err) => json_err(err),
    }
}

#[derive(Debug, Deserialize)]
struct RetryBody {
    retry_source: String,
}

async fn inbox_retry_source(
    State(pages): State<Arc<Pages>>,
    _auth: SignedIn,
    Json(body): Json<RetryBody>,
) -> Response {
    let registry = &pages.web.registry;
    let found = inbox::provider_named(&pages.web.store, &body.retry_source, registry).await;
    let outcome = match found {
        Ok(Some(provider)) => inbox::retry_provider(&pages.web.store, &pages.sync, &provider).await,
        Ok(None) => {
            return wf_web::ApiError::not_found("no such source is tracked").into_response();
        }
        Err(err) => return json_err(err),
    };
    match outcome {
        Ok(asked) => json_ok(serde_json::json!({ "ok": true, "asked": asked })),
        Err(err) => json_err(err),
    }
}

// ------------------------------------------------------------------- rest ---

async fn styleguide(
    _state: State<Arc<Pages>>,
    _auth: SignedIn,
    Query(query): Query<PageQuery>,
    headers: HeaderMap,
) -> Response {
    let (theme, cookie) = theme_of(&query, &headers);
    html(styleguide_shell(theme, ""), StatusCode::OK, cookie)
}

/// A sample chapter in the reader's shell, for looking at the design on the
/// real binary. It leaves when the reader arrives.
async fn reader_demo(
    _state: State<Arc<Pages>>,
    _auth: SignedIn,
    Query(query): Query<PageQuery>,
    headers: HeaderMap,
) -> Response {
    let (theme, cookie) = theme_of(&query, &headers);
    let page = reader_layout(ReaderShell {
        chapter_title: "9.4 — Interlude: The Crossing",
        work_title: "Sentinel",
        progress: 0.34,
        prev_href: Some("/reader-demo"),
        next_href: Some("/reader-demo"),
        exit_href: "/inbox",
        theme,
        content: html! {
            p { "The ferryman did not look up when she stepped aboard. That was the first wrong thing. The second was the river itself: it ran uphill for exactly one rod, then forgot itself and resumed, like a sentence someone had edited and never reread." }
            p { "She paid in the old coin, the kind that should have stopped being legal two kings ago, and he bit it anyway — not to test the metal, she understood, but to test the " em { "year" } ". Coins remember where they have been. So did he." }
            blockquote { "You are the fifth, he said, to cross this week. The river only ever counts five." }
            h2 { "The crossing" }
            p { "Halfway across, the water went quiet — not calm, " em { "quiet" } " — and every sound she had brought aboard with her kept going without her, as if she had stepped out of the room while the room kept talking." }
        },
    });
    html(page, StatusCode::OK, cookie)
}

async fn atsu_connect(State(pages): State<Arc<Pages>>, auth: SignedIn) -> Response {
    let Some(atsu) = pages.atsu.as_ref() else {
        return gone_wrong(
            StatusCode::NOT_FOUND,
            "atsu.moe sync is off",
            "This instance has no atsu.moe client id configured.",
        );
    };
    let Principal::Session { token_hash, .. } = &auth.0.0 else {
        return gone_wrong(
            StatusCode::FORBIDDEN,
            "Not from here",
            "Connect atsu.moe from a signed-in browser tab.",
        );
    };
    match atsu
        .begin(&pages.web.store, token_hash, Timestamp::now())
        .await
    {
        Ok(url) => Redirect::temporary(url.as_str()).into_response(),
        Err(err) => {
            tracing::error!(error = %err, "the atsu.moe authorization could not start");
            gone_wrong(
                StatusCode::INTERNAL_SERVER_ERROR,
                "atsu.moe could not be reached",
                "The authorization could not start. The log says why.",
            )
        }
    }
}

async fn atsu_callback(
    State(pages): State<Arc<Pages>>,
    auth: SignedIn,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let Some(atsu) = pages.atsu.as_ref() else {
        return gone_wrong(
            StatusCode::NOT_FOUND,
            "atsu.moe sync is off",
            "This instance has no atsu.moe client id configured.",
        );
    };
    let Principal::Session { token_hash, .. } = &auth.0.0 else {
        return gone_wrong(
            StatusCode::FORBIDDEN,
            "Not from here",
            "The account that connects atsu.moe has to be signed in.",
        );
    };
    let callback: String = query
        .iter()
        .map(|(key, value)| format!("{}={}", urlencode(key), urlencode(value)))
        .collect::<Vec<_>>()
        .join("&");
    match atsu.finish(&pages.web.store, token_hash, &callback).await {
        Ok(_) => Redirect::to("/").into_response(),
        Err(err) => {
            tracing::warn!(error = %err, "the atsu.moe authorization did not complete");
            gone_wrong(
                StatusCode::BAD_REQUEST,
                "atsu.moe was not connected",
                &format!(
                    "{} Start again from the sync page.",
                    err.to_string().trim_end_matches('.')
                ),
            )
        }
    }
}

/// Percent-encoding for query values that are already decoded.
fn urlencode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => {
                let _ = write!(out, "%{byte:02X}");
            }
        }
    }
    out
}

async fn not_found(request: axum::extract::Request) -> Response {
    let path = request.uri().path();
    if ["/api/", "/opds", "/img/"]
        .iter()
        .any(|prefix| path.starts_with(prefix))
    {
        return wf_web::ApiError::not_found(format!("nothing is served at {path}")).into_response();
    }
    gone_wrong(
        StatusCode::NOT_FOUND,
        "No such page",
        &format!("Nothing is served at {path}."),
    )
}
