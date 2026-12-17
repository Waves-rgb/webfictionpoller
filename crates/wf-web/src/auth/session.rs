//! DB-backed browser sessions: cookie creation/parsing, sliding expiry,
//! logout. Sessions are stored through `Store::sessions()` keyed by the
//! SHA-256 hex of the cookie token — the plaintext token only ever lives in
//! the cookie.

use axum::http::HeaderMap;
use wf_core::ids::UserId;
use wf_core::time::Timestamp;
use wf_core::{Error, Result};
use wf_store::{NewSession, Session, Store};

use crate::config::{SecureCookie, WebConfig};
use crate::util::{cookie_value, random_csrf_token, random_session_token, sha256_hex};

/// A freshly minted session: the plaintext token (goes into the cookie and
/// is never stored) plus its persisted form.
#[derive(Debug, Clone)]
pub struct NewSessionToken {
    /// Plaintext cookie value.
    pub token: String,
    /// CSRF token bound to the session (double-submit).
    pub csrf_token: String,
    /// SHA-256 hex of the token (the DB key).
    pub token_hash: String,
    /// When the session expires.
    pub expires_at: Timestamp,
}

/// Creates a session row for `user_id` and returns the cookie token.
pub async fn create(
    store: &Store,
    user_id: UserId,
    now: Timestamp,
    config: &WebConfig,
) -> Result<NewSessionToken> {
    let token = random_session_token();
    let csrf_token = random_csrf_token();
    let expires_at = now.plus(config.session_lifetime);
    let new = NewSession {
        token_hash: sha256_hex(token.as_bytes()),
        user_id,
        csrf_token: csrf_token.clone(),
        data: serde_json::json!({}),
        created_at: now,
        expires_at,
        last_seen_at: now,
    };
    store.sessions().put(&new).await?;
    Ok(NewSessionToken {
        token,
        csrf_token,
        token_hash: new.token_hash,
        expires_at,
    })
}

/// Resolves a `Cookie` header to a live session. Expired sessions are
/// `None` (and cleaned up opportunistically).
pub async fn resolve(
    store: &Store,
    headers: &HeaderMap,
    config: &WebConfig,
    now: Timestamp,
) -> Result<Option<Session>> {
    let Some(cookie) = headers
        .get(axum::http::header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| cookie_value(v, &config.session_cookie))
    else {
        return Ok(None);
    };
    let hash = sha256_hex(cookie.as_bytes());
    let Some(session) = store.sessions().get(&hash).await? else {
        return Ok(None);
    };
    if session.expires_at <= now {
        let _ = store.sessions().delete(&hash).await;
        return Ok(None);
    }
    Ok(Some(session))
}

/// Sliding-window renewal: extends the session when it was last seen before
/// `renew_after` ago. Returns the (possibly unchanged) new expiry.
pub async fn renew_if_due(
    store: &Store,
    session: &Session,
    config: &WebConfig,
    now: Timestamp,
) -> Result<Timestamp> {
    let since = now.diff_micros(session.last_seen_at);
    if since < 0 || since < micros(config.session_renew_after) {
        return Ok(session.expires_at);
    }
    let expires_at = now.plus(config.session_lifetime);
    store
        .sessions()
        .touch(&session.token_hash, now, expires_at)
        .await?;
    Ok(expires_at)
}

/// Deletes a session by its hashed token.
pub async fn destroy(store: &Store, token_hash: &str) -> Result<bool> {
    store.sessions().delete(token_hash).await
}

/// Builds the `Set-Cookie` header value for a session token.
#[must_use]
pub fn cookie_header(config: &WebConfig, token: &str, secure: bool) -> String {
    let max_age = config.session_lifetime.as_secs().max(1);
    let mut value = format!(
        "{}={}; Path=/; Max-Age={max_age}; HttpOnly; SameSite=Lax",
        config.session_cookie, token
    );
    if secure {
        value.push_str("; Secure");
    }
    value
}

/// `Set-Cookie` value that clears the session cookie.
#[must_use]
pub fn clear_cookie_header(config: &WebConfig) -> String {
    format!(
        "{}=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax",
        config.session_cookie
    )
}

/// Whether cookies should carry `Secure` for a request with these headers.
#[must_use]
pub fn cookie_should_be_secure(config: &WebConfig, headers: &HeaderMap) -> bool {
    match config.cookie_secure {
        SecureCookie::Always => true,
        SecureCookie::Never => false,
        SecureCookie::Auto => headers
            .get("x-forwarded-proto")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|proto| {
                proto
                    .split(',')
                    .any(|p| p.trim().eq_ignore_ascii_case("https"))
            }),
    }
}

/// The CSRF token a client must echo back on cookie-authenticated mutations
/// (double-submit: stored per session, sent in `X-CSRF-Token`).
#[must_use]
pub fn csrf_of(session: &Session) -> &str {
    &session.csrf_token
}

fn micros(d: std::time::Duration) -> i64 {
    i64::try_from(d.as_micros()).unwrap_or(i64::MAX)
}

/// Ensures a session exists for a user id (used by tests and the setup flow
/// when it wants to log the first user in immediately).
pub async fn require_existing(store: &Store, token_hash: &str) -> Result<Session> {
    store
        .sessions()
        .get(token_hash)
        .await?
        .ok_or_else(|| Error::NotFound("session".to_owned()))
}
