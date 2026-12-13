//! Rows for the Library shelf and the Work page's chapter list — the
//! Inbox's row vocabulary (`irow`: plate, title, fact line, trailing
//! actions, per-row menu) with each surface's own hooks, links and menu
//! items. The plates differ in what they count, so the accessible names
//! are the caller's.

use maud::{Markup, Render, html};

use crate::components::inbox::{FactLine, FactSeg, Plate, SourceSquare};
use crate::components::{Menu, MenuItem};
use crate::glyphs::Glyph;

/// One serial on the Library shelf. The plate counts the parts waiting
/// (or, read, the work's whole count), so its accessible name says that —
/// the caller words it. The plate and the title open the next part;
/// "Open the work" and "Open at source" trail the fact line on desktop and
/// fill the row menu on the phone.
#[derive(Debug, Clone)]
pub struct ShelfRow<'a> {
    /// Stable id used by the island (`data-row-id`).
    pub id: &'a str,
    pub plate: &'a str,
    /// The plate's accessible name (which work, what the count means).
    pub plate_aria: &'a str,
    pub title: &'a str,
    pub reader_href: &'a str,
    pub work_href: &'a str,
    pub source_href: &'a str,
    pub lead: crate::components::SourceLead,
    /// The source's own name (custom providers carry their own label).
    pub source_label: &'a str,
    pub facts: Vec<FactSeg>,
    /// Nothing waiting: the plate wears the outline.
    pub plate_read: bool,
    pub pending: bool,
    pub resume: bool,
    /// The shelf's "Dropped" view: the row's last menu entry restores the
    /// work instead of offering to drop it.
    pub dropped_view: bool,
}

/// The row's last menu entry — what can be done with the work from the
/// shelf it is on. Dropping takes it off the shelves (nothing of it is
/// lost, and the "Dropped" view gives it back); the island carries it out.
fn shelf_action(dropped_view: bool) -> MenuItem<'static> {
    if dropped_view {
        MenuItem::new("Restore to the shelf").action("restore")
    } else {
        MenuItem::new("Drop from my shelves")
            .action("drop")
            .danger(true)
    }
}

impl Render for ShelfRow<'_> {
    fn render(&self) -> Markup {
        let menu_aria = format!("More actions for {}", self.title);
        let classes = {
            let mut classes = vec!["irow"];
            if self.plate_read {
                classes.push("irow--read");
            }
            if self.pending {
                classes.push("irow--pending");
            }
            if self.resume {
                classes.push("irow--resume");
            }
            classes.join(" ")
        };
        html! {
            div.irow-wrap data-row-id=(self.id) {
                div.irow-clip {
                    article class=(classes) {
                        (Plate {
                            number: self.plate,
                            href: self.reader_href,
                            aria: self.plate_aria,
                            read: self.plate_read || self.pending,
                        })
                        div.irow__col {
                            div.irow__title {
                                (SourceSquare(self.lead))
                                a.irow__title-link href=(self.reader_href) {
                                    (self.title)
                                }
                            }
                            (FactLine { segments: self.facts.clone() })
                        }
                        // Desktop row actions: revealed by hover or focus.
                        span.irow__actions {
                            a.link--quiet href=(self.work_href) { "Open the work" }
                            span.fact__sep aria-hidden="true" { "·" }
                            a.link--quiet href=(self.source_href) target="_blank"
                                rel="noopener noreferrer" { "Open at source" }
                            span.fact__sep aria-hidden="true" { "·" }
                            button.btn.btn--quiet.btn--sm type="button"
                                data-row-action=(if self.dropped_view { "restore" } else { "drop" })
                            {
                                (if self.dropped_view { "Restore" } else { "Drop" })
                            }
                        }
                        // Phone: a per-row menu instead.
                        div.irow__menu {
                            (Menu::icon_trigger(
                                Glyph::More,
                                &menu_aria,
                                &[
                                    MenuItem::new("Open the work").href(self.work_href),
                                    MenuItem::new("Open at source")
                                        .href(self.source_href)
                                        .external(true),
                                    shelf_action(self.dropped_view),
                                ],
                            ))
                        }
                    }
                }
            }
        }
    }
}

/// One chapter on the Work page. The plate is the part number; solid while
/// unread, outlined when read. The row actions mark the chapter read or
/// unread; the menu adds "mark everything up to here read".
#[derive(Debug, Clone)]
pub struct ChapterRow<'a> {
    /// Stable id used by the island (`data-chapter-id`).
    pub id: &'a str,
    pub plate: &'a str,
    /// The plate's accessible name (`Open part 27.3 of …`).
    pub plate_aria: &'a str,
    pub title: &'a str,
    pub href: &'a str,
    pub read: bool,
    pub facts: Vec<FactSeg>,
    /// The index of the fact the phone drops first (the size).
    pub minor_at: Option<usize>,
    pub pending: bool,
}

impl Render for ChapterRow<'_> {
    fn render(&self) -> Markup {
        let menu_aria = format!("Actions for part {}", self.plate);
        let mark_label = if self.read {
            "Mark unread"
        } else {
            "Mark read"
        };
        let mark_action = if self.read {
            "mark-unread"
        } else {
            "mark-read"
        };
        html! {
            div.irow-wrap data-chapter-id=(self.id) {
                div.irow-clip {
                    article class=(if self.read { "irow irow--read" } else { "irow" }) {
                        (Plate {
                            number: self.plate,
                            href: self.href,
                            aria: self.plate_aria,
                            read: self.read || self.pending,
                        })
                        div.irow__col {
                            div.irow__title {
                                a.irow__title-link href=(self.href) {
                                    (self.title)
                                }
                            }
                            (FactLine { segments: self.facts.clone() })
                        }
                        span.irow__actions {
                            button.btn.btn--quiet.btn--sm type="button"
                                data-chapter-action=(mark_action)
                                data-chapter-id=(self.id)
                            {
                                (mark_label)
                            }
                        }
                        div.irow__menu {
                            (Menu::icon_trigger(
                                Glyph::More,
                                &menu_aria,
                                &[
                                    MenuItem::new(mark_label).action(mark_action),
                                    MenuItem::new("Mark everything up to here read")
                                        .action("read-through"),
                                ],
                            ))
                        }
                    }
                }
            }
        }
    }
}

/// The fact-line segments a caller builds from plain strings, honouring a
/// minor index (the fact the phone drops) — the same mapping every page
/// makes between its view-model and [`FactSeg`].
#[must_use]
pub fn fact_segments(facts: &[String], minor_at: Option<usize>) -> Vec<FactSeg> {
    facts
        .iter()
        .enumerate()
        .map(|(i, fact)| {
            if minor_at == Some(i) {
                FactSeg::Minor(fact.clone())
            } else {
                FactSeg::Text(fact.clone())
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::SourceLead;

    #[test]
    fn a_shelf_row_counts_parts_in_its_aria() {
        let html = ShelfRow {
            id: "w7",
            plate: "16",
            plate_aria: "Open Worm — 16 parts waiting",
            title: "Worm",
            reader_href: "/read/918",
            work_href: "/works/7",
            source_href: "https://parahumans.wordpress.com",
            lead: SourceLead::SpaceBattles,
            source_label: "SpaceBattles",
            facts: vec![FactSeg::Text("Wildbow".into())],
            plate_read: false,
            pending: false,
            resume: false,
            dropped_view: false,
        }
        .render()
        .into_string();
        assert!(html.contains("data-row-id=\"w7\""));
        // On the shelf, the last entry drops the work from it; on the
        // "Dropped" view the same entry brings it back.
        assert!(
            html.contains("data-menu-action=\"drop\"") && html.contains("Drop from my shelves"),
            "{html}"
        );
        assert!(!html.contains("data-menu-action=\"restore\""));
        assert!(html.contains("aria-label=\"Open Worm — 16 parts waiting\""));
        assert!(html.contains("Open the work"));
        assert!(
            !html.contains("data-menu-action=\"mark-read\""),
            "the shelf does not mark read from its rows: {html}"
        );
        assert!(html.contains("href=\"/works/7\""));
        assert!(html.contains("target=\"_blank\""));
    }

    #[test]
    fn a_chapter_row_wears_the_part_plate_and_the_read_through_menu() {
        let html = ChapterRow {
            id: "c918",
            plate: "27.3",
            plate_aria: "Open part 27.3 of Sentinel 27.3",
            title: "Sentinel 27.3",
            href: "/read/918",
            read: false,
            facts: fact_segments(&["Nov 2023".to_owned(), "4,120 words".to_owned()], Some(1)),
            minor_at: Some(1),
            pending: false,
        }
        .render()
        .into_string();
        assert!(html.contains("data-chapter-id=\"c918\""));
        assert!(html.contains("data-chapter-action=\"mark-read\""));
        assert!(html.contains("data-menu-action=\"read-through\""));
        assert!(html.contains("class=\"plate\""));
        assert!(html.contains("fact__minor"));
        let read = ChapterRow {
            id: "c919",
            plate: "28",
            plate_aria: "Open part 28",
            title: "Sentinel 28",
            href: "/read/919",
            read: true,
            facts: vec![],
            minor_at: None,
            pending: false,
        }
        .render()
        .into_string();
        assert!(read.contains("plate--read"));
        assert!(read.contains("irow--read"));
        assert!(read.contains("data-chapter-action=\"mark-unread\""));
    }
}
