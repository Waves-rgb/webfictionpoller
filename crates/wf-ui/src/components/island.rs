//! Island data slots.
//!
//! An island mounts from an inert JSON slot — no CSP implications — followed
//! by its target element. `island_data` emits the slot; the matching
//! `<div data-island-target="…">` belongs to the page markup.

use maud::{Markup, PreEscaped, html};

/// Emits `<script type="application/json" data-island="{name}">{json}</script>`.
///
/// The JSON is embedded raw (HTML would corrupt it inside a script data
/// element); `</` is escaped to the JSON-legal `<\\/` so a payload can never
/// close the tag.
#[must_use]
pub fn island_data(name: &str, json: &str) -> Markup {
    let safe = json.replace("</", "<\\/");
    html! {
        script type="application/json" data-island=(name) { (PreEscaped(safe)) }
    }
}

/// Convenience: slot + target div in one call, for self-contained islands.
#[must_use]
pub fn island_mount(name: &str, json: &str) -> Markup {
    html! {
        (island_data(name, json))
        div data-island-target=(name) {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_is_raw_and_closing_tag_proof() {
        let html = island_data("demo", r#"{"text":"</script><b>x</b>"}"#).into_string();
        assert!(html.contains("<script type=\"application/json\" data-island=\"demo\">"));
        assert!(html.contains(r#"{"text":"<\/script><b>x<\/b>"}"#), "{html}");
        assert!(
            !html.contains("&quot;"),
            "JSON must not be HTML-escaped: {html}"
        );
    }

    #[test]
    fn mount_includes_target() {
        let html = island_mount("toasts", "{}").into_string();
        assert!(html.contains("data-island-target=\"toasts\""));
    }
}
