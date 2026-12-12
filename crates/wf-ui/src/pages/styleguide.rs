//! The styleguide: every component in every state, in the real app shell, so
//! themes, density and motion can be reviewed (and screenshotted) as one
//! page. It also mounts the demo islands, which exercise the island runtime.

use maud::{Markup, Render, html};

use crate::components::{
    Button, Card, ChapterRow, ChapterState, Chip, Cover, CoverImage, CoverSize, DataTable, Dialog,
    EmptyState, Field, Menu, MenuItem, Progress, ProgressTone, Rating, SkeletonRow, SourceBadge,
    Stat, StatusSelect, SyncState, SyncStatus, Tabs, TextInput, health_badge, island_mount, kbd,
    library_status_badge, publish_badge, tooltip,
};
use crate::icons::Icon;
use crate::shell::{Shell, User, layout};
use wf_core::kinds::{LibraryStatus, PublishStatus, SourceHealth};

/// The styleguide wrapped in the full application shell.
#[must_use]
pub fn styleguide_shell(
    theme: crate::theme::ThemePref,
    csrf: &str,
    user: Option<User<'_>>,
) -> Markup {
    layout(Shell {
        title: "Styleguide",
        active: None,
        theme,
        user,
        counts: crate::shell::NavCounts {
            inbox_unread: 12,
            sync_attention: true,
        },
        csrf,
        width: crate::shell::PageWidth::Wide,
        content: styleguide(),
        extra_scripts: &["demo.js"],
    })
}

/// The styleguide content (also usable standalone).
#[must_use]
#[allow(clippy::too_many_lines)] // a showcase page by definition
pub fn styleguide() -> Markup {
    html! {
        header style="margin-bottom:28px" {
            h1 style="font-size:var(--text-xl);letter-spacing:-0.02em" { "Styleguide" }
            p.muted style="margin-top:4px;max-width:70ch" {
                "Every component in every state. Switch themes with the account menu (top right) — the choice persists via cookie and applies server-side on the next render."
            }
        }

        (section("theme", "Themes",
            html! {
                div.card--raised.card style="padding:16px" {
                    div.row.row--wrap style="gap:8px" {
                        (Button::secondary("").icon(Icon::Sun).theme_choice("light").tooltip("Light theme"))
                        (Button::secondary("").icon(Icon::Moon).theme_choice("dark").tooltip("Dark theme (default)"))
                        (Button::secondary("").icon(Icon::Feather).theme_choice("sepia").tooltip("Sepia theme"))
                        (Button::secondary("").icon(Icon::Sparkles).theme_choice("oled").tooltip("OLED theme"))
                        span.faint style="align-self:center" { "no-reload switching; the cookie wins on next load" }
                    }
                }
                div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(120px,1fr));gap:8px;margin-top:12px" {
                    @for (label, var) in token_swatches() {
                        div style="display:flex;flex-direction:column;gap:4px" {
                            span.swatch style=(format!("background:{var}")) {}
                            span.faint style="font-size:var(--text-xs)" { (label) }
                        }
                    }
                }
            }))

        (section("type", "Typography",
            html! {
                div style="display:grid;grid-template-columns:1fr 1fr;gap:24px" {
                    div.card.card__body style="padding:16px" {
                        p.faint style="font-size:var(--text-xs);text-transform:uppercase;letter-spacing:0.07em;margin-bottom:10px" { "Inter Variable — UI" }
                        p style="font-size:24px;font-weight:650;letter-spacing:-0.02em" { "Library 24/650" }
                        p style="font-size:20px;font-weight:600" { "Section heading 20/600" }
                        p style="font-size:16px;font-weight:500" { "Card title 16/500" }
                        p style="font-size:15px" { "Body copy 15 — the quick brown fox jumps over the lazy dog." }
                        p style="font-size:14px" { "UI base 14 — dense, calm, legible." }
                        p style="font-size:13px" { "Secondary 13 — meta lines and captions." }
                        p.faint style="font-size:12px" { "Labels 12 — uppercase micro type." }
                        p.tnum style="font-size:14px;margin-top:10px" { "Tabular counts: 1 234 567 chapters · 12:34 · 99+" }
                    }
                    div.card.card__body style="padding:24px;font-family:var(--font-reading);font-size:16px;line-height:1.75" {
                        p.faint style="font-family:var(--font-sans);font-size:var(--text-xs);text-transform:uppercase;letter-spacing:0.07em;margin-bottom:12px" { "Literata Variable — reading" }
                        p style="margin-bottom:1em" { "The tower had fallen silent. Rain walked across the roof in long, patient rows, and the lamp guttered once, twice, then held." }
                        p { em { "Emphasis stays italic." } " Strong holds its weight, " a style="color:var(--accent);text-decoration:underline" href="#" { "links carry the accent" } ", and measures cap at 68ch." }
                    }
                }
            }))

        (section("buttons", "Buttons",
            html! {
                div.stack style="gap:16px" {
                    div.card.card__body style="padding:16px" {
                        p.section-title { "Variants — default size" }
                        div.row.row--wrap {
                            (Button::primary("Add to library"))
                            (Button::secondary("Sync now"))
                            (Button::ghost("Cancel"))
                            (Button::danger("Delete"))
                            (Button::primary("").icon(Icon::Plus))
                            (Button::secondary("Download").icon(Icon::Download))
                        }
                    }
                    div.card.card__body style="padding:16px" {
                        p.section-title { "Sizes & states" }
                        div.row.row--wrap {
                            (Button::primary("Small").size(crate::components::ButtonSize::Sm))
                            (Button::primary("Medium"))
                            (Button::primary("Large").size(crate::components::ButtonSize::Large))
                            (Button::primary("Saving…").loading(true))
                            (Button::secondary("Disabled").disabled(true))
                            (Button::ghost("").icon_only(Icon::Trash, "Delete").tooltip("Delete"))
                        }
                    }
                    div.card.card__body style="padding:16px" {
                        p.section-title { "Icon buttons" }
                        div.row {
                            (crate::components::icon_button(Icon::BookOpen, "Read"))
                            (crate::components::icon_button(Icon::Download, "Download"))
                            (crate::components::icon_button(Icon::ExternalLink, "Open at source"))
                            (crate::components::icon_button(Icon::Eye, "Mark unread"))
                            (crate::components::icon_button(Icon::Ellipsis, "More"))
                            (crate::components::icon_button(Icon::Trash, "Remove").tooltip("Remove from library"))
                        }
                    }
                }
            }))

        (section("badges", "Badges, chips & status",
            html! {
                div.stack style="gap:16px" {
                    div.card.card__body style="padding:16px" {
                        p.section-title { "Unread counts" }
                        div.row.row--wrap {
                            (crate::components::unread_badge(1))
                            (crate::components::unread_badge(12))
                            (crate::components::unread_badge(99))
                            (crate::components::unread_badge(240))
                        }
                    }
                    div.card.card__body style="padding:16px" {
                        p.section-title { "Reading status" }
                        div.row.row--wrap {
                            @for status in [LibraryStatus::Reading, LibraryStatus::CaughtUp, LibraryStatus::PlanToRead, LibraryStatus::OnHold, LibraryStatus::Dropped, LibraryStatus::Completed] {
                                (library_status_badge(status))
                            }
                        }
                    }
                    div.card.card__body style="padding:16px" {
                        p.section-title { "Publication & source health" }
                        div.row.row--wrap {
                            @for status in [PublishStatus::Ongoing, PublishStatus::Hiatus, PublishStatus::Completed, PublishStatus::Unknown] {
                                (publish_badge(status))
                            }
                        }
                        div.row.row--wrap style="margin-top:10px" {
                            @for health in [SourceHealth::Ok, SourceHealth::Restricted, SourceHealth::Blocked, SourceHealth::RateLimited, SourceHealth::NotFound, SourceHealth::Gone, SourceHealth::Error] {
                                (health_badge(health))
                            }
                        }
                        div.row.row--wrap style="margin-top:10px" {
                            (SourceBadge::new("royalroad", SourceHealth::Ok))
                            (SourceBadge::new("spacebattle", SourceHealth::Blocked))
                            (SourceBadge::new("fictionhunt", SourceHealth::RateLimited))
                            (SourceBadge::new("dreamy", SourceHealth::Gone))
                        }
                    }
                    div.card.card__body style="padding:16px" {
                        p.section-title { "Chips & sync" }
                        div.row.row--wrap {
                            (Chip::new("comedy").icon(Icon::Tag))
                            (Chip::new("slow burn"))
                            (Chip::new("complete").icon(Icon::Check))
                            (SyncStatus::new(SyncState::Idle))
                            (SyncStatus::new(SyncState::Active))
                            (SyncStatus::new(SyncState::Error).label("Rate limited"))
                            (SyncStatus::new(SyncState::Offline).label("Offline — 3 queued"))
                        }
                    }
                }
            }))

        (section("cards", "Cards, covers & stats",
            html! {
                div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(260px,1fr));gap:12px" {
                    (Card::titled("Simple card", html! {
                        p.muted { "Bordered surface, 12px radius, no shadows — elevation comes from lightness plus a hairline." }
                    }))
                    (Card::titled("With footer", html! { p.muted { "Footers carry meta rows and pagination." } })
                        .with_actions(html! { (crate::components::icon_button(Icon::Ellipsis, "Card menu")) })
                        .with_footer(html! {
                            div.row style="justify-content:space-between;width:100%" {
                                span.faint { "Updated 4m ago" }
                                (Button::secondary("Open").size(crate::components::ButtonSize::Sm))
                            }
                        }))
                    div.card style="padding:16px;display:flex;gap:16px" {
                        div style="width:96px;flex:none" {
                            (Cover::new(CoverImage::Image { src: "/assets/icons/icon.svg", alt: "Sample cover" }).size(CoverSize::Fill))
                        }
                        div style="min-width:0" {
                            p style="font-weight:600" { "Covers" }
                            p.faint style="font-size:var(--text-13);margin-top:4px" { "2:3, rounded, lazy-loaded with reserved space." }
                            div style="display:flex;gap:8px;margin-top:10px" {
                                (Cover::new(CoverImage::Placeholder { initial: 'W' }).size(CoverSize::Sm))
                                (Cover::new(CoverImage::Skeleton).size(CoverSize::Sm))
                            }
                        }
                    }
                }
                div.stat-grid style="margin-top:12px" {
                    (Stat::new("Library", "128").hint("+3 this week").icon(Icon::Library))
                    (Stat::new("Unread", "41").hint("12 in inbox").icon(Icon::Inbox))
                    (Stat::new("Offline", "362 MB").hint("26 chapters").icon(Icon::HardDrive))
                    (Stat::new("Sources", "6").hint("1 needs attention").icon(Icon::Rss))
                }
            }))

        (section("progress", "Progress & skeletons",
            html! {
                div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(280px,1fr));gap:12px" {
                    div.card.card__body style="padding:16px" {
                        p.section-title { "Progress" }
                        div.stack style="gap:14px" {
                            (Progress::new(0.0).name("Not started"))
                            (Progress::new(0.42).label("42 of 100 chapters").name("Reading"))
                            (Progress::new(0.8).tone(ProgressTone::Unread).label("8 unread").name("Unread"))
                            (Progress::new(1.0).tone(ProgressTone::Ok).label("Caught up").name("Complete"))
                        }
                    }
                    div.card.card__body style="padding:16px" {
                        p.section-title { "Skeletons" }
                        (SkeletonRow::new(3).with_thumb(true))
                    }
                }
            }))

        (section("rows", "Chapter rows",
            html! {
                div.card style="overflow:hidden" {
                    (ChapterRow::new(847, "Interlude — End of the Beginning", "#")
                        .meta("Today · 08:41 · 4,212 words").state(ChapterState::Unread)
                        .actions(html! {
                            (crate::components::icon_button(Icon::Check, "Mark read"))
                            (crate::components::icon_button(Icon::ExternalLink, "Open at source"))
                            (crate::components::icon_button(Icon::Ellipsis, "More"))
                        }))
                    (ChapterRow::new(846, "Sentinel 9.3", "#")
                        .meta("Yesterday · 19:02 · 11,870 words").state(ChapterState::Unread)
                        .actions(html! { (crate::components::icon_button(Icon::Ellipsis, "More")) }))
                    (ChapterRow::new(845, "Sentinel 9.2", "#")
                        .meta("Mar 2 · 6,432 words").state(ChapterState::Read))
                    (ChapterRow::new(844, "Sentinel 9.1", "#")
                        .meta("Feb 28 · 9,001 words").state(ChapterState::Read))
                    (ChapterRow::new(843, "Sentinel 8.6 — bonus", "#")
                        .meta("fetching from source…").state(ChapterState::Fetching))
                    (ChapterRow::new(842, "Sentinel 8.5", "#")
                        .meta("Feb 21 · failed after 3 attempts").state(ChapterState::Failed))
                }
            }))

        (section("works", "Work cards",
            html! {
                div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(340px,1fr));gap:12px" {
                    (crate::components::WorkCard::new("Worm", "Wildbow", "#")
                        .cover(CoverImage::Image { src: "/assets/icons/icon.svg", alt: "Worm cover" })
                        .progress(0.62, "1,310 of 2,110 read")
                        .unread(4)
                        .status(LibraryStatus::Reading)
                        .source(SourceBadge::new("parahumans", SourceHealth::Ok))
                        .quick_actions(html! {
                            (crate::components::icon_button(Icon::Refresh, "Sync"))
                            (crate::components::icon_button(Icon::Download, "Archive"))
                            (crate::components::icon_button(Icon::Ellipsis, "More"))
                        }))
                    (crate::components::WorkCard::new("Mother of Learning", " nobody103", "#")
                        .cover(CoverImage::Placeholder { initial: 'M' })
                        .progress(1.0, "Caught up — 2,031 chapters")
                        .unread(0)
                        .status(LibraryStatus::CaughtUp)
                        .source(SourceBadge::new("royalroad", SourceHealth::Ok))
                        .source(SourceBadge::new("fictionhunt", SourceHealth::Restricted)))
                }
            }))

        (section("controls", "Forms & selects",
            html! {
                div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(300px,1fr));gap:12px" {
                    div.card.card__body style="padding:16px" {
                        p.section-title { "Fields" }
                        div.stack style="gap:14px" {
                            (Field::new("Search", TextInput::new("q", "Search the library…").search().icon(Icon::Search)).hint("Titles, authors, tags"))
                            (Field::new("Source URL", TextInput::new("url", "https://…")))
                            (Field::new("Reading status", StatusSelect::new("status", LibraryStatus::Reading)))
                            (Field::new("Filter", crate::components::Select::new("filter", vec![("all".to_string(), "Everything".to_string()), ("offline".to_string(), "Available offline".to_string())]).current("all")))
                            (Field::new("Disabled", TextInput::new("x", "Not editable").disabled(true)))
                        }
                    }
                    div.card.card__body style="padding:16px" {
                        p.section-title { "Rating (0–10, keyboard operable)" }
                        div.stack style="gap:18px" {
                            div {
                                p.faint style="font-size:var(--text-13);margin-bottom:6px" { "Rated 7" }
                                (Rating::new("sg-rating-a", Some(7)))
                            }
                            div {
                                p.faint style="font-size:var(--text-13);margin-bottom:6px" { "Unrated" }
                                (Rating::new("sg-rating-b", None))
                            }
                            div {
                                p.faint style="font-size:var(--text-13);margin-bottom:6px" { "No readout (dense)" }
                                (Rating::new("sg-rating-c", Some(9)).no_value())
                            }
                            div.row style="margin-top:6px" {
                                span.faint style="font-size:var(--text-13)" { "Shortcuts:" }
                                (kbd("j")) (kbd("k")) (kbd("n")) (kbd("?"))
                            }
                        }
                    }
                }
            }))

        (section("overlays", "Tabs, menus, dialogs, tooltips",
            html! {
                div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(300px,1fr));gap:12px" {
                    div.card.card__body style="padding:16px" {
                        p.section-title { "Tabs" }
                        (Tabs::new(&[("All", true), ("Unread", false), ("Archive", false)]))
                    }
                    div.card.card__body style="padding:16px" {
                        p.section-title { "Menus (details-based)" }
                        (Menu::new("Work actions", &[
                            MenuItem::new("Sync now").icon(Icon::Refresh).shortcut("s"),
                            MenuItem::new("Mark all read").icon(Icon::Check),
                            MenuItem::new("Open at source").icon(Icon::ExternalLink),
                            MenuItem::new("Delete work").icon(Icon::Trash).danger(true),
                        ]).header("Worm"))
                    }
                    div.card.card__body style="padding:16px" {
                        p.section-title { "Dialog" }
                        (Dialog::new("sg-confirm", "Remove this work?", html! {
                            p.muted { "Removes tracking and local files. You can undo for 10 seconds afterwards." }
                        }).trigger(Button::danger("Open confirm dialog")))
                    }
                    div.card.card__body style="padding:16px" {
                        p.section-title { "Tooltips (hover / focus)" }
                        div.row style="gap:10px" {
                            (tooltip("Marks the chapter read", false, html! { (Button::secondary("Hover me")) }))
                            (tooltip("Opens the reader", true, html! { (crate::components::icon_button(Icon::BookOpen, "Reader")) }))
                        }
                    }
                }
            }))

        (section("empty", "Empty states",
            html! {
                div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(300px,1fr));gap:12px" {
                    (EmptyState::new(Icon::Inbox, "Inbox zero")
                        .hint("New chapters land here when your sources publish. You're all caught up.")
                        .action(Button::secondary("Browse library")))
                    (EmptyState::new(Icon::Search, "No results")
                        .hint("Nothing matched that search. Check spelling or try another source."))
                    (EmptyState::new(Icon::WifiOff, "You're offline")
                        .hint("Downloaded chapters are still readable — open your library."))
                }
            }))

        (section("table", "Data table",
            html! {
                (table_sample())
            }))

        (section("islands", "Islands (live)",
            html! {
                div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(320px,1fr));gap:12px" {
                    div.card.card__body style="padding:16px" {
                        p.section-title { "Optimistic action lifecycle" }
                        (island_mount("demo-actions", r#"{"start":3}"#))
                    }
                    div.card.card__body style="padding:16px" {
                        p.section-title { "SSE stream with reconnect" }
                        (island_mount("demo-sse", r#"{"url":"/api/demo/events"}"#))
                    }
                }
            }))
    }
}

fn section(id: &str, title: &str, body: impl maud::Render) -> Markup {
    html! {
        section id=(id) style="margin-bottom:36px" {
            h2.section-title { (title) }
            (body)
        }
    }
}

fn token_swatches() -> Vec<(&'static str, &'static str)> {
    vec![
        ("canvas", "var(--canvas)"),
        ("surface", "var(--surface)"),
        ("raised", "var(--raised)"),
        ("overlay", "var(--overlay)"),
        ("line", "var(--line)"),
        ("fg", "var(--fg)"),
        ("fg-muted", "var(--fg-muted)"),
        ("fg-faint", "var(--fg-faint)"),
        ("accent", "var(--accent)"),
        ("unread", "var(--unread)"),
        ("ok", "var(--ok)"),
        ("warn", "var(--warn)"),
        ("danger", "var(--danger)"),
        ("info", "var(--info)"),
    ]
}

fn table_sample() -> Markup {
    let rows: Vec<Markup> = vec![
        html! { tr {
            td { (SourceBadge::new("royalroad", SourceHealth::Ok)) }
            td { "Worm · Mother of Learning · 12 more" }
            td.num { "1,431" }
            td.num { "3m ago" }
            td { (SyncStatus::new(SyncState::Idle)) }
        } },
        html! { tr {
            td { (SourceBadge::new("spacebattles", SourceHealth::Blocked)) }
            td { "He Who Fights With Monsters" }
            td.num { "812" }
            td.num { "1h ago" }
            td { (SyncStatus::new(SyncState::Error).label("Blocked")) }
        } },
        html! { tr {
            td { (SourceBadge::new("fictionhunt", SourceHealth::RateLimited)) }
            td { "Worth the Candle" }
            td.num { "1,208" }
            td.num { "22m ago" }
            td { (SyncStatus::new(SyncState::Active)) }
        } },
        html! { tr {
            td { (SourceBadge::new("dreamy", SourceHealth::Gone)) }
            td { "The Wandering Inn (mirror)" }
            td.num { "0" }
            td.num { "—" }
            td { (SyncStatus::new(SyncState::Offline).label("Paused")) }
        } },
    ];
    DataTable::new(&["Source", "Works", "Chapters", "Last poll", "Sync"], &rows)
        .numeric_cols(&[2, 3])
        .caption("Sources and their health")
        .render()
}
