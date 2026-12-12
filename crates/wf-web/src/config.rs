//! Runtime configuration of the HTTP layer.

use std::time::Duration;

/// What an unauthenticated or just-authenticated browser-facing request
/// receives. API clients always get JSON; server-rendered pages need
/// redirects instead. Configured per deployment through [`WebConfig`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum AuthRedirects {
    /// Everything answers JSON (`401` with `code: "unauthenticated"` and
    /// `code: "setup_required"` while no user exists). Default; the API and
    /// e-readers only understand JSON.
    #[default]
    Json,
    /// Browser mode: unauthenticated requests are redirected to `login_path`
    /// (`303 See Other`); a successful login/setup redirects to
    /// `after_login_path`. Requests declaring `Accept: application/json`
    /// (and mutating requests) still get JSON, so API clients work unchanged
    /// when they send that header.
    Redirect {
        /// Where to send unauthenticated requests, e.g. `/login`.
        login_path: String,
        /// Where to send a successful login/setup POST, e.g. `/`.
        after_login_path: String,
    },
}

impl AuthRedirects {
    /// `true` when this configuration produces redirects.
    #[must_use]
    pub const fn redirects(&self) -> bool {
        matches!(self, Self::Redirect { .. })
    }
}

/// Cookie `Secure` attribute policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SecureCookie {
    /// `Secure` on requests that arrived over https or through a trusted
    /// proxy that says so (`X-Forwarded-Proto: https`); plain otherwise.
    /// Default.
    #[default]
    Auto,
    /// Always set `Secure` (production behind TLS).
    Always,
    /// Never set `Secure` (plain-http deployments).
    Never,
}

/// Configuration of the web layer. Construct with [`WebConfig::new`] and
/// override fields as needed; every field is documented.
#[derive(Debug, Clone)]
pub struct WebConfig {
    /// Session cookie name.
    pub session_cookie: String,
    /// Session lifetime; the cookie and the DB row slide forward on activity
    /// (default 30 days, matching the legacy deployment).
    pub session_lifetime: Duration,
    /// Minimum interval between session renewals (sliding-expiry write
    /// throttle; a renewal only happens once per this interval).
    pub session_renew_after: Duration,
    /// `Secure` attribute policy for cookies.
    pub cookie_secure: SecureCookie,
    /// Prefix of issued API tokens (`wfp_`, matching the legacy format).
    pub token_prefix: String,
    /// API token lifetime (`None` = non-expiring; the legacy default was
    /// 10 years).
    pub token_lifetime: Option<Duration>,
    /// Login throttling: failures per `(account, address)` before the
    /// account+address pair is locked out.
    pub login_failure_limit: u32,
    /// Lockout duration after `login_failure_limit` failures; doubles per
    /// additional failure, capped at [`WebConfig::login_backoff_cap`].
    pub login_backoff_base: Duration,
    /// Lockout cap.
    pub login_backoff_cap: Duration,
    /// How unauthenticated browser-facing requests are answered.
    pub redirects: AuthRedirects,
    /// Request body limit in bytes for JSON/import endpoints (10 MiB,
    /// matching the legacy OPML import cap).
    pub max_body_bytes: usize,
    /// Per-request timeout applied to the JSON API (not to SSE streams).
    pub request_timeout: Duration,
    /// Deadline for on-demand content fetches (the `ContentOnDemand` port
    /// must answer within this time).
    pub content_deadline: Duration,
    /// SSE heartbeat interval.
    pub sse_heartbeat: Duration,
    /// `realm` of the OPDS Basic-auth challenge.
    pub basic_realm: String,
    /// Build metadata surfaced by `/api/v1/meta` and health endpoints.
    pub build_version: String,
    /// Build commit, when known.
    pub build_commit: Option<String>,
    /// Whether `X-Forwarded-For` may override the socket address for login
    /// throttling (only enable behind a trusted proxy; the legacy app trusted
    /// it unconditionally, which was spoofable).
    pub trust_proxy_headers: bool,
}

impl WebConfig {
    /// Sensible defaults matching the legacy deployment (30-day sessions,
    /// `wfp_` token prefix, 10 MiB uploads). The explicit seconds-based
    /// durations keep the construction independent of unstable
    /// `Duration` constructors that `clippy::duration_suboptimal_units`
    /// would otherwise suggest.
    #[must_use]
    #[allow(clippy::duration_suboptimal_units)]
    pub fn new() -> Self {
        Self {
            session_cookie: "wfp_session".to_owned(),
            session_lifetime: Duration::from_secs(30 * 24 * 3600),
            session_renew_after: Duration::from_secs(3600),
            cookie_secure: SecureCookie::Auto,
            token_prefix: "wfp_".to_owned(),
            token_lifetime: Some(Duration::from_secs(10 * 365 * 24 * 3600)),
            login_failure_limit: 5,
            login_backoff_base: Duration::from_secs(15 * 60),
            login_backoff_cap: Duration::from_secs(24 * 3600),
            redirects: AuthRedirects::Json,
            max_body_bytes: 10 * 1024 * 1024,
            request_timeout: Duration::from_secs(30),
            content_deadline: Duration::from_secs(45),
            sse_heartbeat: Duration::from_secs(15),
            basic_realm: "WebFiction Poller OPDS".to_owned(),
            build_version: env!("CARGO_PKG_VERSION").to_owned(),
            build_commit: None,
            trust_proxy_headers: false,
        }
    }
}

impl Default for WebConfig {
    fn default() -> Self {
        Self::new()
    }
}
