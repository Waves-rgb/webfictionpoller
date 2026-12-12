//! What is not a surface of its own yet: the styleguide, a sample
//! chapter in the reader's shell (both for looking at the design on the
//! real binary), and the answer to a request for what does not exist.

use std::sync::Arc;

use axum::Router;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use maud::html;
use wf_ui::pages::styleguide_shell;
use wf_ui::shell::{ReaderShell, reader_layout};

use super::Pages;
use super::shared::{PageQuery, SignedIn, gone_wrong, html, theme_of};

/// The styleguide and the reader sample, for a signed-in browser.
pub(super) fn routes() -> Router<Arc<Pages>> {
    Router::new()
        .route("/styleguide", get(styleguide))
        .route("/reader-demo", get(reader_demo))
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

/// A sample chapter in the reader's shell, for looking at the design on the
/// real binary. It leaves when the reader arrives.
async fn reader_demo(
    _state: State<Arc<Pages>>,
    _auth: SignedIn,
    Query(query): Query<PageQuery>,
    headers: HeaderMap,
) -> Response {
    let (theme, cookie) = theme_of(&query, &headers);
    let page = reader_layout(ReaderShell {
        chapter_title: "9.4 — Interlude: The Crossing",
        work_title: "Sentinel",
        progress: 0.34,
        prev_href: Some("/reader-demo"),
        next_href: Some("/reader-demo"),
        exit_href: "/inbox",
        theme,
        content: html! {
            p { "The ferryman did not look up when she stepped aboard. That was the first wrong thing. The second was the river itself: it ran uphill for exactly one rod, then forgot itself and resumed, like a sentence someone had edited and never reread." }
            p { "She paid in the old coin, the kind that should have stopped being legal two kings ago, and he bit it anyway — not to test the metal, she understood, but to test the " em { "year" } ". Coins remember where they have been. So did he." }
            blockquote { "You are the fifth, he said, to cross this week. The river only ever counts five." }
            h2 { "The crossing" }
            p { "Halfway across, the water went quiet — not calm, " em { "quiet" } " — and every sound she had brought aboard with her kept going without her, as if she had stepped out of the room while the room kept talking." }
        },
    });
    html(page, StatusCode::OK, cookie)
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
