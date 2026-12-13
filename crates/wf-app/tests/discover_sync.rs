//! The Discover and Sync pages, driven through the real router: what the
//! owner's browser does, against a real store on disk. Nothing here touches
//! the network — a metasearch's stream is the island's work in a browser,
//! so the router tests hold only what the page itself answers.

// Tests may assert freely.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::Path;

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use http_body_util::BodyExt as _;
use tower::ServiceExt as _;
use wf_app::app::App;
use wf_app::atsu::CLIENT_SECRET;
use wf_app::config::{Config, CookieSecure, Paths};
use wf_core::kinds::{Kind, LibraryStatus, PublishStatus};
use wf_core::time::Timestamp;
use wf_store::{NewSyncAccount, NewWork};

type Answer = (StatusCode, HeaderMap, String);

const PASSWORD: &str = "correct-horse-battery-staple";

/// A configuration with a public URL, so the atsu.moe round trip has a way
/// back and the page can say what it is.
fn config(dir: &Path) -> Config {
    let mut config = Config::default();
    config.server.addr = "127.0.0.1:0".into();
    config.server.cookie_secure = CookieSecure::Never;
    config.server.public_url = Some("https://wfp.example.org".to_owned());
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

/// The application with one secret from the environment: that field is the
/// deployment's, and the page must show it as fixed.
async fn open_with_client_secret(dir: &Path) -> App {
    let lookup = |name: &str| (name == CLIENT_SECRET).then(|| "from-the-environment".to_owned());
    App::open_with(config(dir), &lookup)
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

fn get_json_as(path: &str, cookie: &str) -> Request<Body> {
    Request::builder()
        .uri(path)
        .header(header::ACCEPT, "application/json")
        .header(header::COOKIE, cookie)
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

/// A tracked Royal Road serial, as the library holds it.
async fn seed_royalroad(app: &App) -> i64 {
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
                ext_ids: std::collections::BTreeMap::new(),
                legacy_kind: None,
                legacy_id: None,
            },
            now,
        )
        .await
        .expect("a work");
    store
        .sources()
        .insert(
            &wf_store::NewSource {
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
        .track(work, wf_core::kinds::LibraryStatus::Reading, now)
        .await
        .expect("tracked");
    work.0
}

/// An atsu.moe account as the round trip would leave one.
async fn seed_atsu_account(app: &App, status: &str) -> i64 {
    app.store
        .sync()
        .account_create(
            &NewSyncAccount {
                provider: "atsu".to_owned(),
                mode: "official".to_owned(),
                label: "atsu.moe".to_owned(),
                secret: String::new(),
                status: status.to_owned(),
                options: serde_json::Value::Null,
            },
            Timestamp::now(),
        )
        .await
        .expect("an account")
}

// ------------------------------------------------------------- discover ---

#[tokio::test]
async fn discover_lists_the_engines_and_promises_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (app, cookie) = owners_browser(dir.path()).await;

    let (status, headers, page) = send(&app, get_as("/discover", &cookie)).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(headers[header::CONTENT_SECURITY_POLICY], wf_ui::CSP);
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    // The search, in the URL: a GET form.
    assert!(page.contains(r#"action="/discover""#), "{page}");
    assert!(page.contains(r#"name="q""#), "{page}");
    // The engines a search reaches, before anyone searches: Royal Road and
    // friends, AO3 on request, nothing claiming a result.
    assert!(page.contains(r#"data-dsc-engine="royalroad""#), "{page}");
    assert!(page.contains("Royal Road"), "{page}");
    assert!(page.contains("on request"), "{page}");
    assert!(!page.contains("off — set in the configuration"), "{page}");
    assert!(!page.contains("0 found"), "{page}");
    assert!(!page.contains("searching"), "{page}");
    // No query, no library section, and the word to a browser without JS.
    assert!(!page.contains("In your library"), "{page}");
    assert!(page.contains("<noscript>"), "{page}");
    // The island and its data are on the page.
    assert!(page.contains(r#"data-island="discover""#), "{page}");
    assert!(page.contains("/api/v2/search"), "{page}");
    let csrf = csrf_of(&page);
    assert!(!csrf.is_empty());
    app.store.close().await;
}

#[tokio::test]
async fn discover_answers_from_the_library_first() {
    let dir = tempfile::tempdir().unwrap();
    let (app, cookie) = owners_browser(dir.path()).await;
    let work = seed_royalroad(&app).await;

    let (status, page_of_q) = {
        let (status, _, page) = send(&app, get_as("/discover?q=mother", &cookie)).await;
        (status, page)
    };
    assert_eq!(status, StatusCode::OK, "{page_of_q}");
    assert!(page_of_q.contains("In your library"), "{page_of_q}");
    assert!(page_of_q.contains("Mother of Learning"), "{page_of_q}");
    assert!(
        page_of_q.contains(&format!("href=\"/works/{work}\"")),
        "{page_of_q}"
    );
    assert!(page_of_q.contains("nobody103"), "{page_of_q}");

    // Nothing in the shelves says so plainly.
    let (_, _, nothing) = send(&app, get_as("/discover?q=zzznope", &cookie)).await;
    assert!(
        nothing.contains("Nothing in your library matches \u{201c}zzznope\u{201d}."),
        "it names what was looked for: {nothing}"
    );

    // The engine strip stands beside the library answer.
    assert!(
        page_of_q.contains(r#"data-dsc-engine="royalroad""#),
        "{page_of_q}"
    );
    app.store.close().await;
}

#[tokio::test]
async fn an_address_query_names_the_story_instead_of_searching() {
    let dir = tempfile::tempdir().unwrap();
    let (app, cookie) = owners_browser(dir.path()).await;
    let work = seed_royalroad(&app).await;

    let (_, _, page) = send(
        &app,
        get_as(
            "/discover?q=https%3A%2F%2Fwww.royalroad.com%2Ffiction%2F21220",
            &cookie,
        ),
    )
    .await;
    assert!(page.contains("This is a story at Royal Road."), "{page}");
    assert!(page.contains(r#"action="/discover/track""#), "{page}");
    assert!(page.contains("Track this address"), "{page}");
    // The address is not searched: the library section is not on the page
    // even though the story is in it.
    assert!(!page.contains("In your library"), "{page}");
    let _ = work;
    app.store.close().await;
}

#[tokio::test]
async fn tracking_an_address_queues_the_job_and_comes_back() {
    let dir = tempfile::tempdir().unwrap();
    let (app, cookie) = owners_browser(dir.path()).await;
    let csrf = {
        let (_, _, page) = send(&app, get_as("/discover", &cookie)).await;
        csrf_of(&page)
    };

    // A change without the token is refused.
    let (status, _, body) = send(
        &app,
        form_as(
            "/discover/track",
            &cookie,
            "url=https://www.royalroad.com/fiction/1",
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    // With it, the job is queued and the browser is sent back to the page.
    let (status, headers, _) = send(
        &app,
        form_as(
            "/discover/track",
            &cookie,
            &format!(
                "csrf_token={csrf}&url={}",
                "https%3A%2F%2Fwww.royalroad.com%2Ffiction%2F99"
            ),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
    let location = headers[header::LOCATION].to_str().unwrap();
    assert!(
        location.starts_with("/discover?q=https%3A%2F%2F"),
        "{location}"
    );
    assert!(location.contains("started=1"), "{location}");
    let (_, _, page) = send(&app, get_as(location, &cookie)).await;
    assert!(page.contains("Tracking has started"), "{page}");

    // The job is really there: one track_source, deduped by its location.
    let jobs = app.store.jobs().recent(10).await.unwrap();
    assert_eq!(jobs.len(), 1, "{jobs:?}");
    assert_eq!(jobs[0].kind, "track_source");

    // An address no engine handles is refused with a word, not a job.
    let (status, _, body) = send(
        &app,
        form_as(
            "/discover/track",
            &cookie,
            &format!("csrf_token={csrf}&url=https%3A%2F%2Fexample.com%2Fx"),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("No site here handles that address"), "{body}");
    app.store.close().await;
}

#[tokio::test]
async fn resolve_names_the_work_a_location_became() {
    let dir = tempfile::tempdir().unwrap();
    let (app, cookie) = owners_browser(dir.path()).await;
    let work = seed_royalroad(&app).await;

    let (status, _, body) = send(
        &app,
        get_as("/discover/resolve?provider=royalroad&ext_id=21220", &cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, format!(r#"{{"work_id":{work}}}"#), "{body}");

    let (status, _, body) = send(
        &app,
        get_as("/discover/resolve?provider=royalroad&ext_id=999", &cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, r#"{"work_id":null}"#, "{body}");

    // A browser without a session is not answered.
    let (status, _, _) = send(
        &app,
        Request::builder()
            .uri("/discover/resolve?provider=royalroad&ext_id=21220")
            .header(header::ACCEPT, "application/json")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_ne!(
        status,
        StatusCode::OK,
        "an anonymous resolve must not answer"
    );
    app.store.close().await;
}

// ----------------------------------------------------------------- sync ---

#[tokio::test]
async fn sync_holds_the_app_the_facts_and_no_account_yet() {
    let dir = tempfile::tempdir().unwrap();
    let (app, cookie) = owners_browser(dir.path()).await;

    let (status, headers, page) = send(&app, get_as("/sync", &cookie)).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(headers[header::CONTENT_SECURITY_POLICY], wf_ui::CSP);
    // What is missing, said exactly: the deployment has a public URL, so
    // only the developer app is missing.
    assert!(page.contains("Developer app"), "{page}");
    assert!(page.contains("No developer app yet"), "{page}");
    assert!(!page.contains("public_url"), "{page}");
    assert!(!page.contains("Connect atsu.moe"), "{page}");
    // The redirect address the app would be registered with.
    assert!(
        page.contains("value=\"https://wfp.example.org/sync/atsu/callback\""),
        "{page}"
    );
    // The deployment's facts, with where they are set.
    assert!(page.contains("Set in the configuration"), "{page}");
    assert!(
        page.contains("Direction — pull — atsu.moe to this server"),
        "{page}"
    );
    assert!(page.contains("Write-back — off"), "{page}");
    // No account is connected.
    assert!(page.contains("No account is connected."), "{page}");
    // A secret is never shown back: the fields say only that it is not
    // set, and no password input carries a value.
    assert!(!page.contains("type=\"password\" value="), "{page}");
    assert_eq!(page.matches("is not set.</p>").count(), 3, "{page}");
    app.store.close().await;
}

#[tokio::test]
async fn the_developer_app_is_set_on_the_page_and_the_token_is_owed() {
    let dir = tempfile::tempdir().unwrap();
    let (app, cookie) = owners_browser(dir.path()).await;
    let csrf = {
        let (_, _, page) = send(&app, get_as("/sync", &cookie)).await;
        csrf_of(&page)
    };

    // Without the token: refused.
    let (status, _, body) = send(
        &app,
        post_json_as(
            "/sync/atsu/settings",
            &cookie,
            None,
            r#"{"field":"client_id","value":"client-1"}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    // With it: set, and the page turns ready.
    let (status, _, body) = send(
        &app,
        post_json_as(
            "/sync/atsu/settings",
            &cookie,
            Some(&csrf),
            r#"{"field":"client_id","value":" client-1 "}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, r#"{"forgotten":0,"ok":true}"#, "{body}");
    let (_, _, page) = send(&app, get_as("/sync", &cookie)).await;
    assert!(page.contains("Connect atsu.moe"), "{page}");
    assert!(page.contains("value=\"client-1\""), "{page}");
    assert!(!page.contains("No developer app yet"), "{page}");

    // A field that is not one of the three is refused.
    let (status, _, body) = send(
        &app,
        post_json_as(
            "/sync/atsu/settings",
            &cookie,
            Some(&csrf),
            r#"{"field":"cookies","value":"x"}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    app.store.close().await;
}

#[tokio::test]
async fn a_field_the_configuration_provides_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let app = open_with_client_secret(dir.path()).await;
    let (status, headers, body) = send(
        &app,
        form("/setup", &format!("username=owner&password={PASSWORD}")),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
    let cookie = cookie_of(&headers);
    let (_, _, page) = send(&app, get_as("/sync", &cookie)).await;
    let csrf = csrf_of(&page);

    // The page shows the environment's secret as fixed.
    assert!(
        page.contains("Set in the configuration — change it there."),
        "{page}"
    );
    let (status, _, body) = send(
        &app,
        post_json_as(
            "/sync/atsu/settings",
            &cookie,
            Some(&csrf),
            r#"{"field":"client_secret","value":"another"}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body.contains("set in this deployment's configuration"),
        "{body}"
    );
    app.store.close().await;
}

#[tokio::test]
async fn changing_the_app_forgets_the_accounts_and_says_how_many() {
    let dir = tempfile::tempdir().unwrap();
    let (app, cookie) = owners_browser(dir.path()).await;
    let csrf = {
        let (_, _, page) = send(&app, get_as("/sync", &cookie)).await;
        csrf_of(&page)
    };
    send(
        &app,
        post_json_as(
            "/sync/atsu/settings",
            &cookie,
            Some(&csrf),
            r#"{"field":"client_id","value":"client-1"}"#,
        ),
    )
    .await;
    seed_atsu_account(&app, "connected").await;

    // The same client id is not a change, and forgets nothing.
    let (_, _, body) = send(
        &app,
        post_json_as(
            "/sync/atsu/settings",
            &cookie,
            Some(&csrf),
            r#"{"field":"client_id","value":"client-1"}"#,
        ),
    )
    .await;
    assert_eq!(body, r#"{"forgotten":0,"ok":true}"#, "{body}");

    // A new app forgets the account whose tokens the old one issued.
    let (status, _, body) = send(
        &app,
        post_json_as(
            "/sync/atsu/settings",
            &cookie,
            Some(&csrf),
            r#"{"field":"client_id","value":"client-2"}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, r#"{"forgotten":1,"ok":true}"#, "{body}");
    let accounts = app.store.sync().accounts().await.unwrap();
    assert!(accounts.is_empty(), "{accounts:?}");
    app.store.close().await;
}

#[tokio::test]
async fn the_round_trip_is_a_post_and_ends_on_the_page() {
    let dir = tempfile::tempdir().unwrap();
    let (app, cookie) = owners_browser(dir.path()).await;

    // A GET that would send the browser away is not allowed: another page
    // must not be able to start the trip.
    let (status, _, _) = send(&app, get_as("/sync/atsu/connect", &cookie)).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{status}");

    // Not configured, the POST comes back to the page refused.
    let csrf = {
        let (_, _, page) = send(&app, get_as("/sync", &cookie)).await;
        csrf_of(&page)
    };
    let (status, headers, _) = send(
        &app,
        form_as("/sync/atsu/connect", &cookie, &format!("csrf_token={csrf}")),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(headers[header::LOCATION], "/sync?atsu=refused");

    // The callback without a waiting trip is refused the same way, and the
    // reason is in the log, not in the URL.
    let (status, headers, _) =
        send(&app, get_as("/sync/atsu/callback?state=x&code=y", &cookie)).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(headers[header::LOCATION], "/sync?atsu=refused");

    // The page says which way each outcome went.
    let (_, _, page) = send(&app, get_as("/sync?atsu=refused", &cookie)).await;
    assert!(page.contains("atsu.moe was not connected"), "{page}");
    assert!(page.contains("Start again from Connect"), "{page}");
    app.store.close().await;
}

#[tokio::test]
async fn the_connected_outcome_and_an_account_row_are_shown_honestly() {
    let dir = tempfile::tempdir().unwrap();
    let (app, cookie) = owners_browser(dir.path()).await;
    // One account waiting for its first sync, one whose last sync failed.
    seed_atsu_account(&app, "pending").await;
    let failed = seed_atsu_account(&app, "connected").await;
    app.store
        .sync()
        .account_set_status(
            failed,
            "error",
            Some("atsu.moe answered 502 for /api/library.pull"),
            None,
            Timestamp::now(),
        )
        .await
        .unwrap();

    let (_, _, page) = send(&app, get_as("/sync?atsu=connected", &cookie)).await;
    assert!(page.contains("atsu.moe is connected"), "{page}");
    assert!(
        page.contains("first sync runs when the worker gets to it"),
        "{page}"
    );
    // The pending account is pending, not connected.
    assert!(
        page.contains("pending — its first sync is queued"),
        "{page}"
    );
    // The failed account shows its error in full.
    assert!(
        page.contains("atsu.moe answered 502 for /api/library.pull"),
        "{page}"
    );
    assert!(page.contains("0 works linked"), "{page}");
    app.store.close().await;
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // one flow, read in order
async fn sync_now_queues_and_disconnect_destroys_without_undo() {
    let dir = tempfile::tempdir().unwrap();
    let (app, cookie) = owners_browser(dir.path()).await;
    let account = seed_atsu_account(&app, "connected").await;
    let csrf = {
        let (_, _, page) = send(&app, get_as("/sync", &cookie)).await;
        csrf_of(&page)
    };

    // Without the token, both are refused.
    let (status, _, _) = send(
        &app,
        post_json_as(
            &format!("/sync/atsu/{account}/disconnect"),
            &cookie,
            None,
            "{}",
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, _) = send(
        &app,
        post_json_as(&format!("/sync/atsu/{account}/sync"), &cookie, None, "{}"),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Sync now answers with a real queued job.
    let (status, _, body) = send(
        &app,
        post_json_as(
            &format!("/sync/atsu/{account}/sync"),
            &cookie,
            Some(&csrf),
            "{}",
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
    let job_id = parsed["job_id"].as_i64().expect("a job id");
    let job = app
        .store
        .jobs()
        .get(wf_core::ids::JobId(job_id))
        .await
        .unwrap();
    assert!(job.is_some(), "{body}");
    assert_eq!(job.unwrap().kind, "sync_account");

    // An account that does not exist is not queued for.
    let (status, _, _) = send(
        &app,
        post_json_as("/sync/atsu/999/sync", &cookie, Some(&csrf), "{}"),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Disconnect destroys the stored token: no undo, and it is refused for
    // accounts that are not atsu.moe's.
    app.store
        .sync()
        .account_create(
            &NewSyncAccount {
                provider: "elsewhere".to_owned(),
                mode: "official".to_owned(),
                label: "elsewhere".to_owned(),
                secret: String::new(),
                status: "connected".to_owned(),
                options: serde_json::Value::Null,
            },
            Timestamp::now(),
        )
        .await
        .unwrap();
    let accounts = app.store.sync().accounts().await.unwrap();
    let other = accounts
        .iter()
        .find(|a| a.provider == "elsewhere")
        .unwrap()
        .id;
    let (status, _, body) = send(
        &app,
        post_json_as(
            &format!("/sync/atsu/{other}/disconnect"),
            &cookie,
            Some(&csrf),
            "{}",
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    let (status, _, body) = send(
        &app,
        post_json_as(
            &format!("/sync/atsu/{account}/disconnect"),
            &cookie,
            Some(&csrf),
            "{}",
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, r#"{"ok":true,"removed":true}"#, "{body}");
    let accounts = app
        .store
        .sync()
        .accounts()
        .await
        .unwrap()
        .into_iter()
        .filter(|a| a.provider == "atsu")
        .count();
    assert_eq!(accounts, 0);
    app.store.close().await;
}

/// Tracks a prose work of `title`, with no source.
async fn track_titled(app: &App, title: &str) -> wf_core::ids::WorkId {
    let now = Timestamp::now();
    let id = app
        .store
        .works()
        .insert(&NewWork::text(title), now)
        .await
        .unwrap();
    app.store
        .library()
        .track(id, LibraryStatus::Reading, now)
        .await
        .unwrap();
    id
}

/// A shelf of fifty-six answers to "mother", and one work that does not
/// answer it: the id of the first answer and of the other.
async fn seed_mothers(app: &App) -> (i64, i64) {
    let first = seed_royalroad(app).await;
    for n in 1..=55 {
        track_titled(app, &format!("Mother of Learning, volume {n}")).await;
    }
    let other = track_titled(app, "The Colour of Magic").await.0;
    (first, other)
}

#[tokio::test]
async fn discover_shows_one_page_of_the_shelfs_answers_and_points_at_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let (app, cookie) = owners_browser(dir.path()).await;
    let (first, other) = seed_mothers(&app).await;

    let (status, _, page) = send(&app, get_as("/discover?q=mother", &cookie)).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(
        page.matches("data-dsc-lib-hit=").count(),
        20,
        "one page of answers: {page}"
    );
    assert!(
        page.contains(r#"href="/library?q=mother""#),
        "the rest are one link away: {page}"
    );
    assert!(
        !page.contains(&format!("w{other}\"")),
        "a title without the word is not an answer: {page}"
    );
    let payload = page
        .split(r#"<script type="application/json" data-island="discover">"#)
        .nth(1)
        .and_then(|rest| rest.split("</script>").next())
        .expect("the island's payload");
    let payload: serde_json::Value = serde_json::from_str(payload).unwrap();
    assert_eq!(payload["libraryMore"], true);
    assert_eq!(payload["endpoints"]["library"], "/discover/library");

    // What the island reads when a search is typed: the same answers as JSON.
    let (status, _, body) = send(&app, get_json_as("/discover/library?q=mother", &cookie)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let answer: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(answer["q"], "mother");
    assert_eq!(answer["hits"].as_array().unwrap().len(), 20, "{body}");
    assert_eq!(answer["more"], true, "{body}");
    assert!(
        answer["hits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|hit| hit["workId"] == first),
        "{body}"
    );
    assert!(!body.contains(&format!("\"workId\":{other}")), "{body}");

    // A word cut in the middle of a title is still an answer…
    let (_, _, body) = send(&app, get_json_as("/discover/library?q=colour", &cookie)).await;
    assert!(
        body.contains(&format!("\"workId\":{other}")),
        "the shelf's search, the same on both pages: {body}"
    );

    // …and nothing, or an address, asks for nothing.
    let (_, _, body) = send(&app, get_json_as("/discover/library?q=", &cookie)).await;
    let answer: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(answer["hits"].as_array().unwrap().len(), 0, "{body}");
    assert_eq!(answer["more"], false, "{body}");
    let (_, _, body) = send(
        &app,
        get_json_as(
            "/discover/library?q=https%3A%2F%2Fwww.royalroad.com%2Ffiction%2F21220",
            &cookie,
        ),
    )
    .await;
    let answer: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert!(answer["hits"].as_array().unwrap().is_empty(), "{body}");
    app.store.close().await;
}

#[tokio::test]
async fn the_shelfs_own_search_pages_through_a_long_answer() {
    let dir = tempfile::tempdir().unwrap();
    let (app, cookie) = owners_browser(dir.path()).await;
    let (_first, other) = seed_mothers(&app).await;

    // A page of it, then a link to the rest, then the rest — fifty-six
    // answers over two pages, none twice, the other work in neither.
    let (status, _, shelf) = send(&app, get_as("/library?q=mother", &cookie)).await;
    assert_eq!(status, StatusCode::OK, "{shelf}");
    let next = shelf
        .split(r#"data-more="1" href=""#)
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .expect("a search longer than a page offers the next");
    // As a browser would read it out of the page.
    let next = next.replace("&amp;", "&");
    assert!(next.starts_with("/library?q=mother&cursor="), "{next}");
    let (status, _, rest) = send(&app, get_as(&next, &cookie)).await;
    assert_eq!(status, StatusCode::OK, "{rest}");
    assert!(
        !rest.contains("data-more="),
        "the last of the answers, and no more: {rest}"
    );
    // The rows each page lists, by the work they are for.
    let rows_of = |html: &str| -> Vec<String> {
        html.split("data-row-id=\"w")
            .skip(1)
            .filter_map(|after| after.split('"').next().map(ToOwned::to_owned))
            .collect()
    };
    let first_page = rows_of(&shelf);
    assert_eq!(first_page.len(), 50, "a page is fifty: {shelf}");
    let mut listed = first_page;
    listed.extend(rows_of(&rest));
    let mut unique = listed.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(
        (unique.len(), listed.len()),
        (56, 56),
        "every answer once: {shelf}{rest}"
    );
    assert!(
        !unique.contains(&other.to_string()),
        "the other work is not among them"
    );
    app.store.close().await;
}
