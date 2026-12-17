//! SSE: `/api/v2/events` replays from `Last-Event-ID`, then follows live.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use common::*;
use std::time::Duration;
use wf_core::events::{Event, EventKind};

mod common;

/// Collects SSE frames until `count` complete events were seen or the
/// deadline passes; returns (ids, kinds, data payloads).
async fn collect_events(
    response: axum::response::Response,
    count: usize,
    per_frame: Duration,
) -> Vec<(String, String, String)> {
    use http_body_util::BodyExt as _;
    let mut body = response.into_body();
    let mut buffer = String::new();
    let mut events = Vec::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while events.len() < count && std::time::Instant::now() < deadline {
        let Ok(Some(Ok(frame))) = tokio::time::timeout(per_frame, body.frame()).await else {
            break;
        };
        if let Ok(data) = frame.into_data() {
            buffer.push_str(&String::from_utf8_lossy(&data));
        }
        // Complete events are separated by a blank line.
        while let Some(pos) = buffer.find("\n\n") {
            let block = buffer[..pos].to_owned();
            buffer.drain(..pos + 2);
            let mut id = String::new();
            let mut kind = String::new();
            let mut data = String::new();
            for line in block.lines() {
                if let Some(rest) = line.strip_prefix("id: ") {
                    rest.clone_into(&mut id);
                } else if let Some(rest) = line.strip_prefix("event: ") {
                    rest.clone_into(&mut kind);
                } else if let Some(rest) = line.strip_prefix("data: ") {
                    rest.clone_into(&mut data);
                }
            }
            if !id.is_empty() || !kind.is_empty() {
                events.push((id, kind, data));
            }
        }
    }
    events
}

#[tokio::test]
async fn events_replay_from_last_event_id_then_follow_live() {
    let app = app().await;
    let (cookie, csrf) = setup(&app, "owner", "pw-12345678").await;
    let token = bearer_token(&app, &cookie, &csrf).await;

    // Three persisted events (ids 1..3).
    for n in 1..=3u32 {
        let event = Event::new(
            EventKind::ChaptersAdded,
            serde_json::json!({ "count": n, "titles": [format!("ch{n}")] }),
        )
        .work(wf_core::ids::WorkId(1));
        app.events.emit(&event).await;
    }

    // Replay from id 1: events 2 and 3 arrive, then a live event.
    let response = app
        .request_headers(
            "GET",
            "/api/v2/events",
            &[auth_header(&token), ("Last-Event-ID", "1".to_owned())],
        )
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get(http::header::CONTENT_TYPE)
            .expect("ct")
            .to_str()
            .expect("ct"),
        "text/event-stream"
    );

    // Wait for the two replayed frames.
    let replayed = collect_events(response, 2, Duration::from_millis(1500)).await;
    let ids: Vec<&str> = replayed.iter().map(|(id, _, _)| id.as_str()).collect();
    assert_eq!(ids, vec!["2", "3"], "replayed exactly after Last-Event-ID");

    // Emit one live event and confirm it follows on the same stream.
    // (A fresh request also proves replay does not duplicate.)
    let response = app
        .request_headers(
            "GET",
            "/api/v2/events",
            &[auth_header(&token), ("Last-Event-ID", "3".to_owned())],
        )
        .await;
    let live = Event::new(
        EventKind::ProgressChanged,
        serde_json::json!({ "progress": 0.75 }),
    )
    .work(wf_core::ids::WorkId(1));
    let seq = app.events.emit(&live).await;
    let events = collect_events(response, 1, Duration::from_millis(1500)).await;
    assert_eq!(events.len(), 1, "live event delivered");
    assert_eq!(events[0].0, seq.to_string());
    assert_eq!(events[0].1, "progress_changed");
    assert!(events[0].2.contains("0.75"));
}

#[tokio::test]
async fn events_without_last_event_id_start_live_only() {
    let app = app().await;
    let (cookie, csrf) = setup(&app, "owner", "pw-12345678").await;
    let token = bearer_token(&app, &cookie, &csrf).await;

    // One historical event.
    app.events
        .emit(&Event::new(
            EventKind::LibraryChanged,
            serde_json::json!({}),
        ))
        .await;

    // No Last-Event-ID: the stream starts at the latest sequence, so the
    // historical event is NOT replayed.
    let response = app
        .request_headers("GET", "/api/v2/events", &[auth_header(&token)])
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);

    let fresh = Event::new(
        EventKind::PollProgress,
        serde_json::json!({ "done": 1, "total": 2 }),
    );
    let seq = app.events.emit(&fresh).await;

    let events = collect_events(response, 1, Duration::from_millis(1500)).await;
    assert_eq!(events.len(), 1, "only the live event arrives");
    assert_eq!(events[0].0, seq.to_string());
    assert_ne!(events[0].0, "1");
}

/// Routine news is a signal: sent live, never recorded. It must not carry
/// an `id:`, or the browser would reconnect with `Last-Event-ID: 0` and be
/// sent the whole history.
#[tokio::test]
async fn a_signal_is_sent_live_without_an_id() {
    let app = app().await;
    let (cookie, csrf) = setup(&app, "owner", "pw-12345678").await;
    let token = bearer_token(&app, &cookie, &csrf).await;
    app.events
        .emit(&Event::new(
            EventKind::LibraryChanged,
            serde_json::json!({}),
        ))
        .await;

    let response = app
        .request_headers("GET", "/api/v2/events", &[auth_header(&token)])
        .await;
    app.events.signal(&Event::new(
        EventKind::JobChanged,
        serde_json::json!({ "state": "queued" }),
    ));

    let events = collect_events(response, 1, Duration::from_millis(1500)).await;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].0, "", "a signal has no id line");
    assert_eq!(events[0].1, "job_changed");
    assert!(events[0].2.contains("\"seq\":null"), "{}", events[0].2);

    // It left no trace to replay.
    let replayed = app
        .request_headers(
            "GET",
            "/api/v2/events",
            &[auth_header(&token), ("Last-Event-ID", "0".to_owned())],
        )
        .await;
    let events = collect_events(replayed, 1, Duration::from_millis(600)).await;
    assert_eq!(
        events[0].1, "library_changed",
        "only what was recorded replays"
    );
}

#[tokio::test]
async fn events_replay_from_the_position_the_pages_client_sends() {
    // The pages' client reconnects with a fresh `EventSource`, which cannot
    // carry the `Last-Event-ID` header, so it carries the position as
    // `?last_event_id=`. Before the server read that, every reconnect
    // restarted the stream at "now" and what arrived in between was lost.
    let app = app().await;
    let (cookie, csrf) = setup(&app, "owner", "pw-12345678").await;
    let token = bearer_token(&app, &cookie, &csrf).await;
    for n in 1..=3u32 {
        app.events
            .emit(
                &Event::new(EventKind::ChaptersAdded, serde_json::json!({ "count": n }))
                    .work(wf_core::ids::WorkId(1)),
            )
            .await;
    }

    let response = app
        .request_headers(
            "GET",
            "/api/v2/events?last_event_id=1",
            &[auth_header(&token)],
        )
        .await;
    let replayed = collect_events(response, 2, Duration::from_millis(1500)).await;
    let ids: Vec<&str> = replayed.iter().map(|(id, _, _)| id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["2", "3"],
        "replayed after the position sent as a parameter"
    );

    // The header still wins where a client can send it.
    let response = app
        .request_headers(
            "GET",
            "/api/v2/events?last_event_id=1",
            &[auth_header(&token), ("Last-Event-ID", "2".to_owned())],
        )
        .await;
    let replayed = collect_events(response, 1, Duration::from_millis(1500)).await;
    assert_eq!(
        replayed[0].0, "3",
        "the header's position is the one replayed after"
    );
}
