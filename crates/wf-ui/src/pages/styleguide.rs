//! The styleguide: every component in every state, both renditions, the
//! Inbox in its states, and the demo islands that exercise the island
//! runtime — one page, in the real shell, at 1440 and 390 alike. All data
//! here is illustrative and labelled as such.

use maud::{Markup, Render, html};

use crate::components::button::{Button, ButtonSize, IconButton};
use crate::components::field::{Checkbox, Select, SelectOption, TextInput, Toggle};
use crate::components::inbox::{
    DegradedLine, FactLine, FactSeg, Masthead, Plate, RowView, SourceLead, SourceSquare,
    group_heading, skeleton_rows,
};
use crate::components::island_mount;
use crate::components::link::{link, link_ink, link_quiet, link_quiet_external};
use crate::components::notice::{Notice, NoticeTone};
use crate::components::overlay::Dialog;
use crate::components::table::{DataTable, TableCell};
use crate::components::tabs::{TabItem, Tabs};
use crate::glyphs::Glyph;
use crate::pages::inbox::{
    InboxQuery, InboxState, InboxVm, demonstration_inbox, inbox_state_block,
};
use crate::shell::{Shell, layout};
use crate::theme::ThemePref;

/// The styleguide wrapped in the full application shell.
#[must_use]
pub fn styleguide_shell(theme: ThemePref, csrf: &str) -> Markup {
    styleguide_shell_at(theme, csrf, now_unix())
}

/// [`styleguide_shell`] with an explicit clock.
#[must_use]
pub fn styleguide_shell_at(theme: ThemePref, csrf: &str, now: i64) -> Markup {
    layout(Shell {
        title: "Styleguide",
        active: None,
        theme,
        counts: crate::shell::NavCounts { inbox_unread: 19 },
        csrf,
        content: styleguide(now),
        extra_scripts: &["demo.js"],
    })
}

fn now_unix() -> i64 {
    crate::pages::inbox::now_unix()
}

fn section(title: &str, body: &Markup) -> Markup {
    html! {
        section.sg-section {
            h2.sg-h { (title) }
            (body)
        }
    }
}

fn swatch(class: &str, name: &str) -> Markup {
    html! {
        span.swatch {
            span class=(format!("swatch__chip {class}")) aria-hidden="true" {}
            span.swatch__name { (name) }
        }
    }
}

/// The styleguide content.
#[must_use]
#[allow(clippy::too_many_lines)] // a showcase page by definition
pub fn styleguide(now: i64) -> Markup {
    let vm = demonstration_inbox(now);
    html! {
        div.page--pad {
            header.sg-section {
                h1.text-30 { "Styleguide" }
                p.text-13.text-ink-2 {
                    "Every component in every state, in both renditions, at 1440 and 390. "
                    "All titles and numbers are demonstration data. Switch renditions with "
                    "Auto, Night and Day below — no reload; the cookie wins on the next render."
                }
            }

            (section("Renditions", &renditions()))
            (section("Type", &type_specimen()))
            (section("Buttons", &buttons()))
            (section("Icon buttons", &icon_buttons()))
            (section("Fields", &fields()))
            (section("Text tabs", &tabs()))
            (section("Links", &links()))
            (section("Notices", &notices()))
            (section("Toasts", &toasts()))
            (section("Dialog (destructive confirmations only)", &dialogs()))
            (section("Loading", &loading()))
            (section("Empty states", &empties()))
            (section("Table", &table()))
            (section("Navigation", &navigation()))
            (section("Plates", &plates()))
            (section("Source squares", &squares()))
            (section("Fact lines", &fact_lines()))
            (section("Inbox rows", &inbox_rows()))
            (section("Masthead and rules", &masthead_and_rules()))
            (section(
                "The Inbox in its states — default (with a degraded source and a hiatus row), loading, empty, all-read",
                &inbox_states(&vm, now),
            ))
        }
    }
}

#[allow(clippy::too_many_lines)]
fn renditions() -> Markup {
    html! {
        div.sg-col {
            div.theme-row {
                span.theme-row__label { "Theme" }
                (Button::quiet("Auto").theme_choice("auto").pressed(true))
                (Button::quiet("Night").theme_choice("night").pressed(false))
                (Button::quiet("Day").theme_choice("day").pressed(false))
            }
            div class="flex flex-wrap gap-3" {
                (swatch("swatch__chip--ground", "ground"))
                (swatch("swatch__chip--rail", "rail"))
                (swatch("swatch__chip--ink", "ink"))
                (swatch("swatch__chip--ink2", "ink-2"))
                (swatch("swatch__chip--plate", "plate"))
                (swatch("swatch__chip--plate-ink", "plate-ink"))
                (swatch("swatch__chip--blue", "blue"))
                (swatch("swatch__chip--rule", "rule"))
                (swatch("swatch__chip--fill", "fill"))
                (swatch("swatch__chip--degraded", "degraded"))
                (swatch("swatch__chip--failure", "failure"))
            }
            p.text-13.text-ink-2 {
                "Night: warm charcoal, cream ink. Day: aged newsprint, black ink. "
                "Both follow the system setting until the visitor chooses."
            }
        }
    }
}

#[allow(clippy::too_many_lines)]
fn type_specimen() -> Markup {
    html! {
        div.sg-col {
            p.font-display.text-40 { "No. 204" }
            p.font-display.text-30 { "No. 204 — the phone's issue number" }
            p.text-22 { "Today — group heading, 22 weight 700" }
            p.text-17 { "Row title — Mother of Learning, 17 weight 600" }
            p.text-15 { "Toolbar label and masthead meta — 15" }
            p.text-13 { "Fact line and controls — nobody103 · Royal Road · 46 of 62 read" }
            p.text-13 {
                "Tabular numerals: 1,234,567 chapters · 12:34 · 99+ · 8 · 88"
            }
            p.font-display.text-17 { "webfictionpoller — the wordmark" }
        }
    }
}

fn buttons() -> Markup {
    html! {
        div.sg-col {
            div.sg-row {
                (Button::primary("Check now"))
                (Button::secondary("Mark all read"))
                (Button::quiet("Mark read"))
                (Button::danger("Remove from library"))
            }
            div.sg-row {
                (Button::primary("Check now").loading_label("Checking…").loading(true))
                (Button::secondary("Syncing").loading_label("Syncing…").loading(true))
                (Button::primary("Disabled").disabled(true))
                (Button::secondary("Disabled").disabled(true))
                (Button::quiet("Disabled").disabled(true))
                (Button::danger("Disabled").disabled(true))
            }
            div.sg-row {
                (Button::primary("Small").size(ButtonSize::Sm))
                (Button::secondary("Small").size(ButtonSize::Sm))
                (Button::quiet("Small").size(ButtonSize::Sm))
                (Button::danger("Small").size(ButtonSize::Sm))
            }
            p.text-13.text-ink-2 {
                "Loading swaps the label and sets aria-busy; this world has no spinners. "
                "On phone widths every button clears 44px."
            }
        }
    }
}

fn icon_buttons() -> Markup {
    html! {
        div.sg-col {
            div.sg-row {
                (IconButton::new(Glyph::More, "More actions for Mother of Learning"))
                (IconButton::new(Glyph::More, "Boxed more").boxed(true))
                (IconButton::new(Glyph::Close, "Dismiss notification").boxed(true))
                (IconButton::new(Glyph::ChevronDown, "Chevron"))
                (IconButton::new(Glyph::More, "Disabled").disabled(true))
            }
            p.text-13.text-ink-2 {
                "The only glyphs in the world: close, more, chevrons. Authored strokes, "
                "always labelled."
            }
        }
    }
}

#[allow(clippy::too_many_lines)]
fn fields() -> Markup {
    html! {
        div.sg-col {
            div.sg-row {
                span.w-70 {
                    (TextInput::new("sg-input", "q").placeholder("Search the inbox").aria_label("Search the inbox"))
                }
                span.w-70 {
                    (TextInput::new("sg-input-value", "q2").value("Kaiju").aria_label("Search, filled"))
                }
                span.w-70 {
                    (TextInput::new("sg-input-disabled", "q3").placeholder("Disabled").disabled(true).aria_label("Search, disabled"))
                }
            }
            div.sg-row {
                (Select::new("sg-select", "s1", vec![
                    SelectOption::new("all", "All sources").selected(true),
                    SelectOption::new("royalroad", "Royal Road"),
                ]).aria_label("Source"))
                (Select::new("sg-select-disabled", "s2", vec![
                    SelectOption::new("all", "Disabled"),
                ]).disabled(true).aria_label("Source, disabled"))
            }
            div.sg-row {
                (Checkbox::new("sg-check", "c1", "Unread only").checked(true).large(true))
                (Checkbox::new("sg-check-off", "c2", "Unchecked").large(true))
                (Checkbox::new("sg-check-disabled", "c3", "Disabled").disabled(true).large(true))
            }
            div.sg-row {
                span.checkbox for="sg-t1" {
                    (Toggle::new("sg-t1", "Check automatically").checked(true))
                    "Toggle on"
                }
                span.checkbox for="sg-t2" {
                    (Toggle::new("sg-t2", "Check automatically"))
                    "Toggle off"
                }
                span.checkbox for="sg-t3" {
                    (Toggle::new("sg-t3", "Check automatically").disabled(true))
                    "Toggle disabled"
                }
            }
        }
    }
}

fn tabs() -> Markup {
    html! {
        div.w-full {
            (Tabs::new(vec![
                TabItem::new("All").selected(true),
                TabItem::new("Unread"),
                TabItem::new("Finished"),
                TabItem::new("Archived").disabled(true),
            ]).aria_label("Library views"))
        }
    }
}

fn links() -> Markup {
    html! {
        div.sg-col.text-15 {
            div { (link("/library", "A link in the link blue")) }
            div { (link_ink("/library", "A link in ink, for running text")) }
            div { (link_quiet("/inbox", "A quiet in-app action")) }
            div { (link_quiet_external("https://www.royalroad.com", "Open at source")) }
        }
    }
}

#[allow(clippy::too_many_lines)]
fn notices() -> Markup {
    html! {
        div.sg-col.w-full {
            (Notice::new(NoticeTone::Degraded, "Dreamy Translations is slow — 4 works are waiting on their next check.")
                .role("status"))
            (Notice::new(NoticeTone::Failure, "webfictionpoller could not reach the server — the chapter was not marked read.")
                .role("alert")
                .actions(Button::quiet("Retry").size(ButtonSize::Sm).render()))
            (Notice::new(NoticeTone::Success, "Sync finished — 32 chapters checked, nothing new."))
        }
    }
}

fn toasts() -> Markup {
    html! {
        div.sg-col {
            div.sg-row {
                (Button::secondary("Toast: saved").data_menu_action("demo-toast-ok"))
                (Button::secondary("Toast: saved, with Undo").data_menu_action("demo-toast-undo"))
                (Button::danger("Toast: failed").data_menu_action("demo-toast-error"))
            }
            p.text-13.text-ink-2 {
                "The toast region is the bordered slip at the foot of the screen; the state "
                "colour is a 10px square, never a fill."
            }
        }
    }
}

fn dialogs() -> Markup {
    html! {
        div.sg-col {
            (Dialog::new(
                "sg-confirm-remove",
                "Remove Shadow Slave from the library?",
                html! {
                    p { "Its 1,096 tracked chapters and your progress leave with it. You can undo for a few seconds." }
                },
            )
            .trigger(Button::danger("Remove work from library"))
            .footer(html! {
                button.btn.btn--secondary value="cancel" { "Keep the work" }
                button.btn.btn--danger value="remove" data-menu-action="demo-toast-error" { "Remove" }
            }))
        }
    }
}

fn loading() -> Markup {
    html! {
        div.w-full {
            (skeleton_rows(4))
            p.text-13.text-ink-2 {
                "Skeletons are shaped like real rows — plate block, title bar, fact bar — and "
                "breathe. No spinners."
            }
        }
    }
}

fn empties() -> Markup {
    html! {
        div.sg-col.w-full {
            (crate::components::EmptyState {
                watched: 684,
                next_check_min: 4,
            })
            div.empty role="status" {
                p.empty__title { "No stories match." }
                p.empty__hint { "The filters are narrowing the issue to nothing." }
                div.empty__actions {
                    (Button::secondary("Clear filters"))
                }
            }
        }
    }
}

fn table() -> Markup {
    html! {
        div.w-full {
            (DataTable::new("Sources — engine health (illustrative)", &["Source", "Works", "New today", "Failures (24 h)"])
                .numeric_column(1)
                .numeric_column(2)
                .numeric_column(3)
                .row(vec![
                    TableCell::text("Royal Road"),
                    TableCell::numeric(214.to_string()),
                    TableCell::numeric(9.to_string()),
                    TableCell::numeric(0.to_string()),
                ])
                .row(vec![
                    TableCell::text("SpaceBattles"),
                    TableCell::numeric(136.to_string()),
                    TableCell::numeric(4.to_string()),
                    TableCell::numeric(1.to_string()),
                ])
                .row(vec![
                    TableCell::text("Dreamy Translations"),
                    TableCell::numeric(64.to_string()),
                    TableCell::numeric(6.to_string()),
                    TableCell::numeric(4.to_string()),
                ]))
        }
    }
}

fn navigation() -> Markup {
    let current = crate::shell::NavItem::Inbox;
    html! {
        div.sg-rail {
            div.rail__wordmark { "webfictionpoller" }
            nav.rail__nav aria-label="Sections sample" {
                @for item in [
                    crate::shell::NavItem::Inbox,
                    crate::shell::NavItem::Library,
                    crate::shell::NavItem::Discover,
                    crate::shell::NavItem::Sync,
                    crate::shell::NavItem::Admin,
                ] {
                    a.navitem href=(item.href())
                        aria-current=[(item == current).then_some("page")]
                        tabindex="-1"
                    {
                        (item.label())
                    }
                }
            }
            div.rail__foot {
                span.rail__unread { "19 unread" }
                div.theme-row {
                    span.theme-row__label { "Theme" }
                    (Button::quiet("Auto").size(ButtonSize::Sm).theme_choice("auto"))
                    (Button::quiet("Night").size(ButtonSize::Sm).theme_choice("night"))
                    (Button::quiet("Day").size(ButtonSize::Sm).theme_choice("day"))
                }
            }
        }
    }
}

fn plates() -> Markup {
    html! {
        div.sg-col {
            div.sg-row {
                (Plate {
                    number: "47",
                    href: "#",
                    aria: "Open part 47 of Mother of Learning in the reader (specimen)",
                    read: false,
                })
                (Plate {
                    number: "103",
                    href: "#",
                    aria: "Read plate specimen",
                    read: true,
                })
                (Plate {
                    number: "12.3",
                    href: "#",
                    aria: "Pending plate specimen",
                    read: true,
                })
            }
            p.text-13.text-ink-2 {
                "56 × 40 on desktop, 44 × 34 on the phone; the numeral is 24/700 (18 on the "
                "phone). Read rows carry the outline. This is the signature move — one column "
                "of red plates down the left edge of the list."
            }
        }
    }
}

fn squares() -> Markup {
    let leads = [
        SourceLead::RoyalRoad,
        SourceLead::SpaceBattles,
        SourceLead::SufficientVelocity,
        SourceLead::QuestionableQuesting,
        SourceLead::ArchiveOfOurOwn,
        SourceLead::FanFiction,
        SourceLead::NovelDex,
        SourceLead::Dreamy,
        SourceLead::MangaDex,
        SourceLead::AtsuMoe,
        SourceLead::Custom(0),
        SourceLead::Custom(1),
        SourceLead::Custom(2),
        SourceLead::Custom(3),
    ];
    html! {
        div class="flex flex-wrap gap-5" {
            @for lead in leads {
                span class="flex items-center gap-2" {
                    (SourceSquare(lead))
                    span.text-13 { (lead.label()) }
                }
            }
        }
    }
}

fn fact_lines() -> Markup {
    html! {
        div.sg-col.w-full {
            (FactLine { segments: vec![
                FactSeg::Text("nobody103".into()),
                FactSeg::Text("Royal Road".into()),
                FactSeg::Text("46 of 62 read".into()),
                FactSeg::Text("812,405 words".into()),
                FactSeg::Text("updated 2 h ago".into()),
                FactSeg::Text("+1 new".into()),
            ] })
            (FactLine { segments: vec![
                FactSeg::Text("Naoya Matsumoto".into()),
                FactSeg::Text("MangaDex".into()),
                FactSeg::Text("chapter 47 read".into()),
                FactSeg::Text("19 pages".into()),
                FactSeg::Text("updated 6 h ago".into()),
                FactSeg::Text("+3 new".into()),
            ] })
            (FactLine { segments: vec![
                FactSeg::Text("Wildbow".into()),
                FactSeg::Text("SpaceBattles".into()),
                FactSeg::Lead("resume · 62% in".into()),
                FactSeg::Text("1,680,000 words".into()),
            ] })
            (FactLine { segments: vec![
                FactSeg::Text("ErraticErrata".into()),
                FactSeg::Text("Royal Road".into()),
                FactSeg::Hiatus,
                FactSeg::Text("updated 3 weeks ago".into()),
                FactSeg::Text("no new chapters".into()),
            ] })
        }
    }
}

#[allow(clippy::too_many_lines)]
fn inbox_rows() -> Markup {
    let base = RowView {
        id: "sg-row",
        plate: "47",
        title: "Mother of Learning",
        reader_href: "#",
        source_href: "https://www.royalroad.com",
        lead: SourceLead::RoyalRoad,
        source_label: "Royal Road",
        facts: vec![
            FactSeg::Text("nobody103".into()),
            FactSeg::Text("Royal Road".into()),
            FactSeg::Text("46 of 62 read".into()),
            FactSeg::Text("812,405 words".into()),
            FactSeg::Text("updated 2 h ago".into()),
            FactSeg::Text("+1 new".into()),
        ],
        read: false,
        pending: false,
        resume: false,
        failed: None,
    };
    let overlong = RowView {
        id: "sg-row-long",
        plate: "1,204",
        title: "The Medieval Heretic King Develops Way Too Well, Poses Assiduously, and Refuses Every Single Redemption Arc Offered to Him Across Four Separate Volumes",
        reader_href: "#",
        source_href: "https://noveldex.com",
        lead: SourceLead::NovelDex,
        source_label: "NovelDex",
        facts: vec![
            FactSeg::Text("KO".into()),
            FactSeg::Text("NovelDex".into()),
            FactSeg::Text("30 of 31 read".into()),
            FactSeg::Text("96,400 words".into()),
        ],
        read: false,
        pending: false,
        resume: false,
        failed: None,
    };
    let read = RowView {
        id: "sg-row-read",
        plate: "103",
        title: "Harry Potter and the Methods of Rationality",
        reader_href: "#",
        source_href: "https://www.fanfiction.net",
        lead: SourceLead::FanFiction,
        source_label: "FanFiction.net",
        facts: vec![
            FactSeg::Text("Less Wrong".into()),
            FactSeg::Text("FanFiction.net".into()),
            FactSeg::Text("complete · 102 chapters".into()),
        ],
        read: true,
        pending: false,
        resume: false,
        failed: None,
    };
    let pending = RowView {
        id: "sg-row-pending",
        plate: "27.4",
        title: "Worm",
        reader_href: "#",
        source_href: "https://parahumans.wordpress.com",
        lead: SourceLead::SpaceBattles,
        source_label: "SpaceBattles",
        facts: vec![
            FactSeg::Text("Wildbow".into()),
            FactSeg::Text("SpaceBattles".into()),
            FactSeg::Text("62% in".into()),
            FactSeg::Text("1,680,000 words".into()),
        ],
        read: false,
        pending: true,
        resume: false,
        failed: None,
    };
    let failed = RowView {
        id: "sg-row-failed",
        plate: "214",
        title: "The Gods Are Bastards",
        reader_href: "#",
        source_href: "https://questionablequesting.com",
        lead: SourceLead::QuestionableQuesting,
        source_label: "Questionable Questing",
        facts: vec![
            FactSeg::Text("Domovi".into()),
            FactSeg::Text("Questionable Questing".into()),
            FactSeg::Text("63% in".into()),
            FactSeg::Text("1,120,000 words".into()),
        ],
        read: false,
        pending: false,
        resume: false,
        failed: Some("The server refused the change — the chapter was not marked read."),
    };
    html! {
        div.w-full {
            (group_heading("Specimens — default, overlong title (wraps, never clips), read, pending, failed"))
            (base)
            (overlong)
            (read)
            (pending)
            (failed)
            p.text-13.text-ink-2 {
                "\"Open at source\" and \"Mark read\" sit at the end of the fact line on "
                "desktop, revealed by hover or focus; the phone gets a per-row menu instead. "
                "The pending row is struck with an outlined plate; the failed row returns "
                "with a notice that names the problem and offers Retry."
            }
            (DegradedLine { source: "Dreamy Translations", works_waiting: 4 })
        }
    }
}

fn masthead_and_rules() -> Markup {
    html! {
        div.w-full {
            (Masthead {
                issue_no: 204,
                date_label: "Friday 11 December",
                today_chapters: 14,
                today_stories: 6,
                week_chapters: 20,
                week_stories: 10,
            })
            div.masthead__rule aria-hidden="true" {}
        }
    }
}

fn inbox_states(vm: &InboxVm, now: i64) -> Markup {
    let query = InboxQuery::default();
    html! {
        div.sg-col.w-full {
            div.sg-section {
                h3.text-17 { "Default — arrivals, the degraded line, the hiatus row (live)" }
                (inbox_state_block(vm, &query, InboxState::Default, true, true, now))
            }
            div.sg-section {
                h3.text-17 { "Loading" }
                (inbox_state_block(vm, &query, InboxState::Loading, false, false, now))
            }
            div.sg-section {
                h3.text-17 { "Empty" }
                (inbox_state_block(vm, &query, InboxState::Empty, false, false, now))
            }
            div.sg-section {
                h3.text-17 { "All read" }
                (inbox_state_block(vm, &query, InboxState::AllRead, false, false, now))
            }
            (island_mount("styleguide", "{}"))
        }
    }
}
