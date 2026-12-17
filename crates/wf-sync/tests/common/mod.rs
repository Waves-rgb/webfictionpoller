//! Shared harness for `wf-sync` integration tests.
//!
//! Everything runs against a temp SQLite store, a [`TestEngine`] (the
//! smallest complete engine, modelled on `wf-engine`'s worked example) and a
//! [`TestFetcher`] whose responses the test can rewrite at any moment. No
//! test ever touches the network.
//!
//! Site shape (`https://test.example`):
//! - tail listing: `GET /story/{id}/feed` — lines `key|title|epoch_secs`,
//!   newest first, conditional on the etag the engine stored.
//! - full listing: `GET /story/{id}/full` — same format, never a 304.
//! - text content: `GET /story/{id}/chapter/{key}` — HTML with a script tag
//!   (must be stripped) and an inline image (must be rewritten to
//!   `/img/{key}`).
//! - page manifests: `GET /pages/{key}` — JSON-ish lines `url|width|height`.
//! - images: `https://img.test/...` — tiny PNG bytes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(dead_code)] // shared harness; individual test binaries use subsets

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;
use url::Url;
use wf_core::fetch::{
    CacheMode, FetchRequest, FetchResponse, FetchStats, Fetcher, ResponseOrigin, Timings,
    Validators,
};
use wf_core::ids::ProviderId;
use wf_core::kinds::{Kind, PublishStatus};
use wf_core::time::Timestamp;
use wf_core::{Error, Result};
use wf_engine::types::{
    ChapterBody, ChapterList, ChapterRef, ContentState, Fetched, HtmlFragment, ListState,
    PageManifest, PageRef, SeriesInfo, SourceRef, Window,
};
use wf_engine::{Cadence, Capabilities, Ctx, Descriptor, Engine, ListMode};

pub const PROVIDER: &str = "testprov";
pub const HOST: &str = "https://test.example";
/// 2026-01-01T00:00:00Z.
pub const BASE_SECS: i64 = 1_767_225_600;

/// A tiny valid PNG (header bytes only — enough for `imagesize`).
#[must_use]
pub fn png_bytes(w: u32, h: u32) -> Vec<u8> {
    let mut v = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    v.extend_from_slice(&13_u32.to_be_bytes());
    v.extend_from_slice(b"IHDR");
    v.extend_from_slice(&w.to_be_bytes());
    v.extend_from_slice(&h.to_be_bytes());
    v.extend_from_slice(&[8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    v
}

/// What the engine knows about one tracked source, mutable by the test.
#[derive(Clone, Default)]
pub struct SourceState {
    /// Tail listing body (newest-first lines).
    pub feed_body: String,
    /// Full listing body; falls back to `feed_body` when empty.
    pub full_body: String,
    /// Etag including quotes, e.g. `"v1"`.
    pub etag: String,
    /// When set, tail listings answer 429 with this `Retry-After` (secs).
    pub list_429: Option<u64>,
    /// When set, tail listings answer 403 with an `<errors>` body.
    pub list_restricted: bool,
    /// Comic mode: `content` returns a hint manifest resolved through
    /// `resolve_pages`.
    pub comic: bool,
    pub content_requests: usize,
    /// When set, content fetches fail with `NotFound` (no retry can fix it).
    pub content_error: bool,
    /// How many more content fetches fail with a transient `Timeout`.
    pub content_transient_failures: usize,
    /// When set, content fetches return `Unavailable{reason}`.
    pub content_unavailable: Option<String>,
}

/// Mutable state shared between the test, the engine and the fetcher.
#[derive(Default)]
pub struct EngineState {
    pub sources: HashMap<String, SourceState>,
}

impl EngineState {
    /// What is known about one source (defaults when never mentioned).
    #[must_use]
    pub fn state(&self, ext_id: &str) -> SourceState {
        self.sources.get(ext_id).cloned().unwrap_or_default()
    }
}

/// Builds `key|title|epoch` lines (newest first).
#[must_use]
pub fn feed_lines<K: AsRef<str>, T: AsRef<str>>(keys: &[(K, T)]) -> String {
    keys.iter()
        .rev()
        .map(|(key, title)| format!("{}|{}|{BASE_SECS}", key.as_ref(), title.as_ref()))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Parses feed lines into chapters, oldest first.
fn parse_lines(body: &str, ext_id: &str) -> Vec<ChapterRef> {
    let mut chapters: Vec<ChapterRef> = body
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let mut parts = line.split('|');
            let key = parts.next().unwrap_or("").trim().to_owned();
            let title = parts.next().unwrap_or("").trim().to_owned();
            let secs: i64 = parts
                .next()
                .unwrap_or("0")
                .trim()
                .parse()
                .unwrap_or(BASE_SECS);
            let mut chapter = ChapterRef::new(key, title);
            chapter.published_at = Some(Timestamp::from_secs(secs));
            chapter.url =
                Url::parse(&format!("{HOST}/story/{ext_id}/chapter/{}", chapter.key)).ok();
            chapter
        })
        .collect();
    chapters.reverse(); // the contract is oldest first
    chapters
}

/// The test engine.
pub struct TestEngine {
    desc: Descriptor,
    state: Arc<Mutex<EngineState>>,
}

impl TestEngine {
    /// Builds the shared engine as a trait object.
    #[must_use]
    pub fn arc(state: Arc<Mutex<EngineState>>) -> Arc<dyn Engine> {
        let desc = Descriptor::new(
            ProviderId::builtin("testprov"),
            "Test",
            "https://test.example",
            Kind::Text,
        )
        .capabilities(Capabilities {
            list: true,
            content: true,
            pages: true,
            search: false,
            browse: false,
        })
        .cadence(Cadence::around(Duration::from_mins(15)));
        Arc::new(Self { desc, state })
    }

    async fn list_impl(
        &self,
        cx: &mut Ctx<'_>,
        src: &SourceRef,
        mode: ListMode,
        prev: Option<&ListState>,
    ) -> Result<Fetched<ChapterList>> {
        cx.check_deadline()?;
        let full = match mode {
            ListMode::Full => true,
            ListMode::Tail => false,
            ListMode::Auto => !prev.is_some_and(|p| p.newest_key.is_some() || p.complete),
        };
        let path = if full { "full" } else { "feed" };
        let url = Url::parse(&format!("{HOST}/story/{}/{}", src.ext_id, path))?;
        let doc = match cx.get(&url).listing().list_state(prev).send().await {
            Ok(Fetched::Modified(doc)) => doc,
            Ok(Fetched::NotModified) => return Ok(Fetched::NotModified),
            // An application-level 403 means login required (the xenforo
            // convention); the fetch pipeline classified the challenge.
            Err(Error::Status { status: 403, url }) => return Err(Error::Restricted(url)),
            Err(err) => return Err(err),
        };
        let comic = self.state.lock().unwrap().state(&src.ext_id).comic;
        let mut chapters = parse_lines(doc.text().as_ref(), &src.ext_id);
        if full && chapters.is_empty() {
            let fallback = self.state.lock().unwrap().state(&src.ext_id).feed_body;
            chapters = parse_lines(&fallback, &src.ext_id);
        }
        let newest_key = chapters.last().map(|c| c.key.clone());
        let info = SeriesInfo {
            title: format!("Story {}", src.ext_id),
            author: "Author".into(),
            description: "A test story".into(),
            cover_url: Url::parse("https://img.test/cover.png").ok(),
            kind: if comic { Kind::Comic } else { Kind::Text },
            status: PublishStatus::Ongoing,
            ..SeriesInfo::default()
        };
        Ok(Fetched::Modified(ChapterList {
            info,
            chapters,
            state: ListState {
                validators: doc.validators.clone(),
                body_hash: Some(doc.body_hash.clone()),
                newest_key,
                complete: full,
                engine: None,
            },
            window: if full { Window::Full } else { Window::Tail },
        }))
    }
}

#[async_trait]
impl Engine for TestEngine {
    fn descriptor(&self) -> &Descriptor {
        &self.desc
    }

    fn parse_url(&self, url: &Url) -> Option<SourceRef> {
        if url.host_str() != Some("test.example") {
            return None;
        }
        let mut segments = url.path_segments()?;
        if segments.next()? != "story" {
            return None;
        }
        let id = segments.next()?.to_owned();
        Some(SourceRef::new(
            ProviderId::builtin(PROVIDER),
            id.clone(),
            Url::parse(&format!("{HOST}/story/{id}")).ok()?,
        ))
    }

    fn chapter_key(&self, url: &Url) -> Option<String> {
        let mut segments = url.path_segments()?;
        if segments.next()? != "story" {
            return None;
        }
        let _id = segments.next()?;
        if segments.next()? != "chapter" {
            return None;
        }
        Some(segments.next()?.to_owned())
    }

    async fn list(
        &self,
        cx: &mut Ctx<'_>,
        src: &SourceRef,
        mode: ListMode,
        prev: Option<&ListState>,
    ) -> Result<Fetched<ChapterList>> {
        self.list_impl(cx, src, mode, prev).await
    }

    async fn content(
        &self,
        cx: &mut Ctx<'_>,
        src: &SourceRef,
        chapter: &ChapterRef,
        _prev: Option<&ContentState>,
    ) -> Result<Fetched<ChapterBody>> {
        cx.check_deadline()?;
        let s = {
            // Every attempt counts, whatever the engine is about to answer.
            let mut state = self.state.lock().unwrap();
            if let Some(s) = state.sources.get_mut(&src.ext_id) {
                s.content_requests += 1;
            }
            state.state(&src.ext_id)
        };
        if let Some(reason) = s.content_unavailable.clone() {
            return Ok(Fetched::Modified(ChapterBody::Unavailable { reason }));
        }
        if s.content_error {
            return Err(Error::NotFound("content vanished".into()));
        }
        {
            let mut state = self.state.lock().unwrap();
            if let Some(s) = state.sources.get_mut(&src.ext_id)
                && s.content_transient_failures > 0
            {
                s.content_transient_failures -= 1;
                return Err(Error::Timeout("the site took too long".into()));
            }
        }
        if self.state.lock().unwrap().state(&src.ext_id).comic {
            return Ok(Fetched::Modified(ChapterBody::Pages(PageManifest {
                pages: Vec::new(),
                hint: Some(serde_json::json!({ "chapter_id": chapter.key })),
            })));
        }
        let url = chapter.url.clone().unwrap_or_else(|| {
            Url::parse(&format!(
                "{HOST}/story/{}/chapter/{}",
                src.ext_id, chapter.key
            ))
            .unwrap()
        });
        let _doc = cx.get(&url).send_doc().await?;
        Ok(Fetched::Modified(ChapterBody::Text(HtmlFragment {
            html: format!(
                "<p>Chapter {} text.</p><script>alert(1)</script>\
                 <img src=\"https://img.test/img-{}.png\" width=\"4\" height=\"4\">",
                chapter.key, chapter.key
            ),
            base_url: Some(url),
            title: Some(chapter.title.clone()),
        })))
    }

    async fn resolve_pages(
        &self,
        cx: &mut Ctx<'_>,
        _src: &SourceRef,
        chapter: &ChapterRef,
        hint: &serde_json::Value,
    ) -> Result<PageManifest> {
        cx.check_deadline()?;
        let key = hint
            .get("chapter_id")
            .and_then(serde_json::Value::as_str)
            .unwrap_or(chapter.key.as_str());
        let url = Url::parse(&format!("{HOST}/pages/{key}"))?;
        let doc = cx.get(&url).send_doc().await?;
        let mut pages = Vec::new();
        for (index, line) in doc
            .text()
            .lines()
            .filter(|l| !l.trim().is_empty())
            .enumerate()
        {
            let mut parts = line.split('|');
            let url = Url::parse(parts.next().unwrap_or("").trim())?;
            let width = parts.next().and_then(|w| w.trim().parse::<u32>().ok());
            let height = parts.next().and_then(|h| h.trim().parse::<u32>().ok());
            pages.push(PageRef {
                index: u32::try_from(index).unwrap_or(0),
                url: Some(url),
                width,
                height,
            });
        }
        Ok(PageManifest { pages, hint: None })
    }
}

/// A logged request.
#[derive(Debug, Clone)]
pub struct Logged {
    pub url: String,
    pub validators: Option<Validators>,
    pub cache: CacheMode,
}

type RouteFn = Box<dyn Fn(&FetchRequest) -> Result<FetchResponse> + Send + Sync>;

/// An in-memory [`Fetcher`] whose routes are closures the test can rewrite.
pub struct TestFetcher {
    handlers: Mutex<Vec<(&'static str, RouteFn)>>,
    log: Mutex<Vec<Logged>>,
    requests: AtomicUsize,
}

impl TestFetcher {
    /// An empty fetcher.
    #[must_use]
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            handlers: Mutex::new(Vec::new()),
            log: Mutex::new(Vec::new()),
            requests: AtomicUsize::new(0),
        })
    }

    /// Registers a handler for URLs starting with `prefix`. Later routes win.
    pub fn route(
        &self,
        prefix: &'static str,
        f: impl Fn(&FetchRequest) -> Result<FetchResponse> + Send + Sync + 'static,
    ) {
        self.handlers.lock().unwrap().push((prefix, Box::new(f)));
    }

    /// Requests to a URL prefix.
    pub fn requests_to(&self, prefix: &str) -> Vec<Logged> {
        self.requests()
            .into_iter()
            .filter(|r| r.url.starts_with(prefix))
            .collect()
    }

    /// Every request so far.
    pub fn requests(&self) -> Vec<Logged> {
        self.log.lock().unwrap().clone()
    }

    #[must_use]
    pub fn request_count(&self) -> usize {
        self.requests.load(Ordering::SeqCst)
    }
}

/// Builds a [`FetchResponse`]. The header map and body bytes are extracted
/// from [`wf_engine::testing::Route`]'s public fields because the test crate
/// cannot name `http` and `bytes` directly (they are not dependencies of
/// `wf-sync`, and the lock file may not change).
pub fn resp(status: u16, headers: &[(&str, String)], body: impl Into<Vec<u8>>) -> FetchResponse {
    let pairs: Vec<(&str, &str)> = headers.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let carrier =
        wf_engine::testing::Route::new("https://carrier.invalid/", status, &pairs, body.into());
    let validators = Validators::from_headers(&carrier.headers);
    FetchResponse {
        status,
        headers: carrier.headers,
        body: carrier.body,
        validators: Some(validators),
        origin: ResponseOrigin::Network,
        final_url: Url::parse("https://test.example/").unwrap(),
        http_version: None,
        tier: wf_core::fetch::ClientTier::Plain,
        timings: Timings::default(),
        retry_after: None,
    }
}

#[async_trait]
impl Fetcher for TestFetcher {
    async fn fetch(&self, req: FetchRequest) -> Result<FetchResponse> {
        self.requests.fetch_add(1, Ordering::SeqCst);
        self.log.lock().unwrap().push(Logged {
            url: req.url.to_string(),
            validators: req.validators.clone(),
            cache: req.cache,
        });
        let url = req.url.to_string();
        let handlers = self.handlers.lock().unwrap();
        for (prefix, f) in handlers.iter().rev() {
            if url.starts_with(prefix) {
                return f(&req);
            }
        }
        drop(handlers);
        Err(Error::NotFound(format!("no test route for {url}")))
    }

    async fn invalidate(&self, _url: &Url) -> Result<()> {
        Ok(())
    }

    fn stats(&self) -> FetchStats {
        FetchStats {
            requests: u64::try_from(self.request_count()).unwrap_or(u64::MAX),
            ..FetchStats::default()
        }
    }
}

/// A credentials source that never has credentials (tests need no login).
pub struct NoCredentials;

#[async_trait]
impl wf_sync::CredentialsSource for NoCredentials {
    async fn for_provider(&self, _provider: &str) -> Result<Option<wf_sync::ProviderAuth>> {
        Ok(None)
    }
}

/// A credentials source whose stored provider secret cannot be opened (a
/// vault sealed with another key): a permanent input error, the way the
/// application's vault reports it.
pub struct SealedSecretBroken;

#[async_trait]
impl wf_sync::CredentialsSource for SealedSecretBroken {
    async fn for_provider(&self, _provider: &str) -> Result<Option<wf_sync::ProviderAuth>> {
        Err(Error::InvalidInput(
            "the sealed password of a provider: a sealed secret did not open".into(),
        ))
    }
}

/// A full harness: store, engine, fetcher, blobs and a running `Sync`.
pub struct Harness {
    pub sync: wf_sync::Sync,
    pub store: wf_store::Store,
    pub state: Arc<Mutex<EngineState>>,
    pub fetcher: Arc<TestFetcher>,
    pub _blobs_dir: tempfile::TempDir,
    pub _db_dir: tempfile::TempDir,
    pub token: CancellationToken,
}

impl Harness {
    /// Starts the sync engine (scheduler + workers) with fast ticks.
    pub fn start(&self) {
        let sync = self.sync.clone();
        let token = self.token.clone();
        tokio::spawn(async move {
            sync.run(token).await.expect("sync run");
        });
    }

    /// Waits until the job queue has drained.
    pub async fn idle(&self) {
        self.sync
            .wait_idle(Duration::from_secs(10))
            .await
            .expect("queue drained");
    }

    /// Inserts a tracked work + enabled source for `ext_id` with the given
    /// archive policy. Returns `(work_id, source_id)`.
    pub async fn track(
        &self,
        ext_id: &str,
        kind: Kind,
        policy: wf_store::ArchivePolicy,
    ) -> (wf_core::ids::WorkId, wf_core::ids::SourceId) {
        let now = Timestamp::now();
        let mut new_work = wf_store::NewWork::text(format!("Story {ext_id}"));
        new_work.kind = kind;
        let work_id = self.store.works().insert(&new_work, now).await.unwrap();
        self.store
            .library()
            .track(work_id, wf_core::kinds::LibraryStatus::Reading, now)
            .await
            .unwrap();
        if policy != wf_store::ArchivePolicy::None {
            self.store
                .library()
                .set_archive_policy(work_id, policy, now)
                .await
                .unwrap();
        }
        let source = wf_store::NewSource {
            work_id,
            provider: PROVIDER.to_owned(),
            ext_id: ext_id.to_owned(),
            url: format!("{HOST}/story/{ext_id}"),
            title: Some(format!("Story {ext_id}")),
            author: None,
            description: None,
            cover_url: String::new(),
            kind,
            publish_status: PublishStatus::Unknown,
            is_primary: true,
            priority: 100,
            enabled: true,
        };
        let source_id = self.store.sources().insert(&source, now).await.unwrap();
        (work_id, source_id)
    }

    /// A work carried over from the legacy app: what [`Harness::track`]
    /// makes, plus its chapters on hand as backlog and — with `listed` — the
    /// listing state the importer gives a source the old app had already
    /// listed. Without it the source is as the first switch found one:
    /// never listed here, so its first poll is a full listing.
    pub async fn carry(
        &self,
        ext_id: &str,
        keys: &[(&str, &str)],
        listed: bool,
    ) -> (wf_core::ids::WorkId, wf_core::ids::SourceId) {
        let (work_id, source_id) = self
            .track(ext_id, Kind::Text, wf_store::ArchivePolicy::None)
            .await;
        let now = Timestamp::now();
        let earlier = now.minus(Duration::from_hours(3));
        let rows: Vec<wf_store::NewChapter> = keys
            .iter()
            .enumerate()
            .map(|(index, (key, title))| wf_store::NewChapter {
                ch_key: (*key).to_owned(),
                url: Some(format!("{HOST}/story/{ext_id}/chapter/{key}")),
                title: Some((*title).to_owned()),
                ch_number: None,
                volume: None,
                published_at: None,
                word_count: None,
                page_count: None,
                ord: i64::try_from(index).unwrap_or(i64::MAX),
                extras: serde_json::Value::Object(serde_json::Map::new()),
                first_seen_at: earlier,
                is_backlog: true,
            })
            .collect();
        if !rows.is_empty() {
            self.store
                .chapters()
                .upsert_batch(source_id, &rows, now)
                .await
                .unwrap();
        }
        self.store
            .sources()
            .apply_import_state(
                source_id,
                &wf_store::ImportSourceState {
                    health: wf_core::kinds::SourceHealth::Ok,
                    last_error: String::new(),
                    last_ok_at: Some(earlier),
                    last_polled_at: Some(earlier),
                    consecutive_failures: 0,
                    list_state: listed.then(|| wf_store::LIST_STATE_LISTED.to_owned()),
                    last_change_at: None,
                },
                now,
            )
            .await
            .unwrap();
        (work_id, source_id)
    }

    /// Writes the tail feed body for a source and bumps its etag.
    pub fn set_feed<K: AsRef<str>, T: AsRef<str>>(
        &self,
        ext_id: &str,
        keys: &[(K, T)],
        etag: &str,
    ) {
        let mut state = self.state.lock().unwrap();
        let s = state.sources.entry(ext_id.to_owned()).or_default();
        s.feed_body = feed_lines(keys);
        etag.clone_into(&mut s.etag);
    }

    /// Writes the full listing body (defaults to the feed body).
    pub fn set_full<K: AsRef<str>, T: AsRef<str>>(
        &self,
        ext_id: &str,
        keys: &[(K, T)],
        etag: &str,
    ) {
        let mut state = self.state.lock().unwrap();
        let s = state.sources.entry(ext_id.to_owned()).or_default();
        s.full_body = feed_lines(keys);
        etag.clone_into(&mut s.etag);
    }

    /// Source row.
    pub async fn source(&self, id: wf_core::ids::SourceId) -> wf_store::Source {
        self.store.sources().get(id).await.unwrap().unwrap()
    }

    /// All chapters of a source, oldest first.
    pub async fn chapters(&self, source_id: wf_core::ids::SourceId) -> Vec<wf_store::Chapter> {
        self.store
            .chapters()
            .list_for_source(source_id)
            .await
            .unwrap()
    }

    /// The library row of a work.
    pub async fn library(&self, work_id: wf_core::ids::WorkId) -> wf_store::LibraryRow {
        self.store.library().get(work_id).await.unwrap().unwrap()
    }
}

/// Builds the harness with the default engine + fetcher wiring.
pub async fn harness(config: wf_sync::SyncConfig) -> Harness {
    harness_with(config, Arc::new(NoCredentials)).await
}

/// Builds the harness around a credentials source of the test's choosing.
pub async fn harness_with(
    config: wf_sync::SyncConfig,
    credentials: Arc<dyn wf_sync::CredentialsSource>,
) -> Harness {
    let db_dir = tempfile::tempdir().unwrap();
    let blobs_dir = tempfile::tempdir().unwrap();
    let store = wf_store::Store::open_sqlite(db_dir.path().join("test.db"))
        .await
        .unwrap();
    store.migrate().await.unwrap();

    let state = Arc::new(Mutex::new(EngineState::default()));
    let engine = TestEngine::arc(Arc::clone(&state));
    let mut registry = wf_engine::Registry::empty();
    registry.register(engine);

    let fetcher = TestFetcher::new();
    wire_site(&fetcher, Arc::clone(&state));

    let blobs = Arc::new(wf_content::BlobStore::open(blobs_dir.path()).unwrap());
    let sync = wf_sync::Sync::builder(store.clone(), registry, fetcher.clone(), blobs)
        .config(config)
        .credentials_source(credentials)
        .build();

    Harness {
        sync,
        store,
        state,
        fetcher,
        _blobs_dir: blobs_dir,
        _db_dir: db_dir,
        token: CancellationToken::new(),
    }
}

/// The default fast test configuration.
#[must_use]
pub fn fast_config() -> wf_sync::SyncConfig {
    wf_sync::SyncConfig::new()
        .workers(4)
        .idle_poll(Duration::from_millis(10))
        .scheduler_tick(Duration::from_millis(20))
        .stale_sweep(Duration::from_millis(50))
        .first_run_spread(Some(Duration::ZERO))
}

/// Wires the fake site: the engine's routes plus image responses.
pub fn wire_site(fetcher: &Arc<TestFetcher>, state: Arc<Mutex<EngineState>>) {
    // /story/{id}/feed, /full and /chapter/{key} all share the prefix.
    fetcher.route("https://test.example/story/", move |req| {
        let url = req.url.to_string();
        let Some(rest) = url.strip_prefix("https://test.example/story/") else {
            return Err(Error::NotFound(url.clone()));
        };
        let (ext_id, tail) = rest
            .split_once('/')
            .ok_or_else(|| Error::NotFound(url.clone()))?;
        let ext_id = ext_id.to_owned();
        let path = tail.trim_end_matches('/');
        if let Some(key) = path.strip_prefix("chapter/") {
            let _ = key;
            let html = format!(
                "<p>Chapter {key} body.</p><script>alert(1)</script>\
                 <img src=\"https://img.test/img-{key}.png\" width=\"4\" height=\"4\">"
            );
            return Ok(resp(200, &[("content-type", "text/html".to_owned())], html));
        }
        let is_full = path == "full";
        let s = state.lock().unwrap().state(&ext_id);
        // Listing routes (tail and full) share the site's pushback.
        if let Some(retry) = s.list_429 {
            let mut out = resp(429, &[("retry-after", retry.to_string())], "slow down");
            out.retry_after = Some(Duration::from_secs(retry));
            return Ok(out);
        }
        if s.list_restricted {
            return Ok(resp(
                403,
                &[("content-type", "application/rss+xml".to_owned())],
                "<errors><error>login required</error></errors>",
            ));
        }
        if !is_full {
            let sent = req.validators.as_ref().and_then(|v| v.etag.as_deref());
            if !s.etag.is_empty() && sent == Some(s.etag.as_str()) {
                return Ok(resp(304, &[("etag", s.etag.clone())], ""));
            }
        }
        let body = if is_full && !s.full_body.is_empty() {
            s.full_body
        } else {
            s.feed_body
        };
        Ok(resp(
            200,
            &[
                ("etag", s.etag.clone()),
                ("content-type", "text/plain".to_owned()),
            ],
            body,
        ))
    });

    // Page manifests.
    fetcher.route("https://test.example/pages/", move |req| {
        let key = req
            .url
            .path_segments()
            .and_then(|mut segments| segments.next_back())
            .unwrap_or("")
            .to_owned();
        let body = format!(
            "https://img.test/p/{key}-0.png|800|1200\n\
             https://img.test/p/{key}-1.png|800|1200\n"
        );
        Ok(resp(200, &[], body))
    });

    // Images: always the same tiny PNG.
    fetcher.route("https://img.test/", move |req| {
        let url = req.url.to_string();
        let (w, h) = if url.contains("cover") {
            (200, 300)
        } else {
            (800, 1200)
        };
        Ok(resp(
            200,
            &[("content-type", "image/png".to_owned())],
            png_bytes(w, h),
        ))
    });
}

/// Collects the next `count` events of `kind` (skipping everything else),
/// failing if they do not arrive in time.
pub async fn wait_kind(
    stream: &mut wf_sync::EventStream,
    kind: wf_core::events::EventKind,
    count: usize,
    timeout: Duration,
) -> Vec<wf_core::events::Event> {
    wait_matching(stream, |e| e.kind == kind, count, timeout).await
}

/// Collects the next `count` events matching `pred`.
pub async fn wait_matching(
    stream: &mut wf_sync::EventStream,
    pred: impl Fn(&wf_core::events::Event) -> bool,
    count: usize,
    timeout: Duration,
) -> Vec<wf_core::events::Event> {
    use tokio_stream::StreamExt;
    let deadline = tokio::time::Instant::now() + timeout;
    let mut out = Vec::new();
    while out.len() < count {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(remaining, stream.next()).await {
            Ok(Some(event)) => {
                if pred(&event) {
                    out.push(event);
                }
            }
            Ok(None) => panic!("event stream ended early"),
            Err(elapsed) => panic!(
                "timed out waiting for {count} matching events; got {} ({elapsed:?})",
                out.len()
            ),
        }
    }
    out
}

/// Asserts no event of `kind` arrives within `window` (a quiet-period check).
pub async fn assert_none_within(
    stream: &mut wf_sync::EventStream,
    kind: wf_core::events::EventKind,
    window: Duration,
) {
    use tokio_stream::StreamExt;
    let deadline = tokio::time::Instant::now() + window;
    while let Some(remaining) = deadline.checked_duration_since(tokio::time::Instant::now()) {
        match tokio::time::timeout(remaining, stream.next()).await {
            Ok(Some(event)) if event.kind == kind => {
                panic!("unexpected {} event: {:?}", kind.as_str(), event.data);
            }
            Ok(Some(_)) => {}
            Ok(None) => return,
            Err(_) => return, // window elapsed: quiet
        }
    }
}
