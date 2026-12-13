//! The Library and the Work page, driven through the real router on a
//! seeded store: what the owner's browser asks for, in order. The job
//! queue never runs here (the workers start only in `serve`), so nothing
//! touches the network; the one add that is followed to its end is
//! completed by hand, as the worker would have.

// Tests may assert freely.
#![allow(clippy::expect_used, clippy::unwrap_used)]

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

fn get_as(path: &str, cookie: &str) -> Request<Body> {
    Request::builder()
        .uri(path)
        .header(header::ACCEPT, "text/html")
        .header(header::COOKIE, cookie)
        .body(Body::empty())
        .expect("a request")
}

fn get_json_as(path: &str, cookie: &str) -> Request<Body> {
    Request::builder()
        .uri(path)
        .header(header::ACCEPT, "application/json")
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

fn form_as(path: &str, cookie: &str, body: &str) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri(path)
        .header(header::COOKIE, cookie)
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

fn delete_json_as(path: &str, cookie: &str, csrf: Option<&str>) -> Request<Body> {
    let mut request = Request::builder()
        .method("DELETE")
        .uri(path)
        .header(header::COOKIE, cookie)
        .header(header::ACCEPT, "application/json");
    if let Some(csrf) = csrf {
        request = request.header("x-csrf-token", csrf);
    }
    request.body(Body::empty()).expect("a request")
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

/// A tracked serial: `chapters` chapters, the first `read` of them read.
/// The arguments are the fixture's own facts (site id included), so the
/// count is the fixture's, not a smell.
#[allow(clippy::too_many_arguments)]
async fn seed(
    app: &App,
    title: &str,
    author: &str,
    provider: &str,
    ext_id: &str,
    kind: Kind,
    chapters: u32,
    read: u32,
) -> WorkId {
    let store = &app.store;
    let now = Timestamp::now();
    let work = store
        .works()
        .insert(
            &NewWork {
                kind,
                title: title.to_owned(),
                title_sort: None,
                author: author.to_owned(),
                description: "A seeded serial for the router to show.".to_owned(),
                cover_key: None,
                publish_status: PublishStatus::Ongoing,
                started_at: None,
                aliases: Vec::new(),
                tags: Vec::new(),
                ext_ids: std::collections::BTreeMap::new(),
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
                provider: provider.to_owned(),
                ext_id: ext_id.to_owned(),
                url: format!("https://example.com/{title}"),
                title: None,
                author: Some(author.to_owned()),
                description: None,
                cover_url: String::new(),
                kind,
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
            ch_key: format!("ch-{title}-{number}"),
            url: None,
            title: Some(format!("{title} {number}")),
            ch_number: Some(f64::from(number)),
            volume: None,
            published_at: None,
            word_count: Some(3_800),
            page_count: (kind == Kind::Comic).then_some(19),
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
    let stored = store.chapters().list_for_source(source).await.unwrap();
    for chapter in stored.iter().take(usize::try_from(read).unwrap_or(0)) {
        store
            .progress()
            .mark_read(chapter.id, now)
            .await
            .expect("read");
    }
    work
}

/// Stops the app's store when the test is done.
async fn close(app: &App) {
    app.store.close().await;
}

#[tokio::test]
async fn the_shelf_shows_the_library_and_is_csp_clean() {
    let dir = tempfile::tempdir().expect("a directory");
    let (app, cookie) = owners_browser(dir.path()).await;

    // An empty shelf says so and offers the paste-a-URL field.
    let (status, _, page) = send(&app, get_as("/library", &cookie)).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains("The shelf is empty."), "{page}");
    assert!(
        page.contains("Paste the address of a story to follow it"),
        "{page}"
    );

    let work = seed(
        &app,
        "Mother of Learning",
        "nobody103",
        "royalroad",
        "21220",
        Kind::Text,
        3,
        1,
    )
    .await;
    let (status, headers, page) = send(&app, get_as("/library", &cookie)).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains("Mother of Learning"), "{page}");
    assert!(page.contains(&format!("data-row-id=\"w{work}\"")), "{page}");
    assert!(page.contains("1 of 3 read"), "{page}");
    assert!(page.contains("2 parts waiting"), "{page}");
    assert!(
        !page.contains("preview-note"),
        "this is not the preview: {page}"
    );
    assert_eq!(headers[header::CONTENT_SECURITY_POLICY], wf_ui::CSP);
    assert!(page.contains("data-island=\"library\""));
    assert!(page.contains("data-island-target=\"library\""));
    let csrf = csrf_of(&page);
    assert!(!csrf.is_empty());

    // The masthead holds the store's totals.
    assert!(page.contains("1</span> stories"), "{page}");
    assert!(page.contains("2</span> parts to read"), "{page}");

    // The status filter excludes the row, server-side.
    let (status, _, page) = send(&app, get_as("/library?status=finished", &cookie)).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains("No stories match."), "{page}");

    // The search finds by title and reports itself.
    let (status, _, page) = send(&app, get_as("/library?q=learning", &cookie)).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains("Mother of Learning"), "{page}");
    assert!(
        !page.contains("Nothing on the shelf matches"),
        "the search found the row: {page}"
    );

    // The worded next page answers the island's fetches with the same
    // cursor semantics as the API.
    let (status, _, body) = send(
        &app,
        get_json_as("/library/more?status=all&sort=recently_updated", &cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let data: serde_json::Value = serde_json::from_str(&body).expect("the page's JSON");
    assert_eq!(data["hasMore"], false);
    assert_eq!(data["rows"].as_array().map(Vec::len), Some(1));
    assert_eq!(data["rows"][0]["id"], format!("w{work}"));
    assert_eq!(data["rows"][0]["facts"][0], "nobody103");

    close(&app).await;
}

#[tokio::test]
async fn the_shelf_pages_with_the_stores_keyset() {
    let dir = tempfile::tempdir().expect("a directory");
    let (app, cookie) = owners_browser(dir.path()).await;
    for i in 0..55 {
        let title = format!("Serial {i:03}");
        let title2 = title.clone();
        seed(
            &app,
            &title2,
            "author",
            if i % 2 == 0 {
                "royalroad"
            } else {
                "spacebattles"
            },
            &format!("ext-{i}"),
            Kind::Text,
            5,
            0,
        )
        .await;
    }

    // The first page holds 50 rows and a cursor.
    let (status, _, page) = send(&app, get_as("/library", &cookie)).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let rows = page.matches("data-row-id=").count();
    assert_eq!(rows, 50, "the first page is 50 rows");
    assert!(page.contains("Show more"), "{page}");

    // The island's fetch returns the next 5, and says the shelf ends.
    let marker = "data-island=\"library\">";
    let start = page.find(marker).expect("the payload") + marker.len();
    let end = start + page[start..].find("</script>").expect("the payload ends");
    let payload: serde_json::Value =
        serde_json::from_str(&page[start..end]).expect("the payload is JSON");
    let cursor = payload["cursor"].as_str().expect("a cursor");
    let (status, _, body) = send(
        &app,
        get_json_as(&format!("/library/more?cursor={cursor}"), &cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let data: serde_json::Value = serde_json::from_str(&body).expect("the page's JSON");
    assert_eq!(data["hasMore"], false);
    assert_eq!(data["rows"].as_array().map(Vec::len), Some(5));

    // The provider filter narrows server-side.
    let (status, _, page) = send(&app, get_as("/library?source=spacebattles", &cookie)).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let rows = page.matches("data-row-id=").count();
    assert_eq!(rows, 27, "the odd-numbered serials are SpaceBattles");

    close(&app).await;
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // the whole fallback flow, end to end
async fn the_no_js_add_is_refused_enqueued_and_reported() {
    let dir = tempfile::tempdir().expect("a directory");
    let (app, cookie) = owners_browser(dir.path()).await;
    let (_, _, page) = send(&app, get_as("/library", &cookie)).await;
    let csrf = csrf_of(&page);

    // An address no engine handles is refused at once, without a job.
    let (status, _, body) = send(
        &app,
        form_as(
            "/library/add",
            &cookie,
            &format!("url=https://nowhere.example.com/story&csrf_token={csrf}"),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("not a story we can follow"), "{body}");

    // A known location queues the same job as the API and comes back with
    // the one-shot report.
    let (status, headers, _) = send(
        &app,
        form_as(
            "/library/add",
            &cookie,
            &format!("url=https://www.royalroad.com/fiction/21220&csrf_token={csrf}"),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER, "the form redirects");
    let location = headers[header::LOCATION]
        .to_str()
        .expect("the location header")
        .to_owned();
    assert!(location.starts_with("/library?added="), "{location}");

    // The report says the first check is out (the queue does not run here).
    let (status, _, page) = send(&app, get_as(&location, &cookie)).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(
        page.contains("Adding — the first check is running"),
        "{page}"
    );

    // What the worker would have done, done by hand: the work, its source,
    // the library row, its chapters — then the job completes.
    let job_id = location
        .strip_prefix("/library?added=")
        .and_then(|id| id.parse::<i64>().ok())
        .expect("a job id");
    let now = Timestamp::now();
    let work = seed(
        &app,
        "Mother of Learning",
        "nobody103",
        "royalroad",
        "21220",
        Kind::Text,
        3,
        0,
    )
    .await;
    // What the worker would do: claim the job, do the work (done by hand
    // above, without the network), finish the job.
    let claimed = app
        .store
        .jobs()
        .claim("test", Timestamp::now())
        .await
        .expect("the job is claimed")
        .expect("our job is the next due one");
    assert_eq!(claimed.id.0, job_id);
    app.store
        .jobs()
        .complete(wf_core::ids::JobId(job_id), now)
        .await
        .expect("the job completes");
    let (status, _, page) = send(&app, get_as(&location, &cookie)).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains("Added — 3 chapters."), "{page}");
    assert!(page.contains("Open the work"), "{page}");

    // A failed job reports what went wrong, with the words the island
    // shows after its own failure.
    let (_, headers, _) = send(
        &app,
        form_as(
            "/library/add",
            &cookie,
            &format!("url=https://www.royalroad.com/fiction/99998&csrf_token={csrf}"),
        ),
    )
    .await;
    let location = headers[header::LOCATION]
        .to_str()
        .expect("the location header")
        .to_owned();
    let job_id = location
        .strip_prefix("/library?added=")
        .and_then(|id| id.parse::<i64>().ok())
        .expect("a job id");
    // The worker walks the job through its attempts; only the last one
    // marks it dead. Claim past each backoff, fail, again.
    let mut attempt: u32 = 0;
    loop {
        // Each claim stands past the backoff the last fail scheduled.
        let due = now.plus(std::time::Duration::from_secs(
            3_600 * u64::from(attempt + 1),
        ));
        let claimed = app
            .store
            .jobs()
            .claim("test", due)
            .await
            .expect("the job is claimed")
            .expect("our job is the next due one");
        assert_eq!(claimed.id.0, job_id);
        let attempts = claimed.attempts + 1;
        app.store
            .jobs()
            .fail(
                wf_core::ids::JobId(job_id),
                "the site refused the listing",
                due,
            )
            .await
            .expect("the attempt fails");
        attempt += 1;
        if attempts >= 5 {
            break;
        }
    }
    let (status, _, page) = send(&app, get_as(&location, &cookie)).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains("Adding failed"), "{page}");
    assert!(page.contains("the site refused the listing"), "{page}");

    close(&app).await;
    let _ = work;
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // the page and every control its island posts to
async fn the_work_page_shows_the_serial_and_the_v2_controls_change_it() {
    let dir = tempfile::tempdir().expect("a directory");
    let (app, cookie) = owners_browser(dir.path()).await;
    let work = seed(
        &app,
        "Mother of Learning",
        "nobody103",
        "royalroad",
        "21220",
        Kind::Text,
        6,
        2,
    )
    .await;

    let (status, _, page) = send(&app, get_as(&format!("/works/{work}"), &cookie)).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains("Mother of Learning"), "{page}");
    assert!(page.contains("nobody103"), "{page}");
    assert!(page.contains("Royal Road"), "{page}");
    assert!(page.contains("ongoing"), "{page}");
    // The chapters: plates in one column, read outlined, unread solid.
    let plates_solid = page.matches("class=\"plate\"").count();
    let plates_read = page.matches("class=\"plate plate--read\"").count();
    assert_eq!(plates_solid, 4, "four unread parts");
    assert_eq!(plates_read, 2, "two read parts");
    assert!(page.contains("2 of 6 read"), "{page}");
    assert!(page.contains("0 offline"), "{page}");
    assert!(page.contains("Mark everything up to here read"), "{page}");
    assert!(page.contains("data-island=\"work\""));
    assert!(page.contains("data-island-target=\"work\""));
    // The stop-tracking dialog is server-rendered.
    assert!(page.contains("Stop tracking this serial?"), "{page}");
    let csrf = csrf_of(&page);

    // The controls post to the API the island names, with the session's
    // token — and without it, the change is refused.
    let (status, _, body) = send(
        &app,
        post_json_as(
            &format!("/api/v2/works/{work}/status"),
            &cookie,
            None,
            "{\"status\":\"caught_up\"}",
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, _, body) = send(
        &app,
        post_json_as(
            &format!("/api/v2/works/{work}/status"),
            &cookie,
            Some(&csrf),
            "{\"status\":\"caught_up\"}",
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, _, page) = send(&app, get_as(&format!("/works/{work}"), &cookie)).await;
    assert!(
        page.contains("<option value=\"caught_up\" selected=\"selected\">"),
        "the status select follows the store: {page}"
    );

    // Marking one chapter read through the API moves the page's figures.
    let chapters = {
        let source = app
            .store
            .sources()
            .list_for_work(work)
            .await
            .unwrap()
            .remove(0);
        app.store
            .chapters()
            .list_for_source(source.id)
            .await
            .unwrap()
    };
    let third = &chapters[2];
    let (status, _, body) = send(
        &app,
        post_json_as(
            &format!("/api/v2/chapters/{}/read", third.id.0),
            &cookie,
            Some(&csrf),
            "{}",
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, _, page) = send(&app, get_as(&format!("/works/{work}"), &cookie)).await;
    assert!(page.contains("3 of 6 read"), "{page}");

    // Read-through up to the fifth chapter marks the lot.
    let fifth = &chapters[4];
    let (status, _, body) = send(
        &app,
        post_json_as(
            &format!("/api/v2/works/{work}/read-through"),
            &cookie,
            Some(&csrf),
            &format!("{{\"chapter_id\":{}}}", fifth.id.0),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, _, page) = send(&app, get_as(&format!("/works/{work}"), &cookie)).await;
    assert!(page.contains("5 of 6 read"), "{page}");

    // The part the owner stopped at opens the resume band. Part-way is a
    // progress on the library row.
    let now = Timestamp::now();
    app.store
        .progress()
        .set_progress(
            &[chapters[5].id],
            0.62,
            None,
            wf_store::ProgressOrigin::Local,
            now,
        )
        .await
        .unwrap();
    app.store
        .library()
        .get(work)
        .await
        .unwrap()
        .expect("the library row");
    // current_chapter_id moves with the reader; set it the way the reader
    // does, through the progress API on a chapter of this work.
    let (status, _, body) = send(
        &app,
        post_json_as(
            &format!("/api/v2/chapters/{}/progress", chapters[5].id.0),
            &cookie,
            Some(&csrf),
            "{\"progress\":0.62}",
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, _, page) = send(&app, get_as(&format!("/works/{work}"), &cookie)).await;
    assert!(page.contains("Continue reading"), "{page}");
    assert!(page.contains("62% in"), "{page}");

    // Alternate sources: list, add, remove.
    let (status, _, body) = send(
        &app,
        get_json_as(&format!("/api/v2/works/{work}/sources"), &cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // A new location is created; posting it again is refused as tracked.
    let (status, _, body) = send(
        &app,
        post_json_as(
            &format!("/api/v2/works/{work}/sources"),
            &cookie,
            Some(&csrf),
            "{\"url\":\"https://www.royalroad.com/fiction/999\"}",
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (status, _, body) = send(
        &app,
        post_json_as(
            &format!("/api/v2/works/{work}/sources"),
            &cookie,
            Some(&csrf),
            "{\"url\":\"https://www.royalroad.com/fiction/999\"}",
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let (status, _, body) = send(
        &app,
        post_json_as(
            &format!("/api/v2/works/{work}/sources"),
            &cookie,
            Some(&csrf),
            "{\"url\":\"https://forums.spacebattles.com/threads/worm.123/\"}",
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (_, _, page) = send(&app, get_as(&format!("/works/{work}"), &cookie)).await;
    assert!(page.contains("SpaceBattles"), "{page}");
    assert!(page.contains("Also on"), "{page}");
    // Removing it: the page no longer names it.
    let source_id = app
        .store
        .sources()
        .list_for_work(work)
        .await
        .unwrap()
        .into_iter()
        .find(|source| source.provider == "spacebattles")
        .map(|source| source.id.0)
        .expect("the alternate source");
    let (status, _, body) = send(
        &app,
        delete_json_as(
            &format!("/api/v2/sources/{source_id}"),
            &cookie,
            Some(&csrf),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, _, page) = send(&app, get_as(&format!("/works/{work}"), &cookie)).await;
    assert!(
        !page.contains("data-source-id=") || !page.contains("SpaceBattles"),
        "the removed source leaves the page: {page}"
    );

    close(&app).await;
}

#[tokio::test]
async fn a_work_that_does_not_exist_says_so() {
    let dir = tempfile::tempdir().expect("a directory");
    let (app, cookie) = owners_browser(dir.path()).await;
    let (status, _, page) = send(&app, get_as("/works/424242", &cookie)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{page}");
    assert!(page.contains("No such serial"), "{page}");
    close(&app).await;
}

#[tokio::test]
async fn dropping_and_restoring_a_work_moves_it_between_the_shelf_and_the_dropped_view() {
    let dir = tempfile::tempdir().expect("a directory");
    let (app, cookie) = owners_browser(dir.path()).await;
    let worm = seed(
        &app,
        "Worm",
        "Wildbow",
        "spacebattles",
        "100",
        Kind::Text,
        6,
        2,
    )
    .await;
    let mol = seed(
        &app,
        "Mother of Learning",
        "nobody103",
        "royalroad",
        "21220",
        Kind::Text,
        4,
        1,
    )
    .await;

    let (status, _, shelf) = send(&app, get_as("/library", &cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(shelf.contains("Worm") && shelf.contains("Mother of Learning"));
    let csrf = csrf_of(&shelf);

    let (status, _, empty_dropped) = send(&app, get_as("/library?status=dropped", &cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(empty_dropped.contains("Nothing is dropped."));

    let (status, _, work_before) = send(&app, get_as(&format!("/works/{worm}"), &cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(work_before.contains("data-work-action=\"drop\""));
    assert!(!work_before.contains("data-work-dropped"));

    // Drop Worm via the API route the shelf and work islands call.
    let (status, _, body) = send(
        &app,
        post_json_as(
            &format!("/api/v2/works/{worm}/drop"),
            &cookie,
            Some(&csrf),
            "{}",
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Shelf no longer lists Worm and counts it separately beside "Dropped".
    let (status, _, shelf) = send(&app, get_as("/library", &cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!shelf.contains("Worm") && shelf.contains("Mother of Learning"));
    assert!(shelf.contains("Dropped — 1"));
    assert!(shelf.contains("data-mast=\"lib-works\">1<"));

    // The Dropped view lists Worm with its notice and Restore actions.
    let (status, _, dropped_page) = send(&app, get_as("/library?status=dropped", &cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(dropped_page.contains("Worm") && !dropped_page.contains("Mother of Learning"));
    assert!(dropped_page.contains("data-shelf-dropped-note"));
    assert!(dropped_page.contains("data-row-action=\"restore\""));
    assert!(dropped_page.contains("data-menu-action=\"restore\""));

    let (status, _, more_body) =
        send(&app, get_json_as("/library/more?status=dropped", &cookie)).await;
    assert_eq!(status, StatusCode::OK, "{more_body}");
    let more: serde_json::Value = serde_json::from_str(&more_body).expect("json");
    assert_eq!(more["rows"].as_array().map(Vec::len), Some(1));
    assert_eq!(more["dropped"], 1);
    assert_eq!(more["works"], 1);

    // Work page wears the dropped band and keeps reading progress.
    let (status, _, work_dropped) = send(&app, get_as(&format!("/works/{worm}"), &cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(work_dropped.contains("data-work-dropped"));
    assert!(work_dropped.contains("data-work-action=\"restore\""));
    assert!(!work_dropped.contains("data-work-action=\"drop\""));
    assert!(work_dropped.contains("2 of 6 read"));

    // Restore brings Worm back everywhere.
    let (status, _, body) = send(
        &app,
        post_json_as(
            &format!("/api/v2/works/{worm}/restore"),
            &cookie,
            Some(&csrf),
            "{}",
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, _, shelf) = send(&app, get_as("/library", &cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(shelf.contains("Worm") && shelf.contains("Mother of Learning"));
    assert!(shelf.contains("data-mast=\"lib-works\">2<"));

    let (status, _, empty_dropped) = send(&app, get_as("/library?status=dropped", &cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(empty_dropped.contains("Nothing is dropped."));

    let (status, _, work_restored) = send(&app, get_as(&format!("/works/{worm}"), &cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!work_restored.contains("data-work-dropped"));
    assert!(work_restored.contains("data-work-action=\"drop\""));
    assert!(work_restored.contains("2 of 6 read"));

    let _ = mol;
    close(&app).await;
}
