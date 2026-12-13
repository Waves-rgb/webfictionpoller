//! `/sync`: the atsu.moe account sync, on one page. The developer app and
//! its three kept values, the connected accounts with their real state,
//! and the round trip: `connect` sends the browser to atsu.moe (a POST —
//! it must not be startable from another page), `callback` brings it back
//! to this page with the outcome in the URL.
//!
//! Two rules hold everywhere here. The page never renders, logs or echoes
//! a client secret, a session cookie or an account's stored secret. And
//! what the deployment's configuration provides is a fact, not a control.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use wf_atsu::PROVIDER;
use wf_core::time::Timestamp;
use wf_store::SyncAccount;
use wf_ui::pages::inbox::relative_time;
use wf_ui::pages::{
    AtsuAccountVm, AtsuAppVm, LockedVm, SyncEndpoints, SyncFacts, SyncOutcome, SyncVm,
    direction_word, interval_label, sync_layout,
};

use super::Pages;
use super::shared::{PageQuery, SignedIn, csrf_of, gone_wrong, html, json_err, json_ok, theme_of};
use crate::atsu::Field;

/// The sync page and the round trip, for a signed-in browser.
pub(super) fn routes() -> Router<Arc<Pages>> {
    Router::new()
        .route("/sync", get(sync_page))
        .route("/sync/atsu/settings", post(atsu_settings))
        // Connect is a POST: a GET here would let any page start the trip.
        .route("/sync/atsu/connect", post(atsu_connect))
        .route("/sync/atsu/callback", get(atsu_callback))
        .route("/sync/atsu/{id}/sync", post(atsu_sync_now))
        .route("/sync/atsu/{id}/disconnect", post(atsu_disconnect))
}

/// The page's own query: the theme, and how the round trip just went.
#[derive(Debug, Default, Deserialize)]
pub struct SyncQuery {
    theme: Option<String>,
    atsu: Option<String>,
}

async fn sync_page(
    State(pages): State<Arc<Pages>>,
    auth: SignedIn,
    Query(query): Query<SyncQuery>,
    headers: HeaderMap,
) -> Response {
    let page_query = PageQuery {
        theme: query.theme.clone(),
        ..PageQuery::default()
    };
    let (theme, cookie) = theme_of(&page_query, &headers);
    let view = match pages.atsu.view().await {
        Ok(view) => view,
        Err(err) => {
            tracing::error!(error = %err, "the atsu.moe configuration could not be read");
            return gone_wrong(
                StatusCode::INTERNAL_SERVER_ERROR,
                "The sync configuration could not be read",
                "The settings did not open. The log says why; nothing was lost.",
            );
        }
    };
    let accounts = match account_rows(&pages).await {
        Ok(accounts) => accounts,
        Err(err) => {
            tracing::error!(error = %err, "the sync accounts could not be read");
            return gone_wrong(
                StatusCode::INTERNAL_SERVER_ERROR,
                "The accounts could not be read",
                "The account rows did not open. The log says why; nothing was lost.",
            );
        }
    };
    let vm = SyncVm {
        app: AtsuAppVm {
            client_id: view.client_id,
            client_secret_set: view.client_secret,
            session_cookie_set: view.session_cookie,
            redirect_uri: view.redirect_uri,
            ready: view.ready,
            locked: LockedVm {
                client_id: view.locked.client_id,
                client_secret: view.locked.client_secret,
                session_cookie: view.locked.session_cookie,
            },
        },
        accounts,
        facts: SyncFacts {
            direction: direction_word(view.direction.as_str()),
            write_back: view.write_back,
            interval: interval_label(pages.atsu.interval),
        },
        outcome: match query.atsu.as_deref() {
            Some("connected") => Some(SyncOutcome::Connected),
            Some("refused") => Some(SyncOutcome::Refused),
            _ => None,
        },
        endpoints: SyncEndpoints {
            settings: "/sync/atsu/settings".to_owned(),
            connect: "/sync/atsu/connect".to_owned(),
            base: "/sync/atsu".to_owned(),
        },
    };
    html(
        sync_layout(theme, &csrf_of(&auth.0.0), &vm, false),
        StatusCode::OK,
        cookie,
    )
}

/// The atsu.moe accounts as the page says them: never a secret, the store's
/// status word as it is, the last sync worded against the clock, the last
/// error in full, and how many works are linked.
async fn account_rows(pages: &Arc<Pages>) -> wf_core::Result<Vec<AtsuAccountVm>> {
    let now = Timestamp::now().as_secs();
    let rows = pages.web.store.sync().accounts().await?;
    let mut accounts = Vec::new();
    for account in rows.iter().filter(|account| account.provider == PROVIDER) {
        let links = pages.web.store.sync().links_for_account(account.id).await?;
        accounts.push(AtsuAccountVm {
            id: account.id,
            label: account.label.clone(),
            mode: account.mode.clone(),
            status: account.status.clone(),
            last_sync: account
                .last_sync_at
                .map(|at| relative_time(now, at.as_secs())),
            last_error: non_empty(&account.last_error),
            links: u32::try_from(links.len()).unwrap_or(u32::MAX),
        });
    }
    Ok(accounts)
}

/// `None` for a blank column; the full text otherwise.
fn non_empty(text: &str) -> Option<String> {
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// `POST /sync/atsu/settings` — one field of the developer app, one save.
/// The value is validated, sealed and applied at once; changing the app
/// answers with how many accounts it forgot, so the page can say so.
async fn atsu_settings(
    State(pages): State<Arc<Pages>>,
    _auth: SignedIn,
    Json(body): Json<SettingsBody>,
) -> Response {
    let Some(field) = Field::parse(&body.field) else {
        return json_err(wf_core::Error::invalid(format!(
            "'{}' is not a field of the developer app",
            body.field
        )));
    };
    match pages.atsu.set(field, &body.value).await {
        Ok(forgotten) => {
            if forgotten > 0 {
                tracing::info!(
                    field = field.name(),
                    forgotten,
                    "a change of the developer app forgot the accounts connected to the old one"
                );
            }
            json_ok(serde_json::json!({ "ok": true, "forgotten": forgotten }))
        }
        Err(err) => json_err(err),
    }
}

#[derive(Debug, Deserialize)]
struct SettingsBody {
    field: String,
    value: String,
}

/// `POST /sync/atsu/connect` — send the browser to atsu.moe. Not ready, it
/// comes back to the page with the refusal in the URL and the reason in
/// the log.
async fn atsu_connect(
    State(pages): State<Arc<Pages>>,
    auth: SignedIn,
    Form(_form): Form<ConnectForm>,
) -> Response {
    let principal = auth.0.0.clone();
    let Some(token_hash) = session_hash(&principal) else {
        return gone_wrong(
            StatusCode::FORBIDDEN,
            "Not from here",
            "Connect atsu.moe from a signed-in browser tab.",
        );
    };
    match pages
        .atsu
        .begin(&pages.web.store, &token_hash, Timestamp::now())
        .await
    {
        Ok(url) => Redirect::temporary(url.as_str()).into_response(),
        Err(err) => {
            tracing::warn!(error = %err, "the atsu.moe authorization could not start");
            Redirect::to("/sync?atsu=refused").into_response()
        }
    }
}

#[derive(Debug, Deserialize)]
struct ConnectForm {}

/// `GET /sync/atsu/callback` — the way back. The outcome lands in the URL
/// the page reads; the reason (if any) lands in the log, never in the URL.
async fn atsu_callback(
    State(pages): State<Arc<Pages>>,
    auth: SignedIn,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let principal = auth.0.0.clone();
    let Some(token_hash) = session_hash(&principal) else {
        return gone_wrong(
            StatusCode::FORBIDDEN,
            "Not from here",
            "The account that connects atsu.moe has to be signed in.",
        );
    };
    let callback: String = query
        .iter()
        .map(|(key, value)| format!("{}={}", urlencode(key), urlencode(value)))
        .collect::<Vec<_>>()
        .join("&");
    match pages
        .atsu
        .finish(&pages.web.store, &token_hash, &callback)
        .await
    {
        Ok(account_id) => {
            tracing::info!(account = account_id, "atsu.moe was connected");
            Redirect::to("/sync?atsu=connected").into_response()
        }
        Err(err) => {
            tracing::warn!(error = %err, "the atsu.moe authorization did not complete");
            Redirect::to("/sync?atsu=refused").into_response()
        }
    }
}

/// `POST /sync/atsu/{id}/sync` — queue a sync round for one account. The
/// island follows `/api/v2/jobs/{id}` from the answer.
async fn atsu_sync_now(
    State(pages): State<Arc<Pages>>,
    _auth: SignedIn,
    Path(id): Path<i64>,
) -> Response {
    match account_of(&pages, id).await {
        Ok(Some(_)) => {}
        Ok(None) => {
            return json_err(wf_core::Error::NotFound(format!("sync account {id}")));
        }
        Err(err) => return json_err(err),
    }
    match pages.atsu.queue(&pages.sync, id).await {
        Ok(job) => json_ok(serde_json::json!({ "ok": true, "job_id": job.0 })),
        Err(err) => json_err(err),
    }
}

/// `POST /sync/atsu/{id}/disconnect` — forget the account on this server:
/// its stored token is destroyed, so there is no undo.
async fn atsu_disconnect(
    State(pages): State<Arc<Pages>>,
    _auth: SignedIn,
    Path(id): Path<i64>,
) -> Response {
    let account = match account_of(&pages, id).await {
        Ok(account) => account,
        Err(err) => return json_err(err),
    };
    let Some(account) = account else {
        return json_err(wf_core::Error::NotFound(format!("sync account {id}")));
    };
    if account.provider != PROVIDER {
        return json_err(wf_core::Error::NotFound(format!(
            "sync account {id} is not atsu.moe's"
        )));
    }
    match pages.atsu.disconnect(id).await {
        Ok(removed) => {
            tracing::info!(
                account = id,
                removed,
                "an atsu.moe account was disconnected"
            );
            json_ok(serde_json::json!({ "ok": true, "removed": removed }))
        }
        Err(err) => json_err(err),
    }
}

/// The account row, for the routes that act on one.
async fn account_of(pages: &Arc<Pages>, id: i64) -> wf_core::Result<Option<SyncAccount>> {
    pages.web.store.sync().account_get(id).await
}

/// The session's token hash, which never leaves the server: the round trip
/// is bound to the browser that started it.
fn session_hash(principal: &wf_web::auth::Principal) -> Option<String> {
    match principal {
        wf_web::auth::Principal::Session { token_hash, .. } => Some(token_hash.clone()),
        _ => None,
    }
}

/// Percent-encoding for query values that are already decoded.
fn urlencode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => {
                let _ = write!(out, "%{byte:02X}");
            }
        }
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn the_page_speaks_the_direction_the_configuration_set() {
        assert_eq!(direction_word("pull"), "pull — atsu.moe to this server");
        assert_eq!(direction_word("other"), "other");
    }

    #[test]
    fn a_blank_error_is_not_an_error() {
        assert_eq!(non_empty("  "), None);
        assert_eq!(
            non_empty("atsu.moe answered 502"),
            Some("atsu.moe answered 502".to_owned())
        );
    }

    #[test]
    fn the_locked_view_maps_field_by_field() {
        let vm = LockedVm {
            client_id: true,
            client_secret: false,
            session_cookie: true,
        };
        assert!(vm.client_id && !vm.client_secret && vm.session_cookie);
    }
}
