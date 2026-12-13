//! The binary assembled, driven through its router: what the owner's browser
//! does, in order, against a real store on disk. Nothing here touches the
//! network: no poll runs, no account exists to synchronise.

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
use wf_core::ids::{SourceId, WorkId};
use wf_core::kinds::{Kind, LibraryStatus, PublishStatus};
use wf_core::time::Timestamp;
use wf_store::{NewChapter, NewSource, NewWork};
use wf_web::ports::{job_keys, job_kinds};

type Answer = (StatusCode, HeaderMap, String);

const PASSWORD: &str = "correct-horse-battery-staple";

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

fn get(path: &str) -> Request<Body> {
    Request::builder()
        .uri(path)
        .header(header::ACCEPT, "text/html")
        .body(Body::empty())
        .expect("a request")
}

fn get_as(path: &str, cookie: &str) -> Request<Body> {
    Request::builder()
        .uri(path)
        .header(header::ACCEPT, "text/html")
        .header(header::COOKIE, cookie)
        .body(Body::empty())
        .expect("a request")
}

fn form(path: &str, body: &str) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri(path)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(body.to_owned()))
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

/// The session's CSRF token, from the `<meta>` the page carries for its
/// islands.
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

/// An application whose one account exists and whose session is `cookie`.
async fn owners_browser(dir: &Path) -> (App, String) {
    let app = open(dir).await;
    let (status, headers, body) = send(
        &app,
        form("/setup", &format!("username=owner&password={PASSWORD}")),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
    (app, cookie_of(&headers))
}

/// A tracked Royal Road serial with `chapters` chapters waiting as arrivals.
async fn seed(app: &App, chapters: u32) -> WorkId {
    let store = &app.store;
    let now = Timestamp::now();
    let work = store
        .works()
        .insert(
            &NewWork {
                kind: Kind::Text,
                title: "Mother of Learning".to_owned(),
                title_sort: None,
                author: "nobody103".to_owned(),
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
    let source: SourceId = store
        .sources()
        .insert(
            &NewSource {
                work_id: work,
                provider: "royalroad".to_owned(),
                ext_id: "21220".to_owned(),
                url: "https://www.royalroad.com/fiction/21220".to_owned(),
                title: None,
                author: None,
                description: None,
                cover_url: String::new(),
                kind: Kind::Text,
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
            url: None,
            title: Some(format!("Chapter {number}")),
            ch_number: Some(f64::from(number)),
            volume: None,
            published_at: None,
            word_count: None,
            page_count: None,
            ord: i64::from(number),
            extras: serde_json::Value::Null,
            first_seen_at: now,
            is_backlog: false,
        })
        .collect();
    store
        .chapters()
        .upsert_batch(source, &rows, now)
        .await
        .expect("chapters");
    work
}

#[test]
fn the_job_kinds_and_keys_agree_across_crates() {
    use wf_sync::job_kinds as engine;
    assert_eq!(job_kinds::POLL_SOURCE, engine::POLL_SOURCE);
    assert_eq!(job_kinds::POLL_SWEEP, engine::POLL_SWEEP);
    assert_eq!(job_kinds::TRACK_SOURCE, engine::TRACK_SOURCE);
    assert_eq!(job_kinds::IMPORT_OPML, engine::IMPORT_OPML);
    assert_eq!(job_kinds::FETCH_CONTENT, engine::FETCH_CONTENT);
    assert_eq!(job_kinds::FETCH_PAGES, engine::FETCH_PAGES);
    // The web layer queues the owner's "download what is missing" under the
    // name of the act; the engine's handler is registered under it.
    assert_eq!(job_kinds::APPLY_ARCHIVE_POLICY, engine::APPLY_POLICY);
    for id in [1, 42, 9_876] {
        let source = SourceId(id);
        assert_eq!(job_keys::poll(id), wf_sync::poll_key(source));
        assert_eq!(job_keys::poll_full(id), wf_sync::poll_full_key(source));
    }
}

#[tokio::test]
async fn every_job_kind_the_process_enqueues_has_a_handler() {
    let dir = tempfile::tempdir().expect("a directory");
    let app = open(dir.path()).await;
    for kind in [
        job_kinds::POLL_SOURCE,
        job_kinds::POLL_SWEEP,
        job_kinds::TRACK_SOURCE,
        job_kinds::IMPORT_OPML,
        job_kinds::FETCH_CONTENT,
        job_kinds::FETCH_PAGES,
        job_kinds::APPLY_ARCHIVE_POLICY,
        wf_sync::job_kinds::REFRESH_COVER,
        wf_sync::job_kinds::GC,
    ] {
        assert!(app.sync.handles(kind), "no handler for {kind}");
    }
    // Nothing enqueues a link job, and nothing runs one: linking lives in
    // the metasearch crate, which registers nothing.
    assert!(!app.sync.handles(wf_sync::job_kinds::LINK_WORK));
    app.store.close().await;
}

#[tokio::test]
async fn every_host_is_governed_by_its_own_engine() {
    let dir = tempfile::tempdir().expect("a directory");
    let app = open(dir.path()).await;
    let rates: BTreeMap<String, (f64, u32)> = app
        .pipeline
        .host_states()
        .into_iter()
        .map(|state| (state.host, (state.rate_rps, state.max_concurrent)))
        .collect();
    let rate = |host: &str| rates.get(host).copied();
    // AO3 asks to be talked to slowly: one at a time, five seconds apart.
    assert_eq!(rate("archiveofourown.org"), Some((0.2, 1)));
    assert_eq!(rate("forums.spacebattles.com"), Some((1.0, 4)));
    assert_eq!(rate("forum.questionablequesting.com"), Some((0.5, 2)));
    assert_eq!(rate("www.royalroad.com"), Some((1.0, 2)));
    // An engine with an API host and an image host names all three.
    assert_eq!(rate("api.mangadex.org"), Some((2.0, 4)));
    assert_eq!(rate("uploads.mangadex.org"), Some((2.0, 4)));
    assert_eq!(rate("cdn.atsu.moe"), Some((0.33, 2)));
    app.store.close().await;
}

#[tokio::test]
async fn before_there_is_an_account_everything_sends_the_browser_to_the_gate() {
    let dir = tempfile::tempdir().expect("a directory");
    let app = open(dir.path()).await;
    let (status, headers, body) = send(&app, get("/")).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
    assert_eq!(headers[header::LOCATION], "/login");
    let (status, headers, body) = send(&app, get("/login")).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "no account yet: {body}");
    assert_eq!(headers[header::LOCATION], "/setup");
    let (status, headers, page) = send(&app, get("/setup")).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains("action=\"/setup\""));
    assert_eq!(headers[header::CONTENT_SECURITY_POLICY], wf_ui::CSP);
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    app.store.close().await;
}

#[tokio::test]
async fn the_first_account_is_created_signed_in_and_stays_the_only_one() {
    let dir = tempfile::tempdir().expect("a directory");
    let app = open(dir.path()).await;

    // A password under eight characters is refused, and the page says so.
    let (status, _, page) = send(&app, form("/setup", "username=owner&password=short")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{page}");
    assert!(page.contains("role=\"alert\""), "{page}");
    assert!(page.contains("8 characters"), "{page}");
    assert!(page.contains("value=\"owner\""), "the account is refilled");
    assert!(!page.contains("value=\"short\""), "the password never is");

    // The first account is created and signed in at once.
    let (status, headers, body) = send(
        &app,
        form("/setup", &format!("username=owner&password={PASSWORD}")),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
    assert_eq!(headers[header::LOCATION], "/");
    let cookie = cookie_of(&headers);
    assert!(!cookie.is_empty());

    // A second account cannot be made, and the gate stays shut.
    let (status, _, _) = send(
        &app,
        form("/setup", &format!("username=other&password={PASSWORD}")),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, headers, _) = send(&app, get_as("/setup", &cookie)).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(headers[header::LOCATION], "/login");

    // A wrong password is refused without saying which part was wrong.
    let (status, _, page) = send(
        &app,
        form("/login", "username=owner&password=not-the-password"),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{page}");
    assert!(page.contains("invalid credentials"), "{page}");
    app.store.close().await;
}

#[tokio::test]
async fn the_issue_is_shown_and_changed_through_its_page() {
    let dir = tempfile::tempdir().expect("a directory");
    let (app, cookie) = owners_browser(dir.path()).await;

    // Empty: nothing waits.
    let (status, _, page) = send(&app, get_as("/", &cookie)).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains("Nothing new."), "{page}");

    let work = seed(&app, 2).await;
    let (status, headers, page) = send(&app, get_as("/", &cookie)).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(
        page.contains("Mother of Learning"),
        "the arrival is on the roll"
    );
    assert!(page.contains("0 of 2 read"), "{page}");
    assert!(
        page.contains(&format!("w{work}")),
        "the row's id for the island"
    );
    assert!(!page.contains("preview-note"), "this is not the preview");
    assert_eq!(headers[header::CONTENT_SECURITY_POLICY], wf_ui::CSP);
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    let csrf = csrf_of(&page);
    assert!(!csrf.is_empty());

    let (status, _, data) = send(&app, get_as("/inbox/data", &cookie)).await;
    assert_eq!(status, StatusCode::OK, "{data}");
    let data: serde_json::Value = serde_json::from_str(&data).expect("the view-model");
    assert_eq!(data["preview"], false);
    assert_eq!(data["endpoints"]["confirm"], "/inbox/read");
    assert_eq!(data["endpoints"]["check"], "/api/v2/poll");
    // The island reads the issue again whole, and follows the stream.
    assert_eq!(data["endpoints"]["data"], "/inbox/data");
    assert_eq!(data["endpoints"]["events"], "/api/v2/events");
    assert_eq!(data["issue"]["unread"], 2);

    // A change without the token is refused; with it, it is made.
    let row = format!("{{\"id\":\"w{work}\",\"read\":true}}");
    let (status, _, body) = send(&app, post_json_as("/inbox/read", &cookie, None, &row)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let wrong = post_json_as(
        "/inbox/read",
        &cookie,
        Some(&csrf),
        r#"{"id":"nope","read":true}"#,
    );
    let (status, _, body) = send(&app, wrong).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, _, body) = send(
        &app,
        post_json_as("/inbox/read", &cookie, Some(&csrf), &row),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, r#"{"changed":2,"ok":true}"#);
    // The change is on the stream, for the issue open in another tab.
    assert!(
        announced(&app, |event| {
            event.kind == wf_core::events::EventKind::ProgressChanged && event.work_id == Some(work)
        })
        .await,
        "the progress change was not announced"
    );
    let (status, _, page) = send(&app, get_as("/", &cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("Nothing new."), "filed out: {page}");

    // Undo brings the newest chapter back.
    let undo = format!("{{\"id\":\"w{work}\",\"read\":false}}");
    let (status, _, body) = send(
        &app,
        post_json_as("/inbox/read", &cookie, Some(&csrf), &undo),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, r#"{"changed":1,"ok":true}"#);
    let (status, _, data) = send(&app, get_as("/inbox/data", &cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(data.contains("\"unread\":1"), "{data}");
    app.store.close().await;
}

/// A change of progress made through the API is announced on the stream
/// with the chapter it concerns.
#[tokio::test]
async fn a_progress_change_made_through_the_api_is_announced() {
    let dir = tempfile::tempdir().expect("a directory");
    let (app, cookie) = owners_browser(dir.path()).await;
    let work = seed(&app, 2).await;
    let (status, _, page) = send(&app, get_as("/", &cookie)).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let csrf = csrf_of(&page);

    let source = app
        .store
        .sources()
        .list_for_work(work)
        .await
        .expect("the sources")
        .into_iter()
        .find(|source| source.is_primary)
        .expect("a primary source");
    let chapter = app
        .store
        .chapters()
        .list_for_source(source.id)
        .await
        .expect("the chapters")
        .into_iter()
        .find(|chapter| chapter.read_at.is_none())
        .expect("an unread chapter");
    let (status, _, body) = send(
        &app,
        post_json_as(
            &format!("/api/v2/chapters/{}/read", chapter.id.0),
            &cookie,
            Some(&csrf),
            "{}",
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        announced(&app, |event| {
            event.kind == wf_core::events::EventKind::ProgressChanged
                && event.chapter_id == Some(chapter.id)
                && event.work_id == Some(work)
                && event.data["read"] == true
        })
        .await,
        "the API's progress change was not announced"
    );
    app.store.close().await;
}

/// Whether a recorded event of the application's stream passes `test`.
async fn announced(app: &App, test: impl Fn(&wf_store::EventRecord) -> bool) -> bool {
    app.store
        .events()
        .after(0, 100)
        .await
        .expect("the events")
        .iter()
        .any(test)
}

#[tokio::test]
async fn the_api_the_assets_and_the_unknown_share_the_router() {
    let dir = tempfile::tempdir().expect("a directory");
    let (app, cookie) = owners_browser(dir.path()).await;

    // The API answers the same session.
    let (status, _, body) = send(&app, get_as("/api/v2/auth/me", &cookie)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("owner"), "{body}");
    let (status, _, body) = send(&app, get("/healthz")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // The API answers JSON to a client that asks for JSON; a browser
    // navigation without a session is sent to the gate instead.
    let anonymous = Request::builder()
        .uri("/api/v2/auth/me")
        .header(header::ACCEPT, "application/json")
        .body(Body::empty())
        .expect("a request");
    let (status, _, body) = send(&app, anonymous).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");

    // A bundled asset is cached for good; the service worker is not.
    let css = wf_ui::assets::css_url();
    let (status, headers, _) = send(&app, get(&css)).await;
    assert_eq!(status, StatusCode::OK, "{css}");
    assert_eq!(
        headers[header::CACHE_CONTROL],
        "public, max-age=31536000, immutable"
    );
    let worker = format!("{}sw.js", wf_ui::ASSETS_PREFIX);
    let (status, headers, _) = send(&app, get(&worker)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CACHE_CONTROL], "no-cache");
    let (status, _, _) = send(&app, get("/assets/nothing.js")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // What does not exist says so, in the caller's language.
    let (status, _, page) = send(&app, get_as("/nowhere", &cookie)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(page.contains("No such page"), "{page}");
    let (status, _, body) = send(&app, get_as("/api/v2/nowhere", &cookie)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(body.contains("error"), "{body}");
    app.store.close().await;
}
