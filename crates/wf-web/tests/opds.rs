//! OPDS 1.2: auth gate, navigation feed, acquisition links serving
//! wf-content-built EPUB and CBZ.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use common::*;
use quick_xml::Reader;
use quick_xml::events::Event as XmlEvent;
use serde_json::json;
use wf_core::kinds::Kind;

mod common;

/// Fresh token for an existing account.
async fn bearer_for(app: &TestApp, username: &str, password: &str) -> String {
    let (cookie, csrf) = login(app, username, password).await;
    bearer_token(app, &cookie, &csrf).await
}

/// Walks the whole document; an error or unbalanced tag fails the test.
fn assert_wellformed(xml: &str) {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().check_end_names = true;
    let mut depth = 0i32;
    loop {
        match reader.read_event() {
            Ok(XmlEvent::Start(_)) => depth += 1,
            Ok(XmlEvent::End(_)) => depth -= 1,
            Ok(XmlEvent::Eof) => break,
            Ok(_) => {}
            Err(err) => panic!("malformed OPDS XML: {err}"),
        }
    }
    assert_eq!(depth, 0, "unbalanced tags");
}

/// HTTP Basic header for owner/pw.
fn basic_header() -> (&'static str, String) {
    use base64::Engine as _;
    (
        "Authorization",
        format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode("owner:pw-12345678")
        ),
    )
}

#[tokio::test]
async fn opds_requires_basic_or_bearer() {
    let app = app().await;
    setup(&app, "owner", "pw-12345678").await;

    // Anonymous: 401 with the Basic challenge.
    let denied = app.request("GET", "/opds").await;
    assert_eq!(denied.status(), axum::http::StatusCode::UNAUTHORIZED);
    let challenge = denied
        .headers()
        .get(http::header::WWW_AUTHENTICATE)
        .expect("challenge")
        .to_str()
        .expect("value");
    assert!(challenge.starts_with("Basic realm="), "{challenge}");

    // Basic works.
    let basic = app.request_headers("GET", "/opds", &[basic_header()]).await;
    assert_eq!(basic.status(), axum::http::StatusCode::OK);

    // Bearer works too.
    let token = bearer_for(&app, "owner", "pw-12345678").await;
    let bearer_ok = app
        .request_headers("GET", "/opds", &[auth_header(&token)])
        .await;
    assert_eq!(bearer_ok.status(), axum::http::StatusCode::OK);
}

#[tokio::test]
async fn navigation_feed_lists_status_and_kind_sections_wellformed() {
    let app = app().await;
    let (cookie, csrf) = setup(&app, "owner", "pw-12345678").await;
    let token = bearer_token(&app, &cookie, &csrf).await;
    seed_work(&app, "Nav Work", Kind::Text).await;

    let response = app
        .request_headers(
            "GET",
            "/opds",
            &[("Authorization", format!("Bearer {token}"))],
        )
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let ct = response
        .headers()
        .get(http::header::CONTENT_TYPE)
        .expect("ct")
        .to_str()
        .expect("ct")
        .to_owned();
    assert!(ct.contains("atom+xml"), "got {ct}");
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("body");
    let xml = String::from_utf8(bytes.to_vec()).expect("utf8");
    assert_wellformed(&xml);
    assert!(xml.contains("<feed"), "root feed element");
    assert!(xml.contains("/opds/status/reading"), "status subsection");
    assert!(xml.contains("/opds/kind/text"), "kind subsection");
    // Navigation feed has no acquisition links at the root.
    assert!(!xml.contains("opds-spec.org/acquisition"));
}

#[tokio::test]
async fn acquisition_feed_has_real_updated_and_working_epub_link() {
    let app = app().await;
    let (cookie, csrf) = setup(&app, "owner", "pw-12345678").await;
    let token = bearer_token(&app, &cookie, &csrf).await;
    let (work_id, source_id) = seed_work(&app, "Epub Work", Kind::Text).await;
    seed_chapters(&app, source_id, 2).await;

    // Store content for the chapters (push-cache), so the EPUB has bodies.
    for chapter_id in 1..=2i64 {
        let push = app
            .request_json(
                "POST",
                &format!("/api/v2/chapters/{chapter_id}/cache"),
                json!({ "html": format!("<p>Chapter {chapter_id} body.</p>") }),
                &session_headers(&cookie, &csrf),
            )
            .await;
        assert_eq!(push.status(), axum::http::StatusCode::OK);
    }

    // The status acquisition feed lists the work with a real updated stamp
    // and the EPUB acquisition link.
    let feed = app
        .request_headers(
            "GET",
            "/opds/status/reading",
            &[("Authorization", format!("Bearer {token}"))],
        )
        .await;
    assert_eq!(feed.status(), axum::http::StatusCode::OK);
    let bytes = axum::body::to_bytes(feed.into_body(), 1024 * 1024)
        .await
        .expect("body");
    let xml = String::from_utf8(bytes.to_vec()).expect("utf8");
    assert_wellformed(&xml);
    assert!(xml.contains(&format!("urn:webfictionpoller:work:{work_id}")));
    assert!(xml.contains("Epub Work"));
    assert!(xml.contains("application/epub+zip"));
    assert!(xml.contains(&format!("/opds/work/{work_id}/epub")));
    assert!(
        xml.contains("<updated>"),
        "entries carry updated timestamps"
    );

    // The acquisition link serves a real EPUB built by wf-content.
    let epub = app
        .request_headers(
            "GET",
            &format!("/opds/work/{work_id}/epub"),
            &[("Authorization", format!("Bearer {token}"))],
        )
        .await;
    assert_eq!(epub.status(), axum::http::StatusCode::OK);
    assert_eq!(
        epub.headers()
            .get(http::header::CONTENT_TYPE)
            .expect("ct")
            .to_str()
            .expect("ct"),
        "application/epub+zip"
    );
    let bytes = axum::body::to_bytes(epub.into_body(), 8 * 1024 * 1024)
        .await
        .expect("epub bytes");
    assert!(bytes.starts_with(b"PK"), "zip magic");
    assert!(bytes.len() > 200, "non-trivial archive");
    // mimetype is stored uncompressed first in an EPUB.
    let head = &bytes[..std::cmp::min(60, bytes.len())];
    assert!(
        head.windows(8).any(|w| w == b"mimetype"),
        "EPUB mimetype entry present"
    );
}

#[tokio::test]
async fn acquisition_link_serves_a_whole_series_cbz() {
    let app = app().await;
    let (cookie, csrf) = setup(&app, "owner", "pw-12345678").await;
    let token = bearer_token(&app, &cookie, &csrf).await;
    let (work_id, source_id) = seed_work(&app, "Comic Work", Kind::Comic).await;
    seed_chapters(&app, source_id, 2).await;
    // Chapters 1 and 2, three pages each.
    for chapter_id in 1..=2i64 {
        for page in 0..3i64 {
            seed_page(&app, chapter_id, page, &tiny_png()).await;
        }
    }
    let _ = csrf;

    let cbz = app
        .request_headers(
            "GET",
            &format!("/opds/work/{work_id}/cbz"),
            &[("Authorization", format!("Bearer {token}"))],
        )
        .await;
    assert_eq!(cbz.status(), axum::http::StatusCode::OK);
    assert_eq!(
        cbz.headers()
            .get(http::header::CONTENT_TYPE)
            .expect("ct")
            .to_str()
            .expect("ct"),
        "application/x-cbz"
    );
    let bytes = axum::body::to_bytes(cbz.into_body(), 8 * 1024 * 1024)
        .await
        .expect("cbz bytes");
    assert!(bytes.starts_with(b"PK"), "zip magic");
    assert!(bytes.len() > 200);

    // The work feed links the CBZ for comics.
    let feed = app
        .request_headers(
            "GET",
            &format!("/opds/work/{work_id}"),
            &[("Authorization", format!("Bearer {token}"))],
        )
        .await;
    let xml = String::from_utf8(
        axum::body::to_bytes(feed.into_body(), 1024 * 1024)
            .await
            .expect("body")
            .to_vec(),
    )
    .expect("utf8");
    assert_wellformed(&xml);
    assert!(xml.contains("application/x-cbz"));
    assert!(xml.contains(&format!("/opds/work/{work_id}/cbz")));
}

#[tokio::test]
async fn opds_is_open_while_no_user_exists() {
    let app = app().await;
    // Fresh instance: the catalog is readable without credentials
    // (matching the legacy behaviour for first-run readers).
    let response = app.request("GET", "/opds").await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
}
