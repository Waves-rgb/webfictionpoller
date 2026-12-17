//! Discover at `/discover`: the library working as a metasearch. A query is
//! answered first from the owner's own shelves (server-rendered), then from
//! every site at once — the engines' search is the `discover` island's, fed
//! by the `/api/v2/search` stream.
//!
//! This module owns the view-model ([`DiscoverVm`]) and the maud rendering.
//! It never talks to the network: the stream's frames are the island's to
//! parse, and a card that is on three sites arriving as one card is the
//! stream's own merging, restated here only as data the island renders.

use maud::{Markup, html};
use serde::Serialize;

use crate::components::{
    Checkbox, Notice, NoticeTone, SourceLead, SourceSquare, TextInput, island_data,
};
use crate::shell::{NavItem, Shell, layout};
use crate::theme::ThemePref;

/// How many library matches a page shows. A search that matches more of the
/// owner's shelves than this has bigger things to say than this page can.
pub const LIBRARY_LIMIT: i64 = 20;

/// A work of the owner's library that answers the query.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LibHit {
    pub work_id: i64,
    pub title: String,
    pub author: String,
    /// `text` or `comic`, as the store reports it.
    pub kind: String,
}

impl LibHit {
    /// The kind as the page says it.
    #[must_use]
    pub fn kind_label(&self) -> &'static str {
        if self.kind == "comic" {
            "Comic"
        } else {
            "Prose"
        }
    }

    /// The work's page, wherever it is hosted.
    #[must_use]
    pub fn href(&self) -> String {
        format!("/works/{}", self.work_id)
    }

    /// The hit as the island reads it (the same shape the page's payload
    /// carries).
    #[must_use]
    pub fn as_json(&self) -> serde_json::Value {
        serde_json::json!({
            "workId": self.work_id,
            "title": self.title,
            "author": self.author,
            "kind": self.kind,
        })
    }
}

/// One engine a search reaches, before anyone searches. The island turns
/// each entry from *searching* to *N found* or *failed* as the stream
/// reports; `off` and *on request* never change.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct EngineVm {
    pub provider: String,
    pub name: String,
    /// Switched off in the configuration: shown as *off*, never searched.
    pub disabled: bool,
    /// Left out of a search unless the owner asks (AO3: slow, rate-limited).
    pub on_request: bool,
}

/// The query is the address of a story an engine handles: it is not
/// searched, it is offered to be tracked.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UrlTarget {
    pub provider: String,
    /// The engine's own name ("Royal Road"), for the sentence that says so.
    pub engine: String,
    pub ext_id: String,
    pub url: String,
}

/// Where the page's island sends its requests.
#[derive(Debug, Clone, Serialize, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DiscoverEndpoints {
    /// The SSE metasearch (`/api/v2/search`); `q` and `ao3` go in its query.
    pub search: String,
    /// Resolves a provider and a site id to the work it is, once tracking
    /// has made it one.
    pub resolve: String,
    /// The form fallback for tracking an address without JavaScript.
    pub track: String,
    /// The library's own answers to a query, as JSON (`/discover/library`),
    /// for a search the island runs; empty where there is none (the
    /// preview), and then what the page carried stays.
    pub library: String,
}

/// The Discover view-model: the query, what the library answers, the
/// engines a search reaches, and an address the engines know.
#[derive(Debug, Clone, Serialize, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DiscoverVm {
    /// The query as given (never echoed as an attribute unescaped — maud
    /// escapes text and attribute values).
    pub q: String,
    /// Whether AO3 was asked for (`?ao3=1`).
    pub ao3: bool,
    pub library: Vec<LibHit>,
    pub engines: Vec<EngineVm>,
    pub url_target: Option<UrlTarget>,
    /// Tracking was started for this page's address by the form fallback;
    /// the page says so, since only the island can follow the job.
    pub started: bool,
    /// More of the shelf answers than this page shows: the rest are the
    /// shelf's own search, which pages.
    pub library_more: bool,
    pub endpoints: DiscoverEndpoints,
}

impl DiscoverVm {
    /// Whether a search is worth showing results for: a query that is not
    /// just an address the engines know.
    #[must_use]
    pub fn has_query(&self) -> bool {
        let trimmed = self.q.trim();
        !trimmed.is_empty() && self.url_target.is_none()
    }

    /// The engines a search reaches: the ones neither off nor on request.
    #[must_use]
    pub fn searching_engines(&self) -> Vec<&EngineVm> {
        self.engines
            .iter()
            .filter(|engine| !engine.disabled && !engine.on_request)
            .collect()
    }

    /// Serialises the view-model for the island. The preview names its own
    /// endpoints; the application names what it serves.
    #[must_use]
    pub fn island_json(&self, preview: bool) -> String {
        serde_json::json!({
            "preview": preview,
            "q": self.q,
            "ao3": self.ao3,
            "engines": self.engines,
            "library": self.library,
            "libraryMore": self.library_more,
            "urlTarget": self.url_target,
            "started": self.started,
            "endpoints": self.endpoints,
        })
        .to_string()
    }
}

/// The source lead of an engine, by its provider id: the same mapping the
/// Inbox uses for rows, restated where the strip needs it.
#[must_use]
pub fn lead_of(provider: &str) -> SourceLead {
    match provider {
        "royalroad" => SourceLead::RoyalRoad,
        "spacebattles" => SourceLead::SpaceBattles,
        "sufficientvelocity" => SourceLead::SufficientVelocity,
        "questionablequesting" => SourceLead::QuestionableQuesting,
        "ao3" => SourceLead::ArchiveOfOurOwn,
        "fanfictionnet" => SourceLead::FanFiction,
        "noveldex" => SourceLead::NovelDex,
        "dreamytranslations" => SourceLead::Dreamy,
        "mangadex" => SourceLead::MangaDex,
        "atsu" => SourceLead::AtsuMoe,
        other => SourceLead::Custom(
            u8::try_from(other.bytes().map(usize::from).sum::<usize>() % 4).unwrap_or(0),
        ),
    }
}

// ------------------------------------------------------------- rendering --

/// The full Discover page in the shell.
#[must_use]
pub fn discover_layout(theme: ThemePref, csrf: &str, vm: &DiscoverVm, preview: bool) -> Markup {
    layout(Shell {
        title: "Discover",
        active: Some(NavItem::Discover),
        theme,
        counts: crate::shell::NavCounts::default(),
        csrf,
        content: html! {
            @if preview {
                div.preview-note {
                    span { "Demonstration data — the engines answer from fixtures." }
                }
            }
            (page_head(vm))
            div.masthead__rule aria-hidden="true" {}
            (search_form(vm))
            div.roll id="discover-results" {
                (island_data("discover", &vm.island_json(preview)))
                div data-island-target="discover" {
                    // What the island re-renders: the address block, the
                    // library's answers to the query on the page, and the
                    // engine strip. Before it mounts — and in a browser
                    // without JavaScript — this is the page as the server
                    // worded it.
                    (results_region(vm, csrf))
                    @if vm.has_query() {
                        (library_section(vm))
                    }
                }
                @if vm.started {
                    (started_notice())
                }
                noscript {
                    div.notice.notice--degraded role="status" {
                        span.notice__sq aria-hidden="true" {}
                        span.notice__body {
                            "Searching the sites runs in this browser: enable JavaScript to \
                             search them. Your library matches are on the page."
                        }
                    }
                }
            }
        },
        extra_scripts: &["demo.js"],
    })
}

/// Tracking was started here by the form fallback; only the island could
/// have followed the job, so the page says where things stand.
#[must_use]
fn started_notice() -> Markup {
    html! {
        (Notice::new(
            NoticeTone::Success,
            "Tracking has started — the chapter list is being fetched. Without JavaScript this \
             page does not follow it; reload in a moment.",
        )
        .role("status"))
    }
}

/// The page head: what this page is, and how far a search reaches.
#[must_use]
fn page_head(vm: &DiscoverVm) -> Markup {
    let reached = vm.searching_engines().len();
    html! {
        header.dsc-head {
            h1.dsc-head__title { "Discover" }
            p.dsc-head__fact {
                @if vm.engines.is_empty() {
                    "One search across your library."
                } @else {
                    "One search across your library and "
                    span data-dsc-engines-count { (reached) }
                    " sites."
                }
            }
        }
    }
}

/// The search form. A GET form, so it works without JavaScript: the query is
/// in the URL and the library matches are on the page. The island intercepts
/// the submit and runs the stream instead.
#[must_use]
fn search_form(vm: &DiscoverVm) -> Markup {
    let ao3 = vm.engines.iter().any(|e| e.on_request && !e.disabled);
    html! {
        form.dsc-search id="discover-search" method="get" action="/discover" {
            span.dsc-search__field {
                (TextInput::new("discover-q", "q")
                    .placeholder("Search every site, and your library")
                    .search()
                    .value(&vm.q)
                    .aria_label("Search every site, and your library"))
            }
            span.dsc-search__ao3 {
                @if ao3 {
                    (Checkbox::new("discover-ao3", "ao3", "Include AO3")
                        .checked(vm.ao3)
                        .large(true))
                }
            }
            span.dsc-search__go {
                button.btn.btn--primary type="submit" data-dsc-submit { "Search" }
            }
        }
    }
}

/// What the island takes over: the address block when the query is one, and
/// the engine strip as it stands before a search. The library's answers and
/// the word to a browser without JavaScript are the page's own, outside.
#[must_use]
fn results_region(vm: &DiscoverVm, csrf_token: &str) -> Markup {
    html! {
        @if let Some(target) = &vm.url_target {
            (url_target_block(target, csrf_token))
        }
        (engine_strip(vm))
    }
}

/// The engine strip: one entry per engine, in registry order. Before a
/// search it says only what is true of each engine — off, or on request.
/// The island words each entry as the stream reports.
#[must_use]
fn engine_strip(vm: &DiscoverVm) -> Markup {
    html! {
        @if !vm.engines.is_empty() {
            div.dsc-engines role="list" aria-label="The engines a search reaches" {
                @for engine in &vm.engines {
                    span.dsc-engine role="listitem"
                        data-dsc-engine=(engine.provider)
                        data-dsc-state=(if engine.disabled { "off" } else { "idle" })
                    {
                        (SourceSquare(lead_of(&engine.provider)))
                        span.dsc-engine__name { (engine.name) }
                        span.dsc-engine__state data-dsc-engine-state {
                            @if engine.disabled {
                                "off — set in the configuration"
                            } @else if engine.on_request {
                                "on request"
                            }
                        }
                    }
                }
            }
        }
    }
}

/// "This is a story at <engine>": the query parsed as an address an engine
/// handles, offered to be tracked instead of searched. The form works
/// without JavaScript (the CSRF token rides in it); the island intercepts
/// the submit and follows the job instead of reloading.
#[must_use]
fn url_target_block(target: &UrlTarget, csrf: &str) -> Markup {
    html! {
        div.notice role="status" data-dsc-url-target {
            span.notice__sq aria-hidden="true" {}
            span.notice__body {
                (format!("This is a story at {}.", target.engine))
                span.dsc-url-target__url { (target.url) }
                form.dsc-url-target__track method="post" action="/discover/track" {
                    input type="hidden" name="csrf_token" value=(csrf);
                    input type="hidden" name="url" value=(target.url);
                    button.btn.btn--secondary type="submit" data-dsc-track-address
                        aria-label=(format!("Track the story at {}", target.engine))
                    {
                        "Track this address"
                    }
                }
            }
        }
    }
}

/// The library's own answers, above the sites'. A hit that has a library row
/// is a link to its work page; someone else writes that page, the link is
/// there regardless.
#[must_use]
fn library_section(vm: &DiscoverVm) -> Markup {
    html! {
        @if vm.library.is_empty() {
            p.dsc-libnone role="status" {
                (format!("Nothing in your library matches \u{201c}{}\u{201d}.", vm.q.trim()))
            }
        } @else {
            h2.grp-h { "In your library" }
            div.dsc-librows {
                @for hit in &vm.library {
                    article.dsc-librow data-dsc-lib-hit=(format!("w{}", hit.work_id)) {
                        div.dsc-librow__col {
                            div.dsc-librow__title {
                                a.dsc-librow__link href=(hit.href()) { (hit.title) }
                            }
                            p.fact {
                                span.dotted__item {
                                    span { (hit.author) }
                                    span.fact__sep aria-hidden="true" { "·" }
                                }
                                span.dotted__item {
                                    span { (hit.kind_label()) }
                                }
                            }
                        }
                        span.dsc-librow__go {
                            a.link--quiet href=(hit.href()) { "Open" }
                        }
                    }
                }
            }
            @if vm.library_more {
                // The rest are on the shelf, where a search pages.
                div.more-line {
                    a.btn.btn--secondary href=(shelf_search_href(&vm.q)) {
                        "See them all on the shelf"
                    }
                }
            }
        }
    }
}

/// The shelf narrowed to `q`: the same search, where it pages.
#[must_use]
pub fn shelf_search_href(q: &str) -> String {
    format!("/library?q={}", crate::pages::library::urlencode(q.trim()))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::theme::Theme;

    fn vm() -> DiscoverVm {
        DiscoverVm {
            q: String::new(),
            ao3: false,
            library: Vec::new(),
            engines: vec![
                EngineVm {
                    provider: "royalroad".into(),
                    name: "Royal Road".into(),
                    disabled: false,
                    on_request: false,
                },
                EngineVm {
                    provider: "spacebattles".into(),
                    name: "SpaceBattles".into(),
                    disabled: false,
                    on_request: false,
                },
                EngineVm {
                    provider: "ao3".into(),
                    name: "Archive of Our Own".into(),
                    disabled: false,
                    on_request: true,
                },
                EngineVm {
                    provider: "dreamytranslations".into(),
                    name: "Dreamy Translations".into(),
                    disabled: true,
                    on_request: false,
                },
            ],
            url_target: None,
            started: false,
            library_more: false,
            endpoints: DiscoverEndpoints {
                search: "/api/v2/search".into(),
                resolve: "/discover/resolve".into(),
                track: "/discover/track".into(),
                library: "/discover/library".into(),
            },
        }
    }

    #[test]
    fn lead_mapping_speaks_the_engines_language() {
        assert_eq!(lead_of("ao3"), SourceLead::ArchiveOfOurOwn);
        assert_eq!(lead_of("fanfictionnet"), SourceLead::FanFiction);
        assert_eq!(lead_of("dreamytranslations"), SourceLead::Dreamy);
        assert_eq!(lead_of("atsu"), SourceLead::AtsuMoe);
        assert_eq!(lead_of("royalroad"), SourceLead::RoyalRoad);
        // An engine nobody named yet still gets a stable colour from the cycle.
        assert_eq!(lead_of("zzz-custom"), lead_of("zzz-custom"));
    }

    #[test]
    fn searching_engines_leaves_out_the_off_and_the_asked_for() {
        let vm = vm();
        let searching: Vec<&str> = vm
            .searching_engines()
            .into_iter()
            .map(|engine| engine.provider.as_str())
            .collect();
        assert_eq!(searching, vec!["royalroad", "spacebattles"]);
    }

    #[test]
    fn a_query_that_is_an_address_is_not_searched() {
        let mut vm = vm();
        vm.q = "https://www.royalroad.com/fiction/21220".into();
        vm.url_target = Some(UrlTarget {
            provider: "royalroad".into(),
            engine: "Royal Road".into(),
            ext_id: "21220".into(),
            url: "https://www.royalroad.com/fiction/21220".into(),
        });
        assert!(!vm.has_query());
        vm.q = "mother of learning".into();
        vm.url_target = None;
        assert!(vm.has_query());
        vm.q = "   ".into();
        assert!(!vm.has_query());
    }

    #[test]
    fn the_page_carries_the_search_and_the_strip() {
        let mut vm = vm();
        vm.ao3 = true;
        let html = discover_layout(ThemePref::Auto, "tok", &vm, false).into_string();
        assert!(html.contains("Discover"), "{html}");
        assert!(html.contains(r#"action="/discover""#), "{html}");
        assert!(html.contains(r#"name="q""#), "{html}");
        assert!(html.contains("Include AO3"), "{html}");
        assert!(html.contains(r#"data-dsc-engine="royalroad""#), "{html}");
        assert!(html.contains("off — set in the configuration"), "{html}");
        assert!(html.contains("on request"), "{html}");
        assert!(html.contains("data-dsc-engines-count"), "{html}");
        // The island slot and its data.
        assert!(html.contains(r#"data-island="discover""#), "{html}");
        assert!(html.contains(r#"data-island-target="discover""#), "{html}");
        assert!(html.contains("/api/v2/search"), "{html}");
    }

    #[test]
    fn library_hits_are_links_and_nothing_more() {
        let mut vm = vm();
        vm.q = "mother".into();
        vm.library = vec![LibHit {
            work_id: 41,
            title: "Mother of Learning".into(),
            author: "nobody103".into(),
            kind: "text".into(),
        }];
        let html = discover_layout(ThemePref::Fixed(Theme::Day), "tok", &vm, false).into_string();
        assert!(html.contains("In your library"), "{html}");
        assert!(html.contains(r#"href="/works/41""#), "{html}");
        assert!(html.contains("nobody103"), "{html}");
        assert!(html.contains("Prose"), "{html}");
        assert!(!html.contains("Comic"), "{html}");
        assert!(!html.contains("preview-note"), "{html}");
        // Nothing was held back, so nowhere is offered to see the rest.
        assert!(!html.contains("See them all on the shelf"), "{html}");
    }

    #[test]
    fn more_of_the_shelf_than_the_page_shows_is_one_link_away() {
        let mut vm = vm();
        vm.q = "  mother of learning  ".into();
        vm.library = vec![LibHit {
            work_id: 41,
            title: "Mother of Learning".into(),
            author: "nobody103".into(),
            kind: "text".into(),
        }];
        vm.library_more = true;
        let html = discover_layout(ThemePref::Auto, "", &vm, false).into_string();
        assert!(
            html.contains(r#"href="/library?q=mother%20of%20learning""#),
            "the shelf's own search, trimmed and encoded, where it pages"
        );
        assert!(
            html.contains("See them all on the shelf"),
            "the link is worded"
        );
        // The link is inside what the island re-renders, so a search typed
        // into the page moves it with the answers.
        let target = html
            .find(r#"data-island-target="discover""#)
            .expect("the region");
        let link = html.find("See them all on the shelf").expect("the link");
        assert!(link > target, "the answers are the island's to replace");

        // The payload tells the island the same.
        let payload: serde_json::Value =
            serde_json::from_str(&vm.island_json(false)).expect("the payload is JSON");
        assert_eq!(payload["libraryMore"], true);
        assert_eq!(payload["endpoints"]["library"], "/discover/library");
    }

    #[test]
    fn an_address_query_says_where_the_story_lives() {
        let mut vm = vm();
        vm.q = "https://www.royalroad.com/fiction/21220".into();
        vm.url_target = Some(UrlTarget {
            provider: "royalroad".into(),
            engine: "Royal Road".into(),
            ext_id: "21220".into(),
            url: "https://www.royalroad.com/fiction/21220".into(),
        });
        let html = discover_layout(ThemePref::Auto, "tok", &vm, false).into_string();
        assert!(html.contains("This is a story at Royal Road."), "{html}");
        assert!(
            html.contains(r#"action="/discover/track""#),
            "the form fallback is the page's own route: {html}"
        );
        assert!(html.contains("Track this address"), "{html}");
        // Not searched: no library section for an address.
        assert!(!html.contains("In your library"), "{html}");
    }

    #[test]
    fn a_started_track_says_so_for_the_browser_that_cannot_follow_it() {
        let mut vm = vm();
        vm.q = "https://www.royalroad.com/fiction/21220".into();
        vm.url_target = Some(UrlTarget {
            provider: "royalroad".into(),
            engine: "Royal Road".into(),
            ext_id: "21220".into(),
            url: "https://www.royalroad.com/fiction/21220".into(),
        });
        vm.started = true;
        let html = discover_layout(ThemePref::Auto, "tok", &vm, false).into_string();
        assert!(html.contains("Tracking has started"), "{html}");
        assert!(html.contains("reload in a moment"), "{html}");
    }

    #[test]
    fn a_browser_without_javascript_is_told_what_it_gets() {
        let mut vm = vm();
        vm.q = "mother".into();
        let html = discover_layout(ThemePref::Auto, "", &vm, false).into_string();
        assert!(html.contains("<noscript>"), "{html}");
        assert!(html.contains("enable JavaScript to search them"), "{html}");
    }

    #[test]
    fn an_empty_library_answer_says_so() {
        let mut vm = vm();
        vm.q = "zzz-nothing".into();
        let html = discover_layout(ThemePref::Auto, "", &vm, false).into_string();
        assert!(
            html.contains("Nothing in your library matches \u{201c}zzz-nothing\u{201d}."),
            "it says what was looked for: {html}"
        );
    }

    #[test]
    fn a_hit_reads_the_same_on_the_page_and_for_the_island() {
        let hit = LibHit {
            work_id: 41,
            title: "Mother of Learning".into(),
            author: "nobody103".into(),
            kind: "comic".into(),
        };
        let json = hit.as_json();
        assert_eq!(json["workId"], 41);
        assert_eq!(json["title"], "Mother of Learning");
        assert_eq!(json["author"], "nobody103");
        assert_eq!(json["kind"], "comic");

        // …and as the page's payload has always carried it.
        let mut vm = vm();
        vm.library = vec![hit];
        let payload: serde_json::Value =
            serde_json::from_str(&vm.island_json(false)).expect("the payload is JSON");
        assert_eq!(payload["library"][0], json);
    }

    #[test]
    fn the_page_is_csp_clean() {
        let mut vm = vm();
        vm.q = "mother".into();
        vm.library = vec![LibHit {
            work_id: 41,
            title: "Mother of Learning".into(),
            author: "nobody103".into(),
            kind: "comic".into(),
        }];
        let html = discover_layout(ThemePref::Auto, "tok", &vm, true).into_string();
        assert!(!html.contains("style=\""), "no inline styles: {html}");
        for tag in html.split("<script").skip(1) {
            let attrs = tag.split('>').next().unwrap_or("");
            let is_json = attrs.contains("type=\"application/json\"");
            let is_external = attrs.contains("src=\"");
            assert!(
                is_json || is_external,
                "script tag must be a JSON slot or external: <script{attrs}"
            );
        }
        assert!(html.contains("Demonstration data"), "{html}");
    }

    #[test]
    fn the_island_payload_declares_what_the_island_reads() {
        let mut vm = vm();
        vm.q = "mother".into();
        vm.ao3 = true;
        vm.library = vec![LibHit {
            work_id: 41,
            title: "Mother of Learning".into(),
            author: "nobody103".into(),
            kind: "text".into(),
        }];
        vm.url_target = None;
        let payload: serde_json::Value =
            serde_json::from_str(&vm.island_json(true)).expect("payload is JSON");
        for key in [
            "preview",
            "q",
            "ao3",
            "engines",
            "library",
            "urlTarget",
            "started",
            "endpoints",
        ] {
            assert!(payload.get(key).is_some(), "missing {key}: {payload}");
        }
        let engine = &payload["engines"][0];
        for key in ["provider", "name", "disabled", "onRequest"] {
            assert!(engine.get(key).is_some(), "engine missing {key}");
        }
        for key in ["search", "resolve", "track"] {
            assert!(
                payload["endpoints"].get(key).is_some(),
                "endpoints missing {key}"
            );
        }
    }

    /// The strip says nothing about results before a search has run: no
    /// engine claims zero.
    #[test]
    fn the_strip_claims_nothing_before_a_search() {
        let html = discover_layout(ThemePref::Auto, "", &vm(), false).into_string();
        assert!(!html.contains("0 found"), "{html}");
        assert!(!html.contains("failed"), "{html}");
        assert!(!html.contains("searching"), "{html}");
    }
}
