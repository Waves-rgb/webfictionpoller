//! The Discover and Sync preview on port 4430 (`WFP_PREVIEW_ADDR` moves
//! it): the two pages and the Inbox beside them, under the strict CSP the
//! application serves.
//!
//! ```text
//! cargo run -p wf-ui --example preview_discover --locked
//! ```

#[path = "demo/discover.rs"]
mod demo;

#[tokio::main]
async fn main() {
    let router = wf_ui::preview::app(demo::routes());
    if let Err(err) = wf_ui::preview::serve_or("127.0.0.1:4430", router).await {
        eprintln!("the preview stopped: {err}");
        std::process::exit(1);
    }
}
