//! Authentication endpoints: setup (first user), login, logout, `me`.
//!
//! Responses honour [`crate::config::AuthRedirects`]: JSON mode answers
//! bodies; browser mode redirects with `303` after setup/login. Failures
//! are always JSON.

use std::net::SocketAddr;
use std::sync::Arc;

use crate::web_json::Json;
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::json;
use wf_core::Error;
use wf_core::time::Timestamp;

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
/// works while no user exists; `409` afterwards, whoever asks second.
pub async fn setup(
    State(state): State<Arc<WebState>>,
    _connect_info: Option<axum::Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Json(body): Json<SetupBody>,
) -> Result<Response, ApiError> {
    // A gate that is closed is a conflict whatever the body holds, so that
    // is answered before the body is looked at.
    if state.store.users().count().await.map_err(ApiError::from)? > 0 {
        return Err(ApiError::conflict("setup already completed"));
    }
    // The same rules the admin's account route applies: an account made at
    // first run is no less an account.
    if body.username.is_empty()
        || body.username.len() > 64
        || !body
            .username
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(ApiError::invalid_input(
            "username must be 1..64 characters: letters, digits, `-`, `_`, `.`",
        ));
    }
    if body.password.chars().count() < 8 {
        return Err(ApiError::invalid_input(
            "password must be at least 8 characters",
        ));
    }
    let now = Timestamp::now();
    let user_id = crate::auth::setup_first_user(&state.store, &body.username, &body.password, now)
        .await
        .map_err(ApiError::from)?
        .ok_or_else(|| ApiError::conflict("setup already completed"))?;
    state.mark_users_exist();

    // Log the first user in right away (the legacy setup page did too).
    let session = crate::auth::session::create(&state.store, user_id, now, &state.config)
        .await
        .map_err(ApiError::from)?;
    let secure = crate::auth::session::cookie_should_be_secure(&state.config, &headers);
    let cookie = crate::auth::session::cookie_header(&state.config, &session.token, secure);

    Ok(auth_success(
        &state,
        user_id,
        &session.csrf_token,
        &cookie,
        "setup complete",
        &headers,
    ))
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
    match state.auth.throttle.check(&body.username, &address, now) {
        Throttle::Locked(seconds) => {
            return Err(ApiError::rate_limited(
                "too many failed logins; wait before retrying",
                seconds,
            ));
        }
        Throttle::Allowed => {}
    }

    let user = crate::auth::verify_login(
        &state.store,
        &body.username,
        &body.password,
        &state.auth.burn,
        now,
    )
    .await
    .map_err(ApiError::from)?;
    let Some(user) = user else {
        state
            .auth
            .throttle
            .record_failure(&body.username, &address, &state.config, now);
        return Err(ApiError::unauthenticated("invalid credentials"));
    };
    state.auth.throttle.clear(&body.username, &address);

    let session = crate::auth::session::create(&state.store, user.id, now, &state.config)
        .await
        .map_err(ApiError::from)?;
    let secure = crate::auth::session::cookie_should_be_secure(&state.config, &headers);
    let cookie = crate::auth::session::cookie_header(&state.config, &session.token, secure);

    Ok(auth_success(
        &state,
        user.id,
        &session.csrf_token,
        &cookie,
        "logged in",
        &headers,
    ))
}

/// Body of `POST /api/v2/auth/password`.
#[derive(Debug, Clone, Deserialize)]
pub struct PasswordBody {
    /// The password as it is now.
    pub current_password: String,
    /// What it becomes (at least 8 characters).
    pub new_password: String,
}

/// `POST /api/v2/auth/password` — changes the signed-in account's password.
/// The current one is asked for and checked the way a login is (and is
/// throttled the same way after misses). Every other session of the account
/// ends: a password is changed when something else may have it.
pub async fn password(
    State(state): State<Arc<WebState>>,
    auth: crate::middleware::RequiredAuth,
    Json(body): Json<PasswordBody>,
) -> Result<Response, ApiError> {
    let user_id = auth.0.user_id();
    let user = state
        .store
        .users()
        .get(user_id)
        .await
        .map_err(ApiError::from)?
        .ok_or_else(|| ApiError::not_found("this account"))?;
    let now = Timestamp::now();
    // The throttle is keyed by account and address; here the "address" is
    // this route, so a run of misses is counted however the request comes.
    let key = "password";
    match state.auth.throttle.check(&user.username, key, now) {
        Throttle::Locked(seconds) => {
            return Err(ApiError::rate_limited(
                "too many wrong passwords; wait before retrying",
                seconds,
            ));
        }
        Throttle::Allowed => {}
    }
    if !crate::auth::password::verify_password(&body.current_password, &user.password_hash) {
        state
            .auth
            .throttle
            .record_failure(&user.username, key, &state.config, now);
        tracing::info!(
            user = user_id.0,
            "a password change was refused: wrong current password"
        );
        return Err(ApiError::unauthenticated(
            "the current password is not right",
        ));
    }
    state.auth.throttle.clear(&user.username, key);
    if body.new_password.chars().count() < 8 {
        return Err(ApiError::invalid_input(
            "password must be at least 8 characters",
        ));
    }
    if body.new_password == body.current_password {
        return Err(ApiError::invalid_input(
            "the new password is the current one",
        ));
    }
    let hash = crate::auth::password::hash_password(&body.new_password).map_err(ApiError::from)?;
    state
        .store
        .users()
        .set_password(user_id, &hash)
        .await
        .map_err(ApiError::from)?;
    let keep = match &auth.0 {
        crate::auth::Principal::Session { token_hash, .. } => Some(token_hash.as_str()),
        _ => None,
    };
    let ended = state
        .store
        .sessions()
        .delete_others(user_id, keep)
        .await
        .map_err(ApiError::from)?;
    tracing::info!(user = user_id.0, sessions_ended = ended, "password changed");
    Ok((
        StatusCode::OK,
        Json(json!({ "ok": true, "message": "password changed", "sessions_ended": ended })),
    )
        .into_response())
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
/// session cookie in both cases. A browser that was sent to the gate from a
/// page of its own goes back to that page; the cookie that remembered it is
/// cleared either way.
fn auth_success(
    state: &Arc<WebState>,
    user_id: wf_core::ids::UserId,
    csrf_token: &str,
    cookie: &str,
    message: &str,
    headers: &HeaderMap,
) -> Response {
    let cookie_value =
        header::HeaderValue::from_str(cookie).unwrap_or(header::HeaderValue::from_static(""));
    match &state.config.redirects {
        crate::config::AuthRedirects::Redirect {
            after_login_path, ..
        } => {
            let back_to = crate::middleware::return_path_from(headers);
            let target = back_to.as_deref().unwrap_or(after_login_path.as_str());
            let mut response = axum::response::Redirect::to(target).into_response();
            response
                .headers_mut()
                .append(header::SET_COOKIE, cookie_value);
            let secure = crate::auth::session::cookie_should_be_secure(&state.config, headers);
            if back_to.is_some()
                && let Ok(value) =
                    header::HeaderValue::from_str(&crate::middleware::return_cookie(None, secure))
            {
                response.headers_mut().append(header::SET_COOKIE, value);
            }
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
            response
                .headers_mut()
                .append(header::SET_COOKIE, cookie_value);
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
