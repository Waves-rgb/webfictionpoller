//! Authentication: who is calling, and with what authority.
//!
//! Three credential kinds are accepted:
//! - **bearer** — `Authorization: Bearer wfp_…` (API tokens, SHA-256 at
//!   rest, exempt from CSRF because they are not ambient credentials);
//! - **session cookie** — DB-backed, `HttpOnly`, `SameSite=Lax`, 30-day
//!   sliding expiry; CSRF double-submit enforced on every mutation;
//! - **HTTP Basic** — only on the OPDS subtree and only for reading.
//!
//! While the instance has no users, protected routes answer
//! `401 setup_required` (JSON mode) or redirect to the configured login path
//! (browser mode); `/api/v2/setup` creates the first user.

pub mod guards;
pub mod password;
pub mod session;
pub mod token;

pub use guards::{AuthGuards, BasicAuth, LegacyGate, TimingEqualiser};

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use wf_core::Result;
use wf_core::ids::UserId;
use wf_core::time::Timestamp;
use wf_store::Store;

use crate::config::WebConfig;
use crate::util::{parse_cookies, sha256_hex};

/// Who a request is, once credentials are resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Principal {
    /// Cookie session (CSRF applies).
    Session {
        /// Owning user.
        user_id: UserId,
        /// Hashed token (DB key) — needed for logout and renewal.
        token_hash: String,
        /// CSRF token the client must echo on mutations.
        csrf_token: String,
    },
    /// Bearer API token (no CSRF).
    Token {
        /// Owning user.
        user_id: UserId,
        /// Token row id.
        token_id: i64,
    },
    /// HTTP Basic credentials (OPDS reads).
    Basic {
        /// Authenticated user.
        user_id: UserId,
    },
}

impl Principal {
    /// The authenticated user.
    #[must_use]
    pub const fn user_id(&self) -> UserId {
        match self {
            Self::Session { user_id, .. }
            | Self::Token { user_id, .. }
            | Self::Basic { user_id } => *user_id,
        }
    }

    /// `true` for cookie sessions (the CSRF-exposed kind).
    #[must_use]
    pub const fn is_session(&self) -> bool {
        matches!(self, Self::Session { .. })
    }
}

/// Extracts a bearer token from an `Authorization: Bearer …` header.
#[must_use]
pub fn bearer_from_header(headers: &axum::http::HeaderMap) -> Option<String> {
    let value = headers
        .get(axum::http::header::AUTHORIZATION)?
        .to_str()
        .ok()?;
    let (scheme, token) = value.split_once(' ')?;
    if scheme.eq_ignore_ascii_case("bearer") {
        Some(token.trim().to_owned())
    } else {
        None
    }
}

/// Parses HTTP Basic credentials (`Basic base64(user:password)`).
pub fn basic_from_header(headers: &axum::http::HeaderMap) -> Option<(String, String)> {
    use base64::Engine as _;
    let value = headers
        .get(axum::http::header::AUTHORIZATION)?
        .to_str()
        .ok()?;
    let (scheme, encoded) = value.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("basic") {
        return None;
    }
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(encoded.trim())
        .ok()?;
    let decoded = String::from_utf8(decoded).ok()?;
    let (user, pass) = decoded.split_once(':')?;
    Some((user.to_owned(), pass.to_owned()))
}

/// Session token from the request cookie header, per the configured name.
#[must_use]
pub fn session_token_from_headers(
    headers: &axum::http::HeaderMap,
    cookie_name: &str,
) -> Option<String> {
    let raw = headers
        .get(axum::http::header::COOKIE)
        .and_then(|v| v.to_str().ok())?;
    parse_cookies(raw)
        .into_iter()
        .find(|(name, _)| name == cookie_name)
        .map(|(_, value)| value)
}

/// What resolving a request's credentials produced.
#[derive(Debug, Clone)]
pub struct Resolved {
    /// Who is calling.
    pub principal: Principal,
    /// `true` when the cookie session was renewed on the way (sliding
    /// expiry), so the response must re-issue the cookie.
    pub renewed: bool,
}

/// The full credential resolution used by the API middleware.
///
/// A bearer token that verifies wins. One that does not falls through to
/// the session cookie (as the legacy authenticator did): a browser carrying
/// a stale `Authorization` header next to a valid cookie is not logged out
/// by it. With `basic` set, HTTP Basic credentials are accepted last —
/// for the readers that cannot send anything else.
pub async fn resolve_principal(
    store: &Store,
    headers: &axum::http::HeaderMap,
    config: &WebConfig,
    guards: &AuthGuards,
    address: &str,
    now: Timestamp,
    basic: bool,
) -> Result<Option<Resolved>> {
    if let Some(token) = bearer_from_header(headers)
        && let Some(verified) = token::verify(store, &token, config, guards, address, now).await?
    {
        return Ok(Some(Resolved {
            principal: Principal::Token {
                user_id: verified.user_id,
                token_id: verified.id,
            },
            renewed: false,
        }));
    }
    if let Some(session) = session::resolve(store, headers, config, now).await? {
        // Sliding expiry: renew at most once per renewal interval.
        let renewed =
            session::renew_if_due(store, &session, config, now).await? != session.expires_at;
        return Ok(Some(Resolved {
            principal: Principal::Session {
                user_id: session.user_id,
                token_hash: session.token_hash,
                csrf_token: session.csrf_token,
            },
            renewed,
        }));
    }
    if basic && let Some((username, password)) = basic_from_header(headers) {
        return Ok(guards
            .verify_basic(store, config, &username, &password, address, now)
            .await?
            .map(|user_id| Resolved {
                principal: Principal::Basic { user_id },
                renewed: false,
            }));
    }
    Ok(None)
}

/// How many `(account, address)` entries the throttle remembers.
const MAX_THROTTLE_ENTRIES: usize = 10_000;
/// How long an entry without failures is remembered.
const THROTTLE_MEMORY: Duration = Duration::from_hours(24);

/// Per-(account, address) login throttling with escalating backoff.
///
/// State is in-memory (like the legacy implementation); restarting the
/// process clears the bans, which is acceptable for a self-hosted instance.
#[derive(Debug, Default)]
pub struct LoginThrottle {
    entries: Mutex<HashMap<String, Entry>>,
}

#[derive(Debug, Clone)]
struct Entry {
    failures: u32,
    locked_until: Option<Timestamp>,
    /// When this entry was last touched (for pruning).
    seen: std::time::Instant,
}

/// Outcome of a throttle check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Throttle {
    /// The attempt may proceed.
    Allowed,
    /// The attempt is refused; `Some(seconds)` until the lock lifts.
    Locked(i64),
}

impl LoginThrottle {
    /// Creates an empty throttle.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The throttle key for an account/address pair (NUL-separated; neither
    /// part can contain one).
    fn key(username: &str, address: &str) -> String {
        format!("{username}\u{0}{address}")
    }

    /// Checks whether a login attempt for this key may proceed.
    #[must_use]
    pub fn check(&self, username: &str, address: &str, now: Timestamp) -> Throttle {
        let Ok(map) = self.entries.lock() else {
            // A poisoned mutex must never lock users out; fail open and let
            // the (rate-limited, hashed) credential check run.
            return Throttle::Allowed;
        };
        match map.get(&Self::key(username, address)) {
            Some(entry) => match entry.locked_until {
                Some(until) if until > now => Throttle::Locked(
                    i64::try_from(until.duration_since(now).as_secs()).unwrap_or(i64::MAX),
                ),
                _ => Throttle::Allowed,
            },
            None => Throttle::Allowed,
        }
    }

    /// Records a failed attempt. Once `login_failure_limit` failures have
    /// accumulated, the `(account, address)` pair is locked with escalating
    /// backoff — the lock bites on the **next** attempt (five failures,
    /// then the sixth is refused), matching the legacy behaviour.
    pub fn record_failure(
        &self,
        username: &str,
        address: &str,
        config: &WebConfig,
        now: Timestamp,
    ) {
        let Ok(mut map) = self.entries.lock() else {
            return;
        };
        if map.len() >= MAX_THROTTLE_ENTRIES {
            // Addresses are cheap to mint (and spoofable behind a proxy):
            // forget what has had no failure for a while.
            map.retain(|_, entry| entry.seen.elapsed() < THROTTLE_MEMORY);
        }
        let entry = map
            .entry(Self::key(username, address))
            .or_insert_with(|| Entry {
                failures: 0,
                locked_until: None,
                seen: std::time::Instant::now(),
            });
        entry.seen = std::time::Instant::now();
        entry.failures = entry.failures.saturating_add(1);
        if entry.failures >= config.login_failure_limit {
            let exponent = entry
                .failures
                .saturating_sub(config.login_failure_limit)
                .min(10);
            let factor = u32::try_from(1u64 << exponent).unwrap_or(u32::MAX);
            let backoff = config
                .login_backoff_base
                .saturating_mul(factor)
                .min(config.login_backoff_cap);
            entry.locked_until = Some(now.plus(backoff));
        }
    }

    /// Clears the entry after a successful login.
    pub fn clear(&self, username: &str, address: &str) {
        if let Ok(mut map) = self.entries.lock() {
            map.remove(&Self::key(username, address));
        }
    }
}

/// Login request body.
#[derive(Debug, Clone, Deserialize)]
pub struct LoginRequest {
    /// Account name.
    pub username: String,
    /// Plaintext password.
    pub password: String,
}

/// Setup (first user) request body.
#[derive(Debug, Clone, Deserialize)]
pub struct SetupRequest {
    /// Account name for the first user.
    pub username: String,
    /// Initial password.
    pub password: String,
}

/// Verifies a username/password pair; upgrades a legacy bcrypt hash to
/// argon2id transparently. Returns the user on success.
pub async fn verify_login(
    store: &Store,
    username: &str,
    password: &str,
    burn: &TimingEqualiser,
    now: Timestamp,
) -> Result<Option<wf_store::User>> {
    let Some(user) = store.users().by_name(username).await? else {
        burn.burn();
        return Ok(None);
    };
    if !password::verify_password(password, &user.password_hash) {
        return Ok(None);
    }
    if password::is_legacy_bcrypt(&user.password_hash) {
        let upgraded = password::hash_password(password)?;
        store.users().set_password(user.id, &upgraded).await?;
    }
    store.users().touch_login(user.id, now).await?;
    Ok(Some(user))
}

/// Creates the first user (setup). `None` when a user exists already or
/// another setup won the race: the decision is the store's, in one
/// statement, so two simultaneous setups cannot both create an account.
pub async fn setup_first_user(
    store: &Store,
    username: &str,
    password: &str,
    now: Timestamp,
) -> Result<Option<UserId>> {
    if store.users().count().await? > 0 {
        return Ok(None);
    }
    let hash = password::hash_password(password)?;
    store
        .users()
        .create_first(
            &wf_store::NewUser {
                username: username.to_owned(),
                password_hash: hash,
            },
            now,
        )
        .await
}

/// Hash of a session token — exported for tests that need to drive the
/// session store directly.
#[must_use]
pub fn hash_session_token(token: &str) -> String {
    sha256_hex(token.as_bytes())
}

/// Serialisable identity used by `/api/v2/auth/me`.
#[derive(Debug, Clone, Serialize)]
pub struct MeResponse {
    /// User id.
    pub id: UserId,
    /// Username.
    pub username: String,
    /// CSRF token (session-authenticated requests only; bearer clients do
    /// not need it).
    pub csrf_token: Option<String>,
    /// When the account was created.
    pub created_at: Timestamp,
    /// Last successful login.
    pub last_login_at: Option<Timestamp>,
}
