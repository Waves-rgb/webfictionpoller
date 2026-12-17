//! Starting and ending tracking through `/api/v2`: add a work by its
//! location, remove it (and its queued work), the owner's bulk actions, and
//! source and account management.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use serde_json::json;
use wf_core::time::Timestamp;
use wf_store::NewJob;
use wf_web::JobControl;
use wf_web::ports::job_keys;

async fn ready() -> (TestApp, String) {
    let app = app().await;
    let (cookie, csrf) = setup(&app, "owner", "pw-12345678").await;
    let token = bearer_token(&app, &cookie, &csrf).await;
    (app, token)
}

async fn read_json(response: axum::response::Response) -> serde_json::Value {
    let bytes = axum::body::to_bytes(response.into_body(), 10 * 1024 * 1024)
        .await
        .expect("body");
    serde_json::from_slice(&bytes).expect("json body")
}

async fn post(
    app: &TestApp,
    token: &str,
    uri: &str,
    body: serde_json::Value,
) -> (u16, serde_json::Value) {
    let response = app
        .request_json("POST", uri, body, &[auth_header(token)])
        .await;
    let status = response.status().as_u16();
    (status, read_json(response).await)
}

#[tokio::test]
async fn a_work_is_added_by_its_location_as_one_job() {
    let (app, token) = ready().await;

    // The syndication feed URL names the work; the engine resolves it.
    let (status, body) = post(
        &app,
        &token,
        "/api/v2/library",
        json!({ "url": "https://www.royalroad.com/syndication/21220", "title": "MoL" }),
    )
    .await;
    assert_eq!(status, 202, "{body}");
    let job_id = body["job_id"].as_i64().expect("job id");
    let job = app.jobs.list(10).await.unwrap().remove(0);
    assert_eq!(job.kind, "track_source");
    assert_eq!(job.id.0, job_id);
    // Deduped on the work's identity, so a feed URL and a page URL asked
    // at once are one job.
    assert_eq!(job.dedupe_key.as_deref(), Some("track:royalroad:21220"));
    assert_eq!(job.payload["provider"], json!("royalroad"));
    assert_eq!(job.payload["ext_id"], json!("21220"));
    assert_eq!(
        job.payload["url"],
        json!("https://www.royalroad.com/syndication/21220")
    );
    assert_eq!(job.payload["title"], json!("MoL"));

    // A location no engine handles is refused at once, not queued to fail.
    let (status, body) = post(
        &app,
        &token,
        "/api/v2/library",
        json!({ "url": "https://example.org/nothing/here" }),
    )
    .await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["error"]["code"], json!("invalid_input"));
    let (status, _) = post(
        &app,
        &token,
        "/api/v2/library",
        json!({ "url": "not a url" }),
    )
    .await;
    assert_eq!(status, 400);
    assert_eq!(
        app.jobs.list(10).await.unwrap().len(),
        1,
        "nothing was queued"
    );

    // A Discover result already knows the engine and the site's id.
    let (status, _) = post(
        &app,
        &token,
        "/api/v2/library",
        json!({
            "url": "https://mangadex.org/title/01234567-89ab-cdef-0123-456789abcdef/title",
            "provider": "mangadex",
            "ext_id": "01234567-89ab-cdef-0123-456789abcdef",
        }),
    )
    .await;
    assert_eq!(status, 202);
    let jobs = app.jobs.list(10).await.unwrap();
    assert_eq!(
        jobs[0].dedupe_key.as_deref(),
        Some("track:mangadex:01234567-89ab-cdef-0123-456789abcdef")
    );

    // The job a client follows is readable by id, and says when it is over.
    let response = app
        .request_headers(
            "GET",
            &format!("/api/v2/jobs/{job_id}"),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(response.status().as_u16(), 200);
    let body = read_json(response).await;
    assert_eq!(body["job"]["id"], json!(job_id));
    assert_eq!(body["finished"], json!(false));
    let missing = app
        .request_headers("GET", "/api/v2/jobs/999999", &[auth_header(&token)])
        .await;
    assert_eq!(missing.status().as_u16(), 404);
}

#[tokio::test]
async fn adding_a_tracked_location_points_at_the_work() {
    let (app, token) = ready().await;
    let (work, _source) = seed_work(&app, "Tracked", wf_core::kinds::Kind::Text).await;
    let existing = app
        .state
        .store
        .sources()
        .list_for_work(work)
        .await
        .unwrap()
        .remove(0);

    let (status, body) = post(
        &app,
        &token,
        "/api/v2/library",
        json!({ "url": existing.url, "provider": existing.provider, "ext_id": existing.ext_id }),
    )
    .await;
    assert_eq!(status, 409, "{body}");
    assert_eq!(body["error"]["details"]["work_id"], json!(work.0));
    assert!(app.jobs.list(10).await.unwrap().is_empty());
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn removing_a_work_cancels_what_was_queued_for_it() {
    let (app, token) = ready().await;
    let (work, source) = seed_work(&app, "Leaving", wf_core::kinds::Kind::Text).await;
    let keys = seed_chapters(&app, source, 3).await;
    let rows = app
        .state
        .store
        .chapters()
        .list_for_source(wf_core::ids::SourceId(source))
        .await
        .unwrap();
    let chapter_ids: Vec<i64> = keys
        .iter()
        .map(|key| {
            rows.iter()
                .find(|c| c.ch_key == *key)
                .expect("chapter")
                .id
                .0
        })
        .collect();
    assert_eq!(chapter_ids.len(), 3);
    let now = Timestamp::now();
    let mut queued = Vec::new();
    for id in &chapter_ids {
        queued.push(job_keys::content(*id));
        app.state
            .store
            .jobs()
            .enqueue(
                &NewJob {
                    kind: "fetch_content".to_owned(),
                    dedupe_key: Some(job_keys::content(*id)),
                    payload: json!({ "chapter_id": id }),
                    run_at: now,
                    priority: 100,
                    max_attempts: 5,
                },
                now,
            )
            .await
            .unwrap();
    }
    queued.push(job_keys::poll(source));
    app.state
        .store
        .jobs()
        .enqueue(
            &NewJob {
                kind: "poll_source".to_owned(),
                dedupe_key: Some(job_keys::poll(source)),
                payload: json!({ "source_id": source }),
                run_at: now,
                priority: 100,
                max_attempts: 5,
            },
            now,
        )
        .await
        .unwrap();
    // Another work's job must survive.
    let (_other, other_source) = seed_work(&app, "Staying", wf_core::kinds::Kind::Text).await;
    app.state
        .store
        .jobs()
        .enqueue(
            &NewJob {
                kind: "poll_source".to_owned(),
                dedupe_key: Some(job_keys::poll(other_source)),
                payload: json!({ "source_id": other_source }),
                run_at: now,
                priority: 100,
                max_attempts: 5,
            },
            now,
        )
        .await
        .unwrap();

    let response = app
        .request_headers(
            "DELETE",
            &format!("/api/v2/works/{}", work.0),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(response.status().as_u16(), 200);
    let body = read_json(response).await;
    assert_eq!(
        body["cancelled_jobs"],
        json!(4),
        "three chapters and the poll"
    );

    assert!(
        app.state.store.works().get(work).await.unwrap().is_none(),
        "the work is gone"
    );
    assert!(
        app.state
            .store
            .sources()
            .list_for_work(work)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        app.state
            .store
            .chapters()
            .list_for_source(wf_core::ids::SourceId(source))
            .await
            .unwrap()
            .len(),
        0
    );
    // These jobs were queued straight into the store, so the store says
    // what is left: only the other work's poll.
    let left: Vec<String> = app
        .state
        .store
        .jobs()
        .recent(100)
        .await
        .unwrap()
        .into_iter()
        .filter(|job| job.state == wf_store::JobState::Queued)
        .filter_map(|job| job.dedupe_key)
        .collect();
    assert_eq!(
        left,
        vec![job_keys::poll(other_source)],
        "only the other work's job survived"
    );

    // Once is enough; twice is a 404.
    let again = app
        .request_headers(
            "DELETE",
            &format!("/api/v2/works/{}", work.0),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(again.status().as_u16(), 404);
}

#[tokio::test]
async fn the_bulk_actions_are_jobs() {
    let (app, token) = ready().await;
    let (work, _source) = seed_work(&app, "Bulk", wf_core::kinds::Kind::Text).await;

    // Download what is missing.
    let (status, body) = post(
        &app,
        &token,
        &format!("/api/v2/works/{}/archive", work.0),
        json!({}),
    )
    .await;
    assert_eq!(status, 202, "{body}");
    let job = app.jobs.list(10).await.unwrap().remove(0);
    assert_eq!(job.kind, "apply_archive_policy");
    assert_eq!(
        job.dedupe_key.as_deref(),
        Some(job_keys::policy(work.0).as_str())
    );
    assert_eq!(job.payload["work_id"], json!(work.0));

    // Changing the policy does not download anything by itself…
    let (status, body) = post(
        &app,
        &token,
        &format!("/api/v2/works/{}/archive-policy", work.0),
        json!({ "policy": "all" }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        app.jobs.list(10).await.unwrap().len(),
        1,
        "no job for a policy change"
    );
    // …until asked.
    let (status, body) = post(
        &app,
        &token,
        &format!("/api/v2/works/{}/archive-policy", work.0),
        json!({ "policy": "all", "apply_now": true }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert!(body["detail"]["job_id"].is_i64());
    let (status, _) = post(
        &app,
        &token,
        &format!("/api/v2/works/{}/archive-policy", work.0),
        json!({ "policy": "everything" }),
    )
    .await;
    assert_eq!(status, 400);

    // Check everything.
    let (status, body) = post(&app, &token, "/api/v2/poll", json!({})).await;
    assert_eq!(status, 202, "{body}");
    let sweep = app.jobs.list(10).await.unwrap().remove(0);
    assert_eq!(sweep.kind, "poll_sweep");
    assert_eq!(sweep.dedupe_key.as_deref(), Some("poll_sweep"));

    // Unknown work.
    let (status, _) = post(&app, &token, "/api/v2/works/424242/archive", json!({})).await;
    assert_eq!(status, 404);
}

#[tokio::test]
async fn a_source_is_updated_and_removed_but_a_work_keeps_one() {
    let (app, token) = ready().await;
    let (work, first) = seed_work(&app, "Two Homes", wf_core::kinds::Kind::Text).await;
    let response = app
        .request_json(
            "PATCH",
            &format!("/api/v2/sources/{first}"),
            json!({ "enabled": false, "priority": 4 }),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(response.status().as_u16(), 200);
    let body = read_json(response).await;
    assert_eq!(body["source"]["enabled"], json!(false));
    assert_eq!(body["source"]["priority"], json!(4));
    let negative = app
        .request_json(
            "PATCH",
            &format!("/api/v2/sources/{first}"),
            json!({ "priority": -2 }),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(negative.status().as_u16(), 400);

    // The work's only source stays.
    let refused = app
        .request_headers(
            "DELETE",
            &format!("/api/v2/sources/{first}"),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(refused.status().as_u16(), 409);
    let body = read_json(refused).await;
    assert_eq!(body["error"]["details"]["source_id"], json!(first));

    // With a second location, the first can go; the second takes over.
    let added = app
        .request_json(
            "POST",
            &format!("/api/v2/works/{}/sources", work.0),
            json!({ "url": "https://www.royalroad.com/fiction/77" }),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(added.status().as_u16(), 201);
    let gone = app
        .request_headers(
            "DELETE",
            &format!("/api/v2/sources/{first}"),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(gone.status().as_u16(), 200);
    let left = app.state.store.sources().list_for_work(work).await.unwrap();
    assert_eq!(left.len(), 1);
    assert!(left[0].is_primary);

    // Check-now uses the worker's own key for the source's poll.
    let response = app
        .request_headers(
            "POST",
            &format!("/api/v2/sources/{}/check-now", left[0].id.0),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(response.status().as_u16(), 202);
    let poll = app.jobs.list(10).await.unwrap().remove(0);
    assert_eq!(poll.kind, "poll_source");
    assert_eq!(
        poll.dedupe_key.as_deref(),
        Some(job_keys::poll(left[0].id.0).as_str())
    );
    assert_eq!(poll.payload["source_id"], json!(left[0].id.0));
}

#[tokio::test]
async fn accounts_can_be_listed_and_added() {
    let (app, token) = ready().await;
    let response = app
        .request_headers("GET", "/api/v2/admin/users", &[auth_header(&token)])
        .await;
    let body = read_json(response).await;
    assert_eq!(body["total"], json!(1));
    assert_eq!(body["users"][0]["username"], json!("owner"));
    assert!(body["users"][0].get("password_hash").is_none());

    let (status, body) = post(
        &app,
        &token,
        "/api/v2/admin/users",
        json!({ "username": "reader", "password": "a-long-enough-password" }),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    assert_eq!(body["user"]["username"], json!("reader"));
    // The same name again is a conflict, whoever asks.
    let (status, _) = post(
        &app,
        &token,
        "/api/v2/admin/users",
        json!({ "username": "reader", "password": "another-long-password" }),
    )
    .await;
    assert_eq!(status, 409);
    let (status, _) = post(
        &app,
        &token,
        "/api/v2/admin/users",
        json!({ "username": "owner", "password": "another-long-password" }),
    )
    .await;
    assert_eq!(status, 409);
    // Weak or malformed input is refused.
    for (username, password) in [
        ("short pw", "abc"),
        ("bad name!", "long-enough-password"),
        ("", "long-enough-password"),
    ] {
        let (status, _) = post(
            &app,
            &token,
            "/api/v2/admin/users",
            json!({ "username": username, "password": password }),
        )
        .await;
        assert_eq!(status, 400, "{username}");
    }

    // The new account can sign in.
    let response = app
        .request_json(
            "POST",
            "/api/v2/auth/login",
            json!({ "username": "reader", "password": "a-long-enough-password" }),
            &[],
        )
        .await;
    assert_eq!(response.status().as_u16(), 200);
    let response = app
        .request_headers("GET", "/api/v2/admin/users", &[auth_header(&token)])
        .await;
    assert_eq!(read_json(response).await["total"], json!(2));
}

/// A client following a job it asked for learns that it is over, and why.
#[tokio::test]
async fn a_job_that_gave_up_is_reported_as_finished_with_its_reason() {
    let (app, token) = ready().await;
    let (status, body) = post(
        &app,
        &token,
        "/api/v2/library",
        json!({ "url": "https://www.royalroad.com/fiction/21220" }),
    )
    .await;
    assert_eq!(status, 202, "{body}");
    let job_id = body["job_id"].as_i64().unwrap();

    app.jobs.settle(
        wf_core::ids::JobId(job_id),
        wf_store::JobState::Dead,
        Some("no engine handles this location".to_owned()),
    );
    let response = app
        .request_headers(
            "GET",
            &format!("/api/v2/jobs/{job_id}"),
            &[auth_header(&token)],
        )
        .await;
    let body = read_json(response).await;
    assert_eq!(body["finished"], json!(true));
    assert_eq!(body["job"]["state"], json!("dead"));
    assert_eq!(
        body["job"]["last_error"],
        json!("no engine handles this location")
    );
}
