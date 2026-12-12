//! The preview on `127.0.0.1:4300`: the Inbox, the styleguide and a
//! reader sample, with the strict CSP the application serves them under.
//! Append `?theme=night|day|auto` to a URL to set the theme cookie — handy
//! for screenshots. `?state=loading|empty|all-read` forces an `Inbox` state.

#[tokio::main]
async fn main() {
    if let Err(err) = wf_ui::preview::serve(wf_ui::preview::router()).await {
        eprintln!("the preview stopped: {err}");
        std::process::exit(1);
    }
}
