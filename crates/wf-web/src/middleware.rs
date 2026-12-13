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

/// The cookie that remembers where a signed-out browser was going, so that
/// the gate can send it back there after signing in.
pub const RETURN_COOKIE: &str = "wfp_return_to";

/// How long that memory lasts: long enough to sign in by, short enough not
/// to send a browser somewhere it asked for an hour ago.
const RETURN_COOKIE_MAX_AGE: u64 = 15 * 60;

/// Where a browser may be sent back to: a path on this origin only. One
/// leading slash, and then anything but another slash or a backslash (so
/// never `//elsewhere.example`), visible ASCII only (what a `Location`
/// header can carry: a value that cannot would panic the redirect), and
/// not long.
#[must_use]
pub fn safe_return_path(next: &str) -> Option<&str> {
    let bytes = next.as_bytes();
    if bytes.first() != Some(&b'/') || matches!(bytes.get(1), Some(b'/' | b'\\')) {
        return None;
    }
    if next.len() > 2048
        || next.bytes().any(|byte| {
            byte.is_ascii_control() || byte == b' ' || byte == b'\\' || !byte.is_ascii()
        })
    {
        return None;
    }
    Some(next)
}

/// Percent-encodes a path for a cookie value: everything but the unreserved
/// characters and `/` goes, so the value is a plain ASCII token.
#[must_use]
pub fn percent_encode_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/') {
            out.push(char::from(byte));
        } else {
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            out.push('%');
            out.push(char::from(HEX[usize::from(byte >> 4)]));
            out.push(char::from(HEX[usize::from(byte & 15)]));
        }
    }
    out
}

/// Reads a percent-encoded cookie value back. `None` when it is not
/// well-formed (a `%` not followed by two hex digits, or bytes that are not
/// UTF-8).
#[must_use]
pub fn percent_decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hi = bytes.get(i + 1)?;
            let lo = bytes.get(i + 2)?;
            let digit = |b: u8| match b {
                b'0'..=b'9' => Some(b - b'0'),
                b'a'..=b'f' => Some(b - b'a' + 10),
                b'A'..=b'F' => Some(b - b'A' + 10),
                _ => None,
            };
            out.push(digit(*hi)? * 16 + digit(*lo)?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// The return cookie as `Set-Cookie` would carry it, or the header that
/// clears it when `path` is `None`.
#[must_use]
pub fn return_cookie(path: Option<&str>, secure: bool) -> String {
    match path {
        Some(path) => format!(
            "{RETURN_COOKIE}={}; Path=/; Max-Age={RETURN_COOKIE_MAX_AGE}; HttpOnly; SameSite=Lax{}",
            percent_encode_path(path),
            if secure { "; Secure" } else { "" }
        ),
        None => format!("{RETURN_COOKIE}=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax"),
    }
}

/// The path a browser asked for, with its query, as the return cookie
/// remembers it. Not the gate's own pages: signing in from one of those
/// ends where a plain sign-in ends.
#[must_use]
pub fn return_path_of(uri: &http::Uri, login_path: &str) -> Option<String> {
    let path = uri.path();
    if path == login_path
        || path == "/setup"
        || path.starts_with("/assets/")
        || path.starts_with("/api/")
    {
        return None;
    }
    Some(match uri.query() {
        Some(query) => format!("{path}?{query}"),
        None => path.to_owned(),
    })
}

/// The path the return cookie carries, when there is one and it is safe to
/// go to.
#[must_use]
pub fn return_path_from(headers: &HeaderMap) -> Option<String> {
    let cookies = headers.get(header::COOKIE)?.to_str().ok()?;
    let value = cookies
        .split(';')
        .find_map(|part| part.trim().strip_prefix(&format!("{RETURN_COOKIE}=")))?;
    let decoded = percent_decode(value)?;
    safe_return_path(&decoded).map(ToOwned::to_owned)
}

/// Unauthenticated response in the configured style (JSON 401 or redirect
/// to the gate, remembering where the browser was going).
pub(crate) fn unauthenticated_response(
    state: &WebState,
    method: &Method,
    headers: &HeaderMap,
    uri: &http::Uri,
) -> Response {
    if let crate::config::AuthRedirects::Redirect { login_path, .. } = &state.config.redirects
        && !is_mutating(method)
        && !prefers_json(headers)
    {
        // Redirect only page navigation; API clients always get JSON.
        let mut response = redirect_response(login_path);
        if let Some(path) = return_path_of(uri, login_path) {
            let secure = crate::auth::session::cookie_should_be_secure(&state.config, headers);
            if let Ok(value) = header::HeaderValue::from_str(&return_cookie(Some(&path), secure)) {
                response.headers_mut().append(header::SET_COOKIE, value);
            }
        }
        return response;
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

/// The URI the browser asked for. The API routers are nested (`/api/v2`,
/// `/opds`, `/img`) and a middleware inside a nest sees the request with
/// its prefix taken off; the original is kept in an extension.
fn asked_uri(req: &Request<Body>) -> http::Uri {
    req.extensions()
        .get::<axum::extract::OriginalUri>()
        .map_or_else(|| req.uri().clone(), |original| original.0.clone())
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
                unauthenticated_response(&state, &method, &headers, &asked_uri(&req))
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

#[cfg(test)]
mod return_path_tests {
    use super::*;
    use axum::http::HeaderValue;

    /// The headers of a browser carrying `cookie` as its Cookie header.
    fn carrying(cookie: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(header::COOKIE, HeaderValue::from_str(cookie).unwrap());
        headers
    }

    #[test]
    fn a_return_path_stays_on_this_origin() {
        assert_eq!(
            safe_return_path("/library?q=worm+cyoa&sort=title"),
            Some("/library?q=worm+cyoa&sort=title")
        );
        assert_eq!(safe_return_path("/"), Some("/"));
        assert_eq!(
            safe_return_path("/works/12/chapters/3?page=2"),
            Some("/works/12/chapters/3?page=2")
        );

        for elsewhere in [
            "",
            "library",
            "//elsewhere.example/x",
            "/\\elsewhere.example",
            "\\\\elsewhere.example",
            "https://elsewhere.example/",
            "/a b",
            "/a\r\nLocation: https://elsewhere.example/",
            "/a\tb",
            "/a\0b",
            "/café",
        ] {
            assert_eq!(safe_return_path(elsewhere), None, "{elsewhere:?}");
        }

        let long = format!("/{}", "a".repeat(2048));
        assert!(
            safe_return_path(&long).is_none(),
            "2049 characters is too long"
        );
        assert_eq!(safe_return_path(&long[..2048]), Some(&long[..2048]));
    }

    #[test]
    fn a_path_round_trips_through_its_cookie() {
        for path in [
            "/",
            "/library?q=worm+cyoa&sort=title",
            "/works/12?tag=a%20b&next=https://x.example/p?q=1",
            "/a;b,c=d\"e\"'f#g",
            "/caf%C3%A9",
        ] {
            let written = return_cookie(Some(path), true);
            let value = written
                .strip_prefix(&format!("{RETURN_COOKIE}="))
                .and_then(|rest| rest.split("; ").next())
                .unwrap_or_else(|| panic!("{written}"));
            assert!(
                value.bytes().all(|byte| byte.is_ascii_alphanumeric()
                    || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/' | b'%')),
                "{path} becomes {value}: a plain ASCII token"
            );
            assert!(
                written.ends_with("; HttpOnly; SameSite=Lax; Secure"),
                "{written}"
            );

            // What the browser sends back, among its other cookies.
            let sent = format!("wfp_session=abc; {RETURN_COOKIE}={value}; theme=dark");
            assert_eq!(
                return_path_from(&carrying(&sent)),
                Some(path.to_owned()),
                "{path}"
            );
        }

        // Without a cookie, or with another one only, there is nowhere to go.
        assert_eq!(return_path_from(&HeaderMap::new()), None);
        assert_eq!(
            return_path_from(&carrying("wfp_session=abc; theme=dark")),
            None
        );
    }

    #[test]
    fn a_forged_cookie_sends_nowhere_else() {
        for forged in [
            "//elsewhere.example/x",
            "https://elsewhere.example/",
            "/\\elsewhere.example",
            "%2F%2Felsewhere.example",
            "%2f%5celsewhere.example",
            "%20/elsewhere.example",
            "library",
            "%00",
            "%FF",
            "%C3%A9",
            "/a%20b",
            "/a%0d%0aLocation:%20https://elsewhere.example/",
            "%2F%00",
            "%",
            "%2",
            "%2G",
        ] {
            let headers = carrying(&format!("{RETURN_COOKIE}={forged}"));
            assert_eq!(return_path_from(&headers), None, "{forged:?}");
        }
        let long = format!("{RETURN_COOKIE}={}", "%41".repeat(1025));
        assert_eq!(return_path_from(&carrying(&long)), None);
        // The last of a name repeated is not the one read: the first is.
        let twice = carrying(&format!(
            "{RETURN_COOKIE}=/library; {RETURN_COOKIE}=//elsewhere.example"
        ));
        assert_eq!(return_path_from(&twice), Some("/library".to_owned()));
    }

    #[test]
    fn a_cookie_that_remembers_is_cleared_and_not_secured_on_http() {
        let cleared = return_cookie(None, true);
        assert_eq!(
            cleared,
            format!("{RETURN_COOKIE}=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax")
        );
        assert!(cleared.ends_with("SameSite=Lax"));
        assert!(
            !return_cookie(Some("/library"), false).contains("Secure"),
            "over plain HTTP a Secure cookie would be dropped and nothing would be remembered"
        );
        assert_eq!(RETURN_COOKIE_MAX_AGE, 15 * 60);
    }

    #[test]
    fn the_gate_remembers_a_page_and_not_its_own_requests() {
        let uri = |target: &str| target.parse::<http::Uri>().unwrap();
        assert_eq!(
            return_path_of(&uri("/library?q=worm"), "/login"),
            Some("/library?q=worm".to_owned())
        );
        assert_eq!(
            return_path_of(&uri("/works/12/chapters/3?page=2"), "/login"),
            Some("/works/12/chapters/3?page=2".to_owned())
        );
        assert_eq!(
            return_path_of(&uri("/library"), "/login"),
            Some("/library".to_owned())
        );
        for own in [
            "/login",
            "/login?next=/library",
            "/setup",
            "/assets/app.css",
            "/assets/fonts/serif.woff2?v=3",
            "/api/v2/library",
            "/api/v1/meta",
        ] {
            assert_eq!(return_path_of(&uri(own), "/login"), None, "{own}");
        }
    }

    #[test]
    fn percent_coding_decodes_what_it_encodes_and_refuses_the_rest() {
        assert_eq!(
            percent_encode_path("/a?b=c&d=e f"),
            "/a%3Fb%3Dc%26d%3De%20f"
        );
        assert_eq!(percent_encode_path("/~a-b_c.d/e"), "/~a-b_c.d/e");
        assert_eq!(
            percent_decode("/a%3Fb%3Dc%26d%3De%20f").as_deref(),
            Some("/a?b=c&d=e f")
        );
        assert_eq!(percent_decode("%C3%A9").as_deref(), Some("é"));
        assert_eq!(percent_decode(""), Some(String::new()));
        for bad in ["%", "%2", "%2G", "%G2", "%FF", "%C3"] {
            assert_eq!(percent_decode(bad), None, "{bad}");
        }
        let mut all = String::new();
        for byte in 0..=u8::MAX {
            all.push(char::from(byte));
        }
        // Latin-1 is not UTF-8 past 0x7F, so only the first half returns.
        assert_eq!(
            percent_decode(&percent_encode_path(&all[..0x80])),
            Some(all[..0x80].to_owned())
        );
    }
}
