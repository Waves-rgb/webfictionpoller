//! `/api/v2` — the versioned JSON API.
//!
//! Conventions:
//! - every error is `{"error": {"code", "message", "details"}}`;
//! - paginated lists are keyset-paginated: requests take `cursor` +
//!   `limit`, responses carry `items`, `next_cursor` and `has_more`;
//! - GET responses carry a strong `ETag` derived from the store's
//!   `data_version` scopes; a matching `If-None-Match` yields `304` with no
//!   body;
//! - mutations bump the scopes they touch (`library`, `inbox`,
//!   `work:{id}`), so a subsequent read revalidates correctly;
//! - cookie-authenticated mutations require CSRF double-submit
//!   (`X-CSRF-Token`); bearer requests are exempt;
//! - JSON routes carry the body limit and request timeout; the SSE routes
//!   (`/events`, `/search`) are long-lived and are layered without them.

pub mod admin;
pub mod auth_routes;
pub mod chapters;
pub mod dropped;
pub mod interchange;
pub mod library;
pub mod sources;
pub mod sse;
pub mod track;
pub mod works;

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use tower_http::limit::RequestBodyLimitLayer;
use tower_http::timeout::TimeoutLayer;

use crate::state::WebState;

/// Assembles `/api/v2`: the JSON routes (timeout, body limit, auth + CSRF),
/// the SSE routes (auth only — they are long-lived) and the open auth
/// routes (setup, login).
pub fn router(state: &Arc<WebState>) -> Router<Arc<WebState>> {
    Router::new().nest(
        "/api/v2",
        Router::new()
            .merge(json_routes(state))
            .merge(sse_routes(state))
            .merge(open_routes(state)),
    )
}

/// The long-lived SSE streams: auth middleware, but no timeout or body
/// limit (a stream that outlives thirty seconds must not be cut).
fn sse_routes(state: &Arc<WebState>) -> Router<Arc<WebState>> {
    Router::new()
        .route("/events", axum::routing::get(sse::events))
        .route("/search", axum::routing::get(sse::search))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::middleware::require_auth,
        ))
}

/// The public (pre-setup, pre-login) routes share the body limit.
fn open_routes(state: &Arc<WebState>) -> Router<Arc<WebState>> {
    Router::new()
        .route("/setup", axum::routing::post(auth_routes::setup))
        .route("/auth/login", axum::routing::post(auth_routes::login))
        .layer(RequestBodyLimitLayer::new(state.config.max_body_bytes))
}

/// Everything else: bounded bodies and bounded time, behind the auth
/// middleware (setup gate, session/bearer, CSRF double-submit).
#[allow(clippy::too_many_lines)] // one route per line is the point
fn json_routes(state: &Arc<WebState>) -> Router<Arc<WebState>> {
    let auth = axum::middleware::from_fn_with_state(state.clone(), crate::middleware::require_auth);
    Router::new()
        .route("/auth/me", axum::routing::get(auth_routes::me))
        .route("/auth/logout", axum::routing::post(auth_routes::logout))
        .route("/auth/password", axum::routing::post(auth_routes::password))
        .route(
            "/library",
            axum::routing::get(library::list).post(track::track),
        )
        .route("/library/totals", axum::routing::get(library::totals))
        .route("/poll", axum::routing::post(track::poll_all))
        .route("/jobs/{id}", axum::routing::get(track::job))
        .route(
            "/works/{id}",
            axum::routing::get(works::aggregate).delete(track::remove),
        )
        .route("/works/{id}/archive", axum::routing::post(track::archive))
        .route("/works/{id}/chapters", axum::routing::get(works::chapters))
        .route(
            "/works/{id}/sources",
            axum::routing::get(works::list_sources),
        )
        .route(
            "/works/{id}/sources",
            axum::routing::post(works::add_source),
        )
        .route(
            "/works/{id}/status",
            axum::routing::post(library::set_status),
        )
        .route(
            "/works/{id}/rating",
            axum::routing::post(library::set_rating),
        )
        .route("/works/{id}/notes", axum::routing::post(library::set_notes))
        .route(
            "/works/{id}/pinned",
            axum::routing::post(library::set_pinned),
        )
        .route(
            "/works/{id}/archive-policy",
            axum::routing::post(library::set_archive_policy),
        )
        .route("/works/{id}/drop", axum::routing::post(dropped::drop))
        .route("/works/{id}/restore", axum::routing::post(dropped::restore))
        .route(
            "/works/{id}/read-through",
            axum::routing::post(works::read_through),
        )
        .route("/inbox", axum::routing::get(library::inbox))
        .route("/chapters/{id}", axum::routing::get(chapters::get))
        .route(
            "/chapters/{id}/content",
            axum::routing::get(chapters::content),
        )
        .route(
            "/chapters/{id}/cache",
            axum::routing::post(chapters::push_cache),
        )
        .route(
            "/chapters/{id}/read",
            axum::routing::post(chapters::mark_read),
        )
        .route(
            "/chapters/{id}/unread",
            axum::routing::post(chapters::mark_unread),
        )
        .route(
            "/chapters/{id}/progress",
            axum::routing::post(chapters::set_progress),
        )
        .route(
            "/chapters/{id}/pages",
            axum::routing::get(chapters::page_manifest),
        )
        .route(
            "/chapters/{id}/pages/{index}",
            axum::routing::get(chapters::page_image),
        )
        .route(
            "/sources/{id}",
            axum::routing::patch(sources::update).delete(sources::remove),
        )
        .route("/sources", axum::routing::get(sources::list))
        .route("/sources/{id}/enable", axum::routing::post(sources::enable))
        .route(
            "/sources/{id}/disable",
            axum::routing::post(sources::disable),
        )
        .route(
            "/sources/{id}/check-now",
            axum::routing::post(sources::check_now),
        )
        .route(
            "/sources/{id}/promote",
            axum::routing::post(sources::promote),
        )
        .route("/sync/accounts", axum::routing::get(admin::sync_accounts))
        .route(
            "/sync/accounts/{id}",
            axum::routing::get(admin::sync_account),
        )
        .route("/admin/engines", axum::routing::get(admin::engines))
        .route("/admin/jobs", axum::routing::get(admin::jobs))
        .route(
            "/admin/jobs/{id}/retry",
            axum::routing::post(admin::retry_job),
        )
        .route(
            "/admin/jobs/{id}/cancel",
            axum::routing::post(admin::cancel_job),
        )
        .route("/admin/settings", axum::routing::get(admin::settings))
        .route("/admin/settings", axum::routing::put(admin::put_setting))
        .route(
            "/admin/settings/{key}",
            axum::routing::delete(admin::delete_setting),
        )
        .route(
            "/admin/users",
            axum::routing::get(admin::users).post(admin::create_user),
        )
        .route("/tokens", axum::routing::get(admin::list_tokens))
        .route("/tokens", axum::routing::post(admin::issue_token))
        .route("/tokens/{id}", axum::routing::delete(admin::revoke_token))
        .route(
            "/tokens/{id}/restore",
            axum::routing::post(admin::restore_token),
        )
        .route("/export/opml", axum::routing::get(interchange::export_opml))
        .route(
            "/import/opml",
            axum::routing::post(interchange::import_opml),
        )
        .route(
            "/export/backup",
            axum::routing::get(interchange::export_backup),
        )
        .route(
            "/import/backup",
            axum::routing::post(interchange::import_backup),
        )
        .layer(RequestBodyLimitLayer::new(state.config.max_body_bytes))
        .layer(TimeoutLayer::with_status_code(
            axum::http::StatusCode::GATEWAY_TIMEOUT,
            Duration::from_secs(state.config.request_timeout.as_secs().max(1)),
        ))
        .layer(auth)
}
