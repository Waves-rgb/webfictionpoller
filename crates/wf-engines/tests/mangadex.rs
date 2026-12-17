//! `MangaDex` engine tests.
//!
//! Offline tests drive the engine through a [`FixtureFetcher`] against
//! responses recorded live (see `record_fixtures` below — dev-only, opt-in via
//! `WFP_RECORD=1`, never run in CI). They assert both on what the engine
//! parsed and on what it requested (URLs, validators, cache mode).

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
use wf_engines::mangadex;

/// Witch Hat Atelier — the cross-check title used by the whole breakdown
/// (`docs/breakdown/06`). `MangaDex` UUID, resolved via the search endpoint.
const MANGA_ID: &str = "67e7453b-9ee5-4ae5-9316-215b03e4a71d";

fn options(value: Option<serde_json::Value>) -> std::sync::Arc<EngineOptions> {
    value.map_or_else(EngineOptions::empty, EngineOptions::new)
}

/// A `Ctx` over the fixture fetcher. The cancellation token is minted through
/// the public `FetchRequest` constructor because `tokio_util` is not (and must
/// not become) a direct dependency of this crate's tests.
fn ctx(fetcher: &FixtureFetcher, opts: Option<serde_json::Value>) -> Ctx<'_> {
    Ctx {
        fetcher,
        creds: None,
        options: options(opts),
        deadline: Instant::now() + Duration::from_secs(30),
        token: wf_core::fetch::FetchRequest::get("https://fixture.invalid/").token,
        provider: providers::MANGADEX,
    }
}

fn src(id: &str) -> SourceRef {
    SourceRef::new(
        providers::MANGADEX,
        id,
        Url::parse(&format!("https://mangadex.org/title/{id}")).unwrap(),
    )
}

fn fixture(name: &str) -> wf_engine::testing::Fixture {
    load_fixture(&record::dir("mangadex"), name).expect("fixture loads")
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

/// The exact headers the engine sets, read back from a logged request, plus
/// the `Accept` header the fetch pipeline derives from `Accept::Json`.
fn engine_headers() -> Vec<(String, String)> {
    let fetcher = FixtureFetcher::new();
    let mut cx = ctx(&fetcher, None);
    let _ = futures_block(mangadex::engine().search(&mut cx, &SearchQuery::new("x")));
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

/// Records today's real `MangaDex` responses as fixtures. Etiquette: anonymous
/// GET only, ≤ 8 requests per host, ≥ 2 s apart, hard stop on 403/429.
#[test]
#[ignore = "records live fixtures; run with WFP_RECORD=1"]
fn record_fixtures() {
    if !record::enabled() {
        return;
    }
    let engine = mangadex::engine();
    let mut recorder = record::Recorder::new();
    let dir = record::dir("mangadex");
    let headers = engine_headers();
    let pairs = header_pairs(&headers);

    // 1. Search first: resolve the MangaDex UUID of the cross-check title.
    let search_url = probed_url(|cx| {
        let _ = futures_block(engine.search(cx, &SearchQuery::new("witch hat atelier")));
    });
    let search = recorder
        .fetch(search_url.as_str(), &pairs)
        .expect("search fetch");
    assert_eq!(search.status, 200, "search status {}", search.status);
    search.save(&dir, "search").expect("save search");
    let found: serde_json::Value = serde_json::from_slice(&search.body).expect("search json");
    // The API often leaves `title` as the original-language name only, with
    // the English name among the alt titles — match on both.
    let named_witch_hat = |m: &serde_json::Value| {
        let matches = |o: &serde_json::Map<String, serde_json::Value>| {
            o.values().any(|v| {
                v.as_str()
                    .is_some_and(|s| s.eq_ignore_ascii_case("witch hat atelier"))
            })
        };
        ["title", "altTitles"].iter().any(|k| {
            let v = &m["attributes"][k];
            v.as_object().is_some_and(&matches)
                || v.as_array()
                    .is_some_and(|a| a.iter().any(|t| t.as_object().is_some_and(&matches)))
        })
    };
    let id = found["data"]
        .as_array()
        .expect("search data")
        .iter()
        .find(|m| named_witch_hat(m))
        .and_then(|m| m["id"].as_str())
        .unwrap_or_else(|| {
            for m in found["data"].as_array().unwrap_or(&Vec::new()) {
                eprintln!(
                    "search hit: id={} title={}",
                    m["id"], m["attributes"]["title"]
                );
            }
            panic!("Witch Hat Atelier found by title search");
        })
        .to_string();
    assert_eq!(id, MANGA_ID, "search resolved the expected UUID");

    let work = src(&id);

    // 2. The tail poll feed.
    let tail_url = probed_url(|cx| {
        let _ = futures_block(engine.list(cx, &work, ListMode::Tail, None));
    });
    let tail = recorder
        .fetch(tail_url.as_str(), &pairs)
        .expect("tail fetch");
    assert_eq!(tail.status, 200, "tail feed status {}", tail.status);
    let tail_json: serde_json::Value = serde_json::from_slice(&tail.body).expect("tail json");
    assert_eq!(tail_json["result"], "ok", "tail feed result ok");
    tail.save(&dir, "feed_tail").expect("save tail feed");

    // 3. Work metadata: probed by running the listing with the feed present
    //    (the engine then fails on the missing detail route and logs its URL).
    let probe = fetcher_with(&["feed_tail"]);
    let mut cx = ctx(&probe, None);
    let _ = futures_block(engine.list(&mut cx, &work, ListMode::Tail, None));
    let detail_url = probe.requests()[1].url.clone();
    drop(cx);
    let detail = recorder
        .fetch(detail_url.as_str(), &pairs)
        .expect("manga detail fetch");
    assert_eq!(detail.status, 200, "manga detail status {}", detail.status);
    detail.save(&dir, "manga").expect("save manga detail");

    // 4. The cover listing: same trick with feed + detail present.
    let probe = fetcher_with(&["feed_tail", "manga"]);
    let mut cx = ctx(&probe, None);
    let _ = futures_block(engine.list(&mut cx, &work, ListMode::Tail, None));
    let cover_url = probe.requests()[2].url.clone();
    drop(cx);
    let cover = recorder
        .fetch(cover_url.as_str(), &pairs)
        .expect("cover fetch");
    assert_eq!(cover.status, 200, "cover status {}", cover.status);
    cover.save(&dir, "cover").expect("save cover");

    // 5. The full feed (page 0; this title fits in one 500-chapter page).
    let full_url = probed_url(|cx| {
        let _ = futures_block(engine.list(cx, &work, ListMode::Full, None));
    });
    let full = recorder
        .fetch(full_url.as_str(), &pairs)
        .expect("full feed fetch");
    assert_eq!(full.status, 200, "full feed status {}", full.status);
    let full_json: serde_json::Value = serde_json::from_slice(&full.body).expect("full feed json");
    assert_eq!(full_json["result"], "ok", "full feed result ok");
    full.save(&dir, "feed_full").expect("save full feed");

    // 6. One at-home server payload for a hosted chapter. Every English
    //    chapter of this title is a licensed link-out today (the recorded
    //    tail feed is empty and the full feed is all-external), so look one
    //    up without a language filter — any hosted chapter exercises the
    //    at-home shape.
    let find_hosted_url = {
        let mut url = Url::parse(&format!("https://api.mangadex.org/manga/{id}/feed")).unwrap();
        for (k, v) in [
            ("limit", "500"),
            ("order[readableAt]", "desc"),
            ("includeExternalUrl", "0"),
            ("includeFutureUpdates", "0"),
            ("contentRating[]", "safe"),
            ("contentRating[]", "suggestive"),
            ("contentRating[]", "erotica"),
        ] {
            url.query_pairs_mut().append_pair(k, v);
        }
        url
    };
    let hosted_feed = recorder
        .fetch(find_hosted_url.as_str(), &pairs)
        .expect("hosted feed fetch");
    assert_eq!(
        hosted_feed.status, 200,
        "hosted feed status {}",
        hosted_feed.status
    );
    let hosted_json: serde_json::Value =
        serde_json::from_slice(&hosted_feed.body).expect("hosted feed json");
    let chapter_id = hosted_json["data"]
        .as_array()
        .filter(|rows| !rows.is_empty())
        .expect("a hosted chapter exists for this title (any language)")
        .iter()
        .filter(|c| {
            c["attributes"]["externalUrl"].is_null()
                && c["attributes"]["pages"].as_u64().unwrap_or(0) > 0
        })
        .max_by_key(|c| {
            c["attributes"]["readableAt"]
                .as_str()
                .unwrap_or_default()
                .to_string()
        })
        .and_then(|c| c["id"].as_str())
        .expect("a hosted chapter with pages")
        .to_string();
    let at_home_url = probed_url(|cx| {
        let chapter = ChapterRef::new(chapter_id.clone(), "");
        let hint = serde_json::json!({ "chapter_id": chapter_id });
        let _ = futures_block(engine.resolve_pages(cx, &work, &chapter, &hint));
    });
    let at_home = recorder
        .fetch(at_home_url.as_str(), &pairs)
        .expect("at-home fetch");
    assert_eq!(at_home.status, 200, "at-home status {}", at_home.status);
    let at_home_json: serde_json::Value =
        serde_json::from_slice(&at_home.body).expect("at-home json");
    assert_eq!(at_home_json["result"], "ok", "at-home result ok");
    assert!(
        at_home_json["baseUrl"]
            .as_str()
            .is_some_and(|b| !b.is_empty()),
        "at-home baseUrl present"
    );
    at_home.save(&dir, "athome").expect("save at-home");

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
    let engine = mangadex::engine();
    let base = |s: &str| Url::parse(s).unwrap();

    // /manga/{uuid}, with and without slug.
    let parsed = engine
        .parse_url(&base(
            "https://mangadex.org/manga/67e7453b-9ee5-4ae5-9316-215b03e4a71d",
        ))
        .expect("/manga/{uuid} parses");
    assert_eq!(parsed.provider, providers::MANGADEX);
    assert_eq!(parsed.ext_id, MANGA_ID);
    assert_eq!(
        parsed.url.as_str(),
        "https://mangadex.org/title/67e7453b-9ee5-4ae5-9316-215b03e4a71d"
    );

    let parsed = engine
        .parse_url(&base(&format!(
            "https://mangadex.org/manga/{MANGA_ID}/witch-hat-atelier?a=b"
        )))
        .expect("/manga/{uuid}/{slug} parses");
    assert_eq!(parsed.ext_id, MANGA_ID);
    assert_eq!(
        parsed.url.as_str(),
        &format!("https://mangadex.org/title/{MANGA_ID}")
    );

    // /title/{uuid} legacy forms.
    let parsed = engine
        .parse_url(&base(&format!("https://mangadex.org/title/{MANGA_ID}")))
        .expect("/title/{uuid} parses");
    assert_eq!(parsed.ext_id, MANGA_ID);
    let parsed = engine
        .parse_url(&base(&format!(
            "https://www.mangadex.org/title/{MANGA_ID}/some-slug"
        )))
        .expect("www + slug parses");
    assert_eq!(parsed.ext_id, MANGA_ID);

    // Foreign hosts rejected.
    assert!(
        engine
            .parse_url(&base("https://atsu.moe/manga/2VgNt"))
            .is_none()
    );
    assert!(
        engine
            .parse_url(&base("https://royalroad.com/fiction/1"))
            .is_none()
    );

    // A chapter URL names no work; the image host carries no /manga|/title path.
    assert!(
        engine
            .parse_url(&base(&format!("https://mangadex.org/chapter/{MANGA_ID}")))
            .is_none()
    );
    assert!(
        engine
            .parse_url(&base("https://uploads.mangadex.org/covers/x/y.jpg"))
            .is_none()
    );
    // Trailing garbage without an id.
    assert!(
        engine
            .parse_url(&base("https://mangadex.org/title/"))
            .is_none()
    );
}

#[test]
fn chapter_key_forms() {
    let engine = mangadex::engine();
    let base = |s: &str| Url::parse(s).unwrap();

    assert_eq!(
        engine
            .chapter_key(&base(
                "https://mangadex.org/chapter/73290899-0070-410d-9cbc-fd5ff79a5ad2"
            ))
            .expect("chapter key"),
        "73290899-0070-410d-9cbc-fd5ff79a5ad2"
    );
    assert_eq!(
        engine
            .chapter_key(&base(
                "https://mangadex.org/chapter/73290899-0070-410d-9cbc-fd5ff79a5ad2/1"
            ))
            .expect("chapter key with page"),
        "73290899-0070-410d-9cbc-fd5ff79a5ad2"
    );
    assert!(
        engine
            .chapter_key(&base("https://mangadex.org/chapter/"))
            .is_none()
    );
    assert!(
        engine
            .chapter_key(&base(&format!("https://mangadex.org/title/{MANGA_ID}")))
            .is_none()
    );
    assert!(
        engine
            .chapter_key(&base("https://atsu.moe/read/2VgNt/Vvfgs"))
            .is_none()
    );
}

#[test]
fn registry_resolves_by_url() {
    let mut registry = wf_engine::Registry::empty();
    registry.register(mangadex::engine());
    let (engine, src) = registry
        .by_url(&Url::parse(&format!("https://mangadex.org/title/{MANGA_ID}/slug")).unwrap())
        .expect("registry matches");
    assert_eq!(engine.descriptor().provider, providers::MANGADEX);
    assert_eq!(src.ext_id, MANGA_ID);
    let (_, key) = registry
        .chapter_key(&Url::parse("https://mangadex.org/chapter/abc-uuid").unwrap())
        .expect("chapter key");
    assert_eq!(key, "abc-uuid");
    assert_eq!(registry.ids().count(), 1);
}

// ---------------------------------------------------------------------------
// Descriptor
// ---------------------------------------------------------------------------

#[test]
fn descriptor_and_capabilities() {
    let engine = mangadex::engine();
    let desc = engine.descriptor();
    assert_eq!(desc.provider, providers::MANGADEX);
    assert_eq!(desc.display_name, "MangaDex");
    assert_eq!(desc.homepage.as_str(), "https://mangadex.org/");
    assert_eq!(desc.kind, wf_core::kinds::Kind::Comic);
    let caps = desc.capabilities;
    assert!(caps.list && caps.content && caps.pages && caps.search && caps.browse);
    // Politeness: 2 rps, 4 concurrent; cadence target 1 hour.
    assert!((desc.rate.requests_per_second - 2.0).abs() < f64::EPSILON);
    assert_eq!(desc.rate.max_concurrent, 4);
    assert_eq!(desc.cadence.target, Duration::from_mins(60));
}

// ---------------------------------------------------------------------------
// Listing: the recorded tail poll
// ---------------------------------------------------------------------------

/// Today's reality for this title: every English chapter is a licensed
/// link-out, so the `includeExternalUrl=0` tail poll is legitimately empty.
#[tokio::test]
async fn list_tail_on_recorded_feed_is_empty_but_body_hashed() {
    let fetcher = fetcher_with(&["feed_tail", "manga", "cover"]);
    let engine = mangadex::engine();
    let first = engine
        .list(
            &mut ctx(&fetcher, None),
            &src(MANGA_ID),
            ListMode::Tail,
            None,
        )
        .await
        .expect("first tail poll")
        .modified()
        .expect("first poll modified");
    assert!(first.chapters.is_empty());
    assert_eq!(first.window, wf_engine::Window::Tail);
    assert!(!first.state.complete);
    assert_eq!(first.state.newest_key, None);
    assert!(
        first
            .state
            .validators
            .as_ref()
            .is_none_or(wf_core::fetch::Validators::is_empty),
        "the API never offers validators"
    );
    // The poll hashed the feed body.
    let recorded = fixture("feed_tail");
    assert_eq!(
        first.state.body_hash.as_deref(),
        Some(wf_engine::client::body_hash(&recorded.body).as_str())
    );
    // Metadata was fetched (3 requests: feed, detail, cover).
    assert_eq!(fetcher.request_count(), 3);
    // Info came from the detail + cover fixtures.
    assert_eq!(first.info.title, "Witch Hat Atelier");

    // A second poll with the persisted state short-circuits on the identical
    // body: no parse, no metadata requests.
    let prev = first.state.clone();
    let second = engine
        .list(
            &mut ctx(&fetcher, None),
            &src(MANGA_ID),
            ListMode::Tail,
            Some(&prev),
        )
        .await
        .expect("second tail poll");
    assert!(second.is_not_modified(), "identical body is NotModified");
    assert_eq!(fetcher.request_count(), 4, "only the feed was re-requested");
}

#[tokio::test]
async fn tail_poll_uses_revalidate_feed_route_and_no_validators() {
    let fetcher = fetcher_with(&["feed_tail", "manga", "cover"]);
    let engine = mangadex::engine();
    let _ = engine
        .list(
            &mut ctx(&fetcher, None),
            &src(MANGA_ID),
            ListMode::Tail,
            None,
        )
        .await
        .expect("poll");
    let feed = fetcher
        .request_to("https://api.mangadex.org/manga/")
        .expect("feed request");
    // Listing requests always revalidate (the API never returns validators,
    // so the 304 path cannot fire; the body hash is the change signal).
    assert_eq!(feed.cache, CacheMode::Revalidate);
    assert_eq!(feed.route, wf_core::fetch::RouteClass::Feed);
    assert!(
        feed.validators
            .as_ref()
            .is_none_or(wf_core::fetch::Validators::is_empty),
        "no validators sent (the API has none)"
    );
    // The engine identified itself.
    let ua = feed.headers.get("user-agent").expect("user agent sent");
    assert!(ua.to_str().unwrap().contains("webfictionpoller"));
}

/// A crafted newest-first feed exercises tail parsing: hosted chapters map
/// with keys, titles, numbers, dates and page counts; licensed link-outs are
/// kept and flagged; future-scheduled chapters are excluded; output is oldest
/// first.
#[tokio::test]
async fn list_tail_reverses_newest_first_and_flags_linkouts() {
    let engine = mangadex::engine();
    let tail_url = {
        let probe = FixtureFetcher::new();
        let mut cx = ctx(&probe, None);
        let _ = engine
            .list(&mut cx, &src(MANGA_ID), ListMode::Tail, None)
            .await;
        probe.requests()[0].url.clone()
    };
    let body = r#"{"result":"ok","response":"collection","data":[
            {"id":"ch-future","type":"chapter","attributes":{"volume":null,"chapter":"12","title":"Not Yet","translatedLanguage":"en","externalUrl":null,"publishAt":"2098-01-01T00:00:00+00:00","readableAt":"2099-01-01T00:00:00+00:00","pages":18},"relationships":[]},
            {"id":"ch-external","type":"chapter","attributes":{"volume":"2","chapter":"11","title":null,"translatedLanguage":"en","externalUrl":"https://kmanga.kodansha.com/title/10065/episode/1","publishAt":"2026-01-06T00:00:00+00:00","readableAt":"2026-01-06T00:00:00+00:00","pages":0},"relationships":[{"id":"g1","type":"scanlation_group","attributes":{"name":"Kodansha"}}]},
            {"id":"ch-hosted","type":"chapter","attributes":{"volume":"1","chapter":"10.5","title":"Extra","translatedLanguage":"en","externalUrl":null,"publishAt":"2026-01-05T00:00:00+00:00","readableAt":"2026-01-05T00:00:00+00:00","pages":18},"relationships":[]}
        ],"limit":5,"offset":0,"total":3}"#.to_string();
    let fetcher = FixtureFetcher::new()
        .with(
            tail_url.as_str(),
            200,
            &[("content-type", "application/json")],
            body,
        )
        .with_fixture(fixture("manga"))
        .with_fixture(fixture("cover"));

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

    // Oldest first; the future chapter is gone.
    let keys: Vec<&str> = list.chapters.iter().map(|c| c.key.as_str()).collect();
    assert_eq!(keys, ["ch-hosted", "ch-external"]);

    let hosted = &list.chapters[0];
    assert_eq!(hosted.title, "Extra");
    assert_eq!(hosted.number, Some(10.5));
    assert_eq!(hosted.volume.as_deref(), Some("1"));
    assert_eq!(hosted.pages, Some(18));
    assert_eq!(
        hosted.url.as_ref().expect("url").as_str(),
        "https://mangadex.org/chapter/ch-hosted"
    );
    assert_eq!(
        hosted.published_at,
        Some(wf_core::time::Timestamp::parse_rfc3339("2026-01-05T00:00:00+00:00").unwrap())
    );

    let external = &list.chapters[1];
    // The link-out chapter fell back to "Ch. {n}", kept with page count 0 and
    // the publisher link, flagged in extras.
    assert_eq!(external.title, "Ch. 11");
    assert_eq!(external.pages, Some(0));
    assert_eq!(
        external.url.as_ref().expect("url").as_str(),
        "https://kmanga.kodansha.com/title/10065/episode/1"
    );
    assert_eq!(
        external.extras.get("external_url"),
        Some(&serde_json::Value::Bool(true))
    );
    assert_eq!(
        external.extras.get("group"),
        Some(&serde_json::Value::String("Kodansha".into()))
    );
    assert_eq!(
        external.extras.get("language"),
        Some(&serde_json::Value::String("en".into()))
    );

    assert_eq!(list.state.newest_key.as_deref(), Some("ch-external"));
    assert_eq!(list.window, wf_engine::Window::Tail);
}

// ---------------------------------------------------------------------------
// Listing: the recorded full feed
// ---------------------------------------------------------------------------

#[tokio::test]
async fn list_full_keeps_licensed_linkouts_oldest_first() {
    let fetcher = fetcher_with(&["feed_full", "manga", "cover"]);
    let engine = mangadex::engine();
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
    // All 8 recorded chapters kept, oldest first.
    assert_eq!(list.chapters.len(), 8);
    assert_eq!(
        list.chapters[0].key, "24740e48-4222-48fb-a218-719b5940a737",
        "chapter 1 (2023) first"
    );
    assert_eq!(
        list.chapters[7].key, "73290899-0070-410d-9cbc-fd5ff79a5ad2",
        "chapter 92.1 (2026-08) last"
    );
    assert_eq!(
        list.state.newest_key.as_deref(),
        Some(list.chapters[7].key.as_str())
    );

    // Every recorded chapter of this title is a licensed link-out today.
    for chapter in &list.chapters {
        assert_eq!(chapter.pages, Some(0));
        assert_eq!(
            chapter.extras.get("external_url"),
            Some(&serde_json::Value::Bool(true))
        );
        let url = chapter.url.as_ref().expect("external url kept");
        assert!(
            url.as_str().starts_with("https://kodansha.us/")
                || url.as_str().starts_with("https://kmanga.kodansha.com/")
        );
    }

    // Full listing requests carry the keep-external filter and the group
    // include, paginated ascending.
    let feed = fetcher
        .request_to("https://api.mangadex.org/manga/")
        .expect("feed request");
    let query = feed.url.to_string();
    assert!(query.contains("limit=500"), "{query}");
    assert!(query.contains("order%5BreadableAt%5D=asc"), "{query}");
    assert!(query.contains("includeExternalUrl=1"), "{query}");
    assert!(query.contains("includeFutureUpdates=0"), "{query}");
    assert!(query.contains("includes%5B%5D=scanlation_group"), "{query}");
}

#[tokio::test]
async fn list_auto_full_first_then_tail_once_complete() {
    let engine = mangadex::engine();

    // No state yet: Auto resolves to a full listing.
    let fetcher = fetcher_with(&["feed_full", "manga", "cover"]);
    let list = engine
        .list(
            &mut ctx(&fetcher, None),
            &src(MANGA_ID),
            ListMode::Auto,
            None,
        )
        .await
        .expect("auto poll")
        .modified()
        .expect("modified");
    assert_eq!(list.window, wf_engine::Window::Full);

    // With a complete state: Auto resolves to the tail poll.
    let fetcher = fetcher_with(&["feed_tail", "manga", "cover"]);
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
        .expect("auto poll")
        .modified()
        .expect("modified");
    assert_eq!(list.window, wf_engine::Window::Tail);
}

// ---------------------------------------------------------------------------
// Metadata: ext_ids, cover URL, tags
// ---------------------------------------------------------------------------

#[tokio::test]
async fn metadata_maps_links_into_ext_ids_and_builds_cover_url() {
    let fetcher = fetcher_with(&["feed_tail", "manga", "cover"]);
    let engine = mangadex::engine();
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
    assert_eq!(info.author, "Shirahama Kamome");
    assert_eq!(info.kind, wf_core::kinds::Kind::Comic);
    assert_eq!(info.status, PublishStatus::Ongoing);
    assert!(info.aliases.iter().any(|a| a == "とんがり帽子のアトリエ"));
    assert!(info.tags.iter().any(|t| t == "Award Winning"));
    assert_eq!(info.ext("anilist"), Some("98263"));
    assert_eq!(info.ext("mal"), Some("100035"));
    assert_eq!(info.ext("kitsu"), Some("38865"));
    assert_eq!(info.ext("manga_updates"), Some("c8mp52y"));
    assert_eq!(info.ext("comick"), None, "the `ap` slug is not an ext id");
    assert_eq!(
        info.extras.get("year"),
        Some(&serde_json::Value::from(2016))
    );
    assert_eq!(
        info.started_at,
        Some(wf_core::time::Timestamp::parse_rfc3339("2016-01-01T00:00:00Z").unwrap())
    );

    // The suffix is appended to the FULL file name, extension included.
    assert_eq!(
        info.cover_url.as_ref().expect("cover").as_str(),
        &format!(
            "https://uploads.mangadex.org/covers/{MANGA_ID}/9d028320-90aa-4095-bc0e-611178e954a3.jpg.512.jpg"
        )
    );
}

// ---------------------------------------------------------------------------
// Content: hint-based lazy pages
// ---------------------------------------------------------------------------

#[tokio::test]
async fn content_emits_a_lazy_hint_and_never_fetches() {
    let fetcher = FixtureFetcher::new();
    let engine = mangadex::engine();
    let mut chapter = ChapterRef::new("20e89065-3e0a-4d21-a826-2fbbd6a86e07", "Chapter 5");
    let body = engine
        .content(&mut ctx(&fetcher, None), &src(MANGA_ID), &chapter, None)
        .await
        .expect("content")
        .modified()
        .expect("modified");

    match body {
        ChapterBody::Pages(manifest) => {
            assert!(manifest.pages.is_empty(), "no eager page URLs");
            assert_eq!(
                manifest.hint.as_ref().expect("hint")["chapter_id"],
                "20e89065-3e0a-4d21-a826-2fbbd6a86e07"
            );
        }
        other => panic!("expected a page manifest, got {other:?}"),
    }
    assert_eq!(fetcher.request_count(), 0, "content makes no requests");

    // Link-out chapters are undownloadable.
    chapter
        .extras
        .insert("external_url".to_string(), serde_json::Value::Bool(true));
    let body = engine
        .content(&mut ctx(&fetcher, None), &src(MANGA_ID), &chapter, None)
        .await
        .expect("content")
        .modified()
        .expect("modified");
    assert!(matches!(body, ChapterBody::Unavailable { .. }));
    assert_eq!(fetcher.request_count(), 0);
}

#[tokio::test]
async fn resolve_pages_builds_at_home_urls_from_the_recorded_body() {
    let fetcher = fetcher_with(&["athome"]);
    let engine = mangadex::engine();
    let chapter = ChapterRef::new("20e89065-3e0a-4d21-a826-2fbbd6a86e07", "Chapter 5");
    let hint = serde_json::json!({ "chapter_id": chapter.key });
    let manifest = engine
        .resolve_pages(&mut ctx(&fetcher, None), &src(MANGA_ID), &chapter, &hint)
        .await
        .expect("pages resolve");

    // The recorded at-home payload lists 25 pages on this node.
    assert_eq!(manifest.pages.len(), 25);
    assert_eq!(manifest.hint, None);
    for (i, page) in manifest.pages.iter().enumerate() {
        assert_eq!(page.index, u32::try_from(i).unwrap());
        let url = page.url.as_ref().expect("page url").as_str();
        assert_eq!(
            url,
            &format!(
                "https://cmdxd98sb0x3yprd.mangadex.network/data/0d32605b67924c03f1795f1aeacc1a96/{}",
                at_home_file(i)
            )
        );
    }
    // The hint wins over the chapter key.
    let manifest = engine
        .resolve_pages(
            &mut ctx(&fetcher, None),
            &src(MANGA_ID),
            &ChapterRef::new("ignored", ""),
            &serde_json::json!({ "chapter_id": "20e89065-3e0a-4d21-a826-2fbbd6a86e07" }),
        )
        .await
        .expect("pages resolve");
    assert_eq!(manifest.pages.len(), 25);
}

/// The i-th file name recorded in the at-home fixture.
fn at_home_file(i: usize) -> String {
    let recorded = fixture("athome");
    let json: serde_json::Value = serde_json::from_slice(&recorded.body).unwrap();
    json["chapter"]["data"][i]
        .as_str()
        .expect("file name")
        .to_string()
}

// ---------------------------------------------------------------------------
// Search and browse
// ---------------------------------------------------------------------------

#[tokio::test]
async fn search_parses_recorded_results() {
    let fetcher = fetcher_with(&["search"]);
    let engine = mangadex::engine();
    let hits = engine
        .search(
            &mut ctx(&fetcher, None),
            &SearchQuery::new("witch hat atelier"),
        )
        .await
        .expect("search");

    assert_eq!(
        fetcher.requests()[0].route,
        wf_core::fetch::RouteClass::Search
    );
    assert_eq!(hits.len(), 2);
    let main = hits
        .iter()
        .find(|h| h.source.ext_id == MANGA_ID)
        .expect("main series hit");
    assert_eq!(main.info.title, "Witch Hat Atelier");
    assert_eq!(main.info.status, PublishStatus::Ongoing);
    assert_eq!(
        main.source.url.as_str(),
        &format!("https://mangadex.org/title/{MANGA_ID}")
    );
    assert_eq!(main.info.ext("anilist"), Some("98263"));
    assert_eq!(
        main.info.cover_url.as_ref().expect("cover").as_str(),
        &format!(
            "https://uploads.mangadex.org/covers/{MANGA_ID}/a9feeb2a-4b34-4a52-93fb-ab948e743503.jpg.512.jpg"
        )
    );
    let spinoff = hits
        .iter()
        .find(|h| h.source.ext_id == "77566ea5-33a0-43e2-ba5b-ff7af8c397c9")
        .expect("spinoff hit");
    assert_eq!(spinoff.info.status, PublishStatus::Hiatus);
    // The spinoff's English name also comes from its alt titles.
    assert_eq!(spinoff.info.title, "Witch Hat Atelier Kitchen");
}

#[tokio::test]
async fn search_url_carries_title_limit_ratings_and_cover_include() {
    let engine = mangadex::engine();
    let mut query = SearchQuery::new("witch hat atelier");
    query.limit = 12;
    // The engine's exact search URL for this query.
    let url = {
        let probe = FixtureFetcher::new();
        let mut cx = ctx(&probe, None);
        let _ = engine.search(&mut cx, &query).await;
        probe.requests()[0].url.clone()
    };
    assert!(url.as_str().contains("title=witch+hat+atelier"), "{url}");
    assert!(url.as_str().contains("limit=12"), "{url}");
    assert!(url.as_str().contains("hasAvailableChapters=true"), "{url}");
    assert!(url.as_str().contains("includes%5B%5D=cover_art"), "{url}");
    assert!(url.as_str().contains("contentRating%5B%5D=safe"), "{url}");

    // The recorded search body parses for the exact URL the engine builds.
    let fetcher = FixtureFetcher::new().with(
        url.as_str(),
        200,
        &[("content-type", "application/json")],
        fixture("search").body,
    );
    let hits = engine
        .search(&mut ctx(&fetcher, None), &query)
        .await
        .expect("search");
    assert_eq!(hits.len(), 2);

    // An empty query is answered without a request.
    let fetcher = FixtureFetcher::new();
    let hits = engine
        .search(&mut ctx(&fetcher, None), &SearchQuery::new("  "))
        .await
        .expect("empty search");
    assert!(hits.is_empty());
    assert_eq!(fetcher.request_count(), 0);
}

#[tokio::test]
async fn browse_builds_order_urls_and_parses() {
    let engine = mangadex::engine();

    for (list, order) in [
        ("popular", "order%5BfollowedCount%5D=desc"),
        ("latest", "order%5BupdatedAt%5D=desc"),
        ("rating", "order%5Brating%5D=desc"),
    ] {
        // The engine's exact browse URL for this list.
        let url = {
            let probe = FixtureFetcher::new();
            let mut cx = ctx(&probe, None);
            let _ = engine.browse(&mut cx, list, 1).await;
            probe.requests()[0].url.clone()
        };
        assert!(url.as_str().contains(order), "{list}: {url}");
        assert!(url.as_str().contains("offset=0"), "{list}: {url}");
        // The search fixture is the same JSON:API collection shape.
        let fetcher = FixtureFetcher::new().with(
            url.as_str(),
            200,
            &[("content-type", "application/json")],
            fixture("search").body,
        );
        let hits = engine
            .browse(&mut ctx(&fetcher, None), list, 1)
            .await
            .expect("browse");
        assert_eq!(hits.len(), 2, "{list}");
    }

    // Page 2 offsets by the page size.
    let url = {
        let probe = FixtureFetcher::new();
        let mut cx = ctx(&probe, None);
        let _ = engine.browse(&mut cx, "popular", 2).await;
        probe.requests()[0].url.clone()
    };
    assert!(url.as_str().contains("offset=25"), "{url}");

    // Unknown browse lists are rejected without a request.
    let fetcher = FixtureFetcher::new();
    assert!(
        engine
            .browse(&mut ctx(&fetcher, None), "hentai", 1)
            .await
            .is_err()
    );
    assert_eq!(fetcher.request_count(), 0);
}

// ---------------------------------------------------------------------------
// Options: languages and content ratings
// ---------------------------------------------------------------------------

#[tokio::test]
async fn options_drive_languages_and_content_ratings() {
    let engine = mangadex::engine();

    // Defaults: English, safe+suggestive+erotica, never pornographic.
    let probe = FixtureFetcher::new();
    let mut cx = ctx(&probe, None);
    let _ = engine
        .list(&mut cx, &src(MANGA_ID), ListMode::Tail, None)
        .await;
    let url = probe.requests()[0].url.clone();
    let pairs: Vec<(String, String)> = url
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    assert!(pairs.contains(&("translatedLanguage[]".to_string(), "en".to_string())));
    assert!(pairs.contains(&("contentRating[]".to_string(), "safe".to_string())));
    assert!(pairs.contains(&("contentRating[]".to_string(), "suggestive".to_string())));
    assert!(pairs.contains(&("contentRating[]".to_string(), "erotica".to_string())));
    assert!(
        !pairs.iter().any(|(_, v)| v == "pornographic"),
        "pornographic must be opt-in only"
    );

    // User options override both.
    let opts = serde_json::json!({
        "translated_languages": ["pt-br", "en"],
        "content_ratings": ["safe", "pornographic"],
    });
    let probe = FixtureFetcher::new();
    let mut cx = ctx(&probe, Some(opts));
    let _ = engine
        .list(&mut cx, &src(MANGA_ID), ListMode::Tail, None)
        .await;
    let url = probe.requests()[0].url.clone();
    let pairs: Vec<(String, String)> = url
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    assert!(pairs.contains(&("translatedLanguage[]".to_string(), "pt-br".to_string())));
    assert!(pairs.contains(&("contentRating[]".to_string(), "pornographic".to_string())));
    assert!(!pairs.contains(&("contentRating[]".to_string(), "erotica".to_string())));
}

/// A version of the options test that actually passes options through the
/// context (the probe above captures default URLs; this one injects them).
#[tokio::test]
async fn options_are_sent_by_the_engine() {
    let engine = mangadex::engine();
    let opts = serde_json::json!({
        "translated_languages": ["ja"],
        "content_ratings": ["safe"],
    });
    let url = {
        let fetcher = FixtureFetcher::new();
        let mut cx = ctx(&fetcher, Some(opts));
        let _ = engine
            .list(&mut cx, &src(MANGA_ID), ListMode::Tail, None)
            .await;
        fetcher.requests()[0].url.clone()
    };
    let pairs: Vec<(String, String)> = url
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    assert!(pairs.contains(&("translatedLanguage[]".to_string(), "ja".to_string())));
    assert!(pairs.contains(&("contentRating[]".to_string(), "safe".to_string())));
    assert_eq!(
        pairs.iter().filter(|(k, _)| k == "contentRating[]").count(),
        1,
        "exactly the user's rating set"
    );
}
