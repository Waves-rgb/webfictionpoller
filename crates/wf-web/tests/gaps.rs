//! What the agents that errored left undone, through the API: the library's
//! items name their source; a source switched off can still be found; a job
//! that gave up can be tried again and a waiting one withdrawn; a revoked
//! token can be restored by its owner; a password is changed with the current
//! one.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use axum::http::StatusCode;
use common::*;
use serde_json::{Value, json};
use wf_core::kinds::Kind;
use wf_store::JobState;
use wf_web::ports::{JobControl, JobRequest};

mod common;

async fn json_of(response: axum::response::Response) -> Value {
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("body");
    serde_json::from_slice(&bytes).expect("json")
}

#[tokio::test]
async fn library_items_name_their_source() {
    let app = app().await;
    let (cookie, csrf) = setup(&app, "owner", "pw-12345678").await;
    let (_work, source_id) = seed_work(&app, "A Story", Kind::Text).await;
    let token = bearer_token(&app, &cookie, &csrf).await;

    let response = app
        .request_headers("GET", "/api/v2/library", &[auth_header(&token)])
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = json_of(response).await;
    let item = &body["items"][0];
    assert_eq!(item["source"]["id"].as_i64(), Some(source_id), "{body}");
    assert_eq!(item["source"]["provider"], "spacebattles");
    assert!(
        item["source"]["url"]
            .as_str()
            .is_some_and(|url| url.contains("forums.spacebattles.com")),
        "{body}"
    );
    assert!(
        item["work"]["id"].is_i64() && item["library"]["status"].is_string(),
        "the other halves are as they were: {body}"
    );
}

#[tokio::test]
async fn a_source_switched_off_can_still_be_found() {
    let app = app().await;
    let (cookie, csrf) = setup(&app, "owner", "pw-12345678").await;
    let (_kept, kept_id) = seed_work(&app, "Kept", Kind::Text).await;
    let (_off, off_id) = seed_work(&app, "Switched off", Kind::Text).await;
    let signed = session_headers(&cookie, &csrf);

    let response = app
        .request_headers(
            "POST",
            &format!("/api/v2/sources/{off_id}/disable"),
            &signed,
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);

    // The owner's listing keeps what the scheduler's own view forgets.
    let response = app
        .request_headers("GET", "/api/v2/sources?limit=500", &signed)
        .await;
    let body = json_of(response).await;
    let ids: Vec<i64> = body["sources"]
        .as_array()
        .expect("sources")
        .iter()
        .map(|source| source["id"].as_i64().expect("id"))
        .collect();
    assert_eq!(
        ids,
        vec![kept_id, off_id],
        "in id order, switched off or not: {body}"
    );
    assert_eq!(
        (body["enabled"].as_i64(), body["disabled"].as_i64()),
        (Some(1), Some(1))
    );

    // Only the switched-off ones.
    let response = app
        .request_headers("GET", "/api/v2/sources?enabled=false", &signed)
        .await;
    let body = json_of(response).await;
    let only = body["sources"].as_array().expect("sources");
    assert_eq!(only.len(), 1, "{body}");
    assert_eq!(only[0]["id"].as_i64(), Some(off_id));
    assert_eq!(only[0]["enabled"], false);

    // A page ends where the next begins.
    let response = app
        .request_headers("GET", "/api/v2/sources?limit=1", &signed)
        .await;
    let first = json_of(response).await;
    assert_eq!(first["has_more"], true);
    assert_eq!(first["next_cursor"], kept_id);
    let response = app
        .request_headers(
            "GET",
            &format!("/api/v2/sources?limit=1&cursor={kept_id}"),
            &signed,
        )
        .await;
    let second = json_of(response).await;
    assert_eq!(second["has_more"], false);
    assert_eq!(second["next_cursor"], Value::Null);
    assert_eq!(second["sources"][0]["id"].as_i64(), Some(off_id));

    // …and so it can be switched back on.
    let response = app
        .request_headers("POST", &format!("/api/v2/sources/{off_id}/enable"), &signed)
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let response = app
        .request_headers("GET", "/api/v2/sources?enabled=false", &signed)
        .await;
    let body = json_of(response).await;
    assert!(body["sources"].as_array().expect("sources").is_empty());
    assert_eq!(body["enabled"], 2);
}

#[tokio::test]
async fn a_job_that_gave_up_is_tried_again_and_a_waiting_one_is_withdrawn() {
    let app = app().await;
    let (cookie, csrf) = setup(&app, "owner", "pw-12345678").await;
    let dead = app
        .jobs
        .run_now(JobRequest::new("fetch_content"))
        .await
        .unwrap();
    app.jobs.settle(
        dead,
        JobState::Dead,
        Some("the site was down five times".to_owned()),
    );
    let waiting = app
        .jobs
        .run_now(JobRequest::new("fetch_content"))
        .await
        .unwrap();
    let signed = session_headers(&cookie, &csrf);

    // Only a job that gave up can be tried again.
    let refused = app
        .request_headers(
            "POST",
            &format!("/api/v2/admin/jobs/{}/retry", waiting.0),
            &signed,
        )
        .await;
    assert_eq!(refused.status(), StatusCode::CONFLICT);
    let response = app
        .request_headers(
            "POST",
            &format!("/api/v2/admin/jobs/{}/retry", dead.0),
            &signed,
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let again = app.jobs.view(dead).unwrap();
    assert_eq!(again.state, JobState::Queued);
    assert_eq!(again.attempts, 0, "the count starts over");
    assert!(again.last_error.is_none());

    // Only a job that is waiting can be withdrawn; one that is running is
    // left to finish.
    let response = app
        .request_headers(
            "POST",
            &format!("/api/v2/admin/jobs/{}/cancel", waiting.0),
            &signed,
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        app.jobs.view(waiting).is_none(),
        "withdrawn, and gone from the queue"
    );
    let twice = app
        .request_headers(
            "POST",
            &format!("/api/v2/admin/jobs/{}/cancel", waiting.0),
            &signed,
        )
        .await;
    assert_eq!(twice.status(), StatusCode::CONFLICT);

    // A job that does not exist answers as one in the wrong state does.
    let unknown = app
        .request_headers("POST", "/api/v2/admin/jobs/9999/retry", &signed)
        .await;
    assert_eq!(unknown.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn a_revoked_token_is_restored_by_its_owner_and_nobody_else() {
    let app = app().await;
    let (cookie, csrf) = setup(&app, "owner", "pw-12345678").await;
    let token = bearer_token(&app, &cookie, &csrf).await;
    let signed = session_headers(&cookie, &csrf);
    let response = app.request_headers("GET", "/api/v2/tokens", &signed).await;
    let id = json_of(response).await["tokens"][0]["id"]
        .as_i64()
        .expect("the token's id");

    let response = app
        .request_headers("DELETE", &format!("/api/v2/tokens/{id}"), &signed)
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        app.request_headers("GET", "/api/v2/auth/me", &[auth_header(&token)])
            .await
            .status(),
        StatusCode::UNAUTHORIZED,
        "revoked means refused"
    );

    // Another account cannot bring it back: for them it does not exist.
    let created = app
        .request_json(
            "POST",
            "/api/v2/admin/users",
            json!({ "username": "second", "password": "another-pass-1" }),
            &signed,
        )
        .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let (other_cookie, other_csrf) = login(&app, "second", "another-pass-1").await;
    let foreign = app
        .request_headers(
            "POST",
            &format!("/api/v2/tokens/{id}/restore"),
            &session_headers(&other_cookie, &other_csrf),
        )
        .await;
    assert_eq!(foreign.status(), StatusCode::NOT_FOUND);

    // The owner can, and the token works again.
    let response = app
        .request_headers("POST", &format!("/api/v2/tokens/{id}/restore"), &signed)
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        app.request_headers("GET", "/api/v2/auth/me", &[auth_header(&token)])
            .await
            .status(),
        StatusCode::OK
    );
    let once = app
        .request_headers("POST", &format!("/api/v2/tokens/{id}/restore"), &signed)
        .await;
    assert_eq!(
        once.status(),
        StatusCode::NOT_FOUND,
        "it is not revoked any more"
    );
}

#[tokio::test]
async fn a_password_is_changed_only_with_the_current_one() {
    let app = app().await;
    let (first_cookie, _) = setup(&app, "owner", "pw-12345678").await;
    // A second browser, signed in as the same account.
    let (second_cookie, second_csrf) = login(&app, "owner", "pw-12345678").await;
    let signed = session_headers(&second_cookie, &second_csrf);
    let change =
        |current: &str, new: &str| json!({ "current_password": current, "new_password": new });

    let wrong = app
        .request_json(
            "POST",
            "/api/v2/auth/password",
            change("not-it", "a-new-password-1"),
            &signed,
        )
        .await;
    assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);
    let short = app
        .request_json(
            "POST",
            "/api/v2/auth/password",
            change("pw-12345678", "short"),
            &signed,
        )
        .await;
    assert_eq!(short.status(), StatusCode::BAD_REQUEST);
    let same = app
        .request_json(
            "POST",
            "/api/v2/auth/password",
            change("pw-12345678", "pw-12345678"),
            &signed,
        )
        .await;
    assert_eq!(same.status(), StatusCode::BAD_REQUEST);

    let changed = app
        .request_json(
            "POST",
            "/api/v2/auth/password",
            change("pw-12345678", "a-new-password-1"),
            &signed,
        )
        .await;
    assert_eq!(changed.status(), StatusCode::OK);
    assert_eq!(
        json_of(changed).await["sessions_ended"],
        1,
        "the other browser is signed out"
    );

    let old = app
        .request_json(
            "POST",
            "/api/v2/auth/login",
            json!({ "username": "owner", "password": "pw-12345678" }),
            &[],
        )
        .await;
    assert_eq!(
        old.status(),
        StatusCode::UNAUTHORIZED,
        "the old password is gone"
    );
    let new = app
        .request_json(
            "POST",
            "/api/v2/auth/login",
            json!({ "username": "owner", "password": "a-new-password-1" }),
            &[],
        )
        .await;
    assert_eq!(new.status(), StatusCode::OK);

    // The browser that asked keeps its session; the other one is ended.
    assert_eq!(
        app.request_headers("GET", "/api/v2/auth/me", &[("Cookie", second_cookie)])
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        app.request_headers("GET", "/api/v2/auth/me", &[("Cookie", first_cookie)])
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
}
