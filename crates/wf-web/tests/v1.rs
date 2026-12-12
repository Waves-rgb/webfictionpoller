//! `/api/v1` compatibility shim: one test per route (plus legacy-id
//! mapping). The full route table lives in the module docs of
//! `wf_web::api::v1`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use common::*;
use serde_json::json;
use wf_core::kinds::Kind;
use wf_core::time::Timestamp;
use wf_store::NewChapter;
use wf_web::ports::JobControl as _;

mod common;

/// App with an owner and a bearer token.
async fn ready() -> (TestApp, String) {
    let app = app().await;
    let (cookie, csrf) = setup(&app, "owner", "pw").await;
    let token = bearer_token(&app, &cookie, &csrf).await;
    (app, token)
}

async fn read_json(response: axum::response::Response) -> serde_json::Value {
    let bytes = axum::body::to_bytes(response.into_body(), 16 * 1024 * 1024)
        .await
        .expect("body");
    serde_json::from_slice(&bytes).expect("json")
}

async fn seed(app: &TestApp, title: &str, kind: Kind) -> (i64, i64) {
    let (work_id, source_id) = seed_work(app, title, kind).await;
    (work_id.0, source_id)
}

// --- public trio -----------------------------------------------------------

#[tokio::test]
async fn v1_openapi_json_lists_the_shim_routes() {
    let (app, _token) = ready().await;
    let response = app.request("GET", "/api/v1/openapi.json").await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = read_json(response).await;
    assert_eq!(body["openapi"], json!("3.0.3"));
    assert!(body["paths"]["/api/v1/library"].is_object());
    assert!(body["paths"]["/api/v1/chapters/{id}/content"].is_object());
}

#[tokio::test]
async fn v1_meta_reports_build_metadata() {
    let (app, _token) = ready().await;
    let response = app.request("GET", "/api/v1/meta").await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get(http::header::CACHE_CONTROL)
            .expect("cc"),
        "no-store"
    );
    let body = read_json(response).await;
    assert_eq!(body["build_version"], json!(app.state.config.build_version));
    assert_eq!(body["go_version"], serde_json::Value::Null);
}

#[tokio::test]
async fn v1_auth_login_issues_a_token_once() {
    let (app, _token) = ready().await;
    let response = app
        .request_json(
            "POST",
            "/api/v1/auth/login",
            json!({ "username": "owner", "password": "pw" }),
            &[],
        )
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = read_json(response).await;
    let token = body["token"].as_str().expect("plaintext token");
    assert!(token.starts_with("wfp_"));
    assert_eq!(body["user"]["username"], json!("owner"));

    // The token works immediately.
    let me = app
        .request_headers("GET", "/api/v1/auth/me", &[auth_header(token)])
        .await;
    assert_eq!(me.status(), axum::http::StatusCode::OK);

    // Wrong password: generic 401.
    let bad = app
        .request_json(
            "POST",
            "/api/v1/auth/login",
            json!({ "username": "owner", "password": "nope" }),
            &[],
        )
        .await;
    assert_eq!(bad.status(), axum::http::StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn v1_auth_me_returns_the_user() {
    let (app, token) = ready().await;
    let response = app
        .request_headers("GET", "/api/v1/auth/me", &[auth_header(&token)])
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = read_json(response).await;
    assert_eq!(body["user"]["username"], json!("owner"));
}

#[tokio::test]
async fn v1_auth_logout_revokes_the_presented_bearer() {
    let (app, token) = ready().await;
    let response = app
        .request_json(
            "POST",
            "/api/v1/auth/logout",
            json!({}),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = read_json(response).await;
    assert_eq!(body["ok"], json!(true));
    // The token no longer authenticates.
    let me = app
        .request_headers("GET", "/api/v1/auth/me", &[auth_header(&token)])
        .await;
    assert_eq!(me.status(), axum::http::StatusCode::UNAUTHORIZED);
}

// --- tokens ----------------------------------------------------------------

#[tokio::test]
async fn v1_tokens_list_issue_and_revoke() {
    let (app, token) = ready().await;

    let issued = app
        .request_json(
            "POST",
            "/api/v1/tokens",
            json!({ "label": "phone", "device_id": "iphone" }),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(issued.status(), axum::http::StatusCode::CREATED);
    let body = read_json(issued).await;
    let new_token = body["token"].as_str().expect("plaintext");
    let token_id = body["id"].as_i64().expect("id");

    let list = app
        .request_headers("GET", "/api/v1/tokens", &[auth_header(&token)])
        .await;
    let body = read_json(list).await;
    let tokens = body["tokens"].as_array().expect("tokens");
    assert!(tokens.len() >= 2);
    // No hash material in listings.
    assert!(!body.to_string().contains("$argon2"));

    let revoked = app
        .request_headers(
            "DELETE",
            &format!("/api/v1/tokens/{token_id}"),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(revoked.status(), axum::http::StatusCode::OK);

    // The revoked token is dead.
    let dead = app
        .request_headers("GET", "/api/v1/auth/me", &[auth_header(new_token)])
        .await;
    assert_eq!(dead.status(), axum::http::StatusCode::UNAUTHORIZED);

    // Revoking an unknown id is a 404.
    let missing = app
        .request_headers("DELETE", "/api/v1/tokens/9999", &[auth_header(&token)])
        .await;
    assert_eq!(missing.status(), axum::http::StatusCode::NOT_FOUND);
}

// --- library ---------------------------------------------------------------

#[tokio::test]
async fn v1_library_index_returns_legacy_shapes() {
    let (app, token) = ready().await;
    let (id, _s) = seed(&app, "Legacy One", Kind::Text).await;
    let (_cid, _cs) = seed(&app, "Legacy Comic", Kind::Comic).await;

    let response = app
        .request_headers("GET", "/api/v1/library?kind=text", &[auth_header(&token)])
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = read_json(response).await;
    let series = body["series"].as_array().expect("series");
    assert_eq!(series.len(), 1);
    assert_eq!(series[0]["id"], json!(id));
    assert_eq!(series[0]["provider_name"], json!("spacebattles"));
    assert_eq!(series[0]["status"], json!("active"));
    assert!(
        series[0]["source_url"]
            .as_str()
            .expect("url")
            .contains("spacebattles")
    );

    let comics = app
        .request_headers("GET", "/api/v1/library?kind=comic", &[auth_header(&token)])
        .await;
    let body = read_json(comics).await;
    assert_eq!(body["series"].as_array().expect("series").len(), 1);
}

#[tokio::test]
async fn v1_library_detail_serves_series_and_chapters() {
    let (app, token) = ready().await;
    let (id, source_id) = seed(&app, "Detail", Kind::Text).await;
    seed_chapters(&app, source_id, 3).await;

    let response = app
        .request_headers(
            "GET",
            &format!("/api/v1/library/{id}"),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = read_json(response).await;
    assert_eq!(body["series"]["id"], json!(id));
    assert_eq!(body["series"]["title"], json!("Detail"));
    let chapters = body["chapters"].as_array().expect("chapters");
    assert_eq!(chapters.len(), 3);
    assert_eq!(chapters[0]["is_read"], json!(false));
    assert_eq!(chapters[0]["has_content"], json!(false));

    // Unknown id: 404.
    let missing = app
        .request_headers("GET", "/api/v1/library/9999", &[auth_header(&token)])
        .await;
    assert_eq!(missing.status(), axum::http::StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn v1_library_page_is_the_fat_aggregate() {
    let (app, token) = ready().await;
    let (id, source_id) = seed(&app, "Fat Page", Kind::Text).await;
    seed_chapters(&app, source_id, 3).await;
    mark_read(&app, 1).await;

    let response = app
        .request_headers(
            "GET",
            &format!("/api/v1/library/{id}/page"),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = read_json(response).await;
    assert_eq!(body["series"]["id"], json!(id));
    assert_eq!(body["chapters"].as_array().expect("chapters").len(), 3);
    assert_eq!(body["sources"].as_array().expect("sources").len(), 1);
    assert_eq!(body["counters"]["read_count"], json!(1));
    assert_eq!(body["counters"]["unread_count"], json!(2));
    // next = first unread (chapter 1 is read).
    assert_eq!(body["next_chapter_id"], json!(2));
}

// --- sources ---------------------------------------------------------------

#[tokio::test]
async fn v1_library_sources_list_and_add() {
    let (app, token) = ready().await;
    let (id, _source) = seed(&app, "Sourceful", Kind::Text).await;

    let list = app
        .request_headers(
            "GET",
            &format!("/api/v1/library/{id}/sources"),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(list.status(), axum::http::StatusCode::OK);
    let body = read_json(list).await;
    assert_eq!(body["sources"].as_array().expect("sources").len(), 1);

    let added = app
        .request_json(
            "POST",
            &format!("/api/v1/library/{id}/sources"),
            json!({ "url": "https://www.royalroad.com/fiction/42" }),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(added.status(), axum::http::StatusCode::CREATED);
    let body = read_json(added).await;
    assert_eq!(body["source"]["provider_name"], json!("royalroad"));

    // Duplicate → 409 (the legacy add deduped on (series, url)).
    let duplicate = app
        .request_json(
            "POST",
            &format!("/api/v1/library/{id}/sources"),
            json!({ "url": "https://www.royalroad.com/fiction/42" }),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(duplicate.status(), axum::http::StatusCode::CONFLICT);
}

#[tokio::test]
async fn v1_source_update_applies_disabled_but_reports_priority_gap() {
    let (app, token) = ready().await;
    let (id, source_id) = seed(&app, "Patched", Kind::Text).await;

    let response = app
        .request_json(
            "PATCH",
            &format!("/api/v1/library/{id}/sources/{source_id}"),
            json!({ "priority": -1, "disabled": true }),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = read_json(response).await;
    assert_eq!(body["source"]["disabled"], json!(true));

    // A concrete priority is not representable in the store yet: 501.
    let priority = app
        .request_json(
            "PATCH",
            &format!("/api/v1/library/{id}/sources/{source_id}"),
            json!({ "priority": 10 }),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(priority.status(), axum::http::StatusCode::NOT_IMPLEMENTED);
    let body = read_json(priority).await;
    assert_eq!(body["error"]["code"], json!("not_representable"));
}

#[tokio::test]
async fn v1_source_delete_refuses_last_and_reports_gap() {
    let (app, token) = ready().await;
    let (id, source_id) = seed(&app, "Doomed Source", Kind::Text).await;

    // The last remaining source is refused (legacy `last_source`).
    let response = app
        .request_headers(
            "DELETE",
            &format!("/api/v1/library/{id}/sources/{source_id}"),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::CONFLICT);
    let body = read_json(response).await;
    assert_eq!(body["error"]["code"], json!("conflict"));
    assert!(
        body["error"]["message"]
            .as_str()
            .expect("message")
            .contains("last")
    );

    // With an alternate present, deletion itself is a store gap: 501.
    app.request_json(
        "POST",
        &format!("/api/v1/library/{id}/sources"),
        json!({ "url": "https://www.royalroad.com/fiction/77" }),
        &[auth_header(&token)],
    )
    .await;
    let response = app
        .request_headers(
            "DELETE",
            &format!("/api/v1/library/{id}/sources/{source_id}"),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::NOT_IMPLEMENTED);
}

#[tokio::test]
async fn v1_source_promote_makes_it_primary() {
    let (app, token) = ready().await;
    let (id, first) = seed(&app, "Promotion", Kind::Text).await;
    app.request_json(
        "POST",
        &format!("/api/v1/library/{id}/sources"),
        json!({ "url": "https://www.royalroad.com/fiction/88" }),
        &[auth_header(&token)],
    )
    .await;
    let sources = app
        .state
        .store
        .sources()
        .list_for_work(wf_core::ids::WorkId(id))
        .await
        .expect("sources");
    let alternate = sources
        .iter()
        .find(|source| source.id.0 != first)
        .expect("alternate")
        .id
        .0;

    let response = app
        .request_json(
            "POST",
            &format!("/api/v1/library/{id}/sources/{alternate}/promote"),
            json!({}),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let promoted = app
        .state
        .store
        .sources()
        .get(wf_core::ids::SourceId(alternate))
        .await
        .expect("get")
        .expect("source");
    assert!(promoted.is_primary);
}

// --- chapters --------------------------------------------------------------

#[tokio::test]
async fn v1_chapters_feed_is_keyset_paginated_with_legacy_cursor() {
    let (app, token) = ready().await;
    let (_id, source_id) = seed(&app, "Feed", Kind::Text).await;
    seed_chapters(&app, source_id, 4).await;

    let first = app
        .request_headers("GET", "/api/v1/chapters?limit=2", &[auth_header(&token)])
        .await;
    assert_eq!(first.status(), axum::http::StatusCode::OK);
    let body = read_json(first).await;
    let items = body["items"].as_array().expect("items");
    assert_eq!(items.len(), 2);
    assert!(items[0]["series_id"].is_i64());
    assert_eq!(items[0]["provider_name"], json!("spacebattles"));
    assert!(body["has_more"].as_bool().expect("has_more"));

    // Legacy cursor format `<unix-nanos>__<id>`.
    let cursor = body["next_cursor"].as_str().expect("cursor").to_owned();
    let (nanos, cid) = cursor.split_once("__").expect("cursor shape");
    assert!(nanos.parse::<i64>().is_ok());
    assert!(cid.parse::<i64>().is_ok());

    let second = app
        .request_headers(
            "GET",
            &format!("/api/v1/chapters?limit=2&cursor={cursor}"),
            &[auth_header(&token)],
        )
        .await;
    let body = read_json(second).await;
    let items = body["items"].as_array().expect("items");
    assert_eq!(items.len(), 2);
    let first_page_ids: Vec<i64> = Vec::new();
    let _ = first_page_ids;
    // The cursor advanced: different chapters than page 1.
    assert_ne!(items[0]["id"], json!(1));
    assert!(!body["has_more"].as_bool().expect("more"));

    // Unread filter.
    mark_read(&app, 1).await;
    let unread = app
        .request_headers(
            "GET",
            "/api/v1/chapters?unread=true",
            &[auth_header(&token)],
        )
        .await;
    let body = read_json(unread).await;
    assert_eq!(body["items"].as_array().expect("items").len(), 3);
}

#[tokio::test]
async fn v1_chapter_get_returns_context() {
    let (app, token) = ready().await;
    let (_id, source_id) = seed(&app, "Chapter Ctx", Kind::Text).await;
    seed_chapters(&app, source_id, 1).await;

    let response = app
        .request_headers("GET", "/api/v1/chapters/1", &[auth_header(&token)])
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = read_json(response).await;
    assert_eq!(body["chapter"]["id"], json!(1));
    assert_eq!(body["series_id"], json!(1));
    assert_eq!(body["provider_name"], json!("spacebattles"));
}

#[tokio::test]
async fn v1_chapter_content_serves_cached_or_pointers() {
    let (app, token) = ready().await;
    let (_id, source) = seed(&app, "Content Shim", Kind::Text).await;
    seed_chapters(&app, source, 1).await;

    // Uncached: url + provider so the phone can fetch.
    let uncached = app
        .request_headers("GET", "/api/v1/chapters/1/content", &[auth_header(&token)])
        .await;
    assert_eq!(uncached.status(), axum::http::StatusCode::OK);
    let body = read_json(uncached).await;
    assert_eq!(body["cached"], json!(false));
    assert!(body["url"].is_string());
    assert_eq!(body["provider"], json!("spacebattles"));

    // Push-cache, then the same route serves the (sanitised) HTML.
    let push = app
        .request_json(
            "POST",
            "/api/v1/chapters/1/cache",
            json!({ "html": "<p>body</p><script>evil()</script>", "word_count": 1 }),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(push.status(), axum::http::StatusCode::OK);
    let cached = app
        .request_headers("GET", "/api/v1/chapters/1/content", &[auth_header(&token)])
        .await;
    let body = read_json(cached).await;
    assert_eq!(body["cached"], json!(true));
    let html = body["html"].as_str().expect("html");
    assert!(html.contains("body"));
    assert!(!html.contains("script"));
}

#[tokio::test]
async fn v1_chapter_read_marks_read() {
    let (app, token) = ready().await;
    let (id, source_id) = seed(&app, "Mark Read", Kind::Text).await;
    seed_chapters(&app, source_id, 2).await;

    let response = app
        .request_json(
            "POST",
            "/api/v1/chapters/1/read",
            json!({}),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let chapter = app
        .state
        .store
        .chapters()
        .get(wf_core::ids::ChapterId(1))
        .await
        .expect("get")
        .expect("chapter");
    assert!(chapter.read_at.is_some());
    let _ = id;
}

#[tokio::test]
async fn v1_comic_reader_manifest_lists_pages_and_neighbours() {
    let (app, token) = ready().await;
    let (id, source_id) = seed(&app, "Comic Reader", Kind::Comic).await;
    seed_chapters(&app, source_id, 3).await;
    for page in 0..3i64 {
        seed_page(&app, 2, page, &tiny_png()).await;
    }

    let response = app
        .request_headers("GET", "/api/v1/read/chapter/2", &[auth_header(&token)])
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = read_json(response).await;
    assert_eq!(body["chapter_id"], json!(2));
    assert_eq!(body["series_id"], json!(id));
    let pages = body["pages"].as_array().expect("pages");
    assert_eq!(pages.len(), 3);
    assert_eq!(pages[0]["url"], json!("/api/v2/chapters/2/pages/0"));
    assert_eq!(body["prev_chapter_id"], json!(1));
    assert_eq!(body["next_chapter_id"], json!(3));

    // A text chapter is refused on the comic manifest.
    let (_tid, tsource) = seed(&app, "Text Not Comic", Kind::Text).await;
    seed_chapters(&app, tsource, 1).await;
    let text_chapter = 4; // ids 1..3 are the comic's
    let text_only = app
        .request_headers(
            "GET",
            &format!("/api/v1/read/chapter/{text_chapter}"),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(text_only.status(), axum::http::StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn v1_unread_count_matches_totals() {
    let (app, token) = ready().await;
    let (_id, source_id) = seed(&app, "Unread", Kind::Text).await;
    seed_chapters(&app, source_id, 5).await;

    let response = app
        .request_headers("GET", "/api/v1/unread-count", &[auth_header(&token)])
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = read_json(response).await;
    assert_eq!(body["unread"], json!(5));
}

// --- poll / metrics --------------------------------------------------------

#[tokio::test]
async fn v1_poll_now_enqueues_a_sweep_and_status_counts_it() {
    let (app, token) = ready().await;

    let now = app
        .request_json(
            "POST",
            "/api/v1/poll/now",
            json!({}),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(now.status(), axum::http::StatusCode::ACCEPTED);
    let recorded = app.jobs.recorded();
    assert!(recorded.iter().any(|(kind, _)| kind == "poll_sweep"));

    // Enqueue a couple of poll jobs and check the status aggregate.
    for _ in 0..2 {
        app.jobs
            .enqueue(wf_web::ports::JobRequest::new("poll_source").dedupe("x1"))
            .await
            .expect("enqueue");
    }
    let status = app
        .request_headers("GET", "/api/v1/poll/status", &[auth_header(&token)])
        .await;
    assert_eq!(status.status(), axum::http::StatusCode::OK);
    let body = read_json(status).await;
    assert_eq!(body["total"], json!(3));
    assert_eq!(body["active"], json!(0));
    assert_eq!(body["done"], json!(0));
}

#[tokio::test]
async fn v1_provider_metrics_aggregates_health() {
    let (app, token) = ready().await;
    let (_id, source_id) = seed(&app, "Metrics Work", Kind::Text).await;
    let _ = source_id;

    let response = app
        .request_headers("GET", "/api/v1/metrics/providers", &[auth_header(&token)])
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = read_json(response).await;
    let providers = body["providers"].as_array().expect("providers");
    let spacebattles = providers
        .iter()
        .find(|provider| provider["provider"] == json!("spacebattles"))
        .expect("spacebattles row");
    assert_eq!(spacebattles["sources"], json!(1));
    assert_eq!(spacebattles["healthy"], json!(1));
}

// --- downloads -------------------------------------------------------------

#[tokio::test]
async fn v1_comic_download_start_and_status() {
    let (app, token) = ready().await;
    let (_id, source_id) = seed(&app, "Download Comic", Kind::Comic).await;
    seed_chapters(&app, source_id, 1).await;

    let start = app
        .request_json(
            "POST",
            "/api/v1/downloads/comics/1",
            json!({}),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(start.status(), axum::http::StatusCode::ACCEPTED);
    let recorded = app.jobs.recorded();
    assert!(
        recorded
            .iter()
            .any(|(kind, payload)| kind == "fetch_pages" && payload["chapter_id"] == json!(1))
    );

    let status = app
        .request_headers(
            "GET",
            "/api/v1/downloads/comics/1/status",
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(status.status(), axum::http::StatusCode::OK);
    let body = read_json(status).await;
    assert_eq!(body["state"], json!("pending"));
    assert_eq!(body["pages_ready"], json!(0));
    // No page_count on the chapter and no manifest rows yet: the total is
    // what the store knows (0).
    assert_eq!(body["pages_total"], json!(0));

    // After seeding all pages: ready.
    for page in 0..1i64 {
        seed_page(&app, 1, page, &tiny_png()).await;
    }
    let status = app
        .request_headers(
            "GET",
            "/api/v1/downloads/comics/1/status",
            &[auth_header(&token)],
        )
        .await;
    let body = read_json(status).await;
    assert_eq!(body["state"], json!("ready"));
    assert_eq!(body["pages_ready"], json!(1));
    assert_eq!(body["pages_total"], json!(1));
}

#[tokio::test]
async fn v1_comic_download_cbz_serves_built_archive() {
    let (app, token) = ready().await;
    let (_id, source_id) = seed(&app, "CBZ Comic", Kind::Comic).await;
    seed_chapters(&app, source_id, 1).await;
    seed_page(&app, 1, 0, &tiny_png()).await;

    let response = app
        .request_headers(
            "GET",
            "/api/v1/downloads/comics/1/cbz",
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get(http::header::CONTENT_TYPE)
            .expect("ct"),
        "application/x-cbz"
    );
    let bytes = axum::body::to_bytes(response.into_body(), 8 * 1024 * 1024)
        .await
        .expect("bytes");
    assert!(bytes.starts_with(b"PK"));
}

#[tokio::test]
async fn v1_text_download_serves_cached_or_402_or_timeout() {
    let (app, token) = ready().await;
    let (_id, source_id) = seed(&app, "Text Download", Kind::Text).await;
    seed_chapters(&app, source_id, 2).await;

    // Premium and uncached: 402 with pointers.
    let now = Timestamp::now();
    app.state
        .store
        .chapters()
        .upsert_batch(
            wf_core::ids::SourceId(source_id),
            &[NewChapter {
                ch_key: "paywalled".to_owned(),
                url: Some("https://example.org/pay".to_owned()),
                title: Some("Paywall".to_owned()),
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
    let premium = app
        .request_headers(
            "GET",
            "/api/v1/downloads/chapters/3",
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(premium.status(), axum::http::StatusCode::PAYMENT_REQUIRED);
    let body = read_json(premium).await;
    assert_eq!(body["error"]["details"]["premium"], json!(true));

    // Uncached, port never delivers: timeout with pointers.
    let timeout = app
        .request_headers(
            "GET",
            "/api/v1/downloads/chapters/1",
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(timeout.status(), axum::http::StatusCode::GATEWAY_TIMEOUT);

    // Cached: the HTML comes back as an attachment.
    let push = app
        .request_json(
            "POST",
            "/api/v1/chapters/2/cache",
            json!({ "html": "<p>download me</p>" }),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(push.status(), axum::http::StatusCode::OK);
    let cached = app
        .request_headers(
            "GET",
            "/api/v1/downloads/chapters/2",
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(cached.status(), axum::http::StatusCode::OK);
    let ct = cached
        .headers()
        .get(http::header::CONTENT_TYPE)
        .expect("ct")
        .to_str()
        .expect("ct")
        .to_owned();
    assert!(ct.contains("text/html"));
    let bytes = axum::body::to_bytes(cached.into_body(), 1024 * 1024)
        .await
        .expect("bytes");
    assert!(String::from_utf8_lossy(&bytes).contains("download me"));
}

// --- archive ----------------------------------------------------------------

#[tokio::test]
async fn v1_archive_start_sets_policy_and_enqueues_jobs() {
    let (app, token) = ready().await;
    let (id, source_id) = seed(&app, "Bulk Archive", Kind::Text).await;
    seed_chapters(&app, source_id, 4).await;
    mark_read(&app, 1).await;

    let response = app
        .request_json(
            "POST",
            &format!("/api/v1/library/{id}/archive"),
            json!({}),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::ACCEPTED);
    let body = read_json(response).await;
    assert_eq!(body["policy"], json!("all"));
    assert_eq!(
        body["queued"],
        json!(4),
        "one fetch_content per uncached chapter"
    );

    let recorded = app.jobs.recorded();
    let fetch_jobs = recorded
        .iter()
        .filter(|(kind, _)| kind == "fetch_content")
        .count();
    assert_eq!(fetch_jobs, 4);

    let status = app
        .request_headers(
            "GET",
            &format!("/api/v1/library/{id}/archive/status"),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(status.status(), axum::http::StatusCode::OK);
    let body = read_json(status).await;
    assert_eq!(body["queued"], json!(4));
    assert_eq!(body["running"], json!(true));
    // archive_policy actually changed
    let lib = app
        .state
        .store
        .library()
        .get(wf_core::ids::WorkId(id))
        .await
        .expect("lib")
        .expect("row");
    assert_eq!(lib.archive_policy, wf_store::ArchivePolicy::All);
}

// --- providers / discover ---------------------------------------------------

#[tokio::test]
async fn v1_providers_and_discover_providers_list_engines() {
    let (app, token) = ready().await;
    seed(&app, "Provider Work", Kind::Text).await;

    for uri in ["/api/v1/providers", "/api/v1/discover/providers"] {
        let response = app
            .request_headers("GET", uri, &[auth_header(&token)])
            .await;
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        let body = read_json(response).await;
        assert!(
            body["providers"]
                .as_array()
                .expect("providers")
                .iter()
                .any(|provider| provider["provider"] == json!("spacebattles")),
            "uri {uri}"
        );
    }
}

#[tokio::test]
async fn v1_discover_search_uses_the_search_port() {
    let (app, token) = ready().await;

    let response = app
        .request_headers(
            "GET",
            "/api/v1/discover/search?provider=royalroad&q=fake",
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = read_json(response).await;
    let hits = body["hits"].as_array().expect("hits");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0]["provider"], json!("royalroad"));
    assert_eq!(hits[0]["title"], json!("A Fake Story"));
    assert_eq!(body["cards"].as_array().expect("cards").len(), 1);

    // Missing query: 400.
    let missing = app
        .request_headers(
            "GET",
            "/api/v1/discover/search?provider=royalroad",
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(missing.status(), axum::http::StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn v1_discover_browse_and_categories_are_not_available() {
    let (app, token) = ready().await;
    for uri in [
        "/api/v1/discover/browse?provider=royalroad&category=all",
        "/api/v1/discover/categories?provider=royalroad",
    ] {
        let response = app
            .request_headers("GET", uri, &[auth_header(&token)])
            .await;
        assert_eq!(response.status(), axum::http::StatusCode::NOT_IMPLEMENTED);
        let body = read_json(response).await;
        assert_eq!(body["error"]["code"], json!("not_representable"));
    }
}

// --- legacy id mapping ------------------------------------------------------

#[tokio::test]
async fn v1_maps_legacy_ids_through_legacy_kind_and_id() {
    let (app, token) = ready().await;
    // A work imported from the legacy `series` table with a REMAPPED id.
    let mut work = wf_store::NewWork::text("Imported Legacy");
    work.legacy_kind = Some("series".to_owned());
    work.legacy_id = Some(4242);
    let work_id = app
        .state
        .store
        .works()
        .insert(&work, Timestamp::now())
        .await
        .expect("insert");
    app.state
        .store
        .library()
        .track(work_id, wf_store::LibraryStatus::Reading, Timestamp::now())
        .await
        .expect("track");

    // The legacy id resolves through the legacy index (the new id differs).
    assert_ne!(work_id.0, 4242);
    let detail = app
        .request_headers("GET", "/api/v1/library/4242", &[auth_header(&token)])
        .await;
    assert_eq!(detail.status(), axum::http::StatusCode::OK);
    let body = read_json(detail).await;
    assert_eq!(body["series"]["title"], json!("Imported Legacy"));
    assert_eq!(body["series"]["id"], json!(4242));

    // The comic domain is disjoint: a comic_series lookup with the same
    // number must not find the prose work.
    let comic = app
        .request_headers(
            "GET",
            "/api/v1/library/4242?kind=comic",
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(comic.status(), axum::http::StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn v1_chapters_route_requires_auth() {
    let (app, _token) = ready().await;
    let response = app.request("GET", "/api/v1/chapters").await;
    assert_eq!(response.status(), axum::http::StatusCode::UNAUTHORIZED);
}
