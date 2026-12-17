//! Operations endpoints: `/healthz`, `/readyz`, `/metrics`.

use std::collections::HashMap;
use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::json;
use wf_store::JobState;

use crate::state::WebState;

/// `GET /healthz` — liveness. Always `200` while the process can answer;
/// carries build metadata.
pub async fn healthz(State(state): State<Arc<WebState>>) -> Response {
    (
        StatusCode::OK,
        Json(json!({
            "status": "ok",
            "build_version": state.config.build_version,
            "backend": state.store.backend_name(),
        })),
    )
        .into_response()
}

/// `GET /readyz` — readiness. `200` when the store answers a trivial query
/// (the gate the load balancer watches); `503` with the error otherwise.
pub async fn readyz(State(state): State<Arc<WebState>>) -> Response {
    match state.store.users().count().await {
        Ok(count) => (
            StatusCode::OK,
            Json(json!({
                "status": "ready",
                "backend": state.store.backend_name(),
                "users": count,
                "uptime_seconds": state.started_at.elapsed().as_secs(),
            })),
        )
            .into_response(),
        Err(err) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({
                "status": "unavailable",
                "error": err.to_string(),
            })),
        )
            .into_response(),
    }
}

/// `GET /metrics` — Prometheus text format: request counters, latency
/// histogram, in-flight gauge, SSE connections, job counts.
pub async fn metrics(State(state): State<Arc<WebState>>) -> Response {
    let job_counts: HashMap<JobState, i64> = crate::metrics::job_counts(&state.ports.jobs).await;
    let body = state.metrics.render(&job_counts);
    (
        StatusCode::OK,
        [(
            header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8".to_owned(),
        )],
        body,
    )
        .into_response()
}
