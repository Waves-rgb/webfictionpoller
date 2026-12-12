//! Configuration for the atsu.moe account sync.
//!
//! The owner supplies their own developer-app credentials (`client_id`,
//! optional `client_secret`, `redirect_uri`) and the app supplies the
//! token-encryption key as raw secret bytes. Everything else has a documented
//! default.

use std::time::Duration;

use secrecy::{SecretBox, SecretString};
use serde::{Deserialize, Serialize};
use url::Url;
use wf_core::{Error, Result};

/// The site the integration talks to (overridable for tests against a local
/// mock).
pub const DEFAULT_BASE_URL: &str = "https://atsu.moe";

/// Scopes the tracker needs: read the library and the reading history. The
/// documented scope catalog carries no write scopes (report 04 §3.2).
pub const DEFAULT_SCOPES: [&str; 2] = ["library:read", "history:read"];

/// Total request budget for one HTTP round trip.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

/// TCP/TLS connect budget.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Which way changes flow.
///
/// The official developer API cannot write anything (no write scopes exist),
/// so [`SyncDirection::Push`] and [`SyncDirection::Both`] only take effect on
/// the unofficial rich path; on the official path local changes are reported
/// as conflicts and left dirty.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncDirection {
    /// Apply remote state locally (the official API's only capability).
    #[default]
    Pull,
    /// Send local state to atsu.moe (rich path write-back only).
    Push,
    /// Both directions, last-write-wins by timestamp.
    Both,
}

impl SyncDirection {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pull => "pull",
            Self::Push => "push",
            Self::Both => "both",
        }
    }

    /// `true` when remote state should be applied locally.
    #[must_use]
    pub const fn pulls(self) -> bool {
        matches!(self, Self::Pull | Self::Both)
    }

    /// `true` when local state should be sent to the site.
    #[must_use]
    pub const fn pushes(self) -> bool {
        matches!(self, Self::Push | Self::Both)
    }
}

/// Everything the sync needs to run one account.
#[derive(Clone)]
pub struct AtsuConfig {
    /// Site base URL (mocked to a local server in tests).
    pub base_url: Url,
    /// The owner's developer-app client id.
    pub client_id: String,
    /// The owner's developer-app client secret (`atsu_sk_...`), when the app
    /// uses one.
    pub client_secret: Option<SecretString>,
    /// OAuth redirect URI registered with the app.
    pub redirect_uri: String,
    /// Requested OAuth scopes (defaults to `library:read history:read`).
    pub scopes: Vec<String>,
    /// 32-byte AES-256-GCM key the app supplies; tokens are encrypted with it,
    /// bound to the account id. Never logged, zeroized on drop.
    pub encryption_key: SecretBox<[u8]>,
    /// Which way changes flow (default pull).
    pub direction: SyncDirection,
    /// **Unofficial rich path**: the user's pasted browser session cookie
    /// (the raw `Cookie` header value, e.g. `name=value; other=x`).
    pub session_cookie: Option<SecretString>,
    /// **Unofficial rich path**: allow progress write-back through
    /// `POST /api/read/syncProgress`. Off by default.
    pub write_back: bool,
}

impl std::fmt::Debug for AtsuConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // SecretString fields redact themselves; this only adds wording.
        f.debug_struct("AtsuConfig")
            .field("base_url", &self.base_url.as_str())
            .field("client_id", &self.client_id)
            .field("client_secret", &self.client_secret)
            .field("redirect_uri", &self.redirect_uri)
            .field("scopes", &self.scopes)
            .field("encryption_key", &self.encryption_key)
            .field("direction", &self.direction.as_str())
            .field("session_cookie", &self.session_cookie)
            .field("write_back", &self.write_back)
            .finish()
    }
}

impl AtsuConfig {
    /// Builds a config with the documented defaults (pull direction, official
    /// scopes, `https://atsu.moe`).
    ///
    /// # Errors
    /// When a static default URL fails to parse (structurally impossible; the
    /// constructor avoids panicking).
    pub fn new(
        client_id: impl Into<String>,
        redirect_uri: impl Into<String>,
        encryption_key: SecretBox<[u8]>,
    ) -> Result<Self> {
        Ok(Self {
            base_url: Url::parse(DEFAULT_BASE_URL)?,
            client_id: client_id.into(),
            client_secret: None,
            redirect_uri: redirect_uri.into(),
            scopes: DEFAULT_SCOPES.iter().map(ToString::to_string).collect(),
            encryption_key,
            direction: SyncDirection::Pull,
            session_cookie: None,
            write_back: false,
        })
    }

    /// Overrides the site base URL (tests point this at a local mock).
    #[must_use]
    pub fn with_base_url(mut self, url: Url) -> Self {
        self.base_url = url;
        self
    }

    /// Attaches the developer-app client secret.
    #[must_use]
    pub fn with_client_secret(mut self, secret: SecretString) -> Self {
        self.client_secret = Some(secret);
        self
    }

    /// Sets the sync direction.
    #[must_use]
    pub fn with_direction(mut self, direction: SyncDirection) -> Self {
        self.direction = direction;
        self
    }

    /// Enables the unofficial rich path with the user's pasted session cookie.
    #[must_use]
    pub fn with_session_cookie(mut self, cookie: SecretString) -> Self {
        self.session_cookie = Some(cookie);
        self
    }

    /// Enables the unofficial progress write-back.
    #[must_use]
    pub fn with_write_back(mut self, enabled: bool) -> Self {
        self.write_back = enabled;
        self
    }

    /// The OAuth token endpoint: `POST {base}/api/oauth/token`.
    ///
    /// # Errors
    /// When the configured base URL cannot host the path (rare URL edge).
    pub fn token_url(&self) -> Result<Url> {
        joined(&self.base_url, "api/oauth/token")
    }

    /// The OAuth consent page base: `{base}/oauth/authorize` (query added by
    /// the caller).
    ///
    /// # Errors
    /// When the configured base URL cannot host the path (rare URL edge).
    pub fn authorize_base(&self) -> Result<Url> {
        joined(&self.base_url, "oauth/authorize")
    }

    /// The versioned developer-API base: `{base}/api/v1`.
    ///
    /// # Errors
    /// When the configured base URL cannot host the path (rare URL edge).
    pub fn api_base(&self) -> Result<Url> {
        joined(&self.base_url, "api/v1")
    }

    /// Per-request total timeout.
    #[must_use]
    pub const fn request_timeout(&self) -> Duration {
        REQUEST_TIMEOUT
    }

    /// Connect timeout.
    #[must_use]
    pub const fn connect_timeout(&self) -> Duration {
        CONNECT_TIMEOUT
    }
}

/// Resolves `segment` against `base`, keeping the base's path prefix
/// (`Url::join` with a relative path would replace the last segment).
fn joined(base: &Url, segment: &str) -> Result<Url> {
    let trimmed = base.as_str().trim_end_matches('/');
    let built = format!("{trimmed}/{segment}");
    Url::parse(&built).map_err(|e| Error::invalid(format!("bad atsu.moe URL: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> SecretBox<[u8]> {
        SecretBox::new(vec![7u8; 32].into_boxed_slice())
    }

    #[test]
    fn urls_derive_from_base() {
        let config = AtsuConfig::new("cid", "http://localhost/cb", key()).unwrap();
        let token = config.token_url().unwrap();
        assert_eq!(token.as_str(), "https://atsu.moe/api/oauth/token");
        let api = config.api_base().unwrap();
        assert_eq!(api.as_str(), "https://atsu.moe/api/v1");
        let auth = config.authorize_base().unwrap();
        assert_eq!(auth.as_str(), "https://atsu.moe/oauth/authorize");
    }

    #[test]
    fn direction_flags() {
        assert!(SyncDirection::Pull.pulls());
        assert!(!SyncDirection::Pull.pushes());
        assert!(!SyncDirection::Push.pulls());
        assert!(SyncDirection::Push.pushes());
        assert!(SyncDirection::Both.pulls() && SyncDirection::Both.pushes());
        assert_eq!(SyncDirection::Both.as_str(), "both");
    }
}
