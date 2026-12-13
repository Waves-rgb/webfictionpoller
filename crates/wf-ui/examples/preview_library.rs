//! The Library and Work preview on port 4410 (`WFP_PREVIEW_ADDR` moves
//! it): the shelf, the Work page and the Inbox beside them, under the
//! strict CSP the application serves.
//!
//! ```text
//! cargo run -p wf-ui --example preview_library --locked
//! ```

#[path = "demo/library.rs"]
mod demo;

#[tokio::main]
async fn main() {
    let router = wf_ui::preview::app(demo::routes());
    if let Err(err) = wf_ui::preview::serve_or("127.0.0.1:4410", router).await {
        eprintln!("the preview stopped: {err}");
        std::process::exit(1);
    }
}
