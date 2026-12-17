//! Shared harness: one isolated app (temp SQLite store + temp blob root +
//! fake ports) per test, request helpers, and data seeding.

// The shared harness carries items that only some test crates use; unused
// ones are not warnings there.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    dead_code,
    unused_mut
)]

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use futures::StreamExt;
use futures::stream::BoxStream;
use http::header;
use serde_json::{Value, json};
use tower::ServiceExt as _;
use wf_content::blob::{BlobKind, BlobMeta};
use wf_core::Result;
use wf_core::events::Event;
use wf_core::ids::{ChapterId, JobId, WorkId};
use wf_core::kinds::Kind;
use wf_core::time::Timestamp;
use wf_store::{NewChapter, NewSource, PageState, Store};
use wf_web::ports::{
    ContentOnDemand, EventSink, EventStream, JobControl, JobRequest, JobView, Search, SearchCard,
    SearchHit, SearchUpdate,
};
use wf_web::{Ports, WebConfig, WebState};

/// A fresh, migrated app with fake ports and a temp filesystem. Not every
/// test crate touches every fake, hence the `dead_code` allowance.
#[allow(dead_code)]
pub struct TestApp {
    pub state: Arc<WebState>,
    pub router: Router,
    pub jobs: Arc<FakeJobs>,
    pub events: Arc<FakeEvents>,
    pub search: Arc<FakeSearch>,
    pub content: Arc<FakeContent>,
    /// Holds the temp dirs alive for the whole test.
    _dir: tempfile::TempDir,
}

/// Builds one isolated test app.
pub async fn app() -> TestApp {
    build_app(false).await
}

/// Builds one isolated test app whose handlers' announcements are recorded
/// and broadcast, as they are in the application: a change the API makes
/// is heard by every open page.
pub async fn announcing_app() -> TestApp {
    build_app(true).await
}

async fn build_app(announcing: bool) -> TestApp {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = Store::open_sqlite(dir.path().join("test.db"))
        .await
        .expect("open store");
    store.migrate().await.expect("migrate");
    let blobs =
        Arc::new(wf_content::blob::BlobStore::open(dir.path().join("blobs")).expect("blobs"));
    let config = WebConfig::new();
    let events = FakeEvents::new(store.clone());
    let jobs = FakeJobs::new();
    let search = FakeSearch::new();
    let content = FakeContent::new();
    let ports = Ports {
        events: Some(events.clone()),
        jobs: Some(jobs.clone()),
        search: Some(search.clone()),
        content: Some(content.clone()),
        sink: announcing.then(|| events.clone() as Arc<dyn EventSink>),
    };
    let state = WebState::build_with(
        store,
        blobs,
        config,
        ports,
        Arc::new(wf_engines::RegistryBuild::builtin().registry),
    )
    .await
    .expect("state");
    let router = wf_web::router(&state);
    TestApp {
        state,
        router,
        jobs,
        events,
        search,
        content,
        _dir: dir,
    }
}

impl TestApp {
    /// Issues one in-process request through the router.
    pub async fn request(&self, method: &str, uri: &str) -> axum::response::Response {
        let req = axum::http::Request::builder()
            .method(method)
            .uri(uri)
            .body(axum::body::Body::empty())
            .expect("request");
        self.router
            .clone()
            .oneshot(req)
            .await
            .expect("infallible oneshot")
    }

    /// Issues a request with a JSON body and extra headers.
    pub async fn request_json(
        &self,
        method: &str,
        uri: &str,
        body: Value,
        headers: &[(&str, String)],
    ) -> axum::response::Response {
        let mut builder = axum::http::Request::builder()
            .method(method)
            .uri(uri)
            .header(header::CONTENT_TYPE, "application/json");
        for (name, value) in headers {
            builder = builder.header(*name, value);
        }
        let req = builder
            .body(axum::body::Body::from(body.to_string()))
            .expect("request");
        self.router
            .clone()
            .oneshot(req)
            .await
            .expect("infallible oneshot")
    }

    /// Issues a request with extra headers and no body.
    pub async fn request_headers(
        &self,
        method: &str,
        uri: &str,
        headers: &[(&str, String)],
    ) -> axum::response::Response {
        let mut builder = axum::http::Request::builder().method(method).uri(uri);
        for (name, value) in headers {
            builder = builder.header(*name, value);
        }
        let req = builder.body(axum::body::Body::empty()).expect("request");
        self.router
            .clone()
            .oneshot(req)
            .await
            .expect("infallible oneshot")
    }

    /// Response status.
    pub async fn status(&self, method: &str, uri: &str) -> axum::http::StatusCode {
        self.request(method, uri).await.status()
    }

    /// Response body as JSON.
    pub async fn body_json(&self, method: &str, uri: &str) -> Value {
        let response = self.request(method, uri).await;
        let bytes = axum::body::to_bytes(response.into_body(), 10 * 1024 * 1024)
            .await
            .expect("body");
        serde_json::from_slice(&bytes).expect("json body")
    }
}

/// Performs the setup call and returns the session cookie + CSRF token.
pub async fn setup(app: &TestApp, username: &str, password: &str) -> (String, String) {
    let response = app
        .request_json(
            "POST",
            "/api/v2/setup",
            json!({ "username": username, "password": password }),
            &[],
        )
        .await;
    assert_eq!(
        response.status(),
        axum::http::StatusCode::OK,
        "setup failed"
    );
    let cookie = set_cookie_of(&response);
    let csrf = json_body(response).await["csrf_token"]
        .as_str()
        .expect("csrf")
        .to_owned();
    (cookie, csrf)
}

/// Logs in and returns the session cookie + CSRF token.
pub async fn login(app: &TestApp, username: &str, password: &str) -> (String, String) {
    let response = app
        .request_json(
            "POST",
            "/api/v2/auth/login",
            json!({ "username": username, "password": password }),
            &[],
        )
        .await;
    assert_eq!(
        response.status(),
        axum::http::StatusCode::OK,
        "login failed"
    );
    let cookie = set_cookie_of(&response);
    let csrf = json_body(response).await["csrf_token"]
        .as_str()
        .expect("csrf")
        .to_owned();
    (cookie, csrf)
}

/// The `Set-Cookie` header of a response.
pub fn set_cookie_of(response: &axum::response::Response) -> String {
    response
        .headers()
        .get(header::SET_COOKIE)
        .expect("set-cookie")
        .to_str()
        .expect("cookie value")
        .to_owned()
}

async fn json_body(response: axum::response::Response) -> Value {
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("body");
    serde_json::from_slice(&bytes).expect("json")
}

/// Extracts the `name=value` session cookie pair from a Set-Cookie header.
pub fn cookie_pair(set_cookie: &str, name: &str) -> String {
    set_cookie
        .split(';')
        .next()
        .expect("cookie pair")
        .trim()
        .strip_prefix(&format!("{name}="))
        .expect("our cookie")
        .to_owned()
}

/// Issues a fresh bearer token for the logged-in user.
pub async fn bearer_token(app: &TestApp, cookie: &str, csrf: &str) -> String {
    let response = app
        .request_json(
            "POST",
            "/api/v2/tokens",
            json!({ "label": "test", "device_id": "" }),
            &[
                ("Cookie", cookie.to_owned()),
                ("X-CSRF-Token", csrf.to_owned()),
            ],
        )
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::CREATED);
    let body = json_body(response).await;
    body["token"].as_str().expect("plaintext token").to_owned()
}

/// Seeds a tracked work with a primary source; returns (work, source).
pub async fn seed_work(app: &TestApp, title: &str, kind: Kind) -> (WorkId, i64) {
    let mut work = wf_store::NewWork::text(title);
    work.kind = kind;
    "Tester".clone_into(&mut work.author);
    work.description = format!("About {title}");
    let now = Timestamp::now();
    let work_id = app
        .state
        .store
        .works()
        .insert(&work, now)
        .await
        .expect("insert work");
    let tag = format!("t{}", work_id.0);
    let source = NewSource {
        work_id,
        provider: "spacebattles".to_owned(),
        // ext_id = the xenforo thread id embedded in the URL, so URL
        // normalisation (used by OPML import) round-trips to the same row.
        ext_id: work_id.0.to_string(),
        url: format!(
            "https://forums.spacebattles.com/threads/{tag}.{}/",
            work_id.0
        ),
        title: Some(title.to_owned()),
        author: None,
        description: None,
        cover_url: String::new(),
        kind,
        publish_status: wf_store::PublishStatus::Ongoing,
        is_primary: true,
        priority: 100,
        enabled: true,
    };
    let source_id = app
        .state
        .store
        .sources()
        .insert(&source, now)
        .await
        .expect("insert source");
    app.state
        .store
        .library()
        .track(work_id, wf_store::LibraryStatus::Reading, now)
        .await
        .expect("track");
    (work_id, source_id.0)
}

/// Seeds `n` chapters (ord 0..n) on a source.
pub async fn seed_chapters(app: &TestApp, source_id: i64, n: i64) -> Vec<String> {
    let now = Timestamp::now();
    let chapters: Vec<NewChapter> = (0..n)
        .map(|ord| NewChapter {
            ch_key: format!("k{ord}"),
            url: Some(format!("https://example.org/ch/{ord}")),
            title: Some(format!("Chapter {ord}")),
            ch_number: Some(f64::from(i16::try_from(ord).unwrap_or(0))),
            volume: None,
            published_at: Some(now),
            word_count: Some(1500 + ord),
            page_count: None,
            ord,
            extras: serde_json::json!({}),
            first_seen_at: now,
            is_backlog: false,
        })
        .collect();
    app.state
        .store
        .chapters()
        .upsert_batch(wf_core::ids::SourceId(source_id), &chapters, now)
        .await
        .expect("upsert chapters")
}

/// Stores one image blob and returns its key.
pub fn store_image(app: &TestApp, bytes: &[u8]) -> String {
    let meta = BlobMeta::new();
    app.state
        .blobs
        .put(BlobKind::Image, "image/png", bytes, &meta)
        .expect("store blob")
        .key
}

/// A minimal PNG header (IHDR-only), enough for sniffing.
pub fn tiny_png() -> Vec<u8> {
    let mut v = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    v.extend_from_slice(&[0, 0, 0, 13]);
    v.extend_from_slice(b"IHDR");
    v.extend_from_slice(&4u32.to_be_bytes());
    v.extend_from_slice(&4u32.to_be_bytes());
    v.extend_from_slice(&[8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    v
}

/// Attaches a bearer token.
pub fn auth_header(token: &str) -> (&'static str, String) {
    ("Authorization", format!("Bearer {token}"))
}

/// Attaches session cookie + CSRF token.
pub fn session_headers(cookie: &str, csrf: &str) -> [(&'static str, String); 2] {
    [
        ("Cookie", cookie.to_owned()),
        ("X-CSRF-Token", csrf.to_owned()),
    ]
}

// ---------------------------------------------------------------------------
// fake ports
// ---------------------------------------------------------------------------

/// Store-backed replay + broadcast live tail.
pub struct FakeEvents {
    store: Store,
    tx: tokio::sync::broadcast::Sender<Event>,
}

impl FakeEvents {
    /// Builds the fake; the returned sender pushes live events.
    pub fn new(store: Store) -> Arc<Self> {
        let (tx, _rx) = tokio::sync::broadcast::channel(256);
        Arc::new(Self { store, tx })
    }

    /// Broadcasts one live event (sequence numbers come from the store).
    pub async fn emit(&self, event: &Event) -> i64 {
        let seq = self
            .store
            .events()
            .append(event)
            .await
            .expect("append event");
        let mut live = event.clone();
        live.seq = seq;
        let _ = self.tx.send(live);
        seq
    }

    /// Broadcasts one live-only signal (never recorded, so `seq` stays 0),
    /// like the real bus does for routine news.
    pub fn signal(&self, event: &Event) {
        let mut live = event.clone();
        live.seq = 0;
        let _ = self.tx.send(live);
    }
}

/// What the application's bus is to the API: a change is recorded and
/// broadcast by the time the handler answers.
#[async_trait::async_trait]
impl EventSink for FakeEvents {
    async fn publish(&self, event: Event) -> Result<()> {
        self.emit(&event).await;
        Ok(())
    }
}

#[async_trait::async_trait]
impl EventStream for FakeEvents {
    fn subscribe(&self, after: i64) -> BoxStream<'static, Event> {
        let store = self.store.clone();
        let rx = self.tx.subscribe();
        async_stream_unfold(store, after, rx)
    }

    async fn latest_seq(&self) -> Result<i64> {
        let mut cursor = 0i64;
        loop {
            let rows = self.store.events().after(cursor, 100).await?;
            match rows.last() {
                Some(row) => cursor = row.seq,
                None => return Ok(cursor),
            }
        }
    }
}

/// Replay-then-live state machine: pages the store until it runs dry, then
/// follows the broadcast receiver. A `seen` set keeps live events that the
/// replay already covered from being delivered twice; live events at or
/// below `after` are skipped (the client already has them).
fn async_stream_unfold(
    store: Store,
    after: i64,
    rx: tokio::sync::broadcast::Receiver<Event>,
) -> BoxStream<'static, Event> {
    enum Phase {
        Replaying { cursor: i64 },
        Live,
    }
    let state = (
        Phase::Replaying { cursor: after },
        Vec::<Event>::new(),
        rx,
        store,
        std::collections::HashSet::<i64>::new(),
    );
    futures::stream::unfold(
        state,
        move |(mut phase, mut backlog, mut rx, store, mut seen)| async move {
            loop {
                if let Some(event) = backlog.first().cloned() {
                    backlog.remove(0);
                    return Some((event, (phase, backlog, rx, store, seen)));
                }
                match phase {
                    Phase::Replaying { .. } => {
                        let cursor = match phase {
                            Phase::Replaying { cursor } => cursor,
                            Phase::Live => unreachable!(),
                        };
                        let rows = store.events().after(cursor, 50).await.ok()?;
                        match rows.last() {
                            Some(row) => {
                                let next_cursor = row.seq;
                                for row in rows {
                                    if seen.insert(row.seq) {
                                        backlog.push(Event {
                                            seq: row.seq,
                                            at: row.at,
                                            kind: row.kind,
                                            work_id: row.work_id,
                                            source_id: row.source_id,
                                            chapter_id: row.chapter_id,
                                            data: row.data,
                                        });
                                    }
                                }
                                phase = Phase::Replaying {
                                    cursor: next_cursor,
                                };
                            }
                            None => {
                                phase = Phase::Live;
                            }
                        }
                    }
                    Phase::Live => match rx.recv().await {
                        Ok(event) => {
                            // A signal (`seq == 0`) is live-only and has no
                            // position to compare or remember: always forward.
                            if event.seq == 0 || (event.seq > after && seen.insert(event.seq)) {
                                return Some((event, (phase, backlog, rx, store, seen)));
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
                    },
                }
            }
        },
    )
    .boxed()
}

/// In-memory job queue fake.
pub struct FakeJobs {
    next_id: AtomicI64,
    jobs: Mutex<Vec<JobView>>,
}

impl FakeJobs {
    /// An empty queue.
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            next_id: AtomicI64::new(1),
            jobs: Mutex::new(Vec::new()),
        })
    }

    /// Enqueued requests so tests can assert on them.
    pub fn recorded(&self) -> Vec<(String, Value)> {
        self.jobs
            .lock()
            .expect("no poisoning")
            .iter()
            .map(|job| (job.kind.clone(), job.payload.clone()))
            .collect()
    }

    /// One recorded job, as the admin API would show it.
    pub fn view(&self, id: JobId) -> Option<JobView> {
        self.jobs
            .lock()
            .expect("no poisoning")
            .iter()
            .find(|job| job.id == id)
            .cloned()
    }

    /// Settles a recorded job the way the worker would.
    pub fn settle(&self, id: JobId, state: wf_store::JobState, error: Option<String>) {
        let mut jobs = self.jobs.lock().expect("no poisoning");
        if let Some(job) = jobs.iter_mut().find(|job| job.id == id) {
            job.state = state;
            job.last_error = error;
            job.updated_at = Timestamp::now();
        }
    }
}

#[async_trait::async_trait]
impl JobControl for FakeJobs {
    async fn enqueue(&self, job: JobRequest) -> Result<JobId> {
        self.run_now(job).await
    }

    async fn run_now(&self, job: JobRequest) -> Result<JobId> {
        let id = JobId(self.next_id.fetch_add(1, Ordering::SeqCst));
        self.jobs.lock().expect("no poisoning").push(JobView {
            id,
            kind: job.kind,
            dedupe_key: job.dedupe_key,
            payload: job.payload,
            state: wf_store::JobState::Queued,
            run_at: Timestamp::now(),
            attempts: 0,
            max_attempts: 5,
            last_error: None,
            created_at: Timestamp::now(),
            updated_at: Timestamp::now(),
        });
        Ok(id)
    }

    async fn list(&self, limit: usize) -> Result<Vec<JobView>> {
        let jobs = self.jobs.lock().expect("no poisoning");
        Ok(jobs.iter().rev().take(limit).cloned().collect())
    }

    async fn get(&self, id: JobId) -> Result<Option<JobView>> {
        let jobs = self.jobs.lock().expect("no poisoning");
        Ok(jobs.iter().find(|job| job.id == id).cloned())
    }

    async fn retry(&self, id: JobId) -> Result<bool> {
        let mut jobs = self.jobs.lock().expect("no poisoning");
        match jobs.iter_mut().find(|job| job.id == id) {
            Some(job) if job.state == wf_store::JobState::Dead => {
                job.state = wf_store::JobState::Queued;
                job.attempts = 0;
                job.last_error = None;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    async fn cancel(&self, id: JobId) -> Result<bool> {
        let mut jobs = self.jobs.lock().expect("no poisoning");
        match jobs
            .iter()
            .position(|job| job.id == id && job.state == wf_store::JobState::Queued)
        {
            Some(at) => {
                jobs.remove(at);
                Ok(true)
            }
            None => Ok(false),
        }
    }
}

/// Canned metasearch fake.
pub struct FakeSearch {
    updates: Mutex<Vec<SearchUpdate>>,
    /// Whether a search asked for AO3.
    pub ao3: std::sync::atomic::AtomicBool,
}

impl FakeSearch {
    /// A fake that answers with the given updates in order.
    pub fn new() -> Arc<Self> {
        let hit = SearchHit {
            provider: "royalroad".to_owned(),
            ext_id: "123".to_owned(),
            url: "https://www.royalroad.com/fiction/123".to_owned(),
            title: "A Fake Story".to_owned(),
            author: "Someone".to_owned(),
            cover_url: String::new(),
            kind: "text".to_owned(),
            description: "found by the fake".to_owned(),
        };
        let card = SearchCard {
            title: "A Fake Story".to_owned(),
            author: "Someone".to_owned(),
            cover_url: String::new(),
            kind: "text".to_owned(),
            sources: vec![wf_web::ports::CardSource {
                provider: "royalroad".to_owned(),
                ext_id: "123".to_owned(),
                url: "https://www.royalroad.com/fiction/123".to_owned(),
            }],
            ext_ids: json!({}),
            summary: None,
            chapter_count: None,
            updated_at: None,
            tracked: None,
        };
        Arc::new(Self {
            ao3: std::sync::atomic::AtomicBool::new(false),
            updates: Mutex::new(vec![
                SearchUpdate::Hits {
                    provider: "royalroad".to_owned(),
                    hits: vec![hit],
                    error: None,
                },
                SearchUpdate::Cards { cards: vec![card] },
            ]),
        })
    }
}

#[async_trait::async_trait]
impl Search for FakeSearch {
    async fn search(
        &self,
        query: &str,
        _provider: Option<&str>,
    ) -> Result<BoxStream<'static, Result<SearchUpdate>>> {
        let updates = self.updates.lock().expect("no poisoning").clone();
        assert!(!query.is_empty());
        Ok(futures::stream::iter(updates.into_iter().map(Ok)).boxed())
    }

    async fn search_including_ao3(
        &self,
        query: &str,
        provider: Option<&str>,
    ) -> Result<BoxStream<'static, Result<SearchUpdate>>> {
        self.ao3.store(true, std::sync::atomic::Ordering::SeqCst);
        self.search(query, provider).await
    }
}

/// Records content-fetch calls; optionally materialises content like a real
/// worker would.
pub struct FakeContent {
    calls: Mutex<Vec<ChapterId>>,
    /// When true, the fake stores sanitised content for the chapter.
    pub materialise: std::sync::atomic::AtomicBool,
}

impl FakeContent {
    /// A fake that records calls and never stores content.
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
            materialise: std::sync::atomic::AtomicBool::new(false),
        })
    }

    /// Chapters the port was asked to fetch.
    pub fn calls(&self) -> Vec<ChapterId> {
        self.calls.lock().expect("no poisoning").clone()
    }
}

#[async_trait::async_trait]
impl ContentOnDemand for FakeContent {
    async fn fetch_content(&self, chapter_id: ChapterId, _deadline: Duration) -> Result<()> {
        self.calls.lock().expect("no poisoning").push(chapter_id);
        Ok(())
    }
}

/// Seeds a downloaded page for a comic chapter (blob + manifest row).
pub async fn seed_page(app: &TestApp, chapter_id: i64, index: i64, bytes: &[u8]) {
    let key = store_image(app, bytes);
    let meta = app.state.blobs.stat(&key).expect("stat");
    app.state
        .store
        .pages()
        .upsert(&wf_store::NewPage {
            chapter_id: ChapterId(chapter_id),
            page_index: index,
            url: format!("https://cdn.example.org/p{index}.png"),
            src: json!({}),
            blob_key: Some(key),
            width: Some(4),
            height: Some(4),
            content_type: meta.map_or("image/png".to_owned(), |info| info.content_type.clone()),
            state: PageState::Ready,
            fetched_at: Some(Timestamp::now()),
        })
        .await
        .expect("page upsert");
}

/// Marks a chapter read through the store (test-side convenience).
pub async fn mark_read(app: &TestApp, chapter_id: i64) {
    app.state
        .store
        .progress()
        .mark_read(ChapterId(chapter_id), Timestamp::now())
        .await
        .expect("mark read");
}

impl FakeSearch {
    /// Makes the next search report `provider` as having failed, and why.
    pub fn fail(&self, provider: &str, why: &str) {
        self.updates.lock().expect("no poisoning").insert(
            0,
            SearchUpdate::Hits {
                provider: provider.to_owned(),
                hits: Vec::new(),
                error: Some(why.to_owned()),
            },
        );
    }
}
