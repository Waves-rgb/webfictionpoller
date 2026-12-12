//! The application: what the binary opens, and how it runs.
//!
//! [`App::open`] stands every crate next to the others — the store, the blob
//! store, the fetch pipeline (governed by the engines' own rate limits), the
//! engines, the vault, the sync engine with its handlers, the HTTP layer and
//! the pages — and checks that the result is coherent before anything
//! starts. [`App::run`] serves until it is told to stop, then stops the
//! workers, the housekeeping and the atsu.moe sync, and closes the store.
//!
//! Polling must never stop quietly: if the sync engine's workers die, the
//! application stops serving and exits with an error, so whatever runs it
//! starts it again.

use std::future::Future;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use wf_content::BlobStore;
use wf_core::Error;
use wf_core::Result;
use wf_core::fetch::Fetcher;
use wf_engine::Registry;
use wf_http::{HttpConfig, Pipeline};
use wf_store::Store;
use wf_sync::{Sync, SyncConfig};
use wf_web::config::SecureCookie;
use wf_web::{AuthRedirects, WebConfig, WebState};

use crate::atsu::{AccountSync, Atsu, SYNC_ACCOUNT};
use crate::config::{Config, CookieSecure, Database, Lookup};
use crate::credentials::VaultCredentials;
use crate::ports::SearchSettings;
use crate::secrets::Vault;
use wf_atsu::churn::ChurnWatch;

/// Everything the running process shares.
pub struct App {
    /// The configuration it was opened with.
    pub config: Config,
    /// The library.
    pub store: Store,
    /// Chapter content, images and covers.
    pub blobs: Arc<BlobStore>,
    /// The engines, declarative providers included.
    pub registry: Arc<Registry>,
    /// The outbound fetch pipeline.
    pub pipeline: Arc<Pipeline>,
    /// The vault over the secret key.
    pub vault: Vault,
    /// Provider credentials, with sealed passwords opened.
    pub credentials: Arc<VaultCredentials>,
    /// The queue and its workers.
    pub sync: Sync,
    /// The HTTP layer's state.
    pub web: Arc<WebState>,
    /// The pages' state.
    pub pages: Arc<crate::pages::Pages>,
    /// Everything served: `/api/v2`, `/api/v1`, OPDS, the pages, the assets.
    pub router: axum::Router,
    /// atsu.moe version watches, one per account on the unofficial path.
    watches: Vec<ChurnWatch>,
}

impl std::fmt::Debug for App {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("App")
            .field("config", &self.config)
            .field("store", &self.store.backend_name())
            .field("engines", &self.registry.all().len())
            .finish_non_exhaustive()
    }
}

/// The store the configuration points at, migrated.
///
/// # Errors
/// When the database cannot be opened or brought up to date.
pub async fn open_store(config: &Config) -> Result<Store> {
    let store = match config.database() {
        Database::Sqlite(path) => {
            if let Some(parent) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
                create_dir(parent)?;
            }
            Store::open_sqlite(&path).await?
        }
        Database::Postgres(url) => Store::open_postgres(&url).await?,
    };
    if let Err(err) = store.migrate().await {
        // The legacy app's tables have names this schema reuses; pointing the
        // store at its database fails here, and should say what to do.
        let hint = if err.to_string().contains("already exists") {
            ". If this is the legacy app's database, point the store at a new one and run \
             `webfictionpoller import`"
        } else {
            ""
        };
        return Err(Error::invalid(format!(
            "bringing the store up to date: {err}{hint}"
        )));
    }
    Ok(store)
}

fn create_dir(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir)
        .map_err(|err| Error::Io(format!("the directory {}: {err}", dir.display())))
}

fn http_config(config: &Config) -> HttpConfig {
    let mut http =
        HttpConfig::new(&config.paths.http_cache).enable_impersonation(config.http.impersonation);
    if let Some(url) = &config.http.flaresolverr_url {
        http = http.flaresolverr_url(url);
    }
    http
}

/// Seeds every host's governance from the engine that talks to it: the
/// engine's rate is the ceiling the adaptive governor climbs back to, never
/// past, and its concurrency is the cap. A minimum spacing on top of the
/// rate tightens it.
fn govern_hosts(pipeline: &Pipeline, registry: &Registry) {
    for engine in registry.all() {
        let rate = engine.descriptor().rate;
        let by_spacing = rate
            .min_spacing
            .map_or(f64::INFINITY, |gap| 1.0 / gap.as_secs_f64().max(0.001));
        let rps = rate.requests_per_second.min(by_spacing).max(0.001);
        for host in engine.hosts() {
            pipeline.set_host_limits(&host, rps, rate.max_concurrent);
        }
    }
}

/// The HTTP layer's configuration, from the application's.
fn web_config(config: &Config) -> WebConfig {
    let mut web = WebConfig::new();
    web.cookie_secure = match config.server.cookie_secure {
        CookieSecure::Auto => SecureCookie::Auto,
        CookieSecure::Always => SecureCookie::Always,
        CookieSecure::Never => SecureCookie::Never,
    };
    web.trust_proxy_headers = config.server.trust_proxy_headers;
    web.build_version = env!("CARGO_PKG_VERSION").into();
    web.build_commit = crate::BUILD_COMMIT.map(ToOwned::to_owned);
    web.redirects = AuthRedirects::Redirect {
        login_path: "/login".to_owned(),
        after_login_path: "/".to_owned(),
    };
    web
}

/// The sync engine with every handler the application provides.
fn build_sync(
    config: &Config,
    store: &Store,
    registry: &Registry,
    fetcher: Arc<dyn Fetcher>,
    blobs: &Arc<BlobStore>,
    credentials: &Arc<VaultCredentials>,
    atsu: Option<&Arc<Atsu>>,
) -> Sync {
    let source: Arc<dyn wf_sync::CredentialsSource> = credentials.clone();
    let builder = Sync::builder(store.clone(), registry.clone(), fetcher, Arc::clone(blobs))
        .credentials_source(source)
        .config(SyncConfig::new().workers(config.sync.workers));
    match atsu {
        Some(atsu) => builder.handler(
            SYNC_ACCOUNT,
            Arc::new(AccountSync::new(Arc::clone(atsu))) as Arc<dyn wf_sync::JobHandler>,
        ),
        None => builder,
    }
    .build()
}

/// The job kinds anything in this process enqueues, and whether the engine
/// will run them. The runner fails a job that has no handler; that is a
/// wiring mistake, and it is caught here instead.
fn check_handlers(sync: &Sync, atsu: bool) -> Result<()> {
    use wf_web::ports::job_kinds;
    let mut kinds = vec![
        job_kinds::POLL_SOURCE,
        job_kinds::POLL_SWEEP,
        job_kinds::TRACK_SOURCE,
        job_kinds::IMPORT_OPML,
        job_kinds::FETCH_CONTENT,
        job_kinds::FETCH_PAGES,
        job_kinds::APPLY_ARCHIVE_POLICY,
        wf_sync::job_kinds::REFRESH_COVER,
        wf_sync::job_kinds::GC,
    ];
    if atsu {
        kinds.push(SYNC_ACCOUNT);
    }
    let orphaned: Vec<&str> = kinds
        .into_iter()
        .filter(|kind| !sync.handles(kind))
        .collect();
    if orphaned.is_empty() {
        return Ok(());
    }
    Err(Error::Storage(format!(
        "no handler is registered for job kinds {}",
        orphaned.join(", ")
    )))
}

impl App {
    /// Opens the application from the configuration in the environment.
    ///
    /// # Errors
    /// As [`App::open_with`].
    pub async fn open(config: Config) -> Result<Self> {
        Self::open_with(config, &crate::config::process_env).await
    }

    /// [`App::open`] with the environment read through `get` (the atsu.moe
    /// secrets are looked up in it).
    ///
    /// # Errors
    /// When a directory cannot be created, the store cannot be opened or
    /// migrated, the vault cannot be opened, or a job kind would be left
    /// without a handler.
    pub async fn open_with(config: Config, get: Lookup<'_>) -> Result<Self> {
        for dir in [
            &config.paths.data_dir,
            &config.paths.blobs,
            &config.paths.http_cache,
        ] {
            create_dir(dir)?;
        }
        let store = open_store(&config).await?;
        let blobs = Arc::new(BlobStore::open(&config.paths.blobs)?);
        let pipeline = Arc::new(Pipeline::open(http_config(&config)).await?);
        let built = wf_engines::build_registry(Some(&config.providers_dir()))?;
        for warning in &built.warnings {
            tracing::warn!(provider = %warning, "a declarative provider did not load");
        }
        let registry = Arc::new(built.registry);
        govern_hosts(&pipeline, &registry);
        let vault = Vault::open(&config.paths.secret_key)?;
        let credentials = Arc::new(VaultCredentials::new(store.clone(), vault.clone()));
        let atsu = Atsu::open(&config, &vault, get)?.map(Arc::new);
        let sync = build_sync(
            &config,
            &store,
            &registry,
            pipeline.clone(),
            &blobs,
            &credentials,
            atsu.as_ref(),
        );
        check_handlers(&sync, atsu.is_some())?;
        let watches = match &atsu {
            Some(atsu) => {
                let accounts = store.sync().accounts().await?;
                atsu.watch(
                    &store,
                    &accounts,
                    Duration::from_secs(config.atsu.churn_interval_secs),
                )?
            }
            None => Vec::new(),
        };
        let search = SearchSettings {
            timeout: Duration::from_secs(config.search.timeout_secs),
            disabled: config.search.disabled.iter().cloned().collect(),
        };
        let ports = crate::ports::ports(&sync, pipeline.clone(), credentials.clone(), search);
        let web = WebState::build_with(
            store.clone(),
            Arc::clone(&blobs),
            web_config(&config),
            ports,
            Arc::clone(&registry),
        )
        .await?;
        let pages = Arc::new(crate::pages::Pages {
            web: Arc::clone(&web),
            sync: sync.clone(),
            atsu,
            credentials: Arc::clone(&credentials),
        });
        let router = web.http_router().merge(crate::pages::router(&pages));
        Ok(Self {
            config,
            store,
            blobs,
            registry,
            pipeline,
            vault,
            credentials,
            sync,
            web,
            pages,
            router,
            watches,
        })
    }

    /// Binds the listener: the configured address, and for a bare `:port`
    /// the IPv4 wildcard where IPv6 is not there.
    ///
    /// # Errors
    /// When no address can be bound; the last refusal is the one reported.
    pub async fn listen(&self) -> Result<TcpListener> {
        let mut refused = None;
        for addr in self.config.listen_addrs()? {
            match TcpListener::bind(addr).await {
                Ok(listener) => return Ok(listener),
                Err(err) => refused = Some((addr, err)),
            }
        }
        match refused {
            Some((addr, err)) => Err(Error::Io(format!("cannot listen on {addr}: {err}"))),
            None => Err(Error::invalid("server.addr names no address")),
        }
    }

    /// Serves until `shutdown` resolves, then stops everything and closes.
    ///
    /// # Errors
    /// When the listener cannot be bound, serving fails, or the sync engine
    /// stopped on its own.
    pub async fn run(self, shutdown: impl Future<Output = ()> + Send + 'static) -> Result<()> {
        let listener = self.listen().await?;
        self.serve(listener, shutdown).await
    }

    /// [`App::run`] on a listener the caller already holds.
    ///
    /// # Errors
    /// As [`App::run`], minus the listener.
    pub async fn serve(
        self,
        listener: TcpListener,
        shutdown: impl Future<Output = ()> + Send + 'static,
    ) -> Result<()> {
        let stop = CancellationToken::new();
        tokio::spawn({
            let stop = stop.clone();
            async move {
                shutdown.await;
                stop.cancel();
            }
        });
        tracing::info!("{}", self.config.summary());
        tracing::info!(
            engines = self.registry.all().len(),
            address = %listener.local_addr().map(|addr| addr.to_string()).unwrap_or_default(),
            "serving"
        );

        // The workers supervise themselves: whenever the sync engine returns,
        // for whatever reason, everything else is told to stop. Polling that
        // stopped must not leave a server up that looks alive.
        let sync = self.sync.clone();
        let workers = tokio::spawn({
            let token = stop.child_token();
            let stop = stop.clone();
            async move {
                let outcome = sync.run(token).await;
                stop.cancel();
                outcome
            }
        });
        let housekeeping = tokio::spawn(housekeeping(
            self.sync.clone(),
            self.config.maintenance.gc_first_delay_secs,
            self.config.maintenance.gc_interval_secs,
            stop.child_token(),
        ));
        let atsu = self.pages.atsu.as_ref().map(|atsu| {
            tokio::spawn(atsu_cadence(
                Arc::clone(atsu),
                self.sync.clone(),
                stop.child_token(),
            ))
        });

        let drain = stop.clone();
        let served = wf_web::serve(listener, self.router.clone(), drain.cancelled_owned()).await;
        stop.cancel();

        // What the workers left `running` when they were interrupted goes
        // back to the queue by the stale sweeper of the next run.
        let mut failure = served.err();
        workers
            .await
            .map_err(|join| Error::Storage(format!("the sync workers panicked: {join}")))?
            .err()
            .inspect(|err| tracing::error!(task = "the sync workers", error = %err, "stopped with an error"))
            .and_then(|err| failure.replace(err));
        housekeeping
            .await
            .map_err(|join| Error::Storage(format!("the housekeeping task panicked: {join}")))?;
        if let Some(task) = atsu {
            let _ = task.await;
        }
        for watch in self.watches {
            watch.shutdown().await;
        }
        self.store.close().await;
        match failure {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }
}

/// Queues the housekeeping run on its cadence: once after `first_secs`,
/// then every `interval_secs`.
async fn housekeeping(sync: Sync, first_secs: u64, interval_secs: u64, token: CancellationToken) {
    tokio::select! {
        () = token.cancelled() => return,
        () = tokio::time::sleep(Duration::from_secs(first_secs)) => {}
    }
    loop {
        if let Err(err) = sync.schedule_gc().await {
            tracing::warn!(error = %err, "queuing the housekeeping run");
        }
        tokio::select! {
            () = token.cancelled() => return,
            () = tokio::time::sleep(Duration::from_secs(interval_secs)) => {}
        }
    }
}

/// Synchronises connected atsu.moe accounts on their cadence; the first
/// round catches up with everything not synchronised within the interval.
async fn atsu_cadence(atsu: Arc<Atsu>, sync: Sync, token: CancellationToken) {
    loop {
        if let Err(err) = atsu.schedule(&sync).await {
            tracing::warn!(error = %err, "scheduling the atsu.moe sync");
        }
        tokio::select! {
            () = token.cancelled() => return,
            () = tokio::time::sleep(atsu.interval) => {}
        }
    }
}
