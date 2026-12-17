//! atsu.moe engine tests.
//!
//! Offline tests drive the engine through a [`FixtureFetcher`] against
//! responses recorded live (see `record_fixtures` below — dev-only, opt-in via
//! `WFP_RECORD=1`, never run in CI). They assert both on what the engine
//! parsed and on what it requested (URLs, cache mode).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

#[path = "../src/record.rs"]
mod record;

use std::time::{Duration, Instant};

use url::Url;
use wf_core::fetch::CacheMode;
use wf_core::ids::providers;
use wf_core::kinds::PublishStatus;
use wf_engine::testing::{FixtureFetcher, load_fixture};
use wf_engine::{
    ChapterBody, ChapterRef, Ctx, EngineOptions, ListMode, ListState, SearchQuery, SourceRef,
};
use wf_engines::atsu;

/// Witch Hat Atelier on atsu.moe — the cross-check title of the breakdown.
const MANGA_ID: &str = "2VgNt";

fn ctx(fetcher: &FixtureFetcher, opts: Option<serde_json::Value>) -> Ctx<'_> {
    Ctx {
        fetcher,
        creds: None,
        options: opts.map_or_else(EngineOptions::empty, EngineOptions::new),
        deadline: Instant::now() + Duration::from_secs(30),
        token: wf_core::fetch::FetchRequest::get("https://fixture.invalid/").token,
        provider: providers::ATSU,
    }
}

fn src(id: &str) -> SourceRef {
    SourceRef::new(
        providers::ATSU,
        id,
        Url::parse(&format!("https://atsu.moe/manga/{id}")).unwrap(),
    )
}

fn fixture(name: &str) -> wf_engine::testing::Fixture {
    load_fixture(&record::dir("atsu"), name).expect("fixture loads")
}

fn fetcher_with(names: &[&str]) -> FixtureFetcher {
    let mut fetcher = FixtureFetcher::new();
    for name in names {
        fetcher = fetcher.with_fixture(fixture(name));
    }
    fetcher
}

/// Runs `make` against a route-less fetcher and returns the first request URL
/// the engine built (the fetcher logs requests even when no route answers).
fn probed_url(make: impl FnOnce(&mut Ctx<'_>)) -> Url {
    let fetcher = FixtureFetcher::new();
    let mut cx = ctx(&fetcher, None);
    make(&mut cx);
    fetcher.requests()[0].url.clone()
}

/// Blocks on a future in the current test thread (used by the sync recorder).
fn futures_block<F: std::future::Future>(fut: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(fut)
}

/// The exact headers the engine sets, plus the `Accept` header the fetch
/// pipeline derives from `Accept::Json`.
fn engine_headers() -> Vec<(String, String)> {
    let fetcher = FixtureFetcher::new();
    let mut cx = ctx(&fetcher, None);
    let _ = futures_block(atsu::engine().search(&mut cx, &SearchQuery::new("witch")));
    let mut headers = Vec::new();
    if let Some(ua) = fetcher.requests()[0].headers.get("user-agent") {
        headers.push((
            "user-agent".to_string(),
            ua.to_str().unwrap_or_default().to_string(),
        ));
    }
    headers.push(("accept".to_string(), "application/json".to_string()));
    headers
}

fn header_pairs(headers: &[(String, String)]) -> Vec<(&str, &str)> {
    headers
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect()
}

// ---------------------------------------------------------------------------
// Recording (dev-only; `WFP_RECORD=1 cargo test -p wf-engines -- --ignored`)
// ---------------------------------------------------------------------------

/// Records today's real atsu.moe responses as fixtures. Etiquette: anonymous
/// GET only, ≤ 8 requests per host, ≥ 2 s apart, hard stop on 403/429.
#[test]
#[ignore = "records live fixtures; run with WFP_RECORD=1"]
fn record_fixtures() {
    if !record::enabled() {
        return;
    }
    let engine = atsu::engine();
    let mut recorder = record::Recorder::new();
    let dir = record::dir("atsu");
    let headers = engine_headers();
    let pairs = header_pairs(&headers);
    let work = src(MANGA_ID);

    // 1. The cheap poll feed (newest first, one page).
    let tail_url = probed_url(|cx| {
        let _ = futures_block(engine.list(cx, &work, ListMode::Tail, None));
    });
    let tail = recorder
        .fetch(tail_url.as_str(), &pairs)
        .expect("chapters fetch");
    assert_eq!(tail.status, 200, "chapters status {}", tail.status);
    let tail_json: serde_json::Value = serde_json::from_slice(&tail.body).expect("chapters json");
    assert!(
        tail_json["chapters"]
            .as_array()
            .is_some_and(|c| !c.is_empty()),
        "chapters page 1 carries rows"
    );
    tail.save(&dir, "chapters").expect("save chapters");

    // 2. Work metadata with the identity block.
    let probe = fetcher_with(&["chapters"]);
    let mut cx = ctx(&probe, None);
    let _ = futures_block(engine.list(&mut cx, &work, ListMode::Tail, None));
    let page_url = probe.requests()[1].url.clone();
    drop(cx);
    let page = recorder
        .fetch(page_url.as_str(), &pairs)
        .expect("manga page fetch");
    assert_eq!(page.status, 200, "manga page status {}", page.status);
    let page_json: serde_json::Value = serde_json::from_slice(&page.body).expect("manga page json");
    assert_eq!(page_json["mangaPage"]["id"], MANGA_ID, "mangaPage id");
    page.save(&dir, "manga_page").expect("save manga page");

    // 3. The authoritative all-sources chapter list.
    let full_url = probed_url(|cx| {
        let _ = futures_block(engine.list(cx, &work, ListMode::Full, None));
    });
    let full = recorder
        .fetch(full_url.as_str(), &pairs)
        .expect("allChapters fetch");
    assert_eq!(full.status, 200, "allChapters status {}", full.status);
    let full_json: serde_json::Value =
        serde_json::from_slice(&full.body).expect("allChapters json");
    assert!(
        full_json["chapters"]
            .as_array()
            .is_some_and(|c| c.len() > 100),
        "allChapters carries the full list"
    );
    full.save(&dir, "all_chapters").expect("save allChapters");

    // 4. A page manifest for the newest chapter of the poll feed.
    let newest = tail_json["chapters"][0]["id"]
        .as_str()
        .expect("newest chapter id")
        .to_string();
    let read_url = probed_url(|cx| {
        let chapter = ChapterRef::new(newest.clone(), "");
        let _ = futures_block(engine.content(cx, &work, &chapter, None));
    });
    let read = recorder
        .fetch(read_url.as_str(), &pairs)
        .expect("read/chapter fetch");
    assert_eq!(read.status, 200, "read/chapter status {}", read.status);
    let read_json: serde_json::Value = serde_json::from_slice(&read.body).expect("read json");
    assert!(
        read_json["readChapter"]["pages"]
            .as_array()
            .is_some_and(|p| !p.is_empty()),
        "readChapter carries pages"
    );
    read.save(&dir, "read_chapter").expect("save read/chapter");

    // 5. Typesense title search.
    let search_url = probed_url(|cx| {
        let _ = futures_block(engine.search(cx, &SearchQuery::new("witch hat")));
    });
    let search = recorder
        .fetch(search_url.as_str(), &pairs)
        .expect("typesense fetch");
    assert_eq!(search.status, 200, "typesense status {}", search.status);
    let search_json: serde_json::Value =
        serde_json::from_slice(&search.body).expect("typesense json");
    assert!(
        search_json["hits"]
            .as_array()
            .is_some_and(|h| !h.is_empty()),
        "typesense carries hits"
    );
    search
        .save(&dir, "ts_search")
        .expect("save typesense search");

    // 6. Browse: popular and recently updated.
    let popular_url = probed_url(|cx| {
        let _ = futures_block(engine.browse(cx, "popular", 1));
    });
    let popular = recorder
        .fetch(popular_url.as_str(), &pairs)
        .expect("popular fetch");
    assert_eq!(popular.status, 200, "popular status {}", popular.status);
    popular.save(&dir, "popular").expect("save popular");

    let latest_url = probed_url(|cx| {
        let _ = futures_block(engine.browse(cx, "latest", 1));
    });
    let latest = recorder
        .fetch(latest_url.as_str(), &pairs)
        .expect("recent fetch");
    assert_eq!(
        latest.status, 200,
        "recentlyUpdated status {}",
        latest.status
    );
    latest.save(&dir, "recent").expect("save recentlyUpdated");

    eprintln!("recorded fixtures into {}", dir.display());
    if let Some(reason) = recorder.stopped() {
        eprintln!("recording stopped early: {reason}");
    }
}

// ---------------------------------------------------------------------------
// URL parsing
// ---------------------------------------------------------------------------

#[test]
fn parse_url_forms() {
    let engine = atsu::engine();
    let base = |s: &str| Url::parse(s).unwrap();

    let parsed = engine
        .parse_url(&base("https://atsu.moe/manga/2VgNt"))
        .expect("/manga/{id} parses");
    assert_eq!(parsed.provider, providers::ATSU);
    assert_eq!(parsed.ext_id, "2VgNt");
    assert_eq!(parsed.url.as_str(), "https://atsu.moe/manga/2VgNt");

    // A read URL names its parent work.
    let parsed = engine
        .parse_url(&base("https://atsu.moe/read/2VgNt/prIIkU"))
        .expect("/read/{m}/{c} parses");
    assert_eq!(parsed.ext_id, "2VgNt");
    assert_eq!(parsed.url.as_str(), "https://atsu.moe/manga/2VgNt");

    // www accepted; foreign hosts rejected.
    let parsed = engine
        .parse_url(&base("https://www.atsu.moe/manga/XM4un"))
        .expect("www parses");
    assert_eq!(parsed.ext_id, "XM4un");
    assert!(
        engine
            .parse_url(&base("https://cdn.atsu.moe/static/pages/a/b.webp"))
            .is_none()
    );
    assert!(
        engine
            .parse_url(&base(
                "https://mangadex.org/title/67e7453b-9ee5-4ae5-9316-215b03e4a71d"
            ))
            .is_none()
    );
    assert!(
        engine
            .parse_url(&base("https://atsu.moe/api/manga/page?id=2VgNt"))
            .is_none()
    );
    assert!(engine.parse_url(&base("https://atsu.moe/manga/")).is_none());
}

#[test]
fn chapter_key_forms() {
    let engine = atsu::engine();
    let base = |s: &str| Url::parse(s).unwrap();

    assert_eq!(
        engine
            .chapter_key(&base("https://atsu.moe/read/2VgNt/Vvfgs"))
            .expect("chapter key"),
        "Vvfgs"
    );
    assert!(
        engine
            .chapter_key(&base("https://atsu.moe/read/2VgNt"))
            .is_none()
    );
    assert!(
        engine
            .chapter_key(&base("https://atsu.moe/manga/2VgNt"))
            .is_none()
    );
    assert!(
        engine
            .chapter_key(&base(
                "https://mangadex.org/chapter/73290899-0070-410d-9cbc-fd5ff79a5ad2"
            ))
            .is_none()
    );
}

#[test]
fn descriptor_and_capabilities() {
    let engine = atsu::engine();
    let desc = engine.descriptor();
    assert_eq!(desc.provider, providers::ATSU);
    assert_eq!(desc.display_name, "atsu.moe");
    assert_eq!(desc.kind, wf_core::kinds::Kind::Comic);
    let caps = desc.capabilities;
    assert!(caps.list && caps.content && caps.pages && caps.search && caps.browse);
    // ≤ 0.33 rps, 2 concurrent; cadence target 1 hour.
    assert!(desc.rate.requests_per_second < 0.34);
    assert_eq!(desc.rate.max_concurrent, 2);
    assert_eq!(desc.cadence.target, Duration::from_mins(60));
}

// ---------------------------------------------------------------------------
// Listing: the recorded tail poll
// ---------------------------------------------------------------------------

#[tokio::test]
async fn list_tail_returns_recorded_rows_oldest_first() {
    let fetcher = fetcher_with(&["chapters", "manga_page"]);
    let engine = atsu::engine();
    let list = engine
        .list(
            &mut ctx(&fetcher, None),
            &src(MANGA_ID),
            ListMode::Tail,
            None,
        )
        .await
        .expect("tail poll")
        .modified()
        .expect("modified");

    assert_eq!(list.window, wf_engine::Window::Tail);
    assert!(!list.state.complete);
    assert_eq!(list.chapters.len(), 50, "page 1 of the chapters feed");

    // Newest-first source rows come back oldest-first: the oldest row of the
    // recorded page is first, and the newest by creation time is last — even
    // though the newest row has a *lower* index than others (chapter ids are
    // the only unique identity; recency is `createdAt`).
    assert_eq!(list.chapters[0].key, "6OEqdCS1", "oldest row first");
    assert_eq!(list.chapters[49].key, "V9jkOE", "newest row last");
    assert_eq!(list.state.newest_key.as_deref(), Some("V9jkOE"));
    for pair in list.chapters.windows(2) {
        assert!(
            pair[0].published_at <= pair[1].published_at,
            "oldest first: {:?} then {:?}",
            pair[0].published_at,
            pair[1].published_at
        );
    }

    // Field mapping of one known row.
    let vvfgs = list
        .chapters
        .iter()
        .find(|c| c.key == "Vvfgs")
        .expect("row");
    assert_eq!(vvfgs.title, "Chapter 94");
    assert_eq!(vvfgs.number, Some(94.0));
    assert_eq!(vvfgs.pages, Some(30));
    assert_eq!(
        vvfgs.published_at,
        Some(wf_core::time::Timestamp::parse_rfc3339("2026-03-11T01:26:31.161Z").unwrap())
    );
    assert_eq!(
        vvfgs.url.as_ref().expect("chapter url").as_str(),
        "https://atsu.moe/read/2VgNt/Vvfgs"
    );
    // Tail rows carry their series index but no scanlation-source column.
    assert_eq!(
        vvfgs.extras.get("index"),
        Some(&serde_json::Value::from(95))
    );
    assert!(!vvfgs.extras.contains_key("source"));

    // The poll was a body-hash listing (the dynamic API never 304s).
    let feed = fetcher
        .request_to("https://atsu.moe/api/manga/chapters")
        .expect("request");
    assert_eq!(feed.cache, CacheMode::Revalidate);
    assert_eq!(feed.route, wf_core::fetch::RouteClass::Feed);
    let recorded = fixture("chapters");
    assert_eq!(
        list.state.body_hash.as_deref(),
        Some(wf_engine::client::body_hash(&recorded.body).as_str())
    );

    // A second poll with the persisted state short-circuits: identical body,
    // no parse, no metadata requests.
    let prev = list.state.clone();
    let second = engine
        .list(
            &mut ctx(&fetcher, None),
            &src(MANGA_ID),
            ListMode::Tail,
            Some(&prev),
        )
        .await
        .expect("second poll");
    assert!(second.is_not_modified());
    assert_eq!(fetcher.request_count(), 3, "feed + detail + one re-feed");
}

// ---------------------------------------------------------------------------
// Listing: the authoritative all-sources list
// ---------------------------------------------------------------------------

#[tokio::test]
async fn list_full_orders_by_index_then_source() {
    let fetcher = fetcher_with(&["all_chapters", "manga_page"]);
    let engine = atsu::engine();
    let list = engine
        .list(
            &mut ctx(&fetcher, None),
            &src(MANGA_ID),
            ListMode::Full,
            None,
        )
        .await
        .expect("full list")
        .modified()
        .expect("full list is body-backed");

    assert_eq!(list.window, wf_engine::Window::Full);
    assert!(list.state.complete);
    assert_eq!(list.chapters.len(), 242, "all sources, every chapter");

    // Ordered by (index, source, createdAt, id), oldest first.
    assert_eq!(list.chapters[0].key, "vJly4Skj", "index 0, first source");
    assert_eq!(list.chapters[1].key, "0S_52R", "index 0, second source");
    assert_eq!(list.chapters[241].key, "06pJXe", "index 132 last");
    assert_eq!(list.state.newest_key.as_deref(), Some("06pJXe"));
    for pair in list.chapters.windows(2) {
        assert!(
            full_sort_key(&pair[0]) <= full_sort_key(&pair[1]),
            "ordered oldest first: {} then {}",
            pair[0].key,
            pair[1].key
        );
    }

    // Full rows carry the scanlation source in extras.
    let first = &list.chapters[0];
    assert_eq!(first.title, "Chapter 1");
    assert_eq!(first.pages, Some(66));
    assert_eq!(first.number, Some(1.0));
    assert_eq!(
        first.extras.get("source"),
        Some(&serde_json::Value::String(
            "cmgzkynrz5nvxm191t8wd2zk5".into()
        ))
    );
}

#[tokio::test]
async fn list_auto_full_first_then_tail_once_complete() {
    let engine = atsu::engine();

    let fetcher = fetcher_with(&["all_chapters", "manga_page"]);
    let list = engine
        .list(
            &mut ctx(&fetcher, None),
            &src(MANGA_ID),
            ListMode::Auto,
            None,
        )
        .await
        .expect("auto")
        .modified()
        .expect("modified");
    assert_eq!(list.window, wf_engine::Window::Full);

    let fetcher = fetcher_with(&["chapters", "manga_page"]);
    let prev = ListState {
        complete: true,
        ..ListState::default()
    };
    let list = engine
        .list(
            &mut ctx(&fetcher, None),
            &src(MANGA_ID),
            ListMode::Auto,
            Some(&prev),
        )
        .await
        .expect("auto")
        .modified()
        .expect("modified");
    assert_eq!(list.window, wf_engine::Window::Tail);
}

// ---------------------------------------------------------------------------
// Metadata: identity block, cover
// ---------------------------------------------------------------------------

#[tokio::test]
async fn metadata_maps_the_identity_block_into_ext_ids() {
    let fetcher = fetcher_with(&["chapters", "manga_page"]);
    let engine = atsu::engine();
    let list = engine
        .list(
            &mut ctx(&fetcher, None),
            &src(MANGA_ID),
            ListMode::Tail,
            None,
        )
        .await
        .expect("poll")
        .modified()
        .expect("modified");
    let info = &list.info;

    assert_eq!(info.title, "Witch Hat Atelier");
    assert_eq!(info.status, PublishStatus::Ongoing);
    assert_eq!(info.kind, wf_core::kinds::Kind::Comic);
    assert_eq!(info.ext("anilist"), Some("98263"));
    assert_eq!(info.ext("mal"), Some("100035"));
    assert_eq!(info.ext("kitsu"), Some("38865"));
    assert_eq!(info.ext("manga_updates"), Some("c8mp52y"));
    assert_eq!(info.ext("comick"), Some("0FWeJR2G"));
    assert_eq!(info.ext("mangabaka"), Some("2409"));
    assert!(info.aliases.iter().any(|a| a == "とんがり帽子のアトリエ"));
    assert!(info.tags.iter().any(|t| t == "Fantasy"));
    // `released` is 2016-01-01 epoch-ms on this record.
    assert_eq!(
        info.started_at,
        Some(wf_core::time::Timestamp::from_millis(1_451_606_400_000))
    );
    // The poster path is bare (`posters/…`) and lands under /static/.
    assert_eq!(
        info.cover_url.as_ref().expect("cover").as_str(),
        "https://cdn.atsu.moe/static/posters/N3HO30V76uWZV9iG.jpg"
    );
}

// ---------------------------------------------------------------------------
// Content: eager pages with dimensions
// ---------------------------------------------------------------------------

#[tokio::test]
async fn content_builds_eager_cdn_pages_from_the_recorded_manifest() {
    let fetcher = fetcher_with(&["read_chapter"]);
    let engine = atsu::engine();
    let chapter = ChapterRef::new("Vvfgs", "Chapter 94");
    let body = engine
        .content(&mut ctx(&fetcher, None), &src(MANGA_ID), &chapter, None)
        .await
        .expect("content")
        .modified()
        .expect("modified");

    let ChapterBody::Pages(manifest) = body else {
        panic!("expected a page manifest");
    };
    assert!(manifest.hint.is_none(), "atsu pages are eager");
    assert_eq!(manifest.pages.len(), 30);
    let first = &manifest.pages[0];
    assert_eq!(first.index, 0);
    assert_eq!(
        first.url.as_ref().expect("page url").as_str(),
        "https://cdn.atsu.moe/static/pages/cmgzkynrz5nvxm191t8wd2zk5/Vvfgs/0.webp"
    );
    assert_eq!(first.width, Some(960));
    assert_eq!(first.height, Some(1376));
    // Indices follow the manifest's `number` field.
    assert_eq!(manifest.pages[29].index, 29);
}

// ---------------------------------------------------------------------------
// Search: the raw Typesense envelope
// ---------------------------------------------------------------------------

#[tokio::test]
async fn search_parses_the_typesense_envelope() {
    let fetcher = fetcher_with(&["ts_search"]);
    let engine = atsu::engine();
    let hits = engine
        .search(&mut ctx(&fetcher, None), &SearchQuery::new("witch hat"))
        .await
        .expect("search");

    assert_eq!(
        fetcher.requests()[0].route,
        wf_core::fetch::RouteClass::Search
    );
    assert!(!hits.is_empty());
    let main = hits
        .iter()
        .find(|h| h.source.ext_id == "2VgNt")
        .expect("main hit");
    assert_eq!(main.info.title, "Witch Hat Atelier");
    let recorded: serde_json::Value =
        serde_json::from_slice(&fixture("ts_search").body).expect("fixture json");
    let expected = recorded["hits"]
        .as_array()
        .expect("hits")
        .iter()
        .find(|h| h["document"]["id"] == "2VgNt")
        .and_then(|h| h["document"]["chapterCount"].as_u64())
        .expect("chapterCount in the fixture");
    assert_eq!(main.chapter_count, Some(u32::try_from(expected).unwrap()));
    assert_eq!(main.source.url.as_str(), "https://atsu.moe/manga/2VgNt");
    assert_eq!(main.info.author, "SHIRAHAMA Kamome");
    assert_eq!(
        main.info.cover_url.as_ref().expect("cover").as_str(),
        "https://cdn.atsu.moe/static/posters/N3HO30V76uWZV9iG.jpg"
    );
    // The engine's URL matches the recorded request shape.
    let url = fetcher.requests()[0].url.clone();
    assert!(url.as_str().starts_with(
        "https://atsu.moe/collections/manga/documents/search?q=witch+hat&query_by=title"
    ));
}

// ---------------------------------------------------------------------------
// Browse: popular and recently updated
// ---------------------------------------------------------------------------

#[tokio::test]
async fn browse_popular_and_latest() {
    let engine = atsu::engine();

    // Popular (single page).
    let fetcher = fetcher_with(&["popular"]);
    let hits = engine
        .browse(&mut ctx(&fetcher, None), "popular", 1)
        .await
        .expect("popular");
    assert!(!hits.is_empty());
    assert_eq!(
        fetcher.requests()[0].url.as_str(),
        "https://atsu.moe/api/search/popular"
    );
    let first = &hits[0];
    assert_eq!(first.info.title, "Witch Hat Atelier");
    assert_eq!(first.source.ext_id, "2VgNt");
    assert!(first.info.cover_url.as_ref().is_some_and(|u| {
        u.as_str()
            .starts_with("https://cdn.atsu.moe/static/posters/")
    }));

    // Page 2 is answered without a request (the endpoint does not page).
    let hits = engine
        .browse(&mut ctx(&fetcher, None), "popular", 2)
        .await
        .expect("popular page 2");
    assert!(hits.is_empty());
    assert_eq!(fetcher.request_count(), 1);

    // Latest pages by offset.
    let url = {
        let probe = FixtureFetcher::new();
        let mut cx = ctx(&probe, None);
        let _ = engine.browse(&mut cx, "latest", 3).await;
        probe.requests()[0].url.clone()
    };
    assert_eq!(
        url.as_str(),
        "https://atsu.moe/api/home2/recentlyUpdated?offset=24&limit=12"
    );
    let fetcher = FixtureFetcher::new().with(
        url.as_str(),
        200,
        &[("content-type", "application/json")],
        fixture("recent").body,
    );
    let hits = engine
        .browse(&mut ctx(&fetcher, None), "latest", 3)
        .await
        .expect("latest");
    assert!(!hits.is_empty());
    assert!(
        hits[0].updated_at.is_some(),
        "recentlyUpdated carries updatedAt"
    );

    // Unknown browse lists are rejected without a request.
    let fetcher = FixtureFetcher::new();
    assert!(
        engine
            .browse(&mut ctx(&fetcher, None), "trending", 1)
            .await
            .is_err()
    );
    assert_eq!(fetcher.request_count(), 0);
}

/// The engine's full-list sort key, re-derived independently.
fn full_sort_key(
    chapter: &ChapterRef,
) -> (
    Option<u64>,
    Option<String>,
    Option<wf_core::time::Timestamp>,
    String,
) {
    (
        chapter
            .extras
            .get("index")
            .and_then(serde_json::Value::as_u64),
        chapter
            .extras
            .get("source")
            .and_then(serde_json::Value::as_str)
            .map(ToOwned::to_owned),
        chapter.published_at,
        chapter.key.clone(),
    )
}
