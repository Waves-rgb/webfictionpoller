//! `/api/v2` endpoint behaviour: library, aggregates, inbox, content,
//! progress, source management, search SSE, sync accounts and admin.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use common::*;
use serde_json::json;
use wf_core::kinds::Kind;
use wf_core::time::Timestamp;

mod common;

async fn bearer(app: &TestApp) -> String {
    let (cookie, csrf) = setup(app, "owner", "pw-12345678").await;
    bearer_token(app, &cookie, &csrf).await
}

#[tokio::test]
async fn library_lists_filters_and_sorts() {
    let app = app().await;
    let token = bearer(&app).await;
    let (a, _) = seed_work(&app, "Alpha", Kind::Text).await;
    let (b, _) = seed_work(&app, "Beta", Kind::Text).await;
    seed_work(&app, "Gamma Comic", Kind::Comic).await;
    app.state
        .store
        .library()
        .set_status(b, wf_store::LibraryStatus::Dropped, Timestamp::now())
        .await
        .expect("status");
    let _ = a;

    // Everything, sorted by title.
    let all = app
        .request_headers("GET", "/api/v2/library?sort=title", &[auth_header(&token)])
        .await;
    assert_eq!(all.status(), axum::http::StatusCode::OK);
    let body = read_json(all).await;
    let titles: Vec<&str> = body["items"]
        .as_array()
        .expect("items")
        .iter()
        .map(|item| item["work"]["title"].as_str().expect("title"))
        .collect();
    assert_eq!(titles, vec!["Alpha", "Beta", "Gamma Comic"]);

    // Kind filter.
    let comics = app
        .request_headers(
            "GET",
            "/api/v2/library?kind=comic&sort=title",
            &[auth_header(&token)],
        )
        .await;
    let body = read_json(comics).await;
    assert_eq!(body["items"].as_array().expect("items").len(), 1);
    assert_eq!(body["items"][0]["work"]["title"], json!("Gamma Comic"));

    // Status filter.
    let dropped = app
        .request_headers(
            "GET",
            "/api/v2/library?status=dropped",
            &[auth_header(&token)],
        )
        .await;
    let body = read_json(dropped).await;
    assert_eq!(body["items"].as_array().expect("items").len(), 1);
    assert_eq!(body["items"][0]["work"]["title"], json!("Beta"));

    // Unknown filter values are rejected, not silently ignored.
    let bad = app
        .request_headers(
            "GET",
            "/api/v2/library?status=nonsense",
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(bad.status(), axum::http::StatusCode::BAD_REQUEST);
}

async fn read_json(response: axum::response::Response) -> serde_json::Value {
    let bytes = axum::body::to_bytes(response.into_body(), 16 * 1024 * 1024)
        .await
        .expect("body");
    serde_json::from_slice(&bytes).expect("json")
}

#[tokio::test]
async fn library_totals() {
    let app = app().await;
    let token = bearer(&app).await;
    let (_w, source) = seed_work(&app, "Totals", Kind::Text).await;
    seed_chapters(&app, source, 3).await;

    let response = app
        .request_headers("GET", "/api/v2/library/totals", &[auth_header(&token)])
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = read_json(response).await;
    assert_eq!(body["totals"]["works"], json!(1));
    assert_eq!(body["totals"]["unread"], json!(3));
    assert_eq!(body["totals"]["new_unread"], json!(3));
}

#[tokio::test]
async fn work_aggregate_is_one_round_trip() {
    let app = app().await;
    let token = bearer(&app).await;
    let (work_id, source_id) = seed_work(&app, "Aggregate", Kind::Text).await;
    seed_chapters(&app, source_id, 4).await;
    mark_read(&app, 1).await; // ids start at 1 in a fresh store

    let response = app
        .request_headers(
            "GET",
            &format!("/api/v2/works/{work_id}"),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = read_json(response).await;

    assert_eq!(body["work"]["title"], json!("Aggregate"));
    assert_eq!(body["work"]["author"], json!("Tester"));
    assert_eq!(
        body["sources"].as_array().expect("sources").len(),
        1,
        "sources in the same payload"
    );
    assert_eq!(body["chapters"]["total"], json!(4));
    assert_eq!(body["library"]["counters"]["unread_count"], json!(3));
    assert_eq!(body["library"]["counters"]["read_count"], json!(1));
    // next = first unread
    assert_ne!(body["next_chapter_id"], json!(1));
    assert!(body["next_chapter_id"].is_i64());
}

#[tokio::test]
async fn inbox_lists_new_chapters_and_honours_backlog() {
    let app = app().await;
    let token = bearer(&app).await;
    let (work_id, source_id) = seed_work(&app, "Inbox Work", Kind::Text).await;
    seed_chapters(&app, source_id, 3).await;

    // A backlog chapter (existed at add time) never shows in the inbox.
    let now = Timestamp::now();
    app.state
        .store
        .chapters()
        .upsert_batch(
            wf_core::ids::SourceId(source_id),
            &[wf_store::NewChapter {
                ch_key: "backlog-1".to_owned(),
                url: None,
                title: Some("Old".to_owned()),
                ch_number: None,
                volume: None,
                published_at: Some(now),
                word_count: None,
                page_count: None,
                ord: 99,
                extras: json!({}),
                first_seen_at: now,
                is_backlog: true,
            }],
            now,
        )
        .await
        .expect("backlog chapter");

    let response = app
        .request_headers("GET", "/api/v2/inbox", &[auth_header(&token)])
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = read_json(response).await;
    let items = body["items"].as_array().expect("items");
    assert_eq!(items.len(), 3, "backlog chapter excluded");
    assert_eq!(items[0]["work_id"], json!(work_id.0));
    // newest first
    assert!(items[0]["first_seen_at"].as_str() >= items[2]["first_seen_at"].as_str());

    // unread_only filter.
    mark_read(&app, 1).await;
    let unread = app
        .request_headers(
            "GET",
            "/api/v2/inbox?unread_only=true",
            &[auth_header(&token)],
        )
        .await;
    let body = read_json(unread).await;
    assert_eq!(body["items"].as_array().expect("items").len(), 2);
}

#[tokio::test]
async fn chapter_content_is_sanitised_and_cached() {
    let app = app().await;
    let (cookie, csrf) = setup(&app, "owner", "pw-12345678").await;
    let token = bearer_token(&app, &cookie, &csrf).await;
    let (_work_id, source_id) = seed_work(&app, "Content Work", Kind::Text).await;
    seed_chapters(&app, source_id, 1).await;
    let chapter_id = 1; // fresh store

    // The push-cache stores unsanitised client HTML safely.
    let dirty = "<p>Hello<script>alert(1)</script><a href='javascript:x'>x</a></p>";
    let push = app
        .request_json(
            "POST",
            &format!("/api/v2/chapters/{chapter_id}/cache"),
            json!({ "html": dirty }),
            &session_headers(&cookie, &csrf),
        )
        .await;
    assert_eq!(push.status(), axum::http::StatusCode::OK);

    let response = app
        .request_headers(
            "GET",
            &format!("/api/v2/chapters/{chapter_id}/content"),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let etag = response
        .headers()
        .get(http::header::ETAG)
        .expect("etag")
        .to_str()
        .expect("etag value")
        .to_owned();
    let body = read_json(response).await;
    assert_eq!(body["cached"], json!(true));
    let html = body["html"].as_str().expect("html");
    assert!(!html.contains("<script>"), "scripts are stripped: {html}");
    assert!(html.contains("Hello"));
    let not_modified = app
        .request_headers(
            "GET",
            &format!("/api/v2/chapters/{chapter_id}/content"),
            &[auth_header(&token), ("If-None-Match", etag)],
        )
        .await;
    assert_eq!(not_modified.status(), axum::http::StatusCode::NOT_MODIFIED);
}

#[tokio::test]
async fn uncached_content_goes_through_the_port() {
    let app = app().await;
    let token = bearer(&app).await;
    let (_work_id, source_id) = seed_work(&app, "On Demand", Kind::Text).await;
    seed_chapters(&app, source_id, 2).await;

    let response = app
        .request_headers("GET", "/api/v2/chapters/1/content", &[auth_header(&token)])
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = read_json(response).await;
    assert_eq!(body["cached"], json!(false));
    assert_eq!(body["provider"], json!("spacebattles"));
    assert!(body["url"].is_string());
    assert_eq!(body["html"], serde_json::Value::Null);

    // The port was asked exactly once, for this chapter.
    assert_eq!(app.content.calls(), vec![wf_core::ids::ChapterId(1)]);

    // A premium chapter answers 402 with the fetch pointers.
    let now = Timestamp::now();
    app.state
        .store
        .chapters()
        .upsert_batch(
            wf_core::ids::SourceId(source_id),
            &[wf_store::NewChapter {
                ch_key: "prem".to_owned(),
                url: Some("https://example.org/prem".to_owned()),
                title: Some("Premium".to_owned()),
                ch_number: None,
                volume: None,
                published_at: Some(now),
                word_count: None,
                page_count: None,
                ord: 90,
                extras: json!({ "premium": true }),
                first_seen_at: now,
                is_backlog: false,
            }],
            now,
        )
        .await
        .expect("premium chapter");
    let premium_id = 3; // chapters 1,2 seeded, premium is third
    let response = app
        .request_headers(
            "GET",
            &format!("/api/v2/chapters/{premium_id}/content"),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::PAYMENT_REQUIRED);
    let body = read_json(response).await;
    assert_eq!(body["premium"], json!(true));
}

#[tokio::test]
async fn progress_keeps_the_anchor_beside_the_fraction() {
    let app = app().await;
    let token = bearer(&app).await;
    let (work_id, source_id) = seed_work(&app, "Anchored", Kind::Text).await;
    seed_chapters(&app, source_id, 1).await;
    let id = wf_core::ids::ChapterId(1);

    // The reader sends both; both are kept, the words trimmed.
    let saved = app
        .request_json(
            "POST",
            "/api/v2/chapters/1/progress",
            json!({ "progress": 0.4, "anchor": "  It was a bright cold day  " }),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(saved.status(), axum::http::StatusCode::OK);
    let body = read_json(saved).await;
    assert_eq!(body["anchor"], json!("It was a bright cold day"));
    let chapter = || async {
        app.state
            .store
            .chapters()
            .get(id)
            .await
            .expect("get")
            .expect("chapter")
    };
    let row = chapter().await;
    assert_eq!(
        row.progress_anchor.as_deref(),
        Some("It was a bright cold day")
    );
    assert_eq!(row.progress_origin, Some(wf_store::ProgressOrigin::Local));

    // The chapter as clients read it carries the anchor.
    let aggregate = app
        .request_headers(
            "GET",
            &format!("/api/v2/works/{work_id}"),
            &[auth_header(&token)],
        )
        .await;
    let body = read_json(aggregate).await;
    assert_eq!(
        body["chapters"]["items"][0]["progress_anchor"],
        json!("It was a bright cold day")
    );

    // More than the first words of a passage is refused, and writes nothing.
    let refused = app
        .request_json(
            "POST",
            "/api/v2/chapters/1/progress",
            json!({ "progress": 0.6, "anchor": "x".repeat(513) }),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(refused.status(), axum::http::StatusCode::BAD_REQUEST);
    let row = chapter().await;
    assert!((row.progress - 0.4).abs() < f64::EPSILON);

    // Progress sent without an anchor lets the stored one go: it named the
    // place of another fraction.
    let bare = app
        .request_json(
            "POST",
            "/api/v2/chapters/1/progress",
            json!({ "progress": 0.5 }),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(bare.status(), axum::http::StatusCode::OK);
    let row = chapter().await;
    assert_eq!(row.progress_anchor, None);

    // A place that is set and then unread is no place.
    app.request_json(
        "POST",
        "/api/v2/chapters/1/progress",
        json!({ "progress": 0.2, "anchor": "A second beginning" }),
        &[auth_header(&token)],
    )
    .await;
    app.request_json(
        "POST",
        "/api/v2/chapters/1/unread",
        json!({}),
        &[auth_header(&token)],
    )
    .await;
    let row = chapter().await;
    assert_eq!(row.progress_anchor, None);
    assert_eq!(row.progress_origin, None);
}

#[tokio::test]
async fn progress_writes_update_state_and_counters() {
    let app = app().await;
    let token = bearer(&app).await;
    let (work_id, source_id) = seed_work(&app, "Progress", Kind::Text).await;
    seed_chapters(&app, source_id, 2).await;

    // Partial progress does not mark read.
    let half = app
        .request_json(
            "POST",
            "/api/v2/chapters/1/progress",
            json!({ "progress": 0.5 }),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(half.status(), axum::http::StatusCode::OK);
    let chapter = app
        .state
        .store
        .chapters()
        .get(wf_core::ids::ChapterId(1))
        .await
        .expect("get")
        .expect("chapter");
    assert!(chapter.read_at.is_none());
    assert!((chapter.progress - 0.5).abs() < f64::EPSILON);

    // Reaching the end marks read and updates library counters.
    let done = app
        .request_json(
            "POST",
            "/api/v2/chapters/1/progress",
            json!({ "progress": 1.0 }),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(done.status(), axum::http::StatusCode::OK);
    let aggregate = app
        .request_headers(
            "GET",
            &format!("/api/v2/works/{work_id}"),
            &[auth_header(&token)],
        )
        .await;
    let body = read_json(aggregate).await;
    assert_eq!(body["library"]["counters"]["read_count"], json!(1));
    assert_eq!(body["library"]["current_chapter_id"], json!(1));
    assert_eq!(body["library"]["current_progress"], json!(1.0));

    // Marking unread clears everything.
    app.request_json(
        "POST",
        "/api/v2/chapters/1/unread",
        json!({}),
        &[auth_header(&token)],
    )
    .await;
    let chapter = app
        .state
        .store
        .chapters()
        .get(wf_core::ids::ChapterId(1))
        .await
        .expect("get")
        .expect("chapter");
    assert!(chapter.read_at.is_none());
    assert!((chapter.progress).abs() < f64::EPSILON);
    let _ = source_id;
}

#[tokio::test]
async fn read_through_marks_everything_up_to_the_chapter() {
    let app = app().await;
    let token = bearer(&app).await;
    let (work_id, source_id) = seed_work(&app, "Through", Kind::Text).await;
    seed_chapters(&app, source_id, 5).await;

    let response = app
        .request_json(
            "POST",
            &format!("/api/v2/works/{work_id}/read-through"),
            json!({ "chapter_id": 3 }),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = read_json(response).await;
    assert_eq!(body["ok"], json!(true));

    let aggregate = app
        .request_headers(
            "GET",
            &format!("/api/v2/works/{work_id}"),
            &[auth_header(&token)],
        )
        .await;
    let body = read_json(aggregate).await;
    assert_eq!(body["library"]["counters"]["read_count"], json!(3));

    // A chapter from another work is refused.
    let (other, other_source) = seed_work(&app, "Other", Kind::Text).await;
    seed_chapters(&app, other_source, 1).await;
    let foreign = app
        .request_json(
            "POST",
            &format!("/api/v2/works/{other}/read-through"),
            json!({ "chapter_id": 1 }),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(foreign.status(), axum::http::StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn source_enable_disable_and_check_now() {
    let app = app().await;
    let token = bearer(&app).await;
    let (work_id, source_id) = seed_work(&app, "Sources", Kind::Text).await;

    // Check-now enqueues a deduped poll job through the port.
    let response = app
        .request_json(
            "POST",
            &format!("/api/v2/sources/{source_id}/check-now"),
            json!({}),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::ACCEPTED);
    let recorded = app.jobs.recorded();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].0, "poll_source");
    assert_eq!(recorded[0].1["source_id"], json!(source_id));

    // Disable flips the flag in the aggregate.
    app.request_json(
        "POST",
        &format!("/api/v2/sources/{source_id}/disable"),
        json!({}),
        &[auth_header(&token)],
    )
    .await;
    let aggregate = app
        .request_headers(
            "GET",
            &format!("/api/v2/works/{work_id}"),
            &[auth_header(&token)],
        )
        .await;
    let body = read_json(aggregate).await;
    assert_eq!(body["sources"][0]["enabled"], json!(false));

    // Re-enable.
    app.request_json(
        "POST",
        &format!("/api/v2/sources/{source_id}/enable"),
        json!({}),
        &[auth_header(&token)],
    )
    .await;
    let aggregate = app
        .request_headers(
            "GET",
            &format!("/api/v2/works/{work_id}"),
            &[auth_header(&token)],
        )
        .await;
    let body = read_json(aggregate).await;
    assert_eq!(body["sources"][0]["enabled"], json!(true));
}

#[tokio::test]
async fn add_source_derives_identity_and_promotes() {
    let app = app().await;
    let token = bearer(&app).await;
    let (work_id, first_source) = seed_work(&app, "Multi Source", Kind::Text).await;

    let response = app
        .request_json(
            "POST",
            &format!("/api/v2/works/{work_id}/sources"),
            json!({ "url": "https://www.royalroad.com/fiction/555" }),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::CREATED);
    let body = read_json(response).await;
    assert_eq!(body["source"]["provider"], json!("royalroad"));
    assert_eq!(body["source"]["ext_id"], json!("555"));
    assert_eq!(body["source"]["is_primary"], json!(false));

    // Duplicates are a conflict.
    let duplicate = app
        .request_json(
            "POST",
            &format!("/api/v2/works/{work_id}/sources"),
            json!({ "url": "https://www.royalroad.com/syndication/555" }),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(duplicate.status(), axum::http::StatusCode::CONFLICT);

    // Promote the alternate.
    let sources = app
        .state
        .store
        .sources()
        .list_for_work(work_id)
        .await
        .expect("sources");
    let alternate = sources
        .iter()
        .find(|source| source.id.0 != first_source)
        .expect("alternate");
    let promote = app
        .request_json(
            "POST",
            &format!("/api/v2/sources/{}/promote", alternate.id.0),
            json!({}),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(promote.status(), axum::http::StatusCode::OK);
    let after = app
        .state
        .store
        .sources()
        .get(alternate.id)
        .await
        .expect("get")
        .expect("source");
    assert!(after.is_primary);
    let old = app
        .state
        .store
        .sources()
        .get(wf_core::ids::SourceId(first_source))
        .await
        .expect("get")
        .expect("source");
    assert!(!old.is_primary);
}

#[tokio::test]
async fn search_streams_hits_then_cards_as_sse() {
    let app = app().await;
    let token = bearer(&app).await;

    let response = app
        .request_headers("GET", "/api/v2/search?q=fake+story", &[auth_header(&token)])
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    assert!(
        response
            .headers()
            .get(http::header::CONTENT_TYPE)
            .expect("ct")
            .to_str()
            .expect("ct value")
            .starts_with("text/event-stream"),
        "search is an SSE stream"
    );
    let bytes = read_body(response).await;
    let text = String::from_utf8_lossy(&bytes);
    assert!(text.contains("event: hits"), "got: {text}");
    assert!(text.contains("A Fake Story"));
    assert!(text.contains("event: cards"));
    assert!(text.contains("event: done"));
    // The port received the query.
}

#[tokio::test]
async fn search_says_which_engine_failed_and_can_ask_for_ao3() {
    let app = app().await;
    let token = bearer(&app).await;
    app.search.fail(
        "sufficientvelocity",
        "sufficientvelocity search timed out after 6s",
    );

    let response = app
        .request_headers(
            "GET",
            "/api/v2/search?q=fake+story&ao3=true",
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let text = String::from_utf8_lossy(&read_body(response).await).into_owned();
    assert!(
        app.search.ao3.load(std::sync::atomic::Ordering::SeqCst),
        "AO3 was asked for"
    );
    assert!(
        text.contains(r#""error":"sufficientvelocity search timed out after 6s""#),
        "got: {text}"
    );
    // The engine that answered says nothing went wrong.
    let royalroad = text
        .find(r#""provider":"royalroad""#)
        .expect("the engine that answered");
    assert!(text[..royalroad].contains("\"error\":null"), "got: {text}");
    assert!(text.contains("event: cards"));
}

async fn read_body(response: axum::response::Response) -> Vec<u8> {
    axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .expect("body")
        .to_vec()
}

#[tokio::test]
async fn sync_account_status_is_visible() {
    let app = app().await;
    let token = bearer(&app).await;
    app.state
        .store
        .sync()
        .account_create(
            &wf_store::NewSyncAccount {
                provider: "atsu".to_owned(),
                mode: "official".to_owned(),
                label: "main".to_owned(),
                secret: "enc".to_owned(),
                status: "connected".to_owned(),
                options: json!({}),
            },
            Timestamp::now(),
        )
        .await
        .expect("account");

    let response = app
        .request_headers("GET", "/api/v2/sync/accounts", &[auth_header(&token)])
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = read_json(response).await;
    let accounts = body["accounts"].as_array().expect("accounts");
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0]["provider"], json!("atsu"));
    assert_eq!(accounts[0]["status"], json!("connected"));
    // The secret never leaves the server.
    assert!(body.to_string().find("enc").is_none());
}

#[tokio::test]
async fn admin_settings_engines_and_users() {
    let app = app().await;
    let token = bearer(&app).await;

    // Settings round trip.
    let put = app
        .request_json(
            "PUT",
            "/api/v2/admin/settings",
            json!({ "key": "archive_all", "value": "true" }),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(put.status(), axum::http::StatusCode::OK);
    let get = app
        .request_headers("GET", "/api/v2/admin/settings", &[auth_header(&token)])
        .await;
    let body = read_json(get).await;
    assert_eq!(body["settings"]["archive_all"], json!("true"));

    // ETag versions are not settings: an ordinary key of that shape is
    // just a setting, and cannot touch them.
    let harmless = app
        .request_json(
            "PUT",
            "/api/v2/admin/settings",
            json!({ "key": "data_version:library", "value": "99" }),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(harmless.status(), axum::http::StatusCode::OK);
    let before = app.state.store.versions().get("library").await.unwrap();
    let bump = app
        .request_json(
            "PUT",
            "/api/v2/admin/settings",
            json!({ "key": "reader", "value": "1" }),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(bump.status(), axum::http::StatusCode::OK);
    assert_eq!(
        app.state.store.versions().get("library").await.unwrap(),
        before,
        "a setting does not move an ETag version"
    );

    // Engines aggregate over enabled sources.
    let (_w, source) = seed_work(&app, "Engine Work", Kind::Text).await;
    let _ = source;
    let engines = app
        .request_headers("GET", "/api/v2/admin/engines", &[auth_header(&token)])
        .await;
    let body = read_json(engines).await;
    let list = body["engines"].as_array().expect("engines");
    assert!(
        list.iter()
            .any(|engine| engine["provider"] == json!("spacebattles")),
        "got: {body}"
    );

    // Users: the single-user view plus the total.
    let users = app
        .request_headers("GET", "/api/v2/admin/users", &[auth_header(&token)])
        .await;
    let body = read_json(users).await;
    assert_eq!(body["total"], json!(1));
    assert_eq!(body["users"][0]["username"], json!("owner"));
}
