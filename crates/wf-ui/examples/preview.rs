//! The preview on `127.0.0.1:4300` (`WFP_PREVIEW_ADDR` moves it): every
//! surface beside the Inbox, with demonstration data, under the strict CSP
//! the application serves them. Append `?theme=night|day|auto` to a URL to
//! set the theme cookie.

#[path = "demo/admin.rs"]
mod admin;
#[path = "demo/discover.rs"]
mod discover;
#[path = "demo/library.rs"]
mod library;
#[path = "demo/readers.rs"]
mod readers;

#[tokio::main]
async fn main() {
    let own = axum::Router::new()
        .merge(admin::routes())
        .merge(discover::routes())
        .merge(library::routes())
        .merge(readers::routes());
    let router = wf_ui::preview::app(own);
    if let Err(err) = wf_ui::preview::serve(router).await {
        eprintln!("the preview stopped: {err}");
        std::process::exit(1);
    }
}
