//! What is not a surface of its own yet: the styleguide and the answer to
//! a request for what does not exist.

use std::sync::Arc;

use axum::Router;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use wf_ui::pages::styleguide_shell;

use super::Pages;
use super::shared::{PageQuery, SignedIn, gone_wrong, html, theme_of};

/// The styleguide, for a signed-in browser.
pub(super) fn routes() -> Router<Arc<Pages>> {
    Router::new().route("/styleguide", get(styleguide))
}

async fn styleguide(
    _state: State<Arc<Pages>>,
    _auth: SignedIn,
    Query(query): Query<PageQuery>,
    headers: HeaderMap,
) -> Response {
    let (theme, cookie) = theme_of(&query, &headers);
    html(styleguide_shell(theme, ""), StatusCode::OK, cookie)
}

pub(super) async fn not_found(request: axum::extract::Request) -> Response {
    let path = request.uri().path();
    if ["/api/", "/opds", "/img/"]
        .iter()
        .any(|prefix| path.starts_with(prefix))
    {
        return wf_web::ApiError::not_found(format!("nothing is served at {path}")).into_response();
    }
    gone_wrong(
        StatusCode::NOT_FOUND,
        "No such page",
        &format!("Nothing is served at {path}."),
    )
}
