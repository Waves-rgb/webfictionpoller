//! The readers' demonstration: a long sample chapter (headings, a
//! blockquote, a preformatted block, an image) in the text reader and a
//! six-page comic of which one page is not downloaded until asked for.
//! Served by `cargo run -p wf-ui --example preview_readers --locked` on
//! port 4420, and by the `preview` example beside every other surface.
//!
//! Routes: `/read/demo` (append `?state=fetching|fail|premium` to walk the
//! fetch's states), `/comic/demo`. `?theme=night|day` sets the theme
//! cookie, as on the reference surfaces.

use axum::extract::{Path, Query as AxumQuery};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::json;
use std::fmt::Write as _;

use axum::http::HeaderMap;
use wf_ui::pages::{ComicPageVm, ComicVm, ReaderContent, ReaderVm, comic_page, reader_page};
use wf_ui::theme::{Theme, ThemePref};

/// A long chapter as sanitised HTML: the same shape the store holds.
#[allow(clippy::too_many_lines)] // demonstration prose, one block per line
fn chapter_html() -> String {
    let mut html = String::new();
    html.push_str(
        "<p>The ferryman did not look up when she stepped aboard. That was the first wrong \
         thing. The second was the river itself: it ran uphill for exactly one rod, then \
         forgot itself and resumed, like a sentence someone had edited and never reread.</p>",
    );
    html.push_str(
        "<p>She paid in the old coin, the kind that should have stopped being legal two \
         kings ago, and he bit it anyway — not to test the metal, she understood, but to \
         test the <em>year</em>. Coins remember where they have been. So did he.</p>",
    );
    html.push_str("<blockquote><p>You are the fifth, he said, to cross this week. The river only ever counts five.</p></blockquote>");
    html.push_str(
        "<p>Rain arrived without wind, in sheets as straight as ruled lines, and somewhere \
         behind them the tower bell counted an hour that did not exist in any almanac she \
         had read. She pulled her collar up and decided, with the particular stubbornness \
         of the very tired, that today was simply not the day she would die.</p>",
    );
    html.push_str("<h2>The crossing</h2>");
    html.push_str(
        "<p>Halfway across, the water went quiet — not calm, <em>quiet</em> — and every \
         sound she had brought aboard with her (the creak of her pack straps, the slap of \
         the hull, her own pulse) kept going without her, as if she had stepped out of the \
         room while the room kept talking.</p>",
    );
    for section in 2..=6 {
        let ordinal = ["second", "third", "fourth", "fifth", "sixth"]
            [usize::try_from(section - 2).unwrap_or(0)];
        let _ = write!(
            html,
            "<p>Section {section} of the river behaved differently each time she told the \
             story afterwards. To the magistrates she said it had simply narrowed. To the \
             archivist she admitted the banks had swapped sides. To herself, much later, \
             she said the truth, which was that the river had <strong>read her</strong>, \
             and had found her heavier than the fare, and had carried her anyway.</p> \
             <h3>What the {ordinal} passenger saw</h3><p>A heron, standing on the water as \
             on a floor. It did not move while she watched, and when she looked away and \
             looked back, the boat had advanced a full mile and the heron had not.</p>"
        );
    }
    html.push_str("<pre>log 9.4.1: crossing at langford ford\nlog 9.4.2: bell counted 13\nlog 9.4.3: no wind; rain ruled</pre>");
    html.push_str(
        "<p>The tower bell was still counting when the far bank arrived the way a decision \
         arrives: all at once, and obvious in hindsight. She stepped off. The ferryman was \
         already rowing back. He had not once looked up, and the coin — she checked — was \
         still in her palm, warm as a held hand.</p>",
    );
    html.push_str(
        "<p>Below the ford the valley opened, and the river resumed its manners, and the \
         rain stopped as though a page had been turned. She walked until the lanterns of \
         the toll house came up out of the dark, one by one, like facts being entered \
         into a ledger.</p>",
    );
    html.push_str(
        "<figure><img src=\"/img/demo/scene.svg\" alt=\"The ford at Langford, drawn from memory\" \
         width=\"800\" height=\"450\"></figure>",
    );
    html.push_str("<hr>");
    html.push_str(
        "<p>Read on: the bell tolls thirteen again in <a href=\"/read/demo\">chapter 9.5</a>, \
         and the almanac finally explains itself. The ferryman, whoever he is, has not \
         been seen since; the river, as ever, only ever counts five.</p>",
    );
    // Enough running text that a long read is really long.
    for paragraph in 0..24 {
        let _ = write!(
            html,
            "<p>The ledger of the toll house recorded crossings, not passengers: a boat \
             gone over was a debt settled, and whoever stood in it was the river's \
             business. The keeper of the ledger, a small woman with ink on every finger, \
             took the coin from her without asking and wrote {paragraph}, and then wrote \
             nothing more, and shut the book, and put the kettle on, as though the \
             night had gone exactly to plan.</p>"
        );
    }
    html
}

/// Six comic pages: five drawn, one not downloaded.
fn comic_pages() -> Vec<ComicPageVm> {
    (0..6)
        .map(|index| {
            let drawn = index < 5;
            ComicPageVm {
                index,
                href: drawn.then(|| format!("/img/demo/comic/p{}.svg", index + 1)),
                width: drawn.then_some(800),
                height: if drawn {
                    Some(match index % 3 {
                        0 => 1_150,
                        1 => 1_230,
                        _ => 1_080,
                    })
                } else {
                    None
                },
            }
        })
        .collect()
}

fn reader_vm(state: &str) -> ReaderVm {
    ReaderVm {
        id: 4711,
        title: "9.4 — Interlude: The Crossing".to_owned(),
        work: "Sentinel".to_owned(),
        work_href: "/inbox".to_owned(),
        part: Some("47".to_owned()),
        words: Some(8_102),
        progress: 0.34,
        anchor: Some(
            "The lantern on the stern had gone out; the river was black under the".to_owned(),
        ),
        read: false,
        premium: state == "premium",
        legacy_px: None,
        source_href: Some("https://example.com/source".to_owned()),
        prev: Some(wf_ui::pages::Neighbour {
            id: 4710,
            title: "9.3 — Deluge".to_owned(),
            href: "/read/demo".to_owned(),
        }),
        next: Some(wf_ui::pages::Neighbour {
            id: 4712,
            title: "9.5 — High Water".to_owned(),
            href: "/read/demo".to_owned(),
        }),
        images: vec![wf_ui::pages::ProseImage {
            key: "demo/scene.svg".to_owned(),
            width: 800,
            height: 450,
        }],
        has_content: state != "fetching" && state != "fail",
    }
}

/// The effective rendition: `?theme=` wins (persisted by the cookie), else
/// the `wf_theme` cookie, else the stylesheet's own default.
fn theme_of(query: &std::collections::HashMap<String, String>, headers: &HeaderMap) -> ThemePref {
    if let Some(value) = query.get("theme") {
        return match value.as_str() {
            "day" => ThemePref::Fixed(Theme::Day),
            "night" => ThemePref::Fixed(Theme::Night),
            _ => ThemePref::Auto,
        };
    }
    ThemePref::from_cookie_header(headers.get(header::COOKIE).and_then(|v| v.to_str().ok()))
}

async fn read_route(
    AxumQuery(query): AxumQuery<std::collections::HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let pref = theme_of(&query, &headers);
    let state = query.get("state").map(String::as_str).unwrap_or_default();
    if let Ok(mut slot) = DEMO_FETCH_MODE.lock() {
        *slot = match state {
            "fail" => "fail",
            "premium" => "premium",
            _ => "ok",
        };
    }
    let vm = reader_vm(state);
    let content = if vm.has_content {
        ReaderContent::Stored(chapter_html())
    } else {
        ReaderContent::Fetching
    };
    wf_ui::http::page(reader_page(pref, "preview-csrf-token", &vm, content, true)).into_response()
}

fn comic_vm() -> ComicVm {
    ComicVm {
        id: 900,
        title: "Chapter 48 — Low Tide".to_owned(),
        work: "Kaiju No. 8".to_owned(),
        work_href: "/inbox".to_owned(),
        part: Some("48".to_owned()),
        progress: 0.17,
        read: false,
        source_href: Some("https://example.com/comic".to_owned()),
        prev: None,
        next: Some(wf_ui::pages::Neighbour {
            id: 901,
            title: "Chapter 49".to_owned(),
            href: "/comic/demo".to_owned(),
        }),
        pages: comic_pages(),
        known_pages: None,
    }
}

async fn comic_route(
    AxumQuery(query): AxumQuery<std::collections::HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let pref = theme_of(&query, &headers);
    MANIFEST_READS.store(0, std::sync::atomic::Ordering::Relaxed);
    let vm = comic_vm();
    wf_ui::http::page(comic_page(pref, "preview-csrf-token", &vm, true)).into_response()
}

/// The fetch mode the last opened page asked for (`ok`, `fail`,
/// `premium`), so `?state=` on the page drives the island's fetch too.
static DEMO_FETCH_MODE: std::sync::Mutex<&'static str> = std::sync::Mutex::new("ok");

/// The on-demand content the preview's island fetches: after a beat, the
/// chapter; the page's `?state=fail` hands back no copy; `?state=premium`
/// refuses.
async fn demo_content(
    AxumQuery(query): AxumQuery<std::collections::HashMap<String, String>>,
) -> Response {
    let _ = query;
    let mode = match DEMO_FETCH_MODE.lock() {
        Ok(guard) => *guard,
        Err(_) => "ok",
    };
    tokio::time::sleep(std::time::Duration::from_millis(900)).await;
    let body = match mode {
        "fail" => {
            json!({ "id": 4711, "html": serde_json::Value::Null, "url": "https://example.com/source", "cached": false })
        }
        "premium" => {
            json!({ "id": 4711, "html": serde_json::Value::Null, "url": "https://example.com/source", "premium": true, "cached": false })
        }
        _ => json!({ "id": 4711, "html": chapter_html(), "cached": true }),
    };
    (
        StatusCode::OK,
        [(header::CACHE_CONTROL, "no-store")],
        Json(body),
    )
        .into_response()
}

/// How many times the manifest has been read since the comic page was
/// opened: the first read finds the last page still pending and every later
/// one finds it there, so the preview shows the strip filling in.
static MANIFEST_READS: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// The page manifest the preview's comic island reads while a fetch runs.
async fn demo_pages(
    AxumQuery(query): AxumQuery<std::collections::HashMap<String, String>>,
) -> Response {
    let _ = query;
    let reads = MANIFEST_READS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let page = if reads == 0 {
        json!({ "page_index": 5, "url": "https://example.com/comic/6", "blob_key": null,
                "width": null, "height": null, "content_type": "image/svg+xml", "state": "pending" })
    } else {
        json!({ "page_index": 5, "url": "https://example.com/comic/6", "blob_key": "demo/comic/p6",
                "width": 800, "height": 1_150, "content_type": "image/svg+xml", "state": "ready" })
    };
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({ "chapter_id": 900, "pages": vec![page] })),
    )
        .into_response()
}

/// The comic sample's drawn pages: line and neutral wash on the issue's
/// night stock, a different layout from page to page. Nothing here is a
/// saturated fill — red belongs to the part plates (DESIGN.md) — and the
/// pages carry no lettering: an SVG loaded as an image cannot use the
/// page's fonts, so its text would come in a system face.
async fn demo_page(Path(name): Path<String>) -> Response {
    let number: u32 = name
        .trim_end_matches(".svg")
        .trim_start_matches('p')
        .parse()
        .unwrap_or(1);
    let height = match number % 3 {
        0 => 1_150,
        1 => 1_230,
        _ => 1_080,
    };
    let paper = PAPERS[usize::try_from(number - 1).unwrap_or(0) % PAPERS.len()];
    let panels = match number % 6 {
        1 => page_town(paper),
        2 => page_stairs(paper),
        3 => page_water(paper),
        4 => page_eye(paper),
        5 => page_four(paper),
        _ => page_road(paper),
    };
    let svg = format!(
        "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 800 {height}'>\
         <rect width='800' height='{height}' fill='{paper}'/>{panels}</svg>"
    );
    ([(header::CONTENT_TYPE, "image/svg+xml")], svg).into_response()
}

/// The page stock, a shade apart from page to page.
const PAPERS: [&str; 3] = ["#1a1815", "#1d1a17", "#211e1a"];
/// The line everything is drawn with, and its fainter companion.
const LINE: &str = "#d9d2c0";
const PALE: &str = "#b3ab97";
/// Three washes, dark to light: near, middle, far.
const WASH: [&str; 3] = ["#24211d", "#2b2823", "#3a352d"];

/// A ruled panel filled with the page's stock.
fn panel(x: i32, y: i32, w: i32, h: i32, fill: &str) -> String {
    format!(
        "<rect x='{x}' y='{y}' width='{w}' height='{h}' fill='{fill}' \
         stroke='{LINE}' stroke-width='3'/>"
    )
}

/// A sky over rooftops, a door, and a figure with something to say. The
/// balloon is drawn over its tail, so the tail is closed by the balloon.
fn page_town(paper: &str) -> String {
    let [near, _mid, far] = WASH;
    [
        panel(40, 40, 720, 420, near),
        format!("<circle cx='600' cy='150' r='46' fill='none' stroke='{LINE}' stroke-width='3'/>"),
        format!(
            "<path d='M60 420 L60 330 L130 330 L130 280 L200 280 L200 360 L270 360 L270 310 \
             L350 310 L350 390 L430 390 L430 340 L500 340 L500 280 L570 280 L570 370 L650 370 \
             L650 320 L740 320 L740 420 Z' fill='{far}'/>"
        ),
        format!(
            "<path d='M300 150 q20 -20 40 0 q20 -20 40 0' fill='none' stroke='{LINE}' stroke-width='3'/>"
        ),
        format!(
            "<path d='M420 210 q16 -16 32 0 q16 -16 32 0' fill='none' stroke='{LINE}' stroke-width='3'/>"
        ),
        panel(40, 480, 340, 560, paper),
        format!(
            "<rect x='150' y='620' width='120' height='300' rx='4' fill='{near}' \
             stroke='{LINE}' stroke-width='3'/><circle cx='250' cy='780' r='7' fill='{LINE}'/>"
        ),
        panel(420, 480, 340, 560, paper),
        format!("<path d='M640 598 L668 660 L676 596' fill='none' stroke='{LINE}' stroke-width='3'/>"),
        format!(
            "<ellipse cx='590' cy='560' rx='140' ry='42' fill='{paper}' stroke='{LINE}' stroke-width='3'/>"
        ),
        format!("<path d='M530 550 L650 550 M545 572 L635 572' stroke='{PALE}' stroke-width='3'/>"),
        format!("<circle cx='590' cy='760' r='52' fill='{far}' stroke='{LINE}' stroke-width='3'/>"),
        format!(
            "<path d='M470 1038 Q470 850 590 832 Q710 850 710 1038 Z' fill='{far}' \
             stroke='{LINE}' stroke-width='3'/>"
        ),
    ]
    .concat()
}

/// A stair that turns, a window, and rain.
fn page_stairs(paper: &str) -> String {
    let [near, mid, far] = WASH;
    let stair =
        "M80 1000 L80 900 L160 900 L160 800 L240 800 L240 700 L320 700 L320 600 L400 600 L400 500";
    [
        panel(40, 40, 400, 1000, near),
        format!("<path d='{stair} L400 1000 Z' fill='{far}'/>"),
        format!("<path d='{stair}' fill='none' stroke='{LINE}' stroke-width='4'/>"),
        format!("<rect x='330' y='400' width='70' height='100' fill='{paper}' stroke='{LINE}' stroke-width='3'/>"),
        panel(460, 40, 300, 470, paper),
        format!(
            "<rect x='540' y='110' width='140' height='330' fill='{mid}' stroke='{LINE}' stroke-width='3'/>\
             <path d='M610 110 L610 440 M540 275 L680 275' stroke='{LINE}' stroke-width='3'/>"
        ),
        panel(460, 570, 300, 470, paper),
        format!(
            "<path d='M480 610 L560 800 M560 600 L640 790 M640 610 L720 800 M700 600 L740 690' \
             stroke='{PALE}' stroke-width='2'/>"
        ),
        format!(
            "<ellipse cx='640' cy='960' rx='110' ry='26' fill='{near}' stroke='{LINE}' stroke-width='3'/>"
        ),
    ]
    .concat()
}

/// Water, a boat, and a light along the shore.
fn page_water(paper: &str) -> String {
    let [near, mid, far] = WASH;
    let wave = |y: i32| {
        format!(
            "<path d='M60 {y} q30 -24 60 0 t60 0 t60 0 t60 0 t60 0 t60 0 t60 0 t60 0 t60 0 t60 0 t60 0' \
             fill='none' stroke='{LINE}' stroke-width='3'/>"
        )
    };
    [
        panel(40, 40, 720, 300, near),
        wave(170),
        wave(215),
        wave(260),
        panel(40, 380, 720, 330, paper),
        format!(
            "<path d='M300 560 Q440 622 580 560 L560 604 Q440 652 320 604 Z' fill='{far}' \
             stroke='{LINE}' stroke-width='3'/>\
             <path d='M446 560 L446 436' stroke='{LINE}' stroke-width='4'/>\
             <path d='M452 444 L566 548 L452 548 Z' fill='{mid}' stroke='{LINE}' stroke-width='3'/>"
        ),
        panel(40, 750, 720, 290, paper),
        format!(
            "<path d='M60 1010 L740 1010' stroke='{LINE}' stroke-width='3'/>\
             <path d='M588 813 L470 776 L470 850 Z' fill='{far}' opacity='0.55'/>\
             <path d='M632 813 L754 776 L754 850 Z' fill='{far}' opacity='0.55'/>\
             <path d='M560 1010 L580 830 L640 830 L660 1010 Z' fill='{mid}' stroke='{LINE}' stroke-width='3'/>\
             <rect x='588' y='796' width='44' height='34' fill='{far}' stroke='{LINE}' stroke-width='3'/>"
        ),
    ]
    .concat()
}

/// A close look, a clock, and lines that hurry.
fn page_eye(paper: &str) -> String {
    let [near, _mid, far] = WASH;
    let hurry: String = (0..7_u16)
        .map(|step| {
            let angle = std::f32::consts::TAU * f32::from(step) / 7.0;
            let (sin, cos) = angle.sin_cos();
            format!(
                "<path d='M{:.0} {:.0} L{:.0} {:.0}' stroke='{PALE}' stroke-width='3'/>",
                590.0 + 40.0 * sin,
                870.0 + 40.0 * cos,
                590.0 + 150.0 * sin,
                870.0 + 150.0 * cos
            )
        })
        .collect::<Vec<_>>()
        .concat();
    [
        panel(40, 40, 720, 620, paper),
        format!(
            "<path d='M160 350 Q400 180 640 350 Q400 520 160 350 Z' fill='{near}' stroke='{LINE}' stroke-width='4'/>\
             <circle cx='400' cy='350' r='84' fill='{far}' stroke='{LINE}' stroke-width='3'/>\
             <circle cx='400' cy='350' r='40' fill='{near}' stroke='{LINE}' stroke-width='3'/>\
             <circle cx='426' cy='322' r='10' fill='{LINE}'/>\
             <path d='M250 299 L236 266 M330 273 L322 238 M470 273 L478 238 M550 299 L564 266' \
             stroke='{LINE}' stroke-width='3'/>"
        ),
        panel(40, 700, 340, 340, near),
        format!(
            "<circle cx='210' cy='870' r='120' fill='none' stroke='{LINE}' stroke-width='4'/>\
             <path d='M210 870 L210 782 M210 870 L278 898' stroke='{LINE}' stroke-width='4'/>"
        ),
        panel(420, 700, 340, 340, paper),
        hurry,
    ]
    .concat()
}

/// Four small things, one to a panel.
fn page_four(paper: &str) -> String {
    let [near, mid, far] = WASH;
    [
        panel(40, 40, 340, 460, near),
        format!(
            "<circle cx='210' cy='210' r='86' fill='{far}' stroke='{LINE}' stroke-width='3'/>\
             <path d='M210 294 L210 462 M210 380 L160 330 M210 410 L262 356' stroke='{LINE}' stroke-width='5'/>"
        ),
        panel(420, 40, 340, 460, paper),
        format!(
            "<path d='M580 180 q-14 -24 0 -48 q14 -24 0 -48 M620 180 q-14 -24 0 -48 q14 -24 0 -48' \
             fill='none' stroke='{PALE}' stroke-width='3'/>\
             <path d='M540 210 L560 384 L640 384 L660 210 Z' fill='{mid}' stroke='{LINE}' stroke-width='3'/>\
             <path d='M660 240 q66 40 0 96' fill='none' stroke='{LINE}' stroke-width='3'/>"
        ),
        panel(40, 560, 340, 460, paper),
        format!(
            "<circle cx='160' cy='744' r='50' fill='none' stroke='{LINE}' stroke-width='5'/>\
             <path d='M206 744 L334 744 M292 744 L292 796 M324 744 L324 782' stroke='{LINE}' stroke-width='5'/>"
        ),
        panel(420, 560, 340, 460, near),
        format!(
            "<path d='M478 862 q-64 -20 -30 -96' fill='none' stroke='{LINE}' stroke-width='5'/>\
             <ellipse cx='586' cy='846' rx='110' ry='60' fill='{far}' stroke='{LINE}' stroke-width='3'/>\
             <path d='M650 744 L640 700 L676 728 Z M692 728 L716 692 L718 740 Z' fill='{far}' stroke='{LINE}' stroke-width='3'/>\
             <circle cx='682' cy='776' r='46' fill='{far}' stroke='{LINE}' stroke-width='3'/>\
             <circle cx='668' cy='770' r='5' fill='{LINE}'/><circle cx='698' cy='770' r='5' fill='{LINE}'/>"
        ),
    ]
    .concat()
}

/// The way out: a road to a house.
fn page_road(paper: &str) -> String {
    let [near, _mid, far] = WASH;
    [
        panel(40, 40, 720, 700, paper),
        format!("<circle cx='400' cy='440' r='90' fill='{far}' stroke='{LINE}' stroke-width='3'/>"),
        // The ground hides the sun's lower half; its outline is redrawn.
        format!("<rect x='42' y='441' width='716' height='298' fill='{near}'/>"),
        format!(
            "<path d='M42 440 L758 440' stroke='{LINE}' stroke-width='3'/>\
             <path d='M310 440 A90 90 0 0 1 490 440' fill='none' stroke='{LINE}' stroke-width='3'/>"
        ),
        format!(
            "<path d='M400 442 L250 738 L550 738 Z' fill='{paper}' stroke='{LINE}' stroke-width='3'/>\
             <path d='M400 472 L400 520 M400 560 L400 640 M400 680 L400 736' stroke='{LINE}' stroke-width='4'/>"
        ),
        format!(
            "<path d='M150 440 L150 378 M650 440 L650 378' stroke='{LINE}' stroke-width='4'/>\
             <circle cx='150' cy='368' r='12' fill='{LINE}'/><circle cx='650' cy='368' r='12' fill='{LINE}'/>"
        ),
        panel(40, 780, 720, 260, near),
        format!(
            "<path d='M444 872 q-12 -22 0 -44 q12 -22 0 -44' fill='none' stroke='{PALE}' stroke-width='3'/>\
             <path d='M330 1010 L330 906 L400 856 L470 906 L470 1010 Z' fill='{paper}' stroke='{LINE}' stroke-width='3'/>\
             <rect x='386' y='926' width='28' height='28' fill='{LINE}'/>"
        ),
    ]
    .concat()
}

/// The chapter's own illustration: the ford, in the same line and wash.
async fn demo_scene() -> Response {
    let svg = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 800 450'>\
        <rect width='800' height='450' fill='#1a1815'/>\
        <path d='M0 320 Q 200 280 400 320 T 800 320 V450 H0 Z' fill='#3a352d'/>\
        <path d='M0 340 Q 200 300 400 340 T 800 340' fill='none' stroke='#d9d2c0' stroke-width='2'/>\
        <path d='M120 180 Q 200 120 280 180' fill='none' stroke='#d9d2c0' stroke-width='3'/>\
        <path d='M560 120 L560 280' stroke='#d9d2c0' stroke-width='6'/>\
        <circle cx='565' cy='110' r='14' fill='none' stroke='#d9d2c0' stroke-width='3'/>\
        </svg>";
    ([(header::CONTENT_TYPE, "image/svg+xml")], svg).into_response()
}

/// The readers' pages and the endpoints their islands talk to.
pub fn routes() -> Router {
    Router::new()
        .route("/read/demo", get(read_route))
        // Every other chapter address opens the same sample, so the pages
        // that link to chapters (the Work page's rows) reach a reader.
        .route("/read/{id}", get(read_route))
        .route("/comic/demo", get(comic_route))
        .route("/api/demo/content", get(demo_content))
        .route("/api/demo/pages", get(demo_pages))
        .route("/img/demo/comic/{page}", get(demo_page))
        .route("/img/demo/scene.svg", get(demo_scene))
        .layer(axum::middleware::from_fn(
            wf_ui::http::content_security_policy,
        ))
}
