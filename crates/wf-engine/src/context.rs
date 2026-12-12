//! What an engine is given on each call.

use std::sync::Arc;
use std::time::Instant;

use serde_json::Value;
use tokio_util::sync::CancellationToken;
use wf_core::fetch::Fetcher;
use wf_core::ids::ProviderId;
use wf_core::{Error, Result};

/// Credentials for one provider, supplied by the user in the admin UI and
/// stored encrypted at rest.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Credentials {
    /// Raw `Cookie` header value (session cookies, `cf_clearance`, ...).
    pub cookies: Option<String>,
    /// Login name, for engines that can log in themselves.
    pub username: Option<String>,
    /// Login password.
    pub password: Option<String>,
    /// Named secrets: API keys, OAuth tokens.
    pub secrets: std::collections::BTreeMap<String, String>,
}

impl Credentials {
    /// The value of a named secret.
    #[must_use]
    pub fn secret(&self, name: &str) -> Option<&str> {
        self.secrets.get(name).map(String::as_str)
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.cookies.as_deref().is_none_or(str::is_empty)
            && self.username.is_none()
            && self.password.is_none()
            && self.secrets.is_empty()
    }
}

/// Per-provider settings (languages, content ratings, endpoint overrides).
/// A JSON object so that engines can add options without a schema change.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct EngineOptions(pub Value);

impl EngineOptions {
    /// Empty options.
    #[must_use]
    pub fn empty() -> Arc<Self> {
        Arc::new(Self(Value::Object(serde_json::Map::default())))
    }

    /// Wraps a JSON object.
    #[must_use]
    pub fn new(value: Value) -> Arc<Self> {
        Arc::new(Self(value))
    }

    fn get(&self, key: &str) -> Option<&Value> {
        self.0.get(key).filter(|v| !v.is_null())
    }

    /// A string option.
    #[must_use]
    pub fn str(&self, key: &str) -> Option<&str> {
        self.get(key).and_then(Value::as_str)
    }

    /// A boolean option.
    #[must_use]
    pub fn bool(&self, key: &str) -> Option<bool> {
        self.get(key).and_then(Value::as_bool)
    }

    /// A `u32` option.
    #[must_use]
    pub fn u32(&self, key: &str) -> Option<u32> {
        self.get(key)
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
    }

    /// A list-of-strings option.
    #[must_use]
    pub fn str_list(&self, key: &str) -> Option<Vec<String>> {
        self.get(key).and_then(Value::as_array).map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
    }

    /// A string option with a default.
    #[must_use]
    pub fn str_or<'a>(&'a self, key: &str, default: &'a str) -> &'a str {
        self.str(key).unwrap_or(default)
    }
}

/// The per-call context handed to every engine method.
pub struct Ctx<'a> {
    /// The outbound-fetch port.
    pub fetcher: &'a dyn Fetcher,
    /// Credentials for this provider, if configured.
    pub creds: Option<&'a Credentials>,
    /// Per-provider settings.
    pub options: Arc<EngineOptions>,
    /// Hard deadline for the whole operation.
    pub deadline: Instant,
    /// Cancels the operation.
    pub token: CancellationToken,
    /// The provider being served (for request tagging).
    pub provider: ProviderId,
}

impl Ctx<'_> {
    /// Starts building a GET request (see [`crate::client::RequestBuilder`]).
    pub fn get(&self, url: &url::Url) -> crate::client::RequestBuilder<'_, '_> {
        crate::client::RequestBuilder::new(self, url.clone())
    }

    /// Time left before the deadline; zero once it has passed.
    #[must_use]
    pub fn remaining(&self) -> std::time::Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }

    /// `Err` when the deadline has passed or the token was cancelled.
    pub fn check_deadline(&self) -> Result<()> {
        if self.token.is_cancelled() {
            return Err(Error::Cancelled);
        }
        if Instant::now() >= self.deadline {
            return Err(Error::Timeout(String::new()));
        }
        Ok(())
    }

    /// The configured `Cookie` header value.
    #[must_use]
    pub fn cookies(&self) -> Option<&str> {
        self.creds
            .and_then(|c| c.cookies.as_deref())
            .filter(|c| !c.is_empty())
    }

    /// A named secret (API key, token).
    #[must_use]
    pub fn secret(&self, name: &str) -> Option<&str> {
        self.creds.and_then(|c| c.secret(name))
    }

    /// A context with the same fetcher and options but a new, shorter deadline
    /// (never later than the current one).
    #[must_use]
    pub fn with_timeout(&self, d: std::time::Duration) -> Ctx<'_> {
        let deadline = Instant::now() + d;
        Ctx {
            fetcher: self.fetcher,
            creds: self.creds,
            options: Arc::clone(&self.options),
            deadline: deadline.min(self.deadline),
            token: self.token.clone(),
            provider: self.provider.clone(),
        }
    }
}
