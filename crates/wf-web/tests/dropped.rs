//! Dropping a work from the shelves over the API, and bringing it back: it
//! is on no listing but the one that asks for dropped works, the jobs it
//! had waiting are withdrawn, every page hears of it, and asking for its
//! location again brings it back.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use axum::http::StatusCode;
use common::*;
use serde_json::{Value, json};
use wf_core::events::EventKind;
use wf_core::kinds::Kind;
use wf_core::time::Timestamp;
use wf_store::NewJob;
use wf_web::ports::{job_keys, job_kinds};

mod common;

async fn json_of(response: axum::response::Response) -> Value {
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("body");
    serde_json::from_slice(&bytes).expect("json")
}

/// The library as a bearer client reads it with `query` (`?…` or empty).
async fn library(app: &TestApp, token: &str, query: &str) -> Value {
    let response = app
        .request_headers(
            "GET",
            &format!("/api/v2/library{query}"),
            &[auth_header(token)],
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK, "{query}");
    json_of(response).await
}

/// The works a page lists, by id, smallest first (the shelf's own order is
/// by what changed last, which is not what these tests are about).
fn ids(page: &Value) -> Vec<i64> {
    let mut ids: Vec<i64> = page["items"]
        .as_array()
        .expect("items")
        .iter()
        .map(|item| item["work"]["id"].as_i64().expect("a work"))
        .collect();
    ids.sort_unstable();
    ids
}

/// The library half of the page's item for `work`.
fn library_of(page: &Value, work: i64) -> &Value {
    &page["items"]
        .as_array()
        .expect("items")
        .iter()
        .find(|item| item["work"]["id"] == work)
        .unwrap_or_else(|| panic!("work {work} is listed: {page}"))["library"]
}

/// What has been recorded on the event stream for `kind`.
async fn announced(app: &TestApp, kind: EventKind) -> Vec<(Option<wf_core::ids::WorkId>, Value)> {
    app.state
        .store
        .events()
        .after(0, 1_000)
        .await
        .expect("events")
        .into_iter()
        .filter(|event| event.kind == kind)
        .map(|event| (event.work_id, event.data.clone()))
        .collect()
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // full drop → listings/totals/events/jobs → restore cycle
async fn a_dropped_work_is_on_no_listing_but_the_one_that_asks() {
    let app = announcing_app().await;
    let (cookie, csrf) = setup(&app, "owner", "pw-12345678").await;
    let (kept, _) = seed_work(&app, "Kept", Kind::Text).await;
    let (gone, source) = seed_work(&app, "Gone", Kind::Text).await;
    let signed = session_headers(&cookie, &csrf);
    let token = bearer_token(&app, &cookie, &csrf).await;
    assert_eq!(ids(&library(&app, &token, "").await), vec![kept.0, gone.0]);

    // A check and a copy are waiting for it…
    seed_chapters(&app, source, 2).await;
    let chapter = app
        .state
        .store
        .chapters()
        .list_for_source(wf_core::ids::SourceId(source))
        .await
        .unwrap()[0]
        .id;
    let waiting: Vec<_> = [
        (
            job_kinds::POLL_SOURCE,
            job_keys::poll(source),
            json!({ "source_id": source }),
        ),
        (
            job_kinds::FETCH_CONTENT,
            job_keys::content(chapter.0),
            json!({ "chapter_id": chapter.0 }),
        ),
    ]
    .into_iter()
    .map(|(kind, key, payload)| NewJob {
        kind: kind.to_owned(),
        dedupe_key: Some(key),
        payload,
        run_at: Timestamp::now(),
        priority: 0,
        max_attempts: 5,
    })
    .collect();
    let mut queued = Vec::new();
    for job in &waiting {
        queued.push(
            app.state
                .store
                .jobs()
                .enqueue(job, Timestamp::now())
                .await
                .unwrap(),
        );
    }

    // Dropped: nothing it had is asked for again.
    let response = app
        .request_headers("POST", &format!("/api/v2/works/{}/drop", gone.0), &signed)
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        json_of(response).await,
        json!({ "ok": true, "dropped": true, "work_id": gone.0 })
    );
    for id in queued {
        assert!(
            app.state.store.jobs().get(id).await.unwrap().is_none(),
            "the job {id:?} waiting for it was withdrawn"
        );
    }
    let again = app
        .request_headers("POST", &format!("/api/v2/works/{}/drop", gone.0), &signed)
        .await;
    assert_eq!(again.status(), StatusCode::CONFLICT, "once");
    let unknown = app
        .request_headers("POST", "/api/v2/works/9999/drop", &signed)
        .await;
    assert_eq!(unknown.status(), StatusCode::NOT_FOUND);
    let signed_out = app
        .request_headers("POST", &format!("/api/v2/works/{}/drop", kept.0), &[])
        .await;
    assert_eq!(signed_out.status(), StatusCode::UNAUTHORIZED);

    // On no listing that does not ask…
    let shelf = library(&app, &token, "").await;
    assert_eq!(ids(&shelf), vec![kept.0]);
    assert_eq!(library_of(&shelf, kept.0)["dropped_at"], Value::Null);
    assert_eq!(
        ids(&library(&app, &token, "?dropped=false").await),
        vec![kept.0]
    );
    // (`status=dropped` is the reading status of that name, another thing.)
    assert!(ids(&library(&app, &token, "?status=dropped").await).is_empty());
    assert!(ids(&library(&app, &token, "?q=gone").await).is_empty());
    // …and on the one that does, alone, with everything it had.
    let view = library(&app, &token, "?dropped=true").await;
    assert_eq!(ids(&view), vec![gone.0]);
    let row = library_of(&view, gone.0);
    assert_eq!(row["status"], "reading", "the reading status is kept");
    assert!(row["dropped_at"].is_string());
    let totals = app
        .request_headers("GET", "/api/v2/library/totals", &[auth_header(&token)])
        .await;
    let totals = json_of(totals).await;
    assert_eq!(
        totals["totals"]["works"], 1,
        "counted over the shelves: {totals}"
    );
    assert_eq!(totals["dropped"], 1, "and apart: {totals}");

    // Every page heard of it.
    let heard = announced(&app, EventKind::LibraryChanged).await;
    assert_eq!(heard.len(), 1, "{heard:?}");
    assert_eq!(heard[0].0, Some(gone));
    assert_eq!(heard[0].1["reason"], "dropped");

    // Restored: exactly as it was, on every listing again, and checked.
    let on_shelf = app
        .request_headers(
            "POST",
            &format!("/api/v2/works/{}/restore", kept.0),
            &signed,
        )
        .await;
    assert_eq!(on_shelf.status(), StatusCode::CONFLICT, "it never left");
    let response = app
        .request_headers(
            "POST",
            &format!("/api/v2/works/{}/restore", gone.0),
            &signed,
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        json_of(response).await,
        json!({ "ok": true, "dropped": false, "work_id": gone.0 })
    );
    let shelf = library(&app, &token, "").await;
    assert_eq!(ids(&shelf), vec![kept.0, gone.0]);
    let back = library_of(&shelf, gone.0);
    assert_eq!(back["dropped_at"], Value::Null);
    assert_eq!(back["status"], "reading");
    assert!(ids(&library(&app, &token, "?dropped=true").await).is_empty());
    let totals = json_of(
        app.request_headers("GET", "/api/v2/library/totals", &[auth_header(&token)])
            .await,
    )
    .await;
    assert_eq!(
        (
            totals["totals"]["works"].as_i64(),
            totals["dropped"].as_i64()
        ),
        (Some(2), Some(0))
    );
    let heard = announced(&app, EventKind::LibraryChanged).await;
    assert_eq!(heard.len(), 2, "{heard:?}");
    assert_eq!(
        (heard[1].0, heard[1].1["reason"].as_str()),
        (Some(gone), Some("restored"))
    );
    let checks: Vec<_> = app
        .jobs
        .recorded()
        .into_iter()
        .filter(|(kind, _)| kind == job_kinds::POLL_SOURCE)
        .map(|(_, payload)| payload["source_id"].as_i64())
        .collect();
    assert_eq!(
        checks,
        vec![Some(source)],
        "checked at once for what it missed"
    );
}

#[tokio::test]
async fn the_library_api_searches_the_shelf() {
    let app = app().await;
    let (cookie, csrf) = setup(&app, "owner", "pw-12345678").await;
    let (_worm, _) = seed_work(&app, "Worm", Kind::Text).await;
    let (_other, _) = seed_work(&app, "Taylor's Guide", Kind::Text).await;
    let token = bearer_token(&app, &cookie, &csrf).await;
    assert_eq!(ids(&library(&app, &token, "?q=worm").await).len(), 1);
    assert!(ids(&library(&app, &token, "?q=zzz").await).is_empty());
    // …with the other filters, the sort and the cursor as on any listing.
    let page = library(&app, &token, "?q=worm&kind=comic").await;
    assert!(ids(&page).is_empty());
    let page = library(&app, &token, "?q=worm&limit=1").await;
    assert_eq!(
        (ids(&page).len(), page["has_more"].as_bool()),
        (1, Some(false))
    );
}

#[tokio::test]
async fn asking_for_a_dropped_work_again_brings_it_back() {
    let app = app().await;
    let (cookie, csrf) = setup(&app, "owner", "pw-12345678").await;
    let (work, source) = seed_work(&app, "A Story", Kind::Text).await;
    let signed = session_headers(&cookie, &csrf);
    let location = format!(
        "https://forums.spacebattles.com/threads/t{}.{}/",
        work.0, work.0
    );
    let ask = || json!({ "url": location, "title": null });

    // On the shelves, asking for its location is refused as tracked already.
    let response = app
        .request_json("POST", "/api/v2/library", ask(), &signed)
        .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);

    let response = app
        .request_headers("POST", &format!("/api/v2/works/{}/drop", work.0), &signed)
        .await;
    assert_eq!(response.status(), StatusCode::OK);

    // Dropped, the same ask brings it back as it was — no second work.
    let response = app
        .request_json("POST", "/api/v2/library", ask(), &signed)
        .await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "not queued: back at once"
    );
    assert_eq!(
        json_of(response).await,
        json!({ "ok": true, "restored": true, "work_id": work.0 })
    );
    let token = bearer_token(&app, &cookie, &csrf).await;
    let shelf = library(&app, &token, "").await;
    assert_eq!(ids(&shelf), vec![work.0]);
    assert_eq!(library_of(&shelf, work.0)["status"], "reading");
    let checks: Vec<_> = app
        .jobs
        .recorded()
        .into_iter()
        .filter(|(kind, _)| kind == job_kinds::POLL_SOURCE)
        .map(|(_, payload)| payload["source_id"].as_i64())
        .collect();
    assert_eq!(checks, vec![Some(source)], "and checked at once");
    assert_eq!(
        app.state.store.works().count().await.unwrap(),
        1,
        "no second work was created"
    );
}
