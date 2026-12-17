//! Links. Links read as links: underlined, blue in body contexts, quiet in
//! dense rows. External destinations say so in their accessible name.

use maud::{Markup, html};

/// A body link in the link blue.
#[must_use]
pub fn link(href: &str, label: &str) -> Markup {
    html! {
        a.link href=(href) { (label) }
    }
}

/// A body link in ink, for running text where blue shouts.
#[must_use]
pub fn link_ink(href: &str, label: &str) -> Markup {
    html! {
        a.link.link--ink href=(href) { (label) }
    }
}

/// A quiet row action that reads as a link ("Open at source", "Mark read").
#[must_use]
pub fn link_quiet(href: &str, label: &str) -> Markup {
    html! {
        a.link--quiet href=(href) { (label) }
    }
}

/// A quiet external link; the accessible name names the destination.
#[must_use]
pub fn link_quiet_external(href: &str, label: &str) -> Markup {
    html! {
        a.link--quiet href=(href) target="_blank" rel="noopener noreferrer"
            aria-label=(format!("{label} (opens the source site in a new tab)"))
        {
            (label)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_carry_classes_and_names() {
        assert!(
            link("/inbox", "Library")
                .into_string()
                .contains("class=\"link\"")
        );
        assert!(
            link_ink("/library", "the library")
                .into_string()
                .contains("link--ink")
        );
        let ext =
            link_quiet_external("https://www.royalroad.com/fic/1", "Open at source").into_string();
        assert!(ext.contains("target=\"_blank\""));
        assert!(ext.contains("rel=\"noopener noreferrer\""));
        assert!(ext.contains("aria-label=\"Open at source (opens the source site in a new tab)\""));
    }
}
