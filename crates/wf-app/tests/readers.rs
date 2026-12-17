//! The two readers, driven through the real router against a seeded store:
//! a chapter's copy stored as a blob and opened at `/read/{id}`, a comic's
//! manifest opened at `/comic/{id}`, the handover between them, progress
//! moving through the API, and the one rule above all of it — opening a
//! chapter never marks it read. Nothing here touches the network.

// Tests may assert freely.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::path::Path;

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use http_body_util::BodyExt as _;
use tower::ServiceExt as _;
use wf_app::app::App;
use wf_app::config::{Config, CookieSecure, Paths};
use wf_content::blob::{BlobKind, BlobMeta};
use wf_core::ids::{ChapterId, SourceId, WorkId};
use wf_core::kinds::{Kind, LibraryStatus, PublishStatus};
use wf_core::time::Timestamp;
use wf_store::{NewChapter, NewPage, NewSource, NewWork, PageState};

type Answer = (StatusCode, HeaderMap, String);

const PASSWORD: &str = "correct-horse-battery-staple";
const PROSE: &str = "<p>Rain walked across the roof, and the river ran uphill for exactly one rod.</p>\
<blockquote><p>The river only ever counts five.</p></blockquote>";

fn config(dir: &Path) -> Config {
    let mut config = Config::default();
    config.server.addr = "127.0.0.1:0".into();
    config.server.cookie_secure = CookieSecure::Never;
    config.store.sqlite_path = dir.join("wfp.db");
    config.paths = Paths {
        data_dir: dir.to_path_buf(),
        blobs: dir.join("blobs"),
        http_cache: dir.join("http-cache"),
        providers: None,
        secret_key: dir.join("secret.key"),
        log_dir: None,
    };
    config
}

async fn open(dir: &Path) -> App {
    App::open_with(config(dir), &|_| None)
        .await
        .expect("the application opens")
}

async fn send(app: &App, request: Request<Body>) -> Answer {
    let response = app
        .router
        .clone()
        .oneshot(request)
        .await
        .expect("the router answers");
    let status = response.status();
    let headers = response.headers().clone();
    let body = response
        .into_body()
        .collect()
        .await
        .expect("a body")
        .to_bytes();
    (status, headers, String::from_utf8_lossy(&body).into_owned())
}

fn get_as(path: &str, cookie: &str) -> Request<Body> {
    Request::builder()
        .uri(path)
        .header(header::ACCEPT, "text/html")
        .header(header::COOKIE, cookie)
        .body(Body::empty())
        .expect("a request")
}

fn post_json_as(path: &str, cookie: &str, csrf: Option<&str>, body: &str) -> Request<Body> {
    let mut request = Request::builder()
        .method("POST")
        .uri(path)
        .header(header::COOKIE, cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json");
    if let Some(csrf) = csrf {
        request = request.header("x-csrf-token", csrf);
    }
    request
        .body(Body::from(body.to_owned()))
        .expect("a request")
}

fn csrf_of(page: &str) -> String {
    let marker = "name=\"csrf-token\" content=\"";
    let start = page.find(marker).expect("the page carries a token") + marker.len();
    let end = start + page[start..].find('"').expect("the token ends");
    page[start..end].to_owned()
}

fn cookie_of(headers: &HeaderMap) -> String {
    let set = headers
        .get(header::SET_COOKIE)
        .and_then(|value| value.to_str().ok())
        .expect("a session cookie");
    set.split(';').next().unwrap_or_default().to_owned()
}

async fn owners_browser(dir: &Path) -> (App, String) {
    let app = open(dir).await;
    let (status, headers, body) = send(
        &app,
        Request::builder()
            .method("POST")
            .uri("/setup")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(format!("username=owner&password={PASSWORD}")))
            .expect("a request"),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
    (app, cookie_of(&headers))
}

/// A tracked serial of `chapters` chapters. `comic` makes the source (and
/// therefore the work) a manga.
async fn seed(app: &App, comic: bool, chapters: u32) -> (WorkId, SourceId) {
    let store = &app.store;
    let now = Timestamp::now();
    let work = store
        .works()
        .insert(
            &NewWork {
                kind: if comic { Kind::Comic } else { Kind::Text },
                title: "Sentinel".to_owned(),
                title_sort: None,
                author: "H. Vale".to_owned(),
                description: String::new(),
                cover_key: None,
                publish_status: PublishStatus::Ongoing,
                started_at: None,
                aliases: Vec::new(),
                tags: Vec::new(),
                ext_ids: BTreeMap::new(),
                legacy_kind: None,
                legacy_id: None,
            },
            now,
        )
        .await
        .expect("a work");
    let source = store
        .sources()
        .insert(
            &NewSource {
                work_id: work,
                provider: if comic { "mangadex" } else { "royalroad" }.to_owned(),
                ext_id: "21220".to_owned(),
                url: "https://example.com/serial".to_owned(),
                title: None,
                author: None,
                description: None,
                cover_url: String::new(),
                kind: if comic { Kind::Comic } else { Kind::Text },
                publish_status: PublishStatus::Ongoing,
                is_primary: true,
                priority: 0,
                enabled: true,
            },
            now,
        )
        .await
        .expect("a source");
    store
        .library()
        .track(work, LibraryStatus::Reading, now)
        .await
        .expect("tracked");
    let rows: Vec<NewChapter> = (1..=chapters)
        .map(|number| NewChapter {
            ch_key: format!("ch-{number}"),
            url: Some(format!("https://example.com/serial/{number}")),
            title: Some(format!("Part {number}")),
            ch_number: Some(f64::from(number)),
            volume: None,
            published_at: None,
            word_count: None,
            page_count: None,
            ord: i64::from(number),
            extras: serde_json::Value::Null,
            first_seen_at: now,
            is_backlog: true,
        })
        .collect();
    store
        .chapters()
        .upsert_batch(source, &rows, now)
        .await
        .expect("chapters");
    (work, source)
}

/// Stores sanitised-looking prose as chapter 2's offline copy.
async fn store_prose(app: &App, chapter: ChapterId) {
    let mut meta = BlobMeta::new();
    meta.set("chapter_id", chapter.0.to_string());
    let blob = app
        .blobs
        .put(
            BlobKind::Text,
            "text/html; charset=utf-8",
            PROSE.as_bytes(),
            &meta,
        )
        .expect("a blob");
    app.store
        .chapters()
        .set_content(chapter, &blob.key, "deadbeef", Some(42), Timestamp::now())
        .await
        .expect("content set");
}

async fn chapter_of(app: &App, source: SourceId, ord: i64) -> ChapterId {
    app.store
        .chapters()
        .list_for_source(source)
        .await
        .expect("chapters")
        .into_iter()
        .find(|chapter| chapter.ord == ord)
        .expect("the chapter exists")
        .id
}

/// A PNG header imagesize can read: signature, IHDR, 64x32.
fn png_header(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    bytes.extend_from_slice(&[0, 0, 0, 13]);
    bytes.extend_from_slice(b"IHDR");
    bytes.extend_from_slice(&width.to_be_bytes());
    bytes.extend_from_slice(&height.to_be_bytes());
    bytes.extend_from_slice(&[8, 2, 0, 0, 0, 0, 0, 0, 0]);
    bytes
}

/// Gives a comic chapter six pages: five downloaded (one with dimensions),
/// one a placeholder.
async fn seed_pages(app: &App, chapter: ChapterId) {
    let store = &app.store;
    for index in 0..5i64 {
        let bytes = png_header(64, 96);
        let mut meta = BlobMeta::new();
        meta.set("page", index.to_string());
        let blob = app
            .blobs
            .put(BlobKind::Image, "image/png", &bytes, &meta)
            .expect("a page blob");
        let page = NewPage {
            chapter_id: chapter,
            page_index: index,
            url: format!("https://example.com/page-{index}.png"),
            src: serde_json::Value::Null,
            blob_key: Some(blob.key),
            width: Some(64),
            height: Some(96),
            content_type: "image/png".to_owned(),
            state: PageState::Ready,
            fetched_at: Some(Timestamp::now()),
        };
        store.pages().upsert(&page).await.expect("a page");
    }
    let placeholder = NewPage {
        chapter_id: chapter,
        page_index: 5,
        url: "https://example.com/page-5.png".to_owned(),
        src: serde_json::Value::Null,
        blob_key: None,
        width: None,
        height: None,
        content_type: "image/png".to_owned(),
        state: PageState::Pending,
        fetched_at: None,
    };
    store
        .pages()
        .upsert(&placeholder)
        .await
        .expect("a placeholder page");
}

#[tokio::test]
async fn the_reader_opens_a_stored_chapter_at_its_place() {
    let dir = tempfile::tempdir().expect("a directory");
    let (app, cookie) = owners_browser(dir.path()).await;
    let (_work, source) = seed(&app, false, 3).await;
    let mid = chapter_of(&app, source, 2).await;
    store_prose(&app, mid).await;
    app.store
        .progress()
        .set_progress(
            &[mid],
            0.4,
            None,
            wf_store::ProgressOrigin::Local,
            Timestamp::now(),
        )
        .await
        .expect("progress");

    let (status, headers, page) = send(&app, get_as(&format!("/read/{}", mid.0), &cookie)).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(headers[header::CONTENT_SECURITY_POLICY], wf_ui::CSP);
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    // The stored copy is the page, sanitised HTML and nothing else.
    assert!(page.contains("Rain walked across the roof"), "{page}");
    assert!(page.contains("data-island=\"reader\""));
    assert!(page.contains("Sentinel"));
    assert!(page.contains("Part 2"));
    assert!(page.contains("42 words"), "{page}");
    // The stored fraction stands before any script runs.
    assert!(page.contains("aria-valuenow=\"40\""), "{page}");
    assert!(page.contains("40%"));
    // The way out, the neighbours, the source.
    assert!(page.contains("/works/"), "{page}");
    assert!(page.contains("/read/"), "neighbour links");
    assert!(page.contains("Open at the source"));
    // Reading never marks read: the chapter is still unread, and the page
    // says the button does that, not the reading.
    let stored = app
        .store
        .chapters()
        .get(mid)
        .await
        .expect("the chapter")
        .expect("it exists");
    assert!(stored.read_at.is_none());
    assert!(page.contains("never marks a part read"));
    // The island has what it needs to save the place.
    let csrf = csrf_of(&page);
    assert!(!csrf.is_empty());
    let token = format!("\"progress\":\"/api/v2/chapters/{}/progress\"", mid.0);
    assert!(page.contains(&token), "{page}");
    app.store.close().await;
}

#[tokio::test]
async fn an_unstored_chapter_shows_a_real_fetching_state() {
    let dir = tempfile::tempdir().expect("a directory");
    let (app, cookie) = owners_browser(dir.path()).await;
    let (_work, source) = seed(&app, false, 2).await;
    let last = chapter_of(&app, source, 2).await;
    let (status, _, page) = send(&app, get_as(&format!("/read/{}", last.0), &cookie)).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains("Fetching the chapter"), "{page}");
    assert!(page.contains("data-fetch-state=\"pending\""));
    assert!(!page.contains("Rain walked across the roof"));
    app.store.close().await;
}

#[tokio::test]
async fn a_comic_chapter_hands_over_and_the_comic_opens() {
    let dir = tempfile::tempdir().expect("a directory");
    let (app, cookie) = owners_browser(dir.path()).await;
    let (_work, source) = seed(&app, true, 2).await;
    let chapter = chapter_of(&app, source, 1).await;
    seed_pages(&app, chapter).await;

    // The text reader hands a comic chapter over.
    let (status, headers, _) = send(&app, get_as(&format!("/read/{}", chapter.0), &cookie)).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "the handover");
    assert_eq!(headers[header::LOCATION], format!("/comic/{}", chapter.0));

    // The comic reader opens on the manifest, placeholders included.
    let (status, _, page) = send(&app, get_as(&format!("/comic/{}", chapter.0), &cookie)).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains("comic-strip"), "{page}");
    assert!(page.contains("data-island=\"comic\""));
    assert!(
        page.contains("width=\"64\" height=\"96\""),
        "dimensions reserved"
    );
    assert!(
        page.contains("comic-page__slot") && page.contains("Not downloaded yet."),
        "the sixth page keeps a box that says so"
    );
    assert!(
        page.contains("data-comic-fetch disabled"),
        "its way in is there, inert until the island runs"
    );
    assert!(
        page.contains("1 / 6"),
        "the stored fraction names the first page"
    );
    assert!(page.contains("never marks a part read"));
    let stored = app
        .store
        .chapters()
        .get(chapter)
        .await
        .expect("the chapter")
        .expect("it exists");
    assert!(stored.read_at.is_none(), "opening never marks read");

    // The fetch of the missing pages is queued through the page module.
    let page_csrf = csrf_of(&page);
    let (status, _, body) = send(
        &app,
        post_json_as(
            &format!("/comic/{}/fetch", chapter.0),
            &cookie,
            Some(&page_csrf),
            "{}",
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("\"ok\":true"), "{body}");
    app.store.close().await;
}

#[tokio::test]
async fn a_prose_chapter_hands_back_from_the_comic_reader() {
    let dir = tempfile::tempdir().expect("a directory");
    let (app, cookie) = owners_browser(dir.path()).await;
    let (_work, source) = seed(&app, false, 1).await;
    let chapter = chapter_of(&app, source, 1).await;
    let (status, headers, _) = send(&app, get_as(&format!("/comic/{}", chapter.0), &cookie)).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(headers[header::LOCATION], format!("/read/{}", chapter.0));
    app.store.close().await;
}

#[tokio::test]
async fn progress_moves_through_the_api_and_back_into_the_page() {
    let dir = tempfile::tempdir().expect("a directory");
    let (app, cookie) = owners_browser(dir.path()).await;
    let (_work, source) = seed(&app, false, 1).await;
    let chapter = chapter_of(&app, source, 1).await;
    store_prose(&app, chapter).await;
    let (_, _, page) = send(&app, get_as(&format!("/read/{}", chapter.0), &cookie)).await;
    let csrf = csrf_of(&page);

    // Without the token the change is refused; with it, the page picks the
    // fraction up on the next render.
    let (status, _, body) = send(
        &app,
        post_json_as(
            &format!("/api/v2/chapters/{}/progress", chapter.0),
            &cookie,
            None,
            r#"{"progress":0.66}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, _, body) = send(
        &app,
        post_json_as(
            &format!("/api/v2/chapters/{}/progress", chapter.0),
            &cookie,
            Some(&csrf),
            r#"{"progress":0.66}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, _, page) = send(&app, get_as(&format!("/read/{}", chapter.0), &cookie)).await;
    assert!(page.contains("66%"), "{page}");
    // Still unread: a fraction is a place, not a verdict.
    let stored = app
        .store
        .chapters()
        .get(chapter)
        .await
        .expect("the chapter")
        .expect("it exists");
    assert!(stored.read_at.is_none());
    app.store.close().await;
}

#[tokio::test]
async fn the_legacy_scroll_offset_travels_to_the_island() {
    let dir = tempfile::tempdir().expect("a directory");
    let (app, cookie) = owners_browser(dir.path()).await;
    let (_work, source) = seed(&app, false, 1).await;
    let now = Timestamp::now();
    // The importer carries the pixel offset in the chapter's extras; it is
    // written at creation, which is how this seed does it too.
    let legacy = NewChapter {
        ch_key: "ch-legacy".to_owned(),
        url: None,
        title: Some("From the old app".to_owned()),
        ch_number: None,
        volume: None,
        published_at: None,
        word_count: None,
        page_count: None,
        ord: 99,
        extras: serde_json::json!({ "legacy_scroll_px": 14_738.5 }),
        first_seen_at: now,
        is_backlog: true,
    };
    app.store
        .chapters()
        .upsert_batch(source, &[legacy], now)
        .await
        .expect("the chapter");
    let chapter = chapter_of(&app, source, 99).await;
    let (_, _, page) = send(&app, get_as(&format!("/read/{}", chapter.0), &cookie)).await;
    assert!(page.contains("\"legacyPx\":14738.5"), "{page}");
    app.store.close().await;
}

#[tokio::test]
async fn an_unknown_chapter_says_so() {
    let dir = tempfile::tempdir().expect("a directory");
    let (app, cookie) = owners_browser(dir.path()).await;
    let (status, _, page) = send(&app, get_as("/read/999999", &cookie)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{page}");
    assert!(page.contains("No such chapter"), "{page}");
    let (status, _, page) = send(&app, get_as("/comic/999999", &cookie)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{page}");
    app.store.close().await;
}

#[tokio::test]
async fn an_anonymous_browser_is_sent_to_the_gate() {
    let dir = tempfile::tempdir().expect("a directory");
    let (app, _cookie) = owners_browser(dir.path()).await;
    let (_work, source) = seed(&app, false, 1).await;
    let chapter = chapter_of(&app, source, 1).await;
    let (status, headers, _) = send(&app, get_as(&format!("/read/{}", chapter.0), "")).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(headers[header::LOCATION], "/login");
    app.store.close().await;
}

#[test]
fn png_headers_are_legible() {
    let bytes = png_header(64, 96);
    let dims = wf_content::image::image_dimensions(&bytes).expect("a header");
    assert_eq!(dims, (64, 96));
}
