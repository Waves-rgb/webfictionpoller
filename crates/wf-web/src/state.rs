//! Shared handler state and the router assembly.

use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::Router;
use wf_content::blob::BlobStore;
use wf_store::Store;

use crate::auth::AuthGuards;
use crate::config::WebConfig;
use crate::metrics::Metrics;
use crate::ports::Ports;

/// Everything a handler needs: the store, the blob store, configuration,
/// the optional ports, the metrics registry and derived cached values.
///
/// Handlers receive `State<Arc<WebState>>`; the assembled HTTP surface is
/// available through [`WebState::http_router`] (or [`crate::router`]).
pub struct WebState {
    /// The storage facade (SQLite or Postgres).
    pub store: Store,
    /// Content-addressed blob store (chapter content, images, bundles).
    pub blobs: Arc<BlobStore>,
    /// Runtime configuration.
    pub config: WebConfig,
    /// The optional `wf-sync` / `wf-search` adapters.
    pub ports: Ports,
    /// The loaded site engines: the authority on which engine owns a URL
    /// and where a work lives canonically. Empty until the app installs
    /// the real one; nothing is recognised by a table of this crate's own.
    pub registry: Arc<wf_engine::Registry>,
    /// Prometheus registry.
    pub metrics: Arc<Metrics>,
    /// When this instance started (for `/api/v1/meta` and uptime).
    pub started_at: wf_core::time::Timestamp,
    /// What a bad credential may cost, and how often: login throttling,
    /// the legacy-token gate, remembered Basic credentials.
    pub auth: AuthGuards,
    /// Cached `users.count() > 0` — the first-run gate. Refreshed by setup
    /// and login; avoids a query on every request.
    users_exist: AtomicBool,
    /// The assembled router; set once by [`WebState::build`].
    router: OnceLock<Router>,
}

impl WebState {
    /// Builds the state and the router. Reads `users.count()` once to seed
    /// the first-run gate.
    pub async fn build(
        store: Store,
        blobs: Arc<BlobStore>,
        config: WebConfig,
        ports: Ports,
    ) -> wf_core::Result<Arc<Self>> {
        Self::build_with(
            store,
            blobs,
            config,
            ports,
            Arc::new(wf_engine::Registry::empty()),
        )
        .await
    }

    /// Like [`WebState::build`], with the engines the app loaded.
    pub async fn build_with(
        store: Store,
        blobs: Arc<BlobStore>,
        config: WebConfig,
        ports: Ports,
        registry: Arc<wf_engine::Registry>,
    ) -> wf_core::Result<Arc<Self>> {
        let users_exist = store.users().count().await? > 0;
        let state = Arc::new(Self {
            registry,
            users_exist: AtomicBool::new(users_exist),
            auth: AuthGuards::default(),
            started_at: wf_core::time::Timestamp::now(),
            metrics: Metrics::new(),
            router: OnceLock::new(),
            store,
            blobs,
            config,
            ports,
        });
        let router = crate::build_router(state.clone());
        // `state` is freshly created, so the slot is always empty here.
        let _ = state.router.set(router);
        Ok(state)
    }

    /// The complete HTTP surface this crate serves.
    pub fn http_router(&self) -> Router {
        self.router.get().cloned().unwrap_or_default()
    }

    /// The first-run gate: `true` once at least one user exists.
    #[must_use]
    pub fn users_exist(&self) -> bool {
        self.users_exist.load(Ordering::Relaxed)
    }

    /// Marks the first user as created (setup succeeded).
    pub fn mark_users_exist(&self) {
        self.users_exist.store(true, Ordering::Relaxed);
    }

    /// Re-reads the gate from the store (used after operations that could
    /// create users out-of-band).
    pub async fn refresh_users_exist(&self) -> wf_core::Result<()> {
        let exist = self.store.users().count().await? > 0;
        self.users_exist.store(exist, Ordering::Relaxed);
        Ok(())
    }

    /// The client address of a request: the socket peer when known, else the
    /// first `X-Forwarded-For` entry when the configuration trusts the
    /// proxy, else `"local"`. Login throttling keys on this.
    #[must_use]
    pub fn client_address(
        &self,
        headers: &axum::http::HeaderMap,
        peer: Option<std::net::SocketAddr>,
    ) -> String {
        if let Some(peer) = peer {
            return peer.to_string();
        }
        if self.config.trust_proxy_headers
            && let Some(xff) = headers
                .get("x-forwarded-for")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.split(',').next())
        {
            let candidate = xff.trim();
            if !candidate.is_empty() {
                return candidate.to_owned();
            }
        }
        "local".to_owned()
    }
}

impl std::fmt::Debug for WebState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebState")
            .field("store", &self.store.backend_name())
            .field("build_version", &self.config.build_version)
            .field("ports", &self.ports)
            .field("started_at", &self.started_at)
            .field("users_exist", &self.users_exist())
            .finish_non_exhaustive()
    }
}
