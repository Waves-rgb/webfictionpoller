//! Auth behaviour: setup, login (with bcrypt upgrade), throttling, session
//! cookies, CSRF double-submit, bearer tokens (with legacy upgrade) and
//! logout.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use common::*;
use http::header;
use serde_json::json;
use tower::ServiceExt as _;
use wf_core::time::Timestamp;
use wf_store::NewApiToken;

mod common;

#[tokio::test]
async fn setup_creates_first_user_and_logs_in() {
    let app = app().await;
    let (cookie, csrf) = setup(&app, "owner", "secret-pass").await;
    assert!(cookie.starts_with("wfp_session="));
    assert!(!csrf.is_empty());

    // A second setup is a conflict.
    let response = app
        .request_json(
            "POST",
            "/api/v2/setup",
            json!({ "username": "other", "password": "x" }),
            &[],
        )
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::CONFLICT);
}

#[tokio::test]
async fn login_succeeds_and_fails() {
    let app = app().await;
    setup(&app, "owner", "correct-horse").await;

    let ok = app
        .request_json(
            "POST",
            "/api/v2/auth/login",
            json!({ "username": "owner", "password": "correct-horse" }),
            &[],
        )
        .await;
    assert_eq!(ok.status(), axum::http::StatusCode::OK);
    assert!(set_cookie_of(&ok).contains("wfp_session="));

    let bad = app
        .request_json(
            "POST",
            "/api/v2/auth/login",
            json!({ "username": "owner", "password": "wrong" }),
            &[],
        )
        .await;
    assert_eq!(bad.status(), axum::http::StatusCode::UNAUTHORIZED);
    let body = read_json(bad).await;
    // Generic message: no account enumeration.
    assert_eq!(body["error"]["message"], json!("invalid credentials"));
}

async fn read_json(response: axum::response::Response) -> serde_json::Value {
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("body");
    serde_json::from_slice(&bytes).expect("json")
}

#[tokio::test]
async fn login_throttles_with_backoff() {
    let app = app().await;
    setup(&app, "owner", "right-password").await;

    for attempt in 1..=5 {
        let response = app
            .request_json(
                "POST",
                "/api/v2/auth/login",
                json!({ "username": "owner", "password": "nope" }),
                &[],
            )
            .await;
        assert_eq!(
            response.status(),
            axum::http::StatusCode::UNAUTHORIZED,
            "attempt {attempt}"
        );
    }
    // The next attempt is refused before the password check even runs.
    let locked = app
        .request_json(
            "POST",
            "/api/v2/auth/login",
            json!({ "username": "owner", "password": "right-password" }),
            &[],
        )
        .await;
    assert_eq!(locked.status(), axum::http::StatusCode::TOO_MANY_REQUESTS);
    assert!(locked.headers().get(header::RETRY_AFTER).is_some());
    // ...and even the correct password stays locked.
    let body = read_json(locked).await;
    assert_eq!(body["error"]["code"], json!("rate_limited"));
}

#[tokio::test]
async fn bcrypt_password_is_upgraded_on_login() {
    let app = app().await;
    let legacy_hash = bcrypt::hash("legacy-password", 4).expect("hash");
    app.state
        .store
        .users()
        .create(
            &wf_store::NewUser {
                username: "legacy".to_owned(),
                password_hash: legacy_hash.clone(),
            },
            Timestamp::now(),
        )
        .await
        .expect("create user");

    let response = app
        .request_json(
            "POST",
            "/api/v2/auth/login",
            json!({ "username": "legacy", "password": "legacy-password" }),
            &[],
        )
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);

    let user = app
        .state
        .store
        .users()
        .by_name("legacy")
        .await
        .expect("lookup")
        .expect("user");
    assert!(
        user.password_hash.starts_with("$argon2id$"),
        "legacy bcrypt hash must be upgraded to argon2id"
    );
    assert_ne!(user.password_hash, legacy_hash);
}

#[tokio::test]
async fn session_cookie_has_the_right_attributes() {
    let app = app().await;
    let (cookie, _csrf) = setup(&app, "owner", "pw-12345678").await;
    // cookie_pair strips attributes; check them on the raw Set-Cookie.
    let response = app
        .request_json(
            "POST",
            "/api/v2/auth/login",
            json!({ "username": "owner", "password": "pw-12345678" }),
            &[],
        )
        .await;
    let set_cookie = set_cookie_of(&response);
    assert!(
        set_cookie.contains("HttpOnly"),
        "must be HttpOnly: {set_cookie}"
    );
    assert!(set_cookie.contains("SameSite=Lax"));
    assert!(set_cookie.contains("Path=/"));
    assert!(set_cookie.contains("Max-Age="));
    // Auto mode with no https indicators: no Secure flag.
    assert!(!set_cookie.contains("Secure"));
    let _ = cookie;
}

#[tokio::test]
async fn session_authenticates_and_carries_csrf() {
    let app = app().await;
    let (cookie, csrf) = setup(&app, "owner", "pw-12345678").await;

    let response = app
        .request_headers("GET", "/api/v2/auth/me", &[("Cookie", cookie.clone())])
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = read_json(response).await;
    assert_eq!(body["user"]["username"], json!("owner"));
    assert_eq!(body["csrf_token"], json!(csrf));
}

#[tokio::test]
async fn setup_guard_blocks_protected_routes_while_no_user_exists() {
    let app = app().await;
    let response = app.request("GET", "/api/v2/library").await;
    assert_eq!(response.status(), axum::http::StatusCode::UNAUTHORIZED);
    let body = read_json(response).await;
    assert_eq!(body["error"]["code"], json!("setup_required"));

    let login = app
        .request_json(
            "POST",
            "/api/v2/auth/login",
            json!({ "username": "owner", "password": "x" }),
            &[],
        )
        .await;
    assert_eq!(login.status(), axum::http::StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn csrf_is_enforced_for_cookie_mutations() {
    let app = app().await;
    let (cookie, csrf) = setup(&app, "owner", "pw-12345678").await;
    let (work_id, source_id) = seed_work(&app, "CSRF Target", wf_core::kinds::Kind::Text).await;
    let chapters = seed_chapters(&app, source_id, 1).await;
    let chapter_id = chapter_id_from_key(&chapters[0], &app, source_id).await;

    let _ = work_id;
    // No header at all.
    let missing = app
        .request_json(
            "POST",
            &format!("/api/v2/chapters/{chapter_id}/read"),
            json!({}),
            &[("Cookie", cookie.clone())],
        )
        .await;
    assert_eq!(missing.status(), axum::http::StatusCode::FORBIDDEN);
    let body = read_json(missing).await;
    assert_eq!(body["error"]["code"], json!("csrf_mismatch"));

    // Wrong token.
    let wrong = app
        .request_json(
            "POST",
            &format!("/api/v2/chapters/{chapter_id}/read"),
            json!({}),
            &[
                ("Cookie", cookie.clone()),
                ("X-CSRF-Token", "wrong-token".to_owned()),
            ],
        )
        .await;
    assert_eq!(wrong.status(), axum::http::StatusCode::FORBIDDEN);

    // Correct token.
    let ok = app
        .request_json(
            "POST",
            &format!("/api/v2/chapters/{chapter_id}/read"),
            json!({}),
            &session_headers(&cookie, &csrf),
        )
        .await;
    assert_eq!(ok.status(), axum::http::StatusCode::OK);
}

#[tokio::test]
async fn bearer_requests_are_exempt_from_csrf() {
    let app = app().await;
    let (cookie, csrf) = setup(&app, "owner", "pw-12345678").await;
    let token = bearer_token(&app, &cookie, &csrf).await;
    let (_work_id, source_id) = seed_work(&app, "Bearer Target", wf_core::kinds::Kind::Text).await;
    let chapters = seed_chapters(&app, source_id, 1).await;
    let chapter_id = chapter_id_from_key(&chapters[0], &app, source_id).await;

    let response = app
        .request_json(
            "POST",
            &format!("/api/v2/chapters/{chapter_id}/read"),
            json!({}),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
}

#[tokio::test]
async fn bearer_token_verifies_and_is_upgraded_from_bcrypt() {
    let app = app().await;
    let (_cookie, _csrf) = setup(&app, "owner", "pw-12345678").await;
    let user = app
        .state
        .store
        .users()
        .by_name("owner")
        .await
        .expect("user")
        .expect("user");

    // Simulate an imported legacy token: bcrypt hash in both columns.
    let plaintext = format!("wfp_{}", "a".repeat(64));
    let legacy_hash = bcrypt::hash(&plaintext, 4).expect("hash");
    let legacy_id = app
        .state
        .store
        .tokens()
        .issue(
            &NewApiToken {
                user_id: user.id,
                token_hash: legacy_hash.clone(),
                prefix: "wfp_".to_owned(),
                label: "imported".to_owned(),
                device_id: String::new(),
                legacy_bcrypt: Some(legacy_hash.clone()),
                expires_at: None,
            },
            Timestamp::now(),
        )
        .await
        .expect("issue legacy token");

    // First use verifies through bcrypt and upgrades the row to SHA-256.
    let response = app
        .request_headers("GET", "/api/v2/auth/me", &[auth_header(&plaintext)])
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);

    let sha = wf_web::util::sha256_hex(plaintext.as_bytes());
    let upgraded = app
        .state
        .store
        .tokens()
        .by_hash(&sha)
        .await
        .expect("lookup")
        .expect("upgraded row");
    assert_eq!(upgraded.user_id, user.id);
    assert!(upgraded.legacy_bcrypt.is_none());
    // Upgraded in place: the client's token keeps its row, id and label.
    assert_eq!(upgraded.id, legacy_id);
    assert_eq!(upgraded.label, "imported");
    assert!(upgraded.revoked_at.is_none());
    assert!(
        app.state
            .store
            .tokens()
            .list_legacy_active()
            .await
            .expect("legacy list")
            .is_empty(),
        "nothing is left to bcrypt-compare"
    );

    // ...and the plaintext keeps working through the new row.
    let again = app
        .request_headers("GET", "/api/v2/auth/me", &[auth_header(&plaintext)])
        .await;
    assert_eq!(again.status(), axum::http::StatusCode::OK);
}

#[tokio::test]
async fn bearer_rejects_unknown_and_revoked_tokens() {
    let app = app().await;
    let (cookie, csrf) = setup(&app, "owner", "pw-12345678").await;
    let token = bearer_token(&app, &cookie, &csrf).await;

    // Unknown token.
    let unknown = app
        .request_headers(
            "GET",
            "/api/v2/auth/me",
            &[auth_header(&format!("wfp_{}", "b".repeat(64)))],
        )
        .await;
    assert_eq!(unknown.status(), axum::http::StatusCode::UNAUTHORIZED);

    // Revoke, then the token stops working.
    let tokens = app
        .state
        .store
        .tokens()
        .list_for_user(
            app.state
                .store
                .users()
                .by_name("owner")
                .await
                .expect("u")
                .expect("u")
                .id,
        )
        .await
        .expect("list");
    let id = tokens.first().expect("token").id;
    let user_id = app
        .state
        .store
        .users()
        .by_name("owner")
        .await
        .expect("u")
        .expect("u")
        .id;
    let revoked = wf_web::auth::token::revoke_own(&app.state.store, user_id, id, Timestamp::now())
        .await
        .expect("revoke");
    assert!(revoked, "revoke succeeded");
    let response = app
        .request_headers("GET", "/api/v2/auth/me", &[auth_header(&token)])
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::UNAUTHORIZED);
    let _ = csrf;
}

#[tokio::test]
async fn logout_destroys_the_session() {
    let app = app().await;
    let (cookie, csrf) = setup(&app, "owner", "pw-12345678").await;

    let response = app
        .request_json(
            "POST",
            "/api/v2/auth/logout",
            json!({}),
            &session_headers(&cookie, &csrf),
        )
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let cleared = set_cookie_of(&response);
    assert!(cleared.contains("Max-Age=0"));

    let me = app
        .request_headers("GET", "/api/v2/auth/me", &[("Cookie", cookie)])
        .await;
    assert_eq!(me.status(), axum::http::StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn redirects_are_configurable() {
    // JSON mode (default): 401 body.
    let app = app().await;
    setup(&app, "owner", "pw-12345678").await;
    let json_response = app.request("GET", "/api/v2/library").await;
    assert_eq!(json_response.status(), axum::http::StatusCode::UNAUTHORIZED);

    // Redirect mode: 303 to the login path.
    let dir = tempfile::tempdir().expect("dir");
    let store = wf_store::Store::open_sqlite(dir.path().join("r.db"))
        .await
        .expect("store");
    store.migrate().await.expect("migrate");
    let blobs = std::sync::Arc::new(
        wf_content::blob::BlobStore::open(dir.path().join("b")).expect("blobs"),
    );
    let mut config = wf_web::WebConfig::new();
    config.redirects = wf_web::AuthRedirects::Redirect {
        login_path: "/login".to_owned(),
        after_login_path: "/".to_owned(),
    };
    let state = wf_web::WebState::build(store, blobs, config, wf_web::Ports::default())
        .await
        .expect("state");
    let router = wf_web::router(&state);
    let req = axum::http::Request::builder()
        .method("GET")
        .uri("/api/v2/library")
        .body(axum::body::Body::empty())
        .expect("req");
    let response = router.oneshot(req).await.expect("oneshot");
    assert_eq!(response.status(), axum::http::StatusCode::SEE_OTHER);
    assert_eq!(
        response
            .headers()
            .get(http::header::LOCATION)
            .expect("location"),
        "/login"
    );
}

/// Resolves the database id of a seeded chapter key.
pub async fn chapter_id_from_key(key: &str, app: &TestApp, source_id: i64) -> i64 {
    let known = app
        .state
        .store
        .chapters()
        .known_keys(wf_core::ids::SourceId(source_id))
        .await
        .expect("known keys");
    known.get(key).expect("chapter").id.0
}
