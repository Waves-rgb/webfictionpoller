//! What a caller without valid credentials can and cannot do: race the
//! first-run setup, order password work on demand, slip a CSRF token into
//! a URL, or be locked out by a stale header next to a good cookie.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use base64::Engine as _;
use common::*;
use serde_json::json;
use wf_core::time::Timestamp;
use wf_store::NewApiToken;

/// Two setups at once create exactly one account: whichever the store lets
/// through wins, the other is told the instance is already set up.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn racing_setups_create_one_owner() {
    for round in 0..4 {
        let app = app().await;
        let (first, second) = tokio::join!(
            app.request_json(
                "POST",
                "/api/v2/setup",
                json!({ "username": "owner", "password": "owner-pass" }),
                &[],
            ),
            async {
                tokio::task::yield_now().await;
                if round % 2 == 1 {
                    tokio::task::yield_now().await;
                }
                app.request_json(
                    "POST",
                    "/api/v2/setup",
                    json!({ "username": "intruder", "password": "intruder-pass" }),
                    &[],
                )
                .await
            },
        );
        let statuses = [first.status().as_u16(), second.status().as_u16()];
        assert!(
            statuses.contains(&200) && statuses.contains(&409),
            "one setup wins and one is refused: {statuses:?}"
        );
        let users = app.state.store.users().list().await.unwrap();
        assert_eq!(users.len(), 1, "exactly one account exists");

        // The loser's name was never created, with either password.
        for (name, password) in [("owner", "intruder-pass"), ("intruder", "owner-pass")] {
            let attempt = app
                .request_json(
                    "POST",
                    "/api/v2/auth/login",
                    json!({ "username": name, "password": password }),
                    &[],
                )
                .await;
            assert_eq!(attempt.status().as_u16(), 401);
        }
    }
}

/// A made-up token costs one indexed lookup — until an imported token makes
/// the slow path real, and then only a few times a minute per address.
#[tokio::test]
async fn the_legacy_token_path_is_bounded() {
    let app = app().await;
    let (cookie, csrf) = setup(&app, "owner", "pw-12345678").await;
    let user = app
        .state
        .store
        .users()
        .by_name("owner")
        .await
        .unwrap()
        .unwrap();
    let made_up = format!("wfp_{}", "b".repeat(64));
    let wrong_shape = "not-a-token";

    // No imported token: nothing to compare against, however often asked.
    for _ in 0..8 {
        let response = app
            .request_headers("GET", "/api/v2/auth/me", &[auth_header(&made_up)])
            .await;
        assert_eq!(response.status().as_u16(), 401);
    }
    let response = app
        .request_headers("GET", "/api/v2/auth/me", &[auth_header(wrong_shape)])
        .await;
    assert_eq!(response.status().as_u16(), 401);

    // An imported token makes the slow path real.
    let real = format!("wfp_{}", "c".repeat(64));
    let legacy_hash = bcrypt::hash(&real, 4).unwrap();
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
                legacy_bcrypt: Some(legacy_hash),
                expires_at: None,
            },
            Timestamp::now(),
        )
        .await
        .unwrap();

    // Five made-up tokens from one address are compared; the sixth is told
    // to wait instead of being answered "invalid" (the client may hold a
    // real imported token and simply be unlucky with timing).
    let mut refused = 0;
    for _ in 0..7 {
        let response = app
            .request_headers("GET", "/api/v2/auth/me", &[auth_header(&made_up)])
            .await;
        match response.status().as_u16() {
            401 => {}
            429 => {
                refused += 1;
                let retry = response
                    .headers()
                    .get(http::header::RETRY_AFTER)
                    .expect("retry-after");
                assert!(retry.to_str().unwrap().parse::<i64>().unwrap() > 0);
            }
            other => panic!("unexpected status {other}"),
        }
    }
    assert_eq!(
        refused, 2,
        "five comparisons a minute per address, then a pause"
    );
    let _ = legacy_id;
    let _ = (cookie, csrf);
}

/// The gate closes on the address, not on the account: the owner's own
/// good credentials keep working while a caller next door is paused.
#[tokio::test]
async fn a_paused_address_does_not_lock_the_owner_out() {
    let app = app().await;
    let (cookie, _) = setup(&app, "owner", "pw-12345678").await;
    let user = app
        .state
        .store
        .users()
        .by_name("owner")
        .await
        .unwrap()
        .unwrap();
    let legacy_hash = bcrypt::hash(format!("wfp_{}", "d".repeat(64)), 4).unwrap();
    app.state
        .store
        .tokens()
        .issue(
            &NewApiToken {
                user_id: user.id,
                token_hash: legacy_hash.clone(),
                prefix: "wfp_".to_owned(),
                label: "imported".to_owned(),
                device_id: String::new(),
                legacy_bcrypt: Some(legacy_hash),
                expires_at: None,
            },
            Timestamp::now(),
        )
        .await
        .unwrap();
    let made_up = format!("wfp_{}", "e".repeat(64));
    for _ in 0..5 {
        let _ = app
            .request_headers("GET", "/api/v2/auth/me", &[auth_header(&made_up)])
            .await;
    }
    let paused = app
        .request_headers("GET", "/api/v2/auth/me", &[auth_header(&made_up)])
        .await;
    assert_eq!(paused.status().as_u16(), 429);
    // The session cookie never goes near the slow path.
    let fine = app
        .request_headers("GET", "/api/v2/auth/me", &[("cookie", cookie)])
        .await;
    assert_eq!(fine.status().as_u16(), 200);
}

/// A stale bearer header next to a valid session cookie does not log the
/// browser out (the legacy authenticator fell through the same way).
#[tokio::test]
async fn an_invalid_bearer_falls_back_to_the_session() {
    let app = app().await;
    let (cookie, _) = setup(&app, "owner", "pw-12345678").await;
    let made_up = format!("wfp_{}", "f".repeat(64));
    let response = app
        .request_headers(
            "GET",
            "/api/v2/auth/me",
            &[("cookie", cookie.clone()), auth_header(&made_up)],
        )
        .await;
    assert_eq!(response.status().as_u16(), 200);
    let me: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(me["user"]["username"], "owner");
}

/// The CSRF token is taken from the header or the body, never the URL.
#[tokio::test]
async fn a_csrf_token_in_the_url_is_not_accepted() {
    let app = app().await;
    let (cookie, csrf) = setup(&app, "owner", "pw-12345678").await;
    let response = app
        .request_headers(
            "POST",
            &format!("/api/v2/auth/logout?csrf_token={csrf}"),
            &[("cookie", cookie)],
        )
        .await;
    assert_eq!(response.status().as_u16(), 403);

    // …while the header is. (A fresh session: the refused request above
    // left the first one intact.)
    let (cookie, csrf) = login(&app, "owner", "pw-12345678").await;
    let response = app
        .request_headers(
            "POST",
            "/api/v2/auth/logout",
            &[("cookie", cookie), ("x-csrf-token", csrf)],
        )
        .await;
    assert_eq!(response.status().as_u16(), 200);
}

fn basic(user: &str, password: &str) -> (&'static str, String) {
    (
        "Authorization",
        format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}"))
        ),
    )
}

/// OPDS guesses are throttled like login guesses, and a verified credential
/// keeps working.
#[tokio::test]
async fn opds_basic_guesses_are_throttled() {
    let app = app().await;
    setup(&app, "owner", "pw-12345678").await;

    let ok = app
        .request_headers("GET", "/opds", &[basic("owner", "pw-12345678")])
        .await;
    assert_eq!(ok.status().as_u16(), 200);

    for _ in 0..5 {
        let wrong = app
            .request_headers("GET", "/opds", &[basic("owner", "nope")])
            .await;
        assert_eq!(wrong.status().as_u16(), 401);
    }
    // The account is locked for this address, exactly as after five bad
    // logins…
    assert!(matches!(
        app.state
            .auth
            .throttle
            .check("owner", "local", Timestamp::now()),
        wf_web::auth::Throttle::Locked(_)
    ));
    // …which costs a guessing attacker everything and the real reader
    // nothing: the credential it already proved is remembered.
    let again = app
        .request_headers("GET", "/opds", &[basic("owner", "pw-12345678")])
        .await;
    assert_eq!(again.status().as_u16(), 200);
    let still_wrong = app
        .request_headers("GET", "/opds", &[basic("owner", "nope")])
        .await;
    assert_eq!(still_wrong.status().as_u16(), 401);
}

/// An e-reader that authenticates with Basic gets the images of the pages
/// it downloads, not broken links.
#[tokio::test]
async fn images_accept_the_readers_basic_credentials() {
    let app = app().await;
    setup(&app, "owner", "pw-12345678").await;
    let key = store_image(&app, &tiny_png());

    let anonymous = app.request("GET", &format!("/img/{key}")).await;
    assert_eq!(anonymous.status().as_u16(), 401);

    let reader = app
        .request_headers(
            "GET",
            &format!("/img/{key}"),
            &[basic("owner", "pw-12345678")],
        )
        .await;
    assert_eq!(reader.status().as_u16(), 200);
    assert_eq!(
        reader
            .headers()
            .get(http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("image/png")
    );

    let wrong = app
        .request_headers("GET", &format!("/img/{key}"), &[basic("owner", "bad")])
        .await;
    assert_eq!(wrong.status().as_u16(), 401);
}

/// A body that is not the JSON a route expects is refused in the API's own
/// error envelope, not axum's plain text.
#[tokio::test]
async fn a_bad_json_body_is_answered_in_the_error_envelope() {
    use tower::ServiceExt as _;
    let app = app().await;
    for body in ["{not json", r#"{"username": "owner"}"#] {
        let req = http::Request::builder()
            .method("POST")
            .uri("/api/v2/auth/login")
            .header(http::header::CONTENT_TYPE, "application/json")
            .body(axum::body::Body::from(body))
            .unwrap();
        let response = app.router.clone().oneshot(req).await.unwrap();
        let status = response.status().as_u16();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let envelope: serde_json::Value = serde_json::from_slice(&bytes)
            .unwrap_or_else(|e| panic!("not JSON ({e}): {}", String::from_utf8_lossy(&bytes)));
        assert_eq!(status, 400, "{body}: {envelope}");
        assert_eq!(envelope["error"]["code"], "invalid_input", "{body}");
        assert!(
            envelope["error"]["message"]
                .as_str()
                .unwrap_or("")
                .contains("JSON"),
            "{body}: {envelope}"
        );
    }
}
