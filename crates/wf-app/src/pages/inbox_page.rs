//! `/` and `/inbox`: the current issue, rendered from the store, with the
//! two things its island asks for — the view-model as JSON, and marking a
//! serial read or unread.

use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use wf_core::events::{Event, EventKind};
use wf_core::time::Timestamp;
use wf_ui::pages::{InboxQuery, inbox_layout};

use super::Pages;
use super::shared::{PageQuery, SignedIn, csrf_of, gone_wrong, html, json_err, json_ok, theme_of};
use crate::inbox;

/// The issue, for a signed-in browser.
pub(super) fn routes() -> Router<Arc<Pages>> {
    Router::new()
        .route("/", get(inbox_page))
        .route("/inbox", get(inbox_page))
        .route("/inbox/data", get(inbox_data))
        .route("/inbox/read", post(inbox_read))
        .route("/inbox/retry-source", post(inbox_retry_source))
}

async fn inbox_page(
    State(pages): State<Arc<Pages>>,
    auth: SignedIn,
    Query(query): Query<PageQuery>,
    headers: HeaderMap,
) -> Response {
    let (theme, cookie) = theme_of(&query, &headers);
    let issue = inbox::load(&pages.web.store, &pages.web.registry, now()).await;
    match issue {
        Ok(vm) => {
            let csrf = csrf_of(&auth.0.0);
            let inbox_query = InboxQuery::from_params(
                query.q.as_deref(),
                query.source.as_deref(),
                query.unread.as_deref(),
                query.sort.as_deref(),
                None,
            );
            html(
                inbox_layout(theme, &csrf, &inbox_query, false, now(), &vm),
                StatusCode::OK,
                cookie,
            )
        }
        Err(err) => {
            tracing::error!(error = %err, "the issue could not be read");
            gone_wrong(
                StatusCode::INTERNAL_SERVER_ERROR,
                "The issue could not be read",
                "The library did not answer. The log says why; nothing was lost.",
            )
        }
    }
}

fn now() -> i64 {
    Timestamp::now().as_secs()
}

async fn inbox_data(State(pages): State<Arc<Pages>>, _auth: SignedIn) -> Response {
    match inbox::load(&pages.web.store, &pages.web.registry, now()).await {
        Ok(vm) => match vm.island_json(false).parse::<serde_json::Value>() {
            Ok(value) => json_ok(value),
            Err(err) => json_err(wf_core::Error::Parse(err.to_string())),
        },
        Err(err) => json_err(err),
    }
}

#[derive(Debug, Deserialize)]
struct ReadBody {
    id: String,
    read: bool,
}

async fn inbox_read(
    State(pages): State<Arc<Pages>>,
    _auth: SignedIn,
    Json(body): Json<ReadBody>,
) -> Response {
    let read = body.read;
    match inbox::set_read(&pages.web.store, &body.id, read, Timestamp::now()).await {
        Ok(change) => {
            announce(&pages.sync, change.work_id, read, change.chapters).await;
            json_ok(serde_json::json!({ "ok": true, "changed": change.chapters }))
        }
        Err(err) => json_err(err),
    }
}

/// Says on the event stream that the serial's progress changed, so the issue
/// open in another tab follows it. The change is saved by then: a stream
/// that fails changes nothing.
async fn announce(
    sync: &wf_sync::Sync,
    work_id: wf_core::ids::WorkId,
    read: bool,
    chapters: usize,
) {
    let event = Event::new(
        EventKind::ProgressChanged,
        serde_json::json!({ "read": read, "chapters": chapters }),
    )
    .work(work_id);
    if let Err(err) = sync.bus().publish(event).await {
        tracing::debug!(error = %err, "a progress change was not announced");
    }
}

#[derive(Debug, Deserialize)]
struct RetryBody {
    retry_source: String,
}

async fn inbox_retry_source(
    State(pages): State<Arc<Pages>>,
    _auth: SignedIn,
    Json(body): Json<RetryBody>,
) -> Response {
    let registry = &pages.web.registry;
    let found = inbox::provider_named(&pages.web.store, &body.retry_source, registry).await;
    let outcome = match found {
        Ok(Some(provider)) => inbox::retry_provider(&pages.web.store, &pages.sync, &provider).await,
        Ok(None) => {
            return wf_web::ApiError::not_found("no such source is tracked").into_response();
        }
        Err(err) => return json_err(err),
    };
    match outcome {
        Ok(asked) => json_ok(serde_json::json!({ "ok": true, "asked": asked })),
        Err(err) => json_err(err),
    }
}
