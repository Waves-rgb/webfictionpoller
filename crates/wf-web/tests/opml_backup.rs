//! OPML export/import and the JSON backup round trip.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use common::*;
use quick_xml::Reader;
use quick_xml::events::Event as XmlEvent;
use serde_json::json;
use wf_core::kinds::Kind;
use wf_core::time::Timestamp;

mod common;

use tower::ServiceExt as _;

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

/// Parses outline attributes out of the OPML body.
fn parse_outlines(xml: &str) -> Vec<(String, String, String)> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().check_end_names = true;
    let mut outlines = Vec::new();
    loop {
        match reader.read_event() {
            Ok(XmlEvent::Start(tag) | XmlEvent::Empty(tag)) => {
                if tag.name().as_ref() == "outline" {
                    let mut text = String::new();
                    let mut xml_url = String::new();
                    let mut html_url = String::new();
                    for attr in tag.attributes() {
                        let attr = attr.expect("attr");
                        let value = attr
                            .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                            .expect("value")
                            .into_owned();
                        match attr.key.as_ref() {
                            "text" => text = value,
                            "xmlUrl" => xml_url = value,
                            "htmlUrl" => html_url = value,
                            _ => {}
                        }
                    }
                    outlines.push((text, xml_url, html_url));
                }
            }
            Ok(XmlEvent::Eof) => break,
            Ok(_) => {}
            Err(err) => panic!("malformed OPML: {err}"),
        }
    }
    outlines
}

#[tokio::test]
async fn opml_export_round_trips_into_import() {
    let app = app().await;
    let token = bearer(&app).await;
    let (w1, s1) = seed_work(&app, "First Story", Kind::Text).await;
    let (w2, s2) = seed_work(&app, "Second Story", Kind::Comic).await;
    let _ = (w1, w2);

    let export = app
        .request_headers("GET", "/api/v2/export/opml", &[auth_header(&token)])
        .await;
    assert_eq!(export.status(), axum::http::StatusCode::OK);
    let ct = export
        .headers()
        .get(http::header::CONTENT_TYPE)
        .expect("ct")
        .to_str()
        .expect("ct")
        .to_owned();
    assert!(ct.contains("xml"));
    let xml = String::from_utf8(
        axum::body::to_bytes(export.into_body(), 1024 * 1024)
            .await
            .expect("body")
            .to_vec(),
    )
    .expect("utf8");
    assert!(xml.contains("opml version=\"2.0\""));

    let outlines = parse_outlines(&xml);
    assert_eq!(outlines.len(), 2, "one outline per tracked work");
    let titles: Vec<&str> = outlines.iter().map(|(text, _, _)| text.as_str()).collect();
    assert!(titles.contains(&"First Story"));
    assert!(titles.contains(&"Second Story"));
    // Legacy-compatible feed URL synthesis for xenforo sources.
    assert!(
        outlines
            .iter()
            .all(|(_, xml_url, _)| xml_url.ends_with("/threadmarks.rss")),
        "xenforo feed URLs synthesised: {outlines:?}"
    );
    assert!(
        outlines
            .iter()
            .all(|(_, _, html_url)| html_url.contains("spacebattles.com"))
    );

    // Importing the same document: both outlines are duplicates (raw XML
    // body, since OPML is not JSON).
    let req = axum::http::Request::builder()
        .method("POST")
        .uri("/api/v2/import/opml")
        .header("Content-Type", "application/xml")
        .header("Authorization", format!("Bearer {token}"))
        .body(axum::body::Body::from(xml.clone()))
        .expect("req");
    let response = app.router.clone().oneshot(req).await.expect("oneshot");
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = read_json(response).await;
    assert_eq!(body["summary"]["duplicates"], json!(2));
    assert_eq!(body["summary"]["imported"], json!(0));
    assert_eq!(body["summary"]["skipped"], json!(0));

    // Unknown-host outlines are skipped with a reason; new valid ones are
    // enqueued through the jobs port.
    let mut mixed = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><opml version=\"2.0\"><head/><body>",
    );
    mixed.push_str(
        "<outline text=\"New One\" type=\"rss\" xmlUrl=\"https://www.royalroad.com/syndication/900\"/>",
    );
    mixed.push_str("<outline text=\"Bad\" type=\"rss\" xmlUrl=\"not-a-url\"/>");
    mixed.push_str("</body></opml>");
    let req = axum::http::Request::builder()
        .method("POST")
        .uri("/api/v2/import/opml")
        .header("Content-Type", "application/xml")
        .header("Authorization", format!("Bearer {token}"))
        .body(axum::body::Body::from(mixed))
        .expect("req");
    let response = app.router.clone().oneshot(req).await.expect("oneshot");
    let body = read_json(response).await;
    assert_eq!(body["summary"]["imported"], json!(1));
    assert_eq!(body["summary"]["skipped"], json!(1));
    assert_eq!(
        body["summary"]["skip_reasons"]
            .as_array()
            .expect("reasons")
            .len(),
        1
    );

    // The new outline was enqueued as an import job (fetching happens in
    // wf-sync, never inline).
    let recorded = app.jobs.recorded();
    let import_jobs: Vec<_> = recorded
        .iter()
        .filter(|(kind, _)| kind == "import_opml")
        .collect();
    assert_eq!(import_jobs.len(), 1);
    assert_eq!(
        import_jobs[0].1["url"],
        json!("https://www.royalroad.com/fiction/900")
    );
    assert_eq!(import_jobs[0].1["ext_id"], json!("900"));

    let _ = (s1, s2);
}

#[tokio::test]
async fn backup_export_import_round_trip() {
    let app = app().await;
    let token = bearer(&app).await;
    let (work_id, source_id) = seed_work(&app, "Backed Up", Kind::Text).await;
    seed_chapters(&app, source_id, 3).await;
    mark_read(&app, 1).await;
    app.state
        .store
        .library()
        .set_rating(work_id, 8.0, Timestamp::now())
        .await
        .expect("rating");

    let export = app
        .request_headers("GET", "/api/v2/export/backup", &[auth_header(&token)])
        .await;
    assert_eq!(export.status(), axum::http::StatusCode::OK);
    let bytes = axum::body::to_bytes(export.into_body(), 16 * 1024 * 1024)
        .await
        .expect("body");
    let document: serde_json::Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(document["version"], json!(2));
    assert_eq!(document["works"].as_array().expect("works").len(), 1);
    assert_eq!(document["works"][0]["library"]["rating"], json!(8.0));
    assert_eq!(
        document["works"][0]["chapters"]
            .as_array()
            .expect("chapters")
            .iter()
            .filter(|chapter| chapter["read"].as_bool().expect("read"))
            .count(),
        1,
        "read state is in the backup"
    );

    // Re-importing the same backup only updates the existing work.
    let req = axum::http::Request::builder()
        .method("POST")
        .uri("/api/v2/import/backup")
        .header("Content-Type", "application/json")
        .header("Authorization", format!("Bearer {token}"))
        .body(axum::body::Body::from(bytes.clone()))
        .expect("req");
    let response = app.router.clone().oneshot(req).await.expect("oneshot");
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = read_json(response).await;
    assert_eq!(body["summary"]["works_added"], json!(0));
    assert_eq!(body["summary"]["works_updated"], json!(1));

    // Restore path: wipe the store, then import the backup fresh.
    let (work2, source2) = seed_work(&app, "Second", Kind::Text).await;
    let _ = (work2, source2);
    let updated_export = {
        // A backup with both works imports the missing one.
        let export = app
            .request_headers("GET", "/api/v2/export/backup", &[auth_header(&token)])
            .await;
        axum::body::to_bytes(export.into_body(), 16 * 1024 * 1024)
            .await
            .expect("body")
            .to_vec()
    };
    let dir = tempfile::tempdir().expect("dir");
    let fresh = wf_store::Store::open_sqlite(dir.path().join("fresh.db"))
        .await
        .expect("store");
    fresh.migrate().await.expect("migrate");
    // Import into a fresh WebState built over the fresh store.
    let blobs = std::sync::Arc::new(
        wf_content::blob::BlobStore::open(dir.path().join("blobs")).expect("blobs"),
    );
    let fresh_state = wf_web::WebState::build(
        fresh,
        blobs,
        wf_web::WebConfig::new(),
        wf_web::Ports::default(),
    )
    .await
    .expect("state");
    let backup: wf_web::backup::Backup = serde_json::from_slice(&updated_export).expect("backup");
    let summary = wf_web::backup::import(&fresh_state, &backup)
        .await
        .expect("import");
    assert_eq!(summary.works_added, 2);
    assert_eq!(summary.chapters_added, 3);

    // Read state survived the move (use the fresh state's store — the raw
    // handle moved into WebState).
    let lib = fresh_state
        .store
        .library()
        .get(wf_core::ids::WorkId(1))
        .await
        .expect("lib")
        .expect("row");
    assert!((lib.rating - 8.0).abs() < f64::EPSILON);
    assert_eq!(lib.read_count, 1);
}

#[tokio::test]
async fn backup_import_rejects_invalid_documents() {
    let app = app().await;
    let token = bearer(&app).await;
    let _ = bearer;

    // Wrong version.
    let bad_version =
        json!({ "version": 1, "exported_at": "2026-01-01T00:00:00Z", "works": [], "settings": [] });
    let response = app
        .request_json(
            "POST",
            "/api/v2/import/backup",
            bad_version,
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::BAD_REQUEST);

    // Work without a primary source.
    let bad_work = json!({
        "version": 2,
        "exported_at": "2026-01-01T00:00:00Z",
        "works": [{ "title": "No Sources", "author": "", "description": "", "kind": "text",
                     "publish_status": "ongoing", "legacy": null, "sources": [],
                     "library": { "status": "reading", "rating": -1.0, "notes": "",
                                  "archive_policy": "none", "pinned": false },
                     "chapters": [] }],
        "settings": [],
    });
    let response = app
        .request_json(
            "POST",
            "/api/v2/import/backup",
            bad_work,
            &[auth_header(&token)],
        )
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::BAD_REQUEST);
}
