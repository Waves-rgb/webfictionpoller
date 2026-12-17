//! The pages: the Inbox, the gate (sign-in and first run), the atsu.moe
//! round trip and the assets. [`crate::app`] merges this router with the
//! HTTP layer's.
//!
//! One module per surface. A module that serves signed-in browsers exposes
//! `routes() -> Router<Arc<Pages>>` and is merged into `private` below,
//! under the session middleware; what has to be open to everyone (the
//! gate) exposes its routes the same way and is merged into `open`.
//!
//! A page is served to a session; the middleware that asks for one is the
//! HTTP layer's, so an unsigned browser is sent to `/login` with the same
//! rules the JSON API applies (the first-run gate included). What a page's
//! islands post comes back with the session's CSRF token.

mod admin;
mod comic;
mod discover;
mod extras;
mod gate;
mod inbox_page;
mod library;
mod reader;
mod shared;
mod sync_page;
mod work;

use std::sync::Arc;

use axum::Router;

use wf_sync::Sync;
use wf_web::WebState;

use crate::atsu::Atsu;
use crate::credentials::VaultCredentials;

/// What the page handlers need.
pub struct Pages {
    /// The HTTP layer's state: the store, the engines, the configuration.
    pub web: Arc<WebState>,
    /// The queue, for what a page asks to have done.
    pub sync: Sync,
    /// atsu.moe sync: off until a developer app is configured, which the
    /// sync page can do while the app runs.
    pub atsu: Arc<Atsu>,
    /// Provider credentials with the vault that seals passwords; the admin
    /// page writes through it and never through the store alone.
    pub credentials: Arc<VaultCredentials>,
}

impl std::fmt::Debug for Pages {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pages")
            .field("atsu", &self.atsu.is_configured())
            .finish_non_exhaustive()
    }
}

/// The pages and the assets, layered: the session middleware on what is
/// private, the policy on everything.
pub fn router(pages: &Arc<Pages>) -> Router {
    let web = Arc::clone(&pages.web);
    let open = gate::open_routes(pages).fallback(extras::not_found);
    let private = Router::new()
        .merge(inbox_page::routes())
        .merge(library::routes())
        .merge(work::routes())
        .merge(reader::routes())
        .merge(comic::routes())
        .merge(discover::routes())
        .merge(admin::routes())
        .merge(sync_page::routes())
        .merge(extras::routes())
        .layer(axum::middleware::from_fn_with_state(
            Arc::clone(&web),
            wf_web::middleware::require_auth,
        ))
        .with_state(Arc::clone(pages));
    open.merge(private)
        .merge(wf_ui::http::assets_router())
        .layer(axum::middleware::from_fn_with_state(
            web,
            wf_web::middleware::track,
        ))
        .layer(axum::middleware::from_fn(
            wf_ui::http::content_security_policy,
        ))
}
