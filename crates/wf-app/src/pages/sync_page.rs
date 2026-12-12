//! The atsu.moe round trip: `/sync/atsu/connect` sends the browser to
//! atsu.moe, `/sync/atsu/callback` brings it back. The sync page itself is
//! a later surface; these two are what the account needs to exist.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::Arc;

use axum::Router;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use wf_core::time::Timestamp;
use wf_web::auth::Principal;

use super::Pages;
use super::shared::{SignedIn, gone_wrong};

/// The round trip, for a signed-in browser.
pub(super) fn routes() -> Router<Arc<Pages>> {
    Router::new()
        .route("/sync/atsu/connect", get(atsu_connect))
        .route("/sync/atsu/callback", get(atsu_callback))
}

async fn atsu_connect(State(pages): State<Arc<Pages>>, auth: SignedIn) -> Response {
    let Some(atsu) = pages.atsu.as_ref() else {
        return gone_wrong(
            StatusCode::NOT_FOUND,
            "atsu.moe sync is off",
            "This instance has no atsu.moe client id configured.",
        );
    };
    let Principal::Session { token_hash, .. } = &auth.0.0 else {
        return gone_wrong(
            StatusCode::FORBIDDEN,
            "Not from here",
            "Connect atsu.moe from a signed-in browser tab.",
        );
    };
    match atsu
        .begin(&pages.web.store, token_hash, Timestamp::now())
        .await
    {
        Ok(url) => Redirect::temporary(url.as_str()).into_response(),
        Err(err) => {
            tracing::error!(error = %err, "the atsu.moe authorization could not start");
            gone_wrong(
                StatusCode::INTERNAL_SERVER_ERROR,
                "atsu.moe could not be reached",
                "The authorization could not start. The log says why.",
            )
        }
    }
}

async fn atsu_callback(
    State(pages): State<Arc<Pages>>,
    auth: SignedIn,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let Some(atsu) = pages.atsu.as_ref() else {
        return gone_wrong(
            StatusCode::NOT_FOUND,
            "atsu.moe sync is off",
            "This instance has no atsu.moe client id configured.",
        );
    };
    let Principal::Session { token_hash, .. } = &auth.0.0 else {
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
    match atsu.finish(&pages.web.store, token_hash, &callback).await {
        Ok(_) => Redirect::to("/").into_response(),
        Err(err) => {
            tracing::warn!(error = %err, "the atsu.moe authorization did not complete");
            gone_wrong(
                StatusCode::BAD_REQUEST,
                "atsu.moe was not connected",
                &format!(
                    "{} Start again from the sync page.",
                    err.to_string().trim_end_matches('.')
                ),
            )
        }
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
