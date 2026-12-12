//! Request middleware: metrics tracking, security headers, authentication
//! (bearer, session with CSRF double-submit, HTTP Basic where a reader needs
//! it, behind the first-run setup gate).

use std::sync::Arc;
use std::time::Instant;

use axum::body::Body;
use axum::extract::{MatchedPath, State};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use subtle::ConstantTimeEq;

use crate::auth::Principal;
use crate::error::{ApiError, code};
use crate::state::WebState;

/// Extension inserted by the auth middleware once credentials are resolved.
#[derive(Debug, Clone)]
pub struct Authed(pub Principal);

/// Metrics: request counters, latency histogram, in-flight gauge. Runs for
/// every matched route (axum applies Router layers inside routing, so the
/// matched path is available).
pub async fn track(State(state): State<Arc<WebState>>, req: Request<Body>, next: Next) -> Response {
    let route = req
        .extensions()
        .get::<MatchedPath>()
        .map_or("unmatched", |p| p.as_str())
        .to_owned();
    let method = req.method().as_str().to_owned();
    let started = Instant::now();
    state.metrics.request_started();
    let response = next.run(req).await;
    state.metrics.request_finished();
    state
        .metrics
        .observe_request(&method, &route, response.status().as_u16(), started);
    response
}

/// Baseline security header for API responses (`nosniff` everywhere).
#[must_use]
pub fn security_headers() -> tower_http::set_header::SetResponseHeaderLayer<header::HeaderValue> {
    use tower_http::set_header::SetResponseHeaderLayer;
    SetResponseHeaderLayer::overriding(
        header::HeaderName::from_static("x-content-type-options"),
        header::HeaderValue::from_static("nosniff"),
    )
}

/// `true` for methods that mutate state (CSRF applies).
#[must_use]
pub fn is_mutating(method: &Method) -> bool {
    matches!(
        *method,
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    )
}

/// `true` when the request declares `Accept: application/json` (API
/// clients). Anything else — including a missing `Accept` header — is
/// treated as page navigation, so redirect mode can send it to the login
/// page. API clients that want JSON responses in redirect mode must send
/// the Accept header.
#[must_use]
pub fn prefers_json(headers: &HeaderMap) -> bool {
    headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|accept| accept.contains("application/json"))
}

fn redirect_response(location: &str) -> Response {
    (
        StatusCode::SEE_OTHER,
        [(header::LOCATION, location.to_owned())],
    )
        .into_response()
}

/// Unauthenticated response in the configured style (JSON 401 or redirect).
pub(crate) fn unauthenticated_response(
    state: &WebState,
    method: &Method,
    headers: &HeaderMap,
) -> Response {
    if let crate::config::AuthRedirects::Redirect { login_path, .. } = &state.config.redirects
        && !is_mutating(method)
        && !prefers_json(headers)
    {
        // Redirect only page navigation; API clients always get JSON.
        return redirect_response(login_path);
    }
    ApiError::unauthenticated("sign in to continue").into_response()
}

/// Setup-gate response in the configured style.
pub(crate) fn setup_needed_response(
    state: &WebState,
    method: &Method,
    headers: &HeaderMap,
) -> Response {
    if let crate::config::AuthRedirects::Redirect { login_path, .. } = &state.config.redirects
        && !is_mutating(method)
        && !prefers_json(headers)
    {
        return redirect_response(login_path);
    }
    ApiError::setup_required().into_response()
}

/// Reads the client's CSRF token: the `X-CSRF-Token` header, or a
/// `csrf_token` field of the JSON/form body (the body is buffered and
/// re-attached so handlers still see it). Not the query string: a URL is
/// kept in histories, logs and `Referer` headers.
async fn csrf_token_from_request(
    req: &mut Request<Body>,
    limit: usize,
) -> Result<Option<String>, ApiError> {
    if let Some(value) = req
        .headers()
        .get("x-csrf-token")
        .and_then(|v| v.to_str().ok())
    {
        return Ok(Some(value.to_owned()));
    }
    // Body peek (JSON or form field). The original body is consumed and
    // rebuilt byte-for-byte.
    let taken = std::mem::replace(req, Request::new(Body::empty()));
    let (parts, body) = taken.into_parts();
    let bytes = axum::body::to_bytes(body, limit)
        .await
        .map_err(|_| ApiError::invalid_input("unreadable request body"))?;
    let mut found = None;
    if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes)
        && let Some(token) = value.get("csrf_token").and_then(serde_json::Value::as_str)
    {
        found = Some(token.to_owned());
    }
    if found.is_none()
        && let Ok(Some(token)) = form_csrf_token(&bytes)
    {
        found = Some(token);
    }
    let rebuilt = Request::from_parts(parts, Body::from(bytes));
    *req = rebuilt;
    Ok(found)
}

/// Minimal `application/x-www-form-urlencoded` reader for the CSRF field.
fn form_csrf_token(bytes: &[u8]) -> Result<Option<String>, ()> {
    let text = std::str::from_utf8(bytes).map_err(|_| ())?;
    for pair in text.trim().split('&') {
        if let Some((name, value)) = pair.split_once('=')
            && name == "csrf_token"
        {
            return Ok(Some(urldecode(value)));
        }
    }
    Ok(None)
}

/// Percent-decoding (plus `+` → space) for query/form values.
fn urldecode(value: &str) -> String {
    let mut out = Vec::with_capacity(value.len());
    let bytes = value.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hi = (bytes[i + 1] as char).to_digit(16);
                let lo = (bytes[i + 2] as char).to_digit(16);
                if let (Some(hi), Some(lo)) = (hi, lo) {
                    out.push(u8::try_from(hi * 16 + lo).unwrap_or(b'%'));
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Constant-time CSRF comparison.
fn csrf_matches(expected: &str, provided: &str) -> bool {
    expected.len() == provided.len() && bool::from(expected.as_bytes().ct_eq(provided.as_bytes()))
}

/// The request's client address, for throttling.
fn address_of(state: &WebState, req: &Request<Body>) -> String {
    state.client_address(
        req.headers(),
        req.extensions()
            .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
            .map(|connect| connect.0),
    )
}

/// Setup gate, then credentials: bearer, session cookie, and — when
/// `basic` is set — HTTP Basic last (the `/img` and `/opds` routes that
/// e-readers use). Then CSRF for cookie sessions on mutations.
///
/// A session that was renewed on the way gets its cookie re-issued on the
/// response, so the browser's `Max-Age` slides with the server's.
async fn authenticate(
    state: Arc<WebState>,
    req: Request<Body>,
    next: Next,
    credentials: Credentials,
) -> Response {
    let method = req.method().clone();
    let headers = req.headers().clone();

    // First-run gate (re-checked when a redirect is about to say so).
    if !state.users_exist() && !credentials.legacy_api && state.config.redirects.redirects() {
        let _ = state.refresh_users_exist().await;
    }
    if !state.users_exist() {
        return if credentials.legacy_api {
            ApiError::setup_required().into_response()
        } else {
            setup_needed_response(&state, &method, &headers)
        };
    }

    let address = address_of(&state, &req);
    let resolved = crate::auth::resolve_principal(
        &state.store,
        &headers,
        &state.config,
        &state.auth,
        &address,
        wf_core::time::Timestamp::now(),
        credentials.basic,
    )
    .await;
    let resolved = match resolved {
        Ok(Some(resolved)) => resolved,
        Ok(None) => {
            return if credentials.legacy_api {
                ApiError::unauthenticated("sign in to continue").into_response()
            } else {
                unauthenticated_response(&state, &method, &headers)
            };
        }
        Err(err) => return ApiError::from(err).into_response(),
    };
    let renewed = resolved.renewed && !credentials.legacy_api;
    let principal = resolved.principal;
    let mut req = req;

    // CSRF double-submit: only for cookie sessions on mutating requests.
    if principal.is_session() && is_mutating(&method) && !credentials.legacy_api {
        let expected = match &principal {
            Principal::Session { csrf_token, .. } => csrf_token.clone(),
            _ => String::new(),
        };
        let provided = match csrf_token_from_request(&mut req, state.config.max_body_bytes).await {
            Ok(token) => token,
            Err(err) => return err.into_response(),
        };
        match provided {
            Some(token) if csrf_matches(&expected, &token) => {}
            _ => return ApiError::csrf().into_response(),
        }
    }

    req.extensions_mut().insert(Authed(principal));
    let mut response = next.run(req).await;
    if renewed {
        append_refreshed_cookie(&mut response, &state, &headers);
    }
    response
}

/// Re-issues the session cookie so the browser's stored `Max-Age` slides too.
fn append_refreshed_cookie(response: &mut Response, state: &Arc<WebState>, headers: &HeaderMap) {
    let cookie = headers
        .get(header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|raw| crate::util::cookie_value(raw, &state.config.session_cookie));
    if let Some(token) = cookie {
        let secure = crate::auth::session::cookie_should_be_secure(&state.config, headers);
        if let Ok(value) = header::HeaderValue::from_str(&crate::auth::session::cookie_header(
            &state.config,
            &token,
            secure,
        )) {
            response.headers_mut().append(header::SET_COOKIE, value);
        }
    }
}

/// Which credentials a route takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Credentials {
    /// HTTP Basic as well (readers that cannot set a header).
    pub basic: bool,
    /// An API-only subtree (`/api/v1`): never redirects, never re-issues a
    /// cookie, and — as the legacy v1 did — does not ask cookie sessions
    /// for a CSRF token (the cookie is `SameSite=Lax`, which already keeps
    /// it away from cross-site requests).
    pub legacy_api: bool,
}

/// Authentication for the JSON API and the SSE routes: bearer or session.
pub async fn require_auth(
    State(state): State<Arc<WebState>>,
    req: Request<Body>,
    next: Next,
) -> Response {
    authenticate(
        state,
        req,
        next,
        Credentials {
            basic: false,
            legacy_api: false,
        },
    )
    .await
}

/// Authentication for `/api/v1`: bearer or session, JSON answers only.
pub async fn require_auth_v1(
    State(state): State<Arc<WebState>>,
    req: Request<Body>,
    next: Next,
) -> Response {
    authenticate(
        state,
        req,
        next,
        Credentials {
            basic: false,
            legacy_api: true,
        },
    )
    .await
}

/// The same for routes an e-reader opens without being able to set a
/// header (`/img/{key}` from a downloaded page): HTTP Basic is accepted
/// too, throttled and remembered like on `/opds`.
pub async fn require_auth_or_basic(
    State(state): State<Arc<WebState>>,
    req: Request<Body>,
    next: Next,
) -> Response {
    authenticate(
        state,
        req,
        next,
        Credentials {
            basic: true,
            legacy_api: false,
        },
    )
    .await
}

/// Handler extractor: the resolved principal (inserted by the auth
/// middleware). Rejects with JSON 401 when absent.
pub struct RequiredAuth(pub Principal);

#[allow(clippy::unused_async_trait_impl)] // the read is synchronous
impl axum::extract::FromRequestParts<Arc<WebState>> for RequiredAuth {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        _state: &Arc<WebState>,
    ) -> Result<Self, Self::Rejection> {
        parts
            .extensions
            .get::<Authed>()
            .map(|authed| Self(authed.0.clone()))
            .ok_or_else(|| {
                ApiError::new(
                    StatusCode::UNAUTHORIZED,
                    code::UNAUTHENTICATED,
                    "not authenticated",
                    serde_json::Value::Null,
                )
            })
    }
}
