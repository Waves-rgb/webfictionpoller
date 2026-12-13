//! Server-Sent Events: `/api/v2/events` (domain events with `Last-Event-ID`
//! replay) and `/api/v2/search` (metasearch progress).
//!
//! Both streams are unbuffered (axum's SSE writer flushes per event), carry
//! a heartbeat through `Sse::keep_alive`, and track their connection count
//! in the metrics registry. Disconnects are clean: dropping the response
//! body cancels the stream and the gauge goes back down.

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use futures::StreamExt;
use serde::Deserialize;
use serde_json::json;
use wf_core::events::Event;

use crate::error::ApiError;
use crate::state::WebState;

/// Query parameters of `/api/v2/events`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct EventsParams {
    /// Replay events after this sequence number (same as `Last-Event-ID`).
    pub after: Option<i64>,
    /// The same, under the name the pages' own client sends on reconnect:
    /// a fresh `EventSource` cannot carry the `Last-Event-ID` header, so it
    /// carries the position here.
    pub last_event_id: Option<i64>,
}

/// `GET /api/v2/events` — replay from `Last-Event-ID` (header, falling back
/// to `?after=`), then follow live. A request without `Last-Event-ID`
/// starts from the latest recorded sequence (live only). Each message is
/// `id: <seq>`, `event: <kind>`, `data: <json>`.
///
/// An event with `seq == 0` is a signal: sent live and never recorded, so it
/// cannot be replayed and must not become the client's `Last-Event-ID`. It
/// goes out without an `id:` line (
pub async fn events(
    State(state): State<Arc<WebState>>,
    headers: HeaderMap,
    Query(params): Query<EventsParams>,
) -> Result<Response, ApiError> {
    let port = state
        .ports
        .events
        .clone()
        .ok_or_else(|| ApiError::port_unavailable("EventStream"))?;

    let last_event_id = headers
        .get("last-event-id")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<i64>().ok())
        .or(params.after)
        .or(params.last_event_id);
    let after = match last_event_id {
        Some(seq) => seq,
        None => port.latest_seq().await.map_err(ApiError::from)?,
    };

    let heartbeat = Duration::from_secs(state.config.sse_heartbeat.as_secs().max(1));
    let guard = SseGuard::open(state.metrics.clone());
    let stream = port
        .subscribe(after)
        .map(|event| Ok::<_, Infallible>(event_to_sse(&event)));
    let stream = stream.chain(futures::stream::once(async move {
        drop(guard); // normal end (shutdown); a client drop releases it too
        Ok::<_, Infallible>(SseEvent::default().comment("closed"))
    }));
    Ok(Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(heartbeat))
        .into_response())
}

/// Renders one domain event as an SSE frame. A signal (`seq == 0`) carries
/// no `id:` line: were it to, the browser would reconnect with
/// `Last-Event-ID: 0` and be sent the whole recorded history.
fn event_to_sse(event: &Event) -> SseEvent {
    let frame = SseEvent::default().event(event.kind.as_str());
    let frame = if event.seq == 0 {
        frame
    } else {
        frame.id(event.seq.to_string())
    };
    frame.data(
        json!({
            "seq": if event.seq == 0 { None } else { Some(event.seq) },
            "at": event.at.to_rfc3339(),
            "kind": event.kind.as_str(),
            "work_id": event.work_id.map(|id| id.0),
            "source_id": event.source_id.map(|id| id.0),
            "chapter_id": event.chapter_id.map(|id| id.0),
            "data": event.data,
        })
        .to_string(),
    )
}

/// Decrements the SSE gauge when a stream ends (client disconnect or
/// shutdown) — the guard lives inside the stream chain, so dropping the
/// response body releases it.
struct SseGuard {
    metrics: Arc<crate::metrics::Metrics>,
}

impl SseGuard {
    /// Opens a stream: bumps the gauge.
    fn open(metrics: Arc<crate::metrics::Metrics>) -> Self {
        metrics.sse_opened();
        Self { metrics }
    }
}

impl Drop for SseGuard {
    fn drop(&mut self) {
        self.metrics.sse_closed();
    }
}

/// Query parameters of `/api/v2/search`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SearchParams {
    /// The query text.
    pub q: String,
    /// Restrict the fan-out to one engine.
    pub provider: Option<String>,
    /// Whether AO3 takes part; it is left out otherwise, being slow.
    pub ao3: Option<bool>,
}

/// `GET /api/v2/search` — SSE stream of metasearch updates: one `hits`
/// event per engine as it answers (empty, with `error`, when the engine
/// failed or ran out of time), then a final `cards` event with the merged
/// results. A port error becomes an `error` event and ends the stream.
/// Requires the `Search` port.
pub async fn search(
    State(state): State<Arc<WebState>>,
    Query(params): Query<SearchParams>,
) -> Result<Response, ApiError> {
    let port = state
        .ports
        .search
        .clone()
        .ok_or_else(|| ApiError::port_unavailable("Search"))?;
    if params.q.trim().is_empty() {
        return Err(ApiError::invalid_input("missing `q`"));
    }
    let stream = if params.ao3 == Some(true) {
        port.search_including_ao3(params.q.trim(), params.provider.as_deref())
            .await
    } else {
        port.search(params.q.trim(), params.provider.as_deref())
            .await
    }
    .map_err(ApiError::from)?;

    let guard = SseGuard::open(state.metrics.clone());
    let updates = stream
        .map(|update| Ok::<_, Infallible>(render_update(update)))
        .chain(futures::stream::once(async move {
            drop(guard);
            Ok::<_, Infallible>(SseEvent::default().event("done").data("{}"))
        }));
    Ok(Sse::new(updates)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(
            state.config.sse_heartbeat.as_secs().max(1),
        )))
        .into_response())
}

/// Renders one metasearch update (or a port failure) as an SSE frame.
fn render_update(
    update: std::result::Result<crate::ports::SearchUpdate, wf_core::Error>,
) -> SseEvent {
    match update {
        Ok(crate::ports::SearchUpdate::Hits {
            provider,
            hits,
            error,
        }) => SseEvent::default()
            .event("hits")
            .data(json!({ "provider": provider, "hits": hits, "error": error }).to_string()),
        Ok(crate::ports::SearchUpdate::Cards { cards }) => SseEvent::default()
            .event("cards")
            .data(json!({ "cards": cards }).to_string()),
        Err(err) => SseEvent::default()
            .event("error")
            .data(json!({ "error": err.to_string() }).to_string()),
    }
}
