//! The gate pages through the real router: what the assembly tests assert
//! about the routes, plus what the redesigned cover owes the owner — the
//! title said once, the theme kept through a refusal, the account refilled
//! and never the password, the alert slot, and a closed setup.

// Tests may assert freely.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::Path;

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use http_body_util::BodyExt as _;
use tower::ServiceExt as _;
use wf_app::app::App;
use wf_app::config::{Config, CookieSecure, Paths};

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

fn get_with(cookie: Option<&str>) -> Request<Body> {
    let mut request = Request::builder()
        .uri("/login")
        .header(header::ACCEPT, "text/html");
    if let Some(cookie) = cookie {
        request = request.header(header::COOKIE, cookie);
    }
    request.body(Body::empty()).expect("a request")
}

fn page(path: &str) -> Request<Body> {
    Request::builder()
        .uri(path)
        .header(header::ACCEPT, "text/html")
        .body(Body::empty())
        .expect("a request")
}

fn form(path: &str, cookie: Option<&str>, body: String) -> Request<Body> {
    let mut request = Request::builder()
        .method("POST")
        .uri(path)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header(header::ACCEPT, "text/html");
    if let Some(cookie) = cookie {
        request = request.header(header::COOKIE, cookie);
    }
    request.body(Body::from(body)).expect("a request")
}

fn cookie_of(headers: &HeaderMap) -> String {
    let set = headers
        .get(header::SET_COOKIE)
        .and_then(|value| value.to_str().ok())
        .expect("a cookie");
    set.split(';').next().unwrap_or_default().to_owned()
}

#[tokio::test]
async fn before_an_account_the_gate_opens_on_setup_and_shuts_everything_else() {
    let dir = tempfile::tempdir().expect("a directory");
    let app = open(dir.path()).await;

    let (status, _, body) = send(&app, page("/setup")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("action=\"/setup\""), "{body}");
    assert!(body.contains("Repeat password"), "{body}");
    assert!(
        body.contains("closes it to everyone else"),
        "the one sentence about what is about to happen: {body}"
    );

    let (status, headers, _) = send(&app, page("/login")).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(headers[header::LOCATION], "/setup");

    // Signed-out pages, the issue included, are sent to the gate.
    let (status, headers, _) = send(&app, page("/")).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(headers[header::LOCATION], "/login");
    app.store.close().await;
}

#[tokio::test]
async fn a_short_password_is_refused_with_the_form_untouched() {
    let dir = tempfile::tempdir().expect("a directory");
    let app = open(dir.path()).await;
    let (status, _, body) = send(
        &app,
        form("/setup", None, "username=owner&password=short".to_owned()),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("role=\"alert\""), "{body}");
    assert!(body.contains("8 characters"), "{body}");
    assert!(body.contains("value=\"owner\""), "the account is refilled");
    assert!(!body.contains("value=\"short\""), "the password never is");
    assert!(
        body.contains("<title>Create the account · webfictionpoller</title>"),
        "{body}"
    );
    app.store.close().await;
}

#[tokio::test]
async fn the_first_account_is_created_and_setup_closes_behind_it() {
    let dir = tempfile::tempdir().expect("a directory");
    let app = open(dir.path()).await;
    let (status, headers, _) = send(
        &app,
        form(
            "/setup",
            None,
            format!("username=owner&password={PASSWORD}"),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let cookie = cookie_of(&headers);
    assert!(!cookie.is_empty());

    // A second account is refused, in the page's voice, and the form says
    // the instance is closed.
    let (status, _, body) = send(
        &app,
        form(
            "/setup",
            None,
            "username=other&password=another-one-1".to_owned(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body.contains("role=\"alert\""), "{body}");
    assert!(body.contains("setup already completed"), "{body}");

    // Setup now sends even a signed-in owner back to the sign-in.
    let (status, headers, _) = send(&app, page_with("/setup", Some(&cookie))).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(headers[header::LOCATION], "/login");
    app.store.close().await;
}

fn page_with(path: &str, cookie: Option<&str>) -> Request<Body> {
    let mut request = Request::builder()
        .uri(path)
        .header(header::ACCEPT, "text/html");
    if let Some(cookie) = cookie {
        request = request.header(header::COOKIE, cookie);
    }
    request.body(Body::empty()).expect("a request")
}

#[tokio::test]
async fn a_wrong_password_is_refused_twice_without_saying_which_part() {
    let dir = tempfile::tempdir().expect("a directory");
    let app = open(dir.path()).await;
    let (_, headers, _) = send(
        &app,
        form(
            "/setup",
            None,
            format!("username=owner&password={PASSWORD}"),
        ),
    )
    .await;
    let cookie = cookie_of(&headers);
    assert!(!cookie.is_empty());

    for _ in 0..2 {
        let (status, _, body) = send(
            &app,
            form(
                "/login",
                None,
                "username=owner&password=not-the-password".to_owned(),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
        assert!(
            body.contains("invalid credentials"),
            "the refusal names nothing about the account: {body}"
        );
        assert!(body.contains("value=\"owner\""), "the account is refilled");
        assert!(
            !body.contains("not-the-password"),
            "the password never comes back: {body}"
        );
        assert!(
            body.contains("<title>Sign in · webfictionpoller</title>"),
            "the name is said once: {body}"
        );
    }
    app.store.close().await;
}

#[tokio::test]
async fn a_refusal_keeps_the_rendition_the_owner_chose() {
    let dir = tempfile::tempdir().expect("a directory");
    let app = open(dir.path()).await;
    let (status, _, _) = send(
        &app,
        form(
            "/setup",
            None,
            format!("username=owner&password={PASSWORD}"),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let (status, _, body) = send(&app, get_with(Some("wf_theme=day"))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("data-theme=\"day\""), "{body}");

    // The refused attempt is rendered in the same rendition the cookie
    // recorded; the ?theme the form cannot carry is not needed.
    let (status, _, body) = send(
        &app,
        form(
            "/login",
            Some("wf_theme=day"),
            "username=owner&password=wrong-one-1".to_owned(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert!(body.contains("data-theme=\"day\""), "{body}");
    app.store.close().await;
}
