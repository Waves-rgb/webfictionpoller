//! Authentication endpoints: setup (first user), login, logout, `me`.
//!
//! Responses honour [`crate::config::AuthRedirects`]: JSON mode answers
//! bodies; browser mode redirects with `303` after setup/login. Failures
//! are always JSON.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::json;
use wf_core::time::Timestamp;
use wf_core::Error;

use crate::auth::Throttle;
use crate::error::ApiError;
use crate::state::WebState;

/// Body of `POST /api/v2/setup` (also accepts the legacy field layout).
#[derive(Debug, Clone, Deserialize)]
pub struct SetupBody {
    /// Account name.
    pub username: String,
    /// Initial password.
    pub password: String,
}

/// `POST /api/v2/setup` — creates the first user and logs them in. Only
/// works while no user exists; `409` afterwards.
pub async fn setup(
    State(state): State<Arc<WebState>>,
    _connect_info: Option<axum::Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Json(body): Json<SetupBody>,
) -> Result<Response, ApiError> {
    let now = Timestamp::now();
    let user_id = crate::auth::setup_first_user(&state.store, &body.username, &body.password, now)
        .await
        .map_err(|err| match err {
            Error::InvalidInput(msg) if msg.contains("setup already") => {
                ApiError::conflict("setup already completed")
            }
            Error::InvalidInput(msg) => ApiError::invalid_input(msg),
            other => ApiError::from(other),
        })?;
    state.mark_users_exist();

    // Log the first user in right away (the legacy setup page did too).
    let session = crate::auth::session::create(&state.store, user_id, now, &state.config)
        .await
        .map_err(ApiError::from)?;
    let secure = crate::auth::session::cookie_should_be_secure(&state.config, &headers);
    let cookie = crate::auth::session::cookie_header(&state.config, &session.token, secure);

    Ok(auth_success(&state, user_id, &session.csrf_token, &cookie, "setup complete"))
}

/// `POST /api/v2/auth/login` — verifies credentials (argon2id, legacy bcrypt
/// upgraded transparently), throttles per `(account, address)` with
/// escalating backoff, creates a session and sets the cookie.
pub async fn login(
    State(state): State<Arc<WebState>>,
    connect_info: Option<axum::Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Json(body): Json<LoginBody>,
) -> Result<Response, ApiError> {
    let address = state.client_address(&headers, connect_info.map(|c| (c.0).0));
    let now = Timestamp::now();
    match state
        .login_throttle
        .check(&body.username, &address, now)
    {
        Throttle::Locked(seconds) => {
            return Err(ApiError::rate_limited(
                "too many failed logins; wait before retrying",
                seconds,
            ));
        }
        Throttle::Allowed => {}
    }

    let user =
        crate::auth::verify_login(&state.store, &body.username, &body.password, now)
            .await
            .map_err(ApiError::from)?;
    let Some(user) = user else {
        let decision = state
            .login_throttle
            .record_failure(&body.username, &address, &state.config, now);
        if let Throttle::Locked(seconds) = decision {
            return Err(ApiError::rate_limited(
                "too many failed logins; wait before retrying",
                seconds,
            ));
        }
        return Err(ApiError::unauthenticated("invalid credentials"));
    };
    state.login_throttle.clear(&body.username, &address);

    let session = crate::auth::session::create(&state.store, user.id, now, &state.config)
        .await
        .map_err(ApiError::from)?;
    let secure = crate::auth::session::cookie_should_be_secure(&state.config, &headers);
    let cookie = crate::auth::session::cookie_header(&state.config, &session.token, secure);

    Ok(auth_success(&state, user.id, &session.csrf_token, &cookie, "logged in"))
}

/// Body of `POST /api/v2/auth/login`.
#[derive(Debug, Clone, Deserialize)]
pub struct LoginBody {
    /// Account name.
    pub username: String,
    /// Plaintext password.
    pub password: String,
}

/// Builds the success response: JSON body or a browser redirect, plus the
/// session cookie in both cases.
fn auth_success(
    state: &Arc<WebState>,
    user_id: wf_core::ids::UserId,
    csrf_token: &str,
    cookie: &str,
    message: &str,
) -> Response {
    let cookie_value = header::HeaderValue::from_str(cookie)
        .unwrap_or(header::HeaderValue::from_static(""));
    match &state.config.redirects {
        crate::config::AuthRedirects::Redirect { after_login_path, .. } => {
            let mut response = axum::response::Redirect::to(after_login_path.as_str()).into_response();
            response.headers_mut().append(header::SET_COOKIE, cookie_value);
            response
        }
        crate::config::AuthRedirects::Json => {
            let mut response = (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "message": message,
                    "user_id": user_id.0,
                    "csrf_token": csrf_token,
                })),
            )
                .into_response();
            response.headers_mut().append(header::SET_COOKIE, cookie_value);
            response
        }
    }
}

/// `GET /api/v2/auth/me` — the authenticated identity and CSRF token.
pub async fn me(
    State(state): State<Arc<WebState>>,
    auth: crate::middleware::RequiredAuth,
) -> Result<Response, ApiError> {
    let user = state
        .store
        .users()
        .get(auth.0.user_id())
        .await
        .map_err(ApiError::from)?
        .ok_or_else(|| ApiError::from(Error::NotFound("user".to_owned())))?;
    let csrf_token = match &auth.0 {
        crate::auth::Principal::Session { csrf_token, .. } => Some(csrf_token.clone()),
        _ => None,
    };
    Ok((
        StatusCode::OK,
        Json(json!({
            "user": crate::dto::UserDto::from_row(&user),
            "csrf_token": csrf_token,
        })),
    )
        .into_response())
}

/// `POST /api/v2/auth/logout` — destroys the session and clears the cookie.
/// With a bearer token the token row stays untouched (revoke via
/// `DELETE /api/v2/tokens/{id}`).
pub async fn logout(
    State(state): State<Arc<WebState>>,
    auth: crate::middleware::RequiredAuth,
) -> Result<Response, ApiError> {
    if let crate::auth::Principal::Session { token_hash, .. } = &auth.0 {
        crate::auth::session::destroy(&state.store, token_hash)
            .await
            .map_err(ApiError::from)?;
    }
    let clear = crate::auth::session::clear_cookie_header(&state.config);
    let mut response = (
        StatusCode::OK,
        Json(json!({ "ok": true, "message": "logged out" })),
    )
        .into_response();
    if let Ok(value) = header::HeaderValue::from_str(&clear) {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
    Ok(response)
}
