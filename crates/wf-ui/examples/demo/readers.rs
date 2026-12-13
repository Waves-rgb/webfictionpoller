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

/// The comic sample's drawn pages: flat print pages in the issue's palette.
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
    let shade = ["#1a1815", "#24211d", "#2b2823", "#3a352d", "#181613"]
        .get(usize::try_from(number - 1).unwrap_or(0))
        .copied()
        .unwrap_or("#1a1815");
    let svg = format!(
        "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 800 {height}'>\
         <rect width='800' height='{height}' fill='{shade}'/>\
         <rect x='40' y='40' width='720' height='140' fill='none' stroke='#efe8d6' stroke-width='2'/>\
         <text x='60' y='120' fill='#efe8d6' font-size='56' font-family='sans-serif'>p. {number}</text>\
         <rect x='40' y='220' width='340' height='{panel}' fill='none' stroke='#efe8d6' stroke-width='2'/>\
         <rect x='420' y='220' width='340' height='{panel}' fill='#e5484d'/>\
         <rect x='40' y='{y}' width='720' height='{panel2}' fill='none' stroke='#efe8d6' stroke-width='2'/>\
         </svg>",
        panel = height / 3,
        panel2 = height / 4,
        y = height / 3 + 260,
    );
    ([(header::CONTENT_TYPE, "image/svg+xml")], svg).into_response()
}

/// The chapter's own illustration.
async fn demo_scene() -> Response {
    let svg = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 800 450'>\
        <rect width='800' height='450' fill='#1a1815'/>\
        <path d='M0 320 Q 200 280 400 320 T 800 320 V450 H0 Z' fill='#3a352d'/>\
        <path d='M0 340 Q 200 300 400 340 T 800 340' fill='none' stroke='#efe8d6' stroke-width='2'/>\
        <path d='M120 180 Q 200 120 280 180' fill='none' stroke='#efe8d6' stroke-width='3'/>\
        <rect x='560' y='120' width='10' height='160' fill='#efe8d6'/>\
        <circle cx='565' cy='110' r='14' fill='#e5484d'/>\
        <text x='60' y='80' fill='#b3ab97' font-size='20' font-family='sans-serif'>The ford at Langford — demonstration drawing</text>\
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
