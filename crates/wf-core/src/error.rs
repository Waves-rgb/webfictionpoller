//! The error type used across the domain.

use std::time::Duration;

use thiserror::Error;

/// Convenience alias.
pub type Result<T> = std::result::Result<T, Error>;

/// Every failure the domain reports. Variants are chosen so that callers can
/// decide on retry, back-off, escalation or user action without string matching.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum Error {
    /// Transport-level failure (connect, reset, DNS, TLS).
    #[error("network error: {0}")]
    Network(String),

    /// A deadline passed.
    #[error("timed out{0}")]
    Timeout(String),

    /// The host asked us to slow down.
    #[error("rate limited{}", retry_after.map(|d| format!(" (retry after {d:?})")).unwrap_or_default())]
    RateLimited {
        /// What the server suggested, when it did.
        retry_after: Option<Duration>,
    },

    /// The request was not sent. This instance's own pacing or protection
    /// refused it — an empty rate bucket, a pause an earlier `Retry-After`
    /// left, an open circuit breaker, a solver busy with another request — so
    /// nothing was learned about the site. It is not a failure of the
    /// resource: nothing about the resource changes, and the work comes back
    /// when [`retry_after`](Self::Deferred::retry_after) has passed.
    #[error("not attempted: {reason}{}", retry_after.map(|d| format!(" (retry after {d:?})")).unwrap_or_default())]
    Deferred {
        /// Which of this instance's own rules refused.
        reason: String,
        /// How long until it would let the request through, when known.
        retry_after: Option<Duration>,
    },

    /// An anti-bot challenge (for example a Cloudflare managed challenge).
    #[error("blocked by anti-bot protection: {0}")]
    Blocked(String),

    /// The site requires an account or cookies for this resource.
    #[error("restricted, login or cookies required: {0}")]
    Restricted(String),

    /// Credentials were supplied but rejected or missing.
    #[error("authentication failed: {0}")]
    Unauthenticated(String),

    /// The resource does not exist.
    #[error("not found: {0}")]
    NotFound(String),

    /// The resource was removed.
    #[error("gone: {0}")]
    Gone(String),

    /// Any other non-success status.
    #[error("HTTP {status} from {url}")]
    Status {
        /// The HTTP status code.
        status: u16,
        /// The URL that was requested.
        url: String,
    },

    /// The request succeeded but the body is not what the engine expects.
    #[error("unexpected content from {url}: {reason}")]
    UnexpectedContent {
        /// The URL that was requested.
        url: String,
        /// What was wrong.
        reason: String,
    },

    /// A response could not be parsed.
    #[error("parse error: {0}")]
    Parse(String),

    /// A caller passed something invalid.
    #[error("invalid input: {0}")]
    InvalidInput(String),

    /// The database or blob store failed.
    #[error("storage error: {0}")]
    Storage(String),

    /// Filesystem failure.
    #[error("i/o error: {0}")]
    Io(String),

    /// The operation was cancelled (shutdown or superseded).
    #[error("cancelled")]
    Cancelled,

    /// Anything else.
    #[error("{0}")]
    Other(String),
}

/// Coarse grouping used for metrics, health display and back-off policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorClass {
    /// Worth retrying soon.
    Transient,
    /// Retrying the same request will not help.
    Permanent,
    /// Needs credentials.
    Auth,
    /// Needs to wait.
    Throttled,
    /// Needs a different client tier or a browser.
    Blocked,
    /// Not an error: the work was interrupted.
    Cancelled,
}

impl Error {
    /// `true` when a later retry of the same request can reasonably succeed.
    #[must_use]
    pub fn is_transient(&self) -> bool {
        matches!(
            self,
            Self::Network(_)
                | Self::Timeout(_)
                | Self::RateLimited { .. }
                | Self::Deferred { .. }
                | Self::Io(_)
        ) || matches!(self, Self::Status { status, .. } if *status >= 500)
    }

    #[must_use]
    pub fn class(&self) -> ErrorClass {
        if let Self::Status { status, .. } = self
            && *status >= 500
        {
            return ErrorClass::Transient;
        }
        match self {
            Self::Network(_) | Self::Timeout(_) | Self::Io(_) | Self::Storage(_) => {
                ErrorClass::Transient
            }
            Self::RateLimited { .. } | Self::Deferred { .. } => ErrorClass::Throttled,
            Self::Blocked(_) => ErrorClass::Blocked,
            Self::Unauthenticated(_) | Self::Restricted(_) => ErrorClass::Auth,
            Self::Cancelled => ErrorClass::Cancelled,
            Self::NotFound(_)
            | Self::Gone(_)
            | Self::Status { .. }
            | Self::UnexpectedContent { .. }
            | Self::Parse(_)
            | Self::InvalidInput(_)
            | Self::Other(_) => ErrorClass::Permanent,
        }
    }

    /// Builds the storage variant.
    #[must_use]
    pub fn storage(msg: impl Into<String>) -> Self {
        Self::Storage(msg.into())
    }

    /// Builds the parse variant.
    #[must_use]
    pub fn parse(msg: impl Into<String>) -> Self {
        Self::Parse(msg.into())
    }

    /// Builds the invalid-input variant.
    #[must_use]
    pub fn invalid(msg: impl Into<String>) -> Self {
        Self::InvalidInput(msg.into())
    }

    /// `Some(delay)` when the error carries a wait: the server's suggestion,
    /// or the time until this instance's own pacing lets a request through.
    #[must_use]
    pub fn retry_after(&self) -> Option<Duration> {
        match self {
            Self::RateLimited { retry_after } | Self::Deferred { retry_after, .. } => *retry_after,
            _ => None,
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        if e.kind() == std::io::ErrorKind::TimedOut {
            Self::Timeout(format!(": {e}"))
        } else {
            Self::Io(e.to_string())
        }
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Self::Parse(e.to_string())
    }
}

impl From<url::ParseError> for Error {
    fn from(e: url::ParseError) -> Self {
        Self::InvalidInput(format!("bad URL: {e}"))
    }
}

impl From<http::header::InvalidHeaderName> for Error {
    fn from(e: http::header::InvalidHeaderName) -> Self {
        Self::InvalidInput(format!("bad header name: {e}"))
    }
}

impl From<http::header::InvalidHeaderValue> for Error {
    fn from(e: http::header::InvalidHeaderValue) -> Self {
        Self::InvalidInput(format!("bad header value: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classification() {
        assert!(Error::Network("reset".into()).is_transient());
        assert!(
            Error::Status {
                status: 503,
                url: String::new()
            }
            .is_transient()
        );
        assert!(
            !Error::Status {
                status: 403,
                url: String::new()
            }
            .is_transient()
        );
        assert_eq!(Error::Blocked("cf".into()).class(), ErrorClass::Blocked);
        assert_eq!(
            Error::RateLimited {
                retry_after: Some(Duration::from_secs(120))
            }
            .class(),
            ErrorClass::Throttled
        );
        assert_eq!(
            Error::RateLimited {
                retry_after: Some(Duration::from_secs(120))
            }
            .retry_after(),
            Some(Duration::from_secs(120))
        );
        assert!(matches!(
            Error::from(std::io::Error::from(std::io::ErrorKind::TimedOut)),
            Error::Timeout(_)
        ));
    }

    #[test]
    fn deferred_is_throttled_and_names_no_resource_failure() {
        let err = Error::Deferred {
            reason: "host rate bucket empty".into(),
            retry_after: Some(Duration::from_secs(3)),
        };
        assert_eq!(err.class(), ErrorClass::Throttled);
        assert!(err.is_transient());
        assert_eq!(err.retry_after(), Some(Duration::from_secs(3)));
        assert_eq!(
            err.to_string(),
            "not attempted: host rate bucket empty (retry after 3s)"
        );
        // Without a wait it still says what refused.
        let bare = Error::Deferred {
            reason: "the solver is busy with another request".into(),
            retry_after: None,
        };
        assert_eq!(err.class(), bare.class());
        assert_eq!(
            bare.to_string(),
            "not attempted: the solver is busy with another request"
        );
    }
}
