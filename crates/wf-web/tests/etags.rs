//! `ETag` revalidation and keyset pagination stability on `/api/v2`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use common::*;
use wf_core::kinds::Kind;

mod common;

async fn bearer(app: &TestApp) -> String {
    let (cookie, csrf) = setup(app, "owner", "pw-12345678").await;
    bearer_token(app, &cookie, &csrf).await
}

async fn read_json(response: axum::response::Response) -> serde_json::Value {
    let bytes = axum::body::to_bytes(response.into_body(), 16 * 1024 * 1024)
        .await
        .expect("body");
    serde_json::from_slice(&bytes).expect("json")
}

#[tokio::test]
async fn etag_gives_304_until_a_mutation_bumps_the_version() {
    let app = app().await;
    let token = bearer(&app).await;
    seed_work(&app, "Etag Work", Kind::Text).await;

    let first = app
        .request_headers("GET", "/api/v2/library", &[auth_header(&token)])
        .await;
    assert_eq!(first.status(), axum::http::StatusCode::OK);
    let etag = first
        .headers()
        .get(http::header::ETAG)
        .expect("etag")
        .to_str()
        .expect("etag")
        .to_owned();

    // Identical request: 304, no body.
    let cached = app
        .request_headers(
            "GET",
            "/api/v2/library",
            &[auth_header(&token), ("If-None-Match", etag.clone())],
        )
        .await;
    assert_eq!(cached.status(), axum::http::StatusCode::NOT_MODIFIED);
    let body = axum::body::to_bytes(cached.into_body(), 1024)
        .await
        .expect("empty");
    assert!(body.is_empty(), "304 must not render a body");

    // A mutation bumps the data version: the old ETag no longer matches.
    let work_id = {
        let items = read_json(
            app.request_headers("GET", "/api/v2/library", &[auth_header(&token)])
                .await,
        )
        .await;
        items["items"][0]["work"]["id"].as_i64().expect("work id")
    };
    let mutation = app
        .request_json(
            "POST",
            &format!("/api/v2/works/{work_id}/rating"),
            serde_json::json!({ "rating": 7.5 }),
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(mutation.status(), axum::http::StatusCode::OK);

    let revalidated = app
        .request_headers(
            "GET",
            "/api/v2/library",
            &[auth_header(&token), ("If-None-Match", etag)],
        )
        .await;
    assert_eq!(revalidated.status(), axum::http::StatusCode::OK);
    let body = read_json(revalidated).await;
    assert_eq!(
        body["items"][0]["library"]["rating"],
        serde_json::json!(7.5)
    );
}

#[tokio::test]
async fn pagination_cursors_are_stable_and_complete() {
    let app = app().await;
    let token = bearer(&app).await;
    for title in ["Delta", "Alpha", "Echo", "Bravo", "Charlie"] {
        seed_work(&app, title, Kind::Text).await;
    }

    let mut cursor = String::new();
    let mut seen: Vec<i64> = Vec::new();
    let mut titles: Vec<String> = Vec::new();
    let mut pages = 0;
    loop {
        let uri = if cursor.is_empty() {
            "/api/v2/library?sort=title&limit=2".to_owned()
        } else {
            format!("/api/v2/library?sort=title&limit=2&cursor={cursor}")
        };
        let response = app
            .request_headers("GET", &uri, &[auth_header(&token)])
            .await;
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        let body = read_json(response).await;
        let items = body["items"].as_array().expect("items");
        for item in items {
            seen.push(item["work"]["id"].as_i64().expect("id"));
            titles.push(item["work"]["title"].as_str().expect("title").to_owned());
        }
        pages += 1;
        if body["has_more"].as_bool().expect("has_more") {
            cursor = body["next_cursor"].as_str().expect("cursor").to_owned();
            assert!(!cursor.is_empty());
        } else {
            break;
        }
        assert!(pages < 10, "pagination must terminate");
    }

    // Everything seen exactly once, in stable title order.
    assert_eq!(pages, 3, "5 items / limit 2 = 3 pages");
    let mut sorted = seen.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted.len(), seen.len(), "no duplicates across pages");
    assert_eq!(titles, vec!["Alpha", "Bravo", "Charlie", "Delta", "Echo"]);

    // Re-walking from a mid-page cursor is deterministic.
    let mid = {
        let response = app
            .request_headers(
                "GET",
                "/api/v2/library?sort=title&limit=2",
                &[auth_header(&token)],
            )
            .await;
        read_json(response).await["next_cursor"]
            .as_str()
            .expect("cursor")
            .to_owned()
    };
    let response = app
        .request_headers(
            "GET",
            &format!("/api/v2/library?sort=title&limit=2&cursor={mid}"),
            &[auth_header(&token)],
        )
        .await;
    let body = read_json(response).await;
    let first: String = body["items"][0]["work"]["title"]
        .as_str()
        .expect("title")
        .to_owned();
    assert_eq!(first, "Charlie");
}
