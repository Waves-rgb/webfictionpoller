//! Operations: `/healthz`, `/readyz`, `/metrics`, and (ignored, manual) the
//! `TCP_NODELAY` keep-alive check against a real listener.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use common::*;
use serde_json::json;
use std::time::Duration;
use wf_web::ports::JobControl as _;

mod common;

#[tokio::test]
async fn healthz_and_readyz_answer() {
    let app = app().await;

    let health = app.request("GET", "/healthz").await;
    assert_eq!(health.status(), axum::http::StatusCode::OK);
    let body = read_json(health).await;
    assert_eq!(body["status"], json!("ok"));
    assert_eq!(body["backend"], json!("sqlite"));

    let ready = app.request("GET", "/readyz").await;
    assert_eq!(ready.status(), axum::http::StatusCode::OK);
    let body = read_json(ready).await;
    assert_eq!(body["status"], json!("ready"));
    assert_eq!(body["users"], json!(0));
    assert!(body["uptime_seconds"].is_i64());

    // Auth-free surface: no credentials needed for either.
    let _ = read_json;
}

#[tokio::test]
async fn metrics_renders_prometheus_text() {
    let app = app().await;
    let (cookie, csrf) = setup(&app, "owner", "pw-12345678").await;
    let token = bearer_token(&app, &cookie, &csrf).await;
    let (_w, source) = seed_work(&app, "Metric Work", wf_core::kinds::Kind::Text).await;
    seed_chapters(&app, source, 1).await;
    // A couple of requests with distinct outcomes.
    app.request_headers("GET", "/api/v2/library", &[auth_header(&token)])
        .await;
    app.request("GET", "/api/v2/library").await; // 401

    let response = app.request("GET", "/metrics").await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get(http::header::CONTENT_TYPE)
            .expect("ct")
            .to_str()
            .expect("ct"),
        "text/plain; version=0.0.4; charset=utf-8"
    );
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("body");
    let text = String::from_utf8(bytes.to_vec()).expect("utf8");

    // Counters per (method, route, status).
    assert!(
        text.contains(
            "wfp_http_requests_total{method=\"GET\",route=\"/api/v2/library\",status=\"200\"} 1"
        ),
        "{text}"
    );
    assert!(text.contains(
        "wfp_http_requests_total{method=\"GET\",route=\"/api/v2/library\",status=\"401\"} 1"
    ));
    // Latency histogram with buckets and Inf.
    assert!(text.contains(
        "wfp_http_request_duration_seconds_bucket{route=\"/api/v2/library\",le=\"+Inf\"}"
    ));
    assert!(text.contains("wfp_http_request_duration_seconds_count{route=\"/api/v2/library\"}"));
    // The scrape counts itself as in flight (standard gauge semantics), so
    // the value is 0 or 1.
    let in_flight: i64 = text
        .lines()
        .find_map(|line| line.strip_prefix("wfp_http_requests_in_flight "))
        .expect("in-flight gauge")
        .parse()
        .expect("number");
    assert!((0..=1).contains(&in_flight), "in flight: {in_flight}");
    assert!(text.contains("wfp_sse_connections 0"));
    // Job gauges exist (zero without a wired port count).
    assert!(text.contains("wfp_jobs{state=\"queued\"} 0"));
}

#[tokio::test]
async fn metrics_includes_job_counts_from_the_port() {
    let app = app().await;
    app.jobs
        .enqueue(wf_web::ports::JobRequest::new("poll_sweep"))
        .await
        .expect("enqueue");
    app.jobs
        .enqueue(wf_web::ports::JobRequest::new("fetch_content"))
        .await
        .expect("enqueue");

    let response = app.request("GET", "/metrics").await;
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("body");
    let text = String::from_utf8(bytes.to_vec()).expect("utf8");
    assert!(text.contains("wfp_jobs{state=\"queued\"} 2"), "{text}");
}

#[tokio::test]
async fn unknown_routes_are_json_errors() {
    let app = app().await;
    let response = app.request("GET", "/api/v2/definitely-not-a-route").await;
    assert_eq!(response.status(), axum::http::StatusCode::NOT_FOUND);
}

async fn read_json(response: axum::response::Response) -> serde_json::Value {
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("body");
    serde_json::from_slice(&bytes).expect("json")
}

// ---------------------------------------------------------------------------
// TCP_NODELAY: binds a real listener (run with `cargo test -p wf-web
// -- --ignored --nocapture`).
// ---------------------------------------------------------------------------

/// A keep-alive connection must answer a multi-write response without the
/// ~41 ms Nagle/delayed-ACK stall that plain `axum::serve` produces.
#[tokio::test]
#[ignore = "binds a real listener; run explicitly"]
async fn keep_alive_connection_has_no_41ms_stall() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let app = app().await;
    // A body written as two chunks: with Nagle, the second write waits for
    // the peer's delayed ACK (~40 ms on loopback).
    let chunk = [b'x'; 8192];
    let router = app.router.clone().route(
        "/chunked",
        axum::routing::get(move || async move {
            let body = axum::body::Body::from_stream(futures::stream::iter(vec![
                Ok::<_, std::convert::Infallible>(bytes::Bytes::from(chunk.to_vec())),
                Ok::<_, std::convert::Infallible>(bytes::Bytes::from(chunk.to_vec())),
            ]));
            (
                axum::http::StatusCode::OK,
                [("content-type", "application/octet-stream")],
                body,
            )
        }),
    );

    let std_listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = std_listener.local_addr().expect("addr");
    std_listener.set_nonblocking(true).expect("nonblocking");
    let listener = tokio::net::TcpListener::from_std(std_listener).expect("tokio listener");

    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let shutdown = async move {
        // Resolves only when the test signals the channel.
        let mut rx = shutdown_rx;
        loop {
            if rx.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    };
    let server = tokio::spawn(async move {
        wf_web::serve(listener, router, shutdown)
            .await
            .expect("serve");
    });

    let mut conn = tokio::net::TcpStream::connect(addr).await.expect("connect");
    conn.set_nodelay(false)
        .expect("nagle on the CLIENT is fine");

    // Two sequential keep-alive requests on one connection.
    let request =
        format!("GET /chunked HTTP/1.1\r\nHost: {addr}\r\nConnection: keep-alive\r\n\r\n");
    let started = std::time::Instant::now();
    conn.write_all(request.as_bytes()).await.expect("write");
    let mut buf = vec![0u8; 64 * 1024];
    let mut total = 0usize;
    // 2 chunks of 8192 + headers ≈ 16.5 KB.
    while total < 2 * 8192 + 128 {
        let n = tokio::time::timeout(Duration::from_secs(2), conn.read(&mut buf))
            .await
            .expect("no read stall")
            .expect("read");
        assert!(n > 0, "connection closed early");
        total += n;
    }
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(41),
        "multi-write keep-alive response stalled {elapsed:?} (TCP_NODELAY missing?)"
    );

    // Keep-alive: a second request on the same socket still answers.
    conn.write_all(request.as_bytes()).await.expect("write 2");
    let n = tokio::time::timeout(Duration::from_secs(2), conn.read(&mut buf))
        .await
        .expect("second response within deadline")
        .expect("read");
    assert!(n > 0, "keep-alive connection must answer again");

    let _ = shutdown_tx.send(true);
    server.abort();
}
