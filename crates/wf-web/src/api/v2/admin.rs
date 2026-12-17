//! Admin endpoints: engine health, jobs, settings, users, tokens and the
//! sync-account status views.

use std::collections::HashMap;
use std::sync::Arc;

use crate::web_json::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::json;
use wf_core::Error;
use wf_core::Result as CoreResult;
use wf_core::ids::{JobId, UserId};
use wf_core::time::Timestamp;

use crate::error::code;

use crate::error::ApiError;
use crate::middleware::RequiredAuth;
use crate::state::WebState;

/// Per-engine aggregate over every enabled source (internal accumulator;
/// timestamps stay numeric until rendering).
#[derive(Debug, Clone)]
struct EngineAccumulator {
    sources: i64,
    healthy: i64,
    failing: i64,
    throttled: i64,
    last_error: Option<String>,
    last_ok_at: Option<Timestamp>,
}

/// The rendered engine health row.
#[derive(Debug, Clone, serde::Serialize)]
pub struct EngineHealth {
    /// Engine id.
    pub provider: String,
    /// Enabled sources at this engine.
    pub sources: i64,
    /// Sources whose last poll succeeded.
    pub healthy: i64,
    /// Sources currently failing.
    pub failing: i64,
    /// Sources waiting because of rate limits or blocks.
    pub throttled: i64,
    /// Last error text seen for this engine (diagnostics).
    pub last_error: Option<String>,
    /// Most recent successful poll across the engine's sources.
    pub last_ok_at: Option<String>,
}

/// `GET /api/v2/admin/engines` — per-engine health over enabled sources.
///
/// Reads every enabled source once (through the scheduler's `due` query with
/// a far-future bound — the store exposes no plain "all sources" listing).
pub async fn engines(State(state): State<Arc<WebState>>) -> Result<Response, ApiError> {
    let list = engine_list(&state).await.map_err(ApiError::from)?;
    Ok((StatusCode::OK, Json(json!({ "engines": list }))).into_response())
}

/// The per-engine aggregate used by the v2 admin route and the v1
/// provider-metrics shim.
pub(crate) async fn engine_list(state: &WebState) -> CoreResult<Vec<EngineHealth>> {
    let far_future = Timestamp::from_micros(i64::MAX);
    let sources = state.store.sources().due(far_future, 10_000).await?;
    let mut engines: HashMap<String, EngineAccumulator> = HashMap::new();
    for source in &sources {
        let entry = engines
            .entry(source.provider.clone())
            .or_insert_with(|| EngineAccumulator {
                sources: 0,
                healthy: 0,
                failing: 0,
                throttled: 0,
                last_error: None,
                last_ok_at: None,
            });
        entry.sources += 1;
        match source.health {
            wf_store::SourceHealth::Ok => entry.healthy += 1,
            wf_store::SourceHealth::RateLimited | wf_store::SourceHealth::Blocked => {
                entry.throttled += 1;
            }
            _ => entry.failing += 1,
        }
        if !source.last_error.is_empty() {
            entry.last_error = Some(source.last_error.clone());
        }
        if source
            .last_ok_at
            .is_some_and(|at| entry.last_ok_at.is_none_or(|prev| at > prev))
        {
            entry.last_ok_at = source.last_ok_at;
        }
    }
    let mut list: Vec<EngineHealth> = engines
        .into_iter()
        .map(|(provider, acc)| EngineHealth {
            provider,
            sources: acc.sources,
            healthy: acc.healthy,
            failing: acc.failing,
            throttled: acc.throttled,
            last_error: acc.last_error,
            last_ok_at: acc.last_ok_at.map(Timestamp::to_rfc3339),
        })
        .collect();
    list.sort_by(|a, b| a.provider.cmp(&b.provider));
    Ok(list)
}

/// `GET /api/v2/admin/jobs` — recent jobs through the `JobControl` port.
pub async fn jobs(
    State(state): State<Arc<WebState>>,
    Query(params): Query<JobsParams>,
) -> Result<Response, ApiError> {
    let port = state
        .ports
        .jobs
        .clone()
        .ok_or_else(|| ApiError::port_unavailable("JobControl"))?;
    let limit = params.limit.unwrap_or(50).clamp(1, 500);
    let views = port
        .list(usize::try_from(limit).unwrap_or(500))
        .await
        .map_err(ApiError::from)?;
    Ok((StatusCode::OK, Json(json!({ "jobs": views }))).into_response())
}

/// `POST /api/v2/admin/jobs/{id}/retry` — puts a job that gave up back in
/// the queue as a fresh attempt. `409` when the job is in any other state.
pub async fn retry_job(
    State(state): State<Arc<WebState>>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    let port = state
        .ports
        .jobs
        .clone()
        .ok_or_else(|| ApiError::port_unavailable("JobControl"))?;
    let job = JobId(id);
    match port.retry(job).await {
        Ok(true) => Ok((
            StatusCode::OK,
            Json(json!({ "ok": true, "job_id": id, "state": "queued" })),
        )
            .into_response()),
        Ok(false) => Err(ApiError::new(
            StatusCode::CONFLICT,
            code::CONFLICT,
            "only a job that gave up can be tried again",
            json!({ "job_id": id }),
        )),
        Err(err) => Err(ApiError::from(err)),
    }
}

/// `POST /api/v2/admin/jobs/{id}/cancel` — withdraws a job that is
/// waiting. `409` when it is running (left to finish) or finished.
pub async fn cancel_job(
    State(state): State<Arc<WebState>>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    let port = state
        .ports
        .jobs
        .clone()
        .ok_or_else(|| ApiError::port_unavailable("JobControl"))?;
    match port.cancel(JobId(id)).await {
        Ok(true) => Ok((
            StatusCode::OK,
            Json(json!({ "ok": true, "job_id": id, "state": "cancelled" })),
        )
            .into_response()),
        Ok(false) => Err(ApiError::new(
            StatusCode::CONFLICT,
            code::CONFLICT,
            "only a job that is waiting can be withdrawn",
            json!({ "job_id": id }),
        )),
        Err(err) => Err(ApiError::from(err)),
    }
}

/// Job list parameters.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct JobsParams {
    /// Maximum rows (1..=500, default 50).
    pub limit: Option<i64>,
}

/// `GET /api/v2/admin/settings` — every settings row.
pub async fn settings(State(state): State<Arc<WebState>>) -> Result<Response, ApiError> {
    let rows = state
        .store
        .settings()
        .list()
        .await
        .map_err(ApiError::from)?;
    let map: serde_json::Map<String, serde_json::Value> = rows
        .into_iter()
        .map(|(key, value)| (key, serde_json::Value::from(value)))
        .collect();
    Ok((StatusCode::OK, Json(json!({ "settings": map }))).into_response())
}

/// Body of `PUT /api/v2/admin/settings`.
#[derive(Debug, Clone, Deserialize)]
pub struct PutSettingBody {
    /// Setting key.
    pub key: String,
    /// Setting value.
    pub value: String,
}

/// `PUT /api/v2/admin/settings` — writes one setting.
pub async fn put_setting(
    State(state): State<Arc<WebState>>,
    Json(body): Json<PutSettingBody>,
) -> Result<Response, ApiError> {
    if body.key.is_empty() || body.key.len() > 256 {
        return Err(ApiError::invalid_input("setting key must be 1..256 bytes"));
    }
    state
        .store
        .settings()
        .set(&body.key, &body.value)
        .await
        .map_err(ApiError::from)?;
    Ok((StatusCode::OK, Json(json!({ "ok": true }))).into_response())
}

/// `DELETE /api/v2/admin/settings/{key}`.
pub async fn delete_setting(
    State(state): State<Arc<WebState>>,
    Path(key): Path<String>,
) -> Result<Response, ApiError> {
    let existed = state
        .store
        .settings()
        .delete(&key)
        .await
        .map_err(ApiError::from)?;
    if !existed {
        return Err(ApiError::from(Error::NotFound(format!("setting {key}"))));
    }
    Ok((StatusCode::OK, Json(json!({ "ok": true }))).into_response())
}

/// `GET /api/v2/admin/users` — every account (never hashes), oldest first.
pub async fn users(
    State(state): State<Arc<WebState>>,
    auth: RequiredAuth,
) -> Result<Response, ApiError> {
    let listed = state.store.users().list().await.map_err(ApiError::from)?;
    // The caller is one of them; a user deleted meanwhile still gets an
    // answer about the accounts that exist.
    if !listed.iter().any(|user| user.id == auth.0.user_id()) {
        tracing::debug!("an account listing was read by a user that is gone");
    }
    Ok((
        StatusCode::OK,
        Json(json!({
            "users": listed.iter().map(crate::dto::UserDto::from_row).collect::<Vec<_>>(),
            "me": auth.0.user_id().0,
            "total": listed.len(),
        })),
    )
        .into_response())
}

/// Body of `POST /api/v2/admin/users`.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct CreateUserBody {
    /// Account name (1..=64 characters; letters, digits, `-`, `_`, `.`).
    pub username: String,
    /// Initial password (at least 8 characters).
    pub password: String,
}

/// `POST /api/v2/admin/users` — creates an account. `409` when the name is
/// taken; a race on the name is caught by the store and answered the same.
pub async fn create_user(
    State(state): State<Arc<WebState>>,
    Json(body): Json<CreateUserBody>,
) -> Result<Response, ApiError> {
    let username = body.username.trim();
    if username.is_empty()
        || username.len() > 64
        || !username
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(ApiError::invalid_input(
            "username must be 1..64 characters: letters, digits, `-`, `_`, `.`",
        ));
    }
    if body.password.len() < 8 {
        return Err(ApiError::invalid_input(
            "password must be at least 8 characters",
        ));
    }
    if state
        .store
        .users()
        .by_name(username)
        .await
        .map_err(ApiError::from)?
        .is_some()
    {
        return Err(ApiError::conflict("that username is taken"));
    }
    let hash = crate::auth::password::hash_password(&body.password).map_err(ApiError::from)?;
    let id = state
        .store
        .users()
        .create(
            &wf_store::NewUser {
                username: username.to_owned(),
                password_hash: hash,
            },
            Timestamp::now(),
        )
        .await
        .map_err(|err| {
            // Two requests racing on one name: the unique index decides.
            if err.to_string().to_lowercase().contains("unique") {
                ApiError::conflict("that username is taken")
            } else {
                ApiError::from(err)
            }
        })?;
    state.mark_users_exist();
    let user = state
        .store
        .users()
        .get(id)
        .await
        .map_err(ApiError::from)?
        .ok_or_else(|| ApiError::from(Error::NotFound("user".to_owned())))?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "user": crate::dto::UserDto::from_row(&user) })),
    )
        .into_response())
}

/// `GET /api/v2/tokens` — the caller's active API tokens (never hashes).
pub async fn list_tokens(
    State(state): State<Arc<WebState>>,
    auth: RequiredAuth,
) -> Result<Response, ApiError> {
    let rows = state
        .store
        .tokens()
        .list_for_user(auth.0.user_id())
        .await
        .map_err(ApiError::from)?;
    Ok((
        StatusCode::OK,
        Json(json!({
            "tokens": rows.iter().map(crate::dto::TokenDto::from_row).collect::<Vec<_>>(),
        })),
    )
        .into_response())
}

/// Body of `POST /api/v2/tokens`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct IssueTokenBody {
    /// Display label.
    #[serde(default)]
    pub label: String,
    /// Device id for client identification.
    #[serde(default)]
    pub device_id: String,
}

/// `POST /api/v2/tokens` — issues a bearer token; the plaintext is returned
/// exactly once.
pub async fn issue_token(
    State(state): State<Arc<WebState>>,
    auth: RequiredAuth,
    Json(body): Json<IssueTokenBody>,
) -> Result<Response, ApiError> {
    let (plaintext, id) = crate::auth::token::issue(
        &state.store,
        auth.0.user_id(),
        &body.label,
        &body.device_id,
        &state.config,
        Timestamp::now(),
    )
    .await
    .map_err(ApiError::from)?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "id": id,
            "token": plaintext,
            "note": "store it now; it is never shown again",
        })),
    )
        .into_response())
}

/// `DELETE /api/v2/tokens/{id}` — revokes an own token; foreign or unknown
/// ids answer `404` (indistinguishable).
pub async fn revoke_token(
    State(state): State<Arc<WebState>>,
    auth: RequiredAuth,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    let user_id: UserId = auth.0.user_id();
    let revoked = crate::auth::token::revoke_own(&state.store, user_id, id, Timestamp::now())
        .await
        .map_err(ApiError::from)?;
    if !revoked {
        return Err(ApiError::from(Error::NotFound(format!("token {id}"))));
    }
    Ok((StatusCode::OK, Json(json!({ "ok": true }))).into_response())
}

/// `POST /api/v2/tokens/{id}/restore` — takes a revocation back, for a
/// token revoked by mistake. The row was kept; the token itself works again
/// for whoever still holds it. `404` for an active, foreign or unknown id.
pub async fn restore_token(
    State(state): State<Arc<WebState>>,
    auth: RequiredAuth,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    let user_id = auth.0.user_id();
    let restored = state
        .store
        .tokens()
        .restore(id, user_id)
        .await
        .map_err(ApiError::from)?;
    if !restored {
        return Err(ApiError::not_found(format!("revoked token {id}")));
    }
    tracing::info!(user = user_id.0, token = id, "a revoked token was restored");
    Ok((StatusCode::OK, Json(json!({ "ok": true, "id": id }))).into_response())
}

/// `GET /api/v2/sync/accounts` — connected external accounts (no secrets).
pub async fn sync_accounts(State(state): State<Arc<WebState>>) -> Result<Response, ApiError> {
    let accounts = state
        .store
        .sync()
        .accounts()
        .await
        .map_err(ApiError::from)?;
    Ok((
        StatusCode::OK,
        Json(json!({
            "accounts": accounts.iter().map(crate::dto::SyncAccountDto::from_row).collect::<Vec<_>>(),
        })),
    )
        .into_response())
}

/// `GET /api/v2/sync/accounts/{id}`.
pub async fn sync_account(
    State(state): State<Arc<WebState>>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    let account = state
        .store
        .sync()
        .account_get(id)
        .await
        .map_err(ApiError::from)?
        .ok_or_else(|| ApiError::from(Error::NotFound(format!("sync account {id}"))))?;
    Ok((
        StatusCode::OK,
        Json(json!({ "account": crate::dto::SyncAccountDto::from_row(&account) })),
    )
        .into_response())
}
