//! The HTTP layer of webfictionpoller: `/api/v2` JSON API, the `/api/v1`
//! compatibility shim, authentication, Server-Sent Events, OPDS 1.2, OPML,
//! JSON backups and operations endpoints (`/healthz`, `/readyz`, `/metrics`).
//!
//! This crate is a **library**: the `wf-app` binary opens a listener, calls
//! [`serve`] (or merges this [`router`] into a larger one that also serves the
//! pages built by `wf-ui`), and provides the implementations of the
//! [ports](ports) that would otherwise come from `wf-sync` and `wf-search`.
//!
//! Layout:
//! - [`WebState`] — shared handler state: the [`wf_store::Store`], the blob
//!   store, [`WebConfig`] and the [`Ports`].
//! - [`router`] — the complete axum [`Router`]: v2 API, v1 shim, OPDS, ops.
//! - [`serve`] — accept loop that sets `TCP_NODELAY` on every accepted socket
//!   before handing it to hyper/axum (without it, keep-alive connections
//!   stall ~41 ms on multi-write responses) and shuts down gracefully.
//! - [`error::ApiError`] — every failure as
//!   `{"error": {"code", "message", "details"}}`.
//! - [`ports`] — the four object-safe ports (`EventStream`, `JobControl`,
//!   `Search`, `ContentOnDemand`) that decouple this crate from `wf-sync`,
//!   `wf-search` and the fetch pipeline. Tests use fakes; the app crate
//!   writes the adapters.
//! - [`auth`] — argon2id passwords with transparent legacy-bcrypt upgrade,
//!   DB-backed sessions, CSRF double-submit, SHA-256 bearer tokens with
//!   legacy-bcrypt upgrade, login throttling, first-run setup guard.
//! - [`api::v2`], [`api::v1`] — the two JSON surfaces (the v1 shim documents
//!   every route in its module docs).
//! - [`opds`] — OPDS 1.2 navigation/acquisition feeds with EPUB and CBZ
//!   acquisition links, Basic or bearer authenticated.
//! - [`opml`], [`backup`] — OPML 2.0 interchange and the versioned JSON
//!   backup.
//! - [`metrics`] — hand-rolled Prometheus text registry (request counters,
//!   latency histogram, in-flight gauge, SSE connections).
//!
//! Tests never touch the network: the router is driven in-process through
//! `tower::ServiceExt::oneshot` against a temporary SQLite store.

// Tests may assert freely; library code returns `wf_core::Error`.
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod api;
pub mod auth;
pub mod backup;
pub mod config;
pub mod dto;
pub mod error;
pub mod interchange;
pub mod metrics;
pub mod middleware;
pub mod opds;
pub mod opml;
pub mod ports;
pub mod serve;
pub mod state;
pub mod store_ext;
pub mod util;

pub use config::{AuthRedirects, WebConfig};
pub use error::ApiError;
pub use metrics::Metrics;
pub use ports::{ContentOnDemand, EventStream, JobControl, Ports, Search};
pub use serve::serve;
pub use state::WebState;

use std::sync::Arc;

use axum::Router;

/// Builds the complete HTTP surface of this crate: `/api/v2`, `/api/v1`,
/// `/opds`, `/img`, `/healthz`, `/readyz` and `/metrics`.
///
/// The app crate merges its own page router (from `wf-ui`) on top:
/// `router(state).merge(ui_router)`. Errors are always
/// `{"error": {"code", "message", "details"}}` JSON.
///
/// Layers (applied only where they make sense):
/// - request-body limit and per-request timeout on the JSON API (never on the
///   SSE routes, which are long-lived);
/// - `nosniff` and `referrer-policy` headers everywhere;
/// - a metrics middleware (route counts, latency histogram, in-flight gauge).
pub fn router(state: &Arc<WebState>) -> Router {
    state.http_router()
}

/// Assembles the router tree (called once from [`WebState::build`]).
pub(crate) fn build_router(state: Arc<WebState>) -> Router {
    // Metrics + security headers wrap every route (axum applies Router
    // layers per matched route, so `MatchedPath` is available to them).
    Router::new()
        .route("/healthz", axum::routing::get(api::health::healthz))
        .route("/readyz", axum::routing::get(api::health::readyz))
        .route("/metrics", axum::routing::get(api::health::metrics))
        .nest("/opds", opds::router(&state))
        .nest("/img", api::images::router(&state))
        .merge(api::v2::router(&state))
        .merge(api::v1::router(&state))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            middleware::track,
        ))
        .layer(middleware::security_headers())
        .with_state(state)
}
