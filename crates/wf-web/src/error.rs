//! API errors: every failure becomes one consistent JSON body
//! `{"error": {"code", "message", "details"}}`.

use axum::Json;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use wf_core::Error as CoreError;

/// Machine-readable error codes.
pub mod code {
    /// Input failed validation.
    pub const INVALID_INPUT: &str = "invalid_input";
    /// No credentials or an invalid session/token.
    pub const UNAUTHENTICATED: &str = "unauthenticated";
    /// The action needs more privileges than the caller has.
    pub const FORBIDDEN: &str = "forbidden";
    /// CSRF token missing or wrong on a cookie-authenticated mutation.
    pub const CSRF: &str = "csrf_mismatch";
    /// The instance has no users yet; setup must run first.
    pub const SETUP_REQUIRED: &str = "setup_required";
    /// The resource does not exist.
    pub const NOT_FOUND: &str = "not_found";
    /// The resource was removed.
    pub const GONE: &str = "gone";
    /// Conflicting state (duplicate, last source, ...).
    pub const CONFLICT: &str = "conflict";
    /// Slow down (login throttle or upstream rate limit).
    pub const RATE_LIMITED: &str = "rate_limited";
    /// The request was not sent: this server's own pacing or protection
    /// refused it. Nothing failed upstream; ask again after the wait.
    pub const NOT_ATTEMPTED: &str = "not_attempted";
    /// The store has no representation for this request.
    pub const NOT_REPRESENTABLE: &str = "not_representable";
    /// A port or adapter needed by the route is not wired.
    pub const PORT_UNAVAILABLE: &str = "port_unavailable";
    /// Storage failure.
    pub const STORAGE: &str = "storage_error";
    /// A deadline passed.
    pub const TIMEOUT: &str = "timeout";
    /// The request was cancelled.
    pub const CANCELLED: &str = "cancelled";
    /// Upstream fetch failed.
    pub const UPSTREAM: &str = "upstream_error";
    /// Anything else.
    pub const INTERNAL: &str = "internal_error";
}

/// The body of an error response.
#[derive(Debug, Clone, PartialEq)]
pub struct ApiError {
    /// HTTP status to answer with.
    pub status: StatusCode,
    /// Machine-readable code (see [`code`]).
    pub code: &'static str,
    /// Human-readable message (safe to show; never contains secrets).
    pub message: String,
    /// Optional structured details.
    pub details: Value,
}

impl ApiError {
    /// Builds an error.
    pub fn new(
        status: StatusCode,
        code: &'static str,
        message: impl Into<String>,
        details: Value,
    ) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            details,
        }
    }

    /// `400` invalid input.
    pub fn invalid_input(message: impl Into<String>) -> Self {
        Self::new(
            StatusCode::BAD_REQUEST,
            code::INVALID_INPUT,
            message,
            Value::Null,
        )
    }

    /// `400` invalid input with details.
    pub fn invalid_input_with(message: impl Into<String>, details: Value) -> Self {
        Self::new(
            StatusCode::BAD_REQUEST,
            code::INVALID_INPUT,
            message,
            details,
        )
    }

    /// `401` not authenticated (no/wrong credentials).
    pub fn unauthenticated(message: impl Into<String>) -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            code::UNAUTHENTICATED,
            message,
            Value::Null,
        )
    }

    /// `401` with `setup_required`: the instance has no users yet.
    pub fn setup_required() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            code::SETUP_REQUIRED,
            "no user exists yet; complete setup first",
            Value::Null,
        )
    }

    /// `403` insufficient privileges.
    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, code::FORBIDDEN, message, Value::Null)
    }

    /// `403` CSRF mismatch on a cookie-authenticated mutation.
    pub fn csrf() -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            code::CSRF,
            "missing or wrong CSRF token",
            Value::Null,
        )
    }

    /// `404`.
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, code::NOT_FOUND, message, Value::Null)
    }

    /// `409` conflicting state.
    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, code::CONFLICT, message, Value::Null)
    }

    /// `429` with `Retry-After` seconds.
    pub fn rate_limited(message: impl Into<String>, retry_after_secs: i64) -> Self {
        Self::new(
            StatusCode::TOO_MANY_REQUESTS,
            code::RATE_LIMITED,
            message,
            json!({ "retry_after_seconds": retry_after_secs.max(0) }),
        )
    }

    /// `501`: the current store cannot represent this request.
    pub fn not_representable(message: impl Into<String>) -> Self {
        Self::new(
            StatusCode::NOT_IMPLEMENTED,
            code::NOT_REPRESENTABLE,
            message,
            Value::Null,
        )
    }

    /// `503`: a port needed by the route is not wired into `WebState`.
    pub fn port_unavailable(port: &str) -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            code::PORT_UNAVAILABLE,
            format!("the `{port}` adapter is not wired into this instance"),
            json!({ "port": port }),
        )
    }

    /// Renders the JSON body.
    #[must_use]
    pub fn to_body(&self) -> Value {
        json!({
            "error": {
                "code": self.code,
                "message": self.message,
                "details": self.details,
            }
        })
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = self.status;
        let mut res = (status, Json(self.to_body())).into_response();
        // Rate-limit responses carry a plain Retry-After alongside the body.
        if status == StatusCode::TOO_MANY_REQUESTS
            && let Some(secs) = self
                .details
                .get("retry_after_seconds")
                .and_then(Value::as_i64)
            && let Ok(value) = header::HeaderValue::from_str(&secs.to_string())
        {
            res.headers_mut().insert(header::RETRY_AFTER, value);
        }
        res
    }
}

impl From<CoreError> for ApiError {
    fn from(err: CoreError) -> Self {
        let status = match &err {
            CoreError::NotFound(_) => StatusCode::NOT_FOUND,
            CoreError::Gone(_) => StatusCode::GONE,
            CoreError::InvalidInput(_) | CoreError::Parse(_) => StatusCode::BAD_REQUEST,
            CoreError::Unauthenticated(_) => StatusCode::UNAUTHORIZED,
            CoreError::Restricted(_) | CoreError::Blocked(_) => StatusCode::FORBIDDEN,
            CoreError::RateLimited { .. } | CoreError::Deferred { .. } => {
                StatusCode::TOO_MANY_REQUESTS
            }
            CoreError::Timeout(_) => StatusCode::GATEWAY_TIMEOUT,
            CoreError::Cancelled => {
                StatusCode::from_u16(499).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
            }
            CoreError::Storage(_) => StatusCode::INTERNAL_SERVER_ERROR,
            CoreError::Io(_)
            | CoreError::Network(_)
            | CoreError::Status { .. }
            | CoreError::UnexpectedContent { .. } => StatusCode::BAD_GATEWAY,
            CoreError::Other(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        let code = match &err {
            CoreError::NotFound(_) => code::NOT_FOUND,
            CoreError::Gone(_) => code::GONE,
            CoreError::InvalidInput(_) | CoreError::Parse(_) => code::INVALID_INPUT,
            CoreError::Unauthenticated(_) => code::UNAUTHENTICATED,
            CoreError::Restricted(_) | CoreError::Blocked(_) => code::FORBIDDEN,
            CoreError::RateLimited { .. } => code::RATE_LIMITED,
            CoreError::Deferred { .. } => code::NOT_ATTEMPTED,
            CoreError::Timeout(_) => code::TIMEOUT,
            CoreError::Cancelled => code::CANCELLED,
            CoreError::Storage(_) => code::STORAGE,
            CoreError::Io(_)
            | CoreError::Network(_)
            | CoreError::Status { .. }
            | CoreError::UnexpectedContent { .. } => code::UPSTREAM,
            CoreError::Other(_) => code::INTERNAL,
        };
        // RateLimited and Deferred carry the suggested wait in the details.
        let details = match &err {
            CoreError::RateLimited { retry_after } | CoreError::Deferred { retry_after, .. } => {
                json!({
                    "retry_after_seconds": retry_after
                        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX)),
                })
            }
            _ => Value::Null,
        };
        let message = err.to_string();
        Self {
            status,
            code,
            message,
            details,
        }
    }
}

impl From<serde_json::Error> for ApiError {
    fn from(e: serde_json::Error) -> Self {
        Self::invalid_input(format!("bad JSON body: {e}"))
    }
}

/// Result alias for handlers.
pub type ApiResult<T> = Result<T, ApiError>;
