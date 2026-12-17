//! Metasearch service and linking tests.
//!
//! Offline only: real engines run against responses recorded live (see
//! `crates/wf-engines/fixtures/<engine>/`) or small canned bodies crafted to
//! the engines' selectors, plus a hand-rolled SQLite library. A delay-fetcher
//! wrapper makes one provider arbitrarily slow so streaming, timeouts and
//! per-provider failure reporting can be observed without the network.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::StreamExt;
use url::Url;
use wf_core::fetch::{FetchRequest, FetchResponse, FetchStats, Fetcher};
use wf_core::ids::WorkId;
use wf_core::ids::providers;
use wf_core::kinds::PublishStatus;
use wf_core::time::Timestamp;
use wf_core::{Error, Result};
use wf_engine::testing::{Fixture, FixtureFetcher, Recorded, load_fixture};
use wf_engine::{Engine, Registry, SearchQuery};
use wf_search::{
    AlternateCandidate, LinkEvidence, ProviderStatus, SearchCard, SearchConfig, SearchEvent,
    SearchRequest, SearchResults, SearchService, TrackBy,
};
use wf_store::{Kind, Store};
use wf_store::{NewSource, NewWork};

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

/// The recorded responses live in the `wf-engines` crate.
fn fixtures_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../wf-engines/fixtures")
}

fn fixture(engine: &str, name: &str) -> Fixture {
    load_fixture(&fixtures_root().join(engine), name).expect("fixture loads")
}

/// A fixture whose recorded URL is rewritten to `url` (same payload, second
/// query — the atsu search fixture was recorded for a shorter query).
fn fixture_at(mut fixture: Fixture, url: &str) -> Fixture {
    fixture.url = url.parse().expect("rewritten fixture URL");
    fixture
}

/// A [`FixtureFetcher`] that sleeps before answering requests whose URL starts
/// with one of the configured prefixes. This is what makes a provider slow or
/// hanging in the timing tests, and its request log lets tests assert who was
/// contacted.
struct TimedFetcher {
    inner: FixtureFetcher,
    delays: Vec<(&'static str, Duration)>,
}

impl TimedFetcher {
    fn new(inner: FixtureFetcher) -> Self {
        Self {
            inner,
            delays: Vec::new(),
        }
    }

    /// Delays every request to `prefix` by `delay`.
    fn delayed(mut self, prefix: &'static str, delay: Duration) -> Self {
        self.delays.push((prefix, delay));
        self
    }

    fn request_to(&self, prefix: &str) -> Option<Recorded> {
        self.inner.request_to(prefix)
    }
}

// The `Fetcher` methods are hand-desugared `#[async_trait]` signatures (the
// same rewrite the macro performs) because `async-trait` is not a dev
// dependency of this crate.
impl Fetcher for TimedFetcher {
    fn fetch<'life0, 'async_trait>(
        &'life0 self,
        req: FetchRequest,
    ) -> Pin<Box<dyn Future<Output = Result<FetchResponse>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            for (prefix, delay) in &self.delays {
                if req.url.as_str().starts_with(prefix) {
                    tokio::time::sleep(*delay).await;
                }
            }
            self.inner.fetch(req).await
        })
    }

    fn invalidate<'life0, 'life1, 'async_trait>(
        &'life0 self,
        url: &'life1 Url,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(self.inner.invalidate(url))
    }

    fn stats(&self) -> FetchStats {
        self.inner.stats()
    }
}

fn registry_with(engines: Vec<Arc<dyn Engine>>) -> Registry {
    let mut registry = Registry::empty();
    for engine in engines {
        registry.register(engine);
    }
    registry
}

async fn temp_store() -> (Store, PathBuf) {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "wf-search-test-{}-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        Timestamp::now().as_micros()
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let store = Store::open_sqlite(dir.join("wfp.db")).await.expect("store");
    store.migrate().await.expect("migrations");
    (store, dir)
}

async fn insert_work(store: &Store, work: &NewWork) -> WorkId {
    store
        .works()
        .insert(work, Timestamp::now())
        .await
        .expect("insert work")
}

fn source_for(work_id: WorkId, provider: &str, ext_id: &str, url: &str) -> NewSource {
    NewSource {
        work_id,
        provider: provider.to_string(),
        ext_id: ext_id.to_string(),
        url: url.to_string(),
        title: None,
        author: None,
        description: None,
        cover_url: String::new(),
        kind: Kind::Text,
        publish_status: PublishStatus::Unknown,
        is_primary: true,
        priority: 100,
        enabled: true,
    }
}

async fn insert_source(store: &Store, source: &NewSource) {
    store
        .sources()
        .insert(source, Timestamp::now())
        .await
        .expect("insert source");
}

fn service(
    registry: Registry,
    fetcher: Arc<TimedFetcher>,
    store: &Store,
    config: SearchConfig,
) -> SearchService {
    SearchService::with_config(registry, fetcher, store.clone(), config)
}

/// Drives a search to completion, returning `(provider, ok)` per batch in
/// arrival order plus the final merged results.
async fn run(
    service: &SearchService,
    request: SearchRequest,
) -> (Vec<(String, bool)>, SearchResults) {
    let mut batches = Vec::new();
    let mut results = None;
    let mut stream = service.search_with(&request);
    while let Some(event) = stream.next().await {
        match event {
            SearchEvent::Batch(batch) => {
                batches.push((batch.provider.to_string(), batch.outcome.is_ok()));
            }
            SearchEvent::Merged(merged) => results = Some(merged),
        }
    }
    (
        batches,
        results.expect("the stream ends with the merged results"),
    )
}

fn report_of<'a>(results: &'a SearchResults, provider: &str) -> &'a ProviderStatus {
    &results
        .providers
        .iter()
        .find(|r| r.provider == provider)
        .unwrap_or_else(|| panic!("no report for {provider}"))
        .status
}

fn card_with_badge<'a>(results: &'a SearchResults, provider: &str, ext_id: &str) -> &'a SearchCard {
    results
        .cards
        .iter()
        .find(|card| {
            card.badges
                .iter()
                .any(|b| b.provider == provider && b.ext_id == ext_id)
        })
        .unwrap_or_else(|| panic!("no card with badge {provider}:{ext_id}"))
}

fn candidate_of<'a>(
    candidates: &'a [AlternateCandidate],
    provider: &str,
    ext_id: &str,
) -> &'a AlternateCandidate {
    candidates
        .iter()
        .find(|c| c.source.provider == provider && c.source.ext_id == ext_id)
        .unwrap_or_else(|| panic!("no candidate {provider}:{ext_id}"))
}

// The canned bodies below reuse the engines' own selectors and API shapes so
// the engines parse them exactly as they parse live traffic.
const SB_SEARCH_URL: &str = "https://forums.spacebattles.com/search/search?keywords=mother+of+learning&type=thread&order=relevance";
const SB_SEARCH_BODY: &str = "<html><body>\
<div class=\"contentRow\">\
<div class=\"contentRow-title\"><a href=\"/threads/mother-of-learning.56083/\">Mother of Learning</a></div>\
<div class=\"contentRow-minor\"><span class=\"username\">nobody103</span></div>\
<div class=\"contentRow-snippet\">Time-loop serial.</div>\
</div>\
</body></html>";

const ND_SEARCH_URL: &str = "https://noveldex.io/api/ai/search?q=mother+of+learning";
const ND_SEARCH_BODY: &str = "{\"query\":\"mother of learning\",\"results\":[{\"slug\":\"mother-of-learning\",\
\"title\":\"Mother of Learning\",\"type\":\"WEB_NOVEL\",\"author\":\"nobody103\",\"status\":\"ONGOING\",\
\"description\":\"A time-loop story.\",\"chapter_count\":122,\
\"url\":\"https://noveldex.io/series/novel/mother-of-learning\"}],\"total\":1}";

const ATSU_WHA_URL: &str = "https://atsu.moe/collections/manga/documents/search?q=witch+hat+atelier&query_by=title&per_page=25";

/// Royal Road, `SpaceBattles` and `NovelDex` all answering "mother of learning".
fn mol_fetcher() -> Arc<TimedFetcher> {
    Arc::new(TimedFetcher::new(
        FixtureFetcher::new()
            .with_fixture(fixture("royalroad", "search"))
            .with(
                SB_SEARCH_URL,
                200,
                &[("content-type", "text/html; charset=utf-8")],
                SB_SEARCH_BODY,
            )
            .with(
                ND_SEARCH_URL,
                200,
                &[("content-type", "application/json")],
                ND_SEARCH_BODY,
            ),
    ))
}

fn mol_registry() -> Registry {
    registry_with(vec![
        wf_engines::xenforo::spacebattles(),
        wf_engines::royalroad::engine(),
        wf_engines::noveldex::engine(),
    ])
}

/// The manga providers answering "witch hat atelier" from recorded fixtures.
fn wha_fetcher() -> Arc<TimedFetcher> {
    Arc::new(TimedFetcher::new(
        FixtureFetcher::new()
            .with_fixture(fixture("mangadex", "search"))
            .with_fixture(fixture_at(fixture("atsu", "ts_search"), ATSU_WHA_URL)),
    ))
}

fn wha_registry() -> Registry {
    registry_with(vec![
        wf_engines::mangadex::engine(),
        wf_engines::atsu::engine(),
    ])
}

// ---------------------------------------------------------------------------
// merging across providers
// ---------------------------------------------------------------------------

#[tokio::test]
async fn three_providers_merge_into_one_card_with_three_badges() {
    let (store, _dir) = temp_store().await;
    let fetcher = mol_fetcher();
    let service = service(mol_registry(), fetcher, &store, SearchConfig::default());

    let (batches, results) = run(
        &service,
        SearchRequest::new(SearchQuery::new("mother of learning")),
    )
    .await;

    // One successful batch per provider.
    let providers_run: Vec<String> = batches.iter().map(|(p, _)| p.clone()).collect();
    assert_eq!(providers_run.len(), 3);
    assert!(providers_run.contains(&"royalroad".to_string()));
    assert!(providers_run.contains(&"spacebattles".to_string()));
    assert!(providers_run.contains(&"noveldex".to_string()));
    assert!(
        batches.iter().all(|(_, ok)| *ok),
        "every provider succeeded"
    );

    // The three Mother of Learning hits merge into ONE card with three badges.
    let mol = card_with_badge(&results, "noveldex", "mother-of-learning");
    assert_eq!(mol.title, "Mother of Learning");
    assert_eq!(mol.badges.len(), 3, "one card, three source badges");
    let badge_providers: Vec<String> = mol.badges.iter().map(|b| b.provider.to_string()).collect();
    assert!(badge_providers.contains(&"royalroad".to_string()));
    assert!(badge_providers.contains(&"spacebattles".to_string()));
    let rr = card_with_badge(&results, "royalroad", "21220");
    assert_eq!(
        rr.badges.len(),
        3,
        "the Royal Road hit landed in the same card"
    );
    assert!(mol.tracked.is_none(), "nothing in the library yet");
}

#[tokio::test]
async fn mangadex_and_atsu_merge_witch_hat_atelier() {
    let (store, _dir) = temp_store().await;
    let service = service(
        wha_registry(),
        wha_fetcher(),
        &store,
        SearchConfig::default(),
    );

    let (_batches, results) = run(
        &service,
        SearchRequest::new(SearchQuery::new("witch hat atelier")),
    )
    .await;

    // The main series appears on both providers and must be one card.
    let wha = card_with_badge(&results, "atsu", "2VgNt");
    assert_eq!(wha.badges.len(), 2, "atsu and mangadex merged");
    assert!(wha.badges.iter().any(|b| b.provider == providers::MANGADEX));
    assert_eq!(
        wha.ext_ids.get("anilist").map(String::as_str),
        Some("98263")
    );
    // The spin-off shares the author but must stay its own card — and it also
    // appears on both providers, so it merges separately.
    let kitchen = card_with_badge(&results, "atsu", "XM4un");
    assert_eq!(kitchen.title, "Witch Hat Atelier Kitchen");
    assert_eq!(kitchen.badges.len(), 2);
    assert_ne!(wha.title, kitchen.title);
}

// ---------------------------------------------------------------------------
// streaming, timeouts and per-provider failure
// ---------------------------------------------------------------------------

#[tokio::test]
async fn first_batch_arrives_before_the_slow_provider_finishes() {
    let (store, _dir) = temp_store().await;
    let fetcher = Arc::new(
        TimedFetcher::new(FixtureFetcher::new().with_fixture(fixture("royalroad", "search")))
            .delayed("https://api.mangadex.org/", Duration::from_millis(400)),
    );
    let registry = registry_with(vec![
        wf_engines::royalroad::engine(),
        wf_engines::mangadex::engine(),
    ]);
    let service = service(registry, fetcher, &store, SearchConfig::default());

    let started = Instant::now();
    let mut stream = service.search(&SearchQuery::new("mother of learning"));
    let first = stream.next().await.expect("a first event");
    let elapsed = started.elapsed();

    let SearchEvent::Batch(batch) = first else {
        panic!("a provider batch must arrive before the merge");
    };
    assert_eq!(
        batch.provider,
        providers::ROYALROAD,
        "the fast provider answers first"
    );
    assert!(batch.outcome.is_ok());
    assert!(
        elapsed < Duration::from_millis(350),
        "the first batch arrived in {elapsed:?}, before the slow provider finished"
    );

    // The stream still completes normally afterwards.
    let mut results = None;
    while let Some(event) = stream.next().await {
        if let SearchEvent::Merged(merged) = event {
            results = Some(merged);
        }
    }
    let results = results.expect("merged results");
    assert!(
        results
            .providers
            .iter()
            .any(|r| r.provider == providers::MANGADEX),
        "the slow provider also reported"
    );
    assert!(
        matches!(report_of(&results, "royalroad"), ProviderStatus::Succeeded { hits } if *hits > 0)
    );
}

#[tokio::test]
async fn hanging_provider_times_out_and_others_still_produce_cards() {
    let (store, _dir) = temp_store().await;
    let fetcher = Arc::new(
        TimedFetcher::new(FixtureFetcher::new().with_fixture(fixture("royalroad", "search")))
            .delayed("https://api.mangadex.org/", Duration::from_secs(5)),
    );
    let registry = registry_with(vec![
        wf_engines::royalroad::engine(),
        wf_engines::mangadex::engine(),
    ]);
    let config = SearchConfig {
        timeout: Duration::from_millis(250),
        ..SearchConfig::default()
    };
    let service = service(registry, fetcher, &store, config);

    let started = Instant::now();
    let (batches, results) = run(
        &service,
        SearchRequest::new(SearchQuery::new("mother of learning")),
    )
    .await;
    let elapsed = started.elapsed();

    assert!(
        elapsed < Duration::from_secs(3),
        "the hang was cut off, took {elapsed:?}"
    );
    let mangadex_batch = batches
        .iter()
        .find(|(p, _)| p == "mangadex")
        .expect("mangadex batch");
    assert!(!mangadex_batch.1, "the hung provider reported an error");
    assert_eq!(report_of(&results, "mangadex"), &ProviderStatus::TimedOut);
    assert!(
        matches!(report_of(&results, "royalroad"), ProviderStatus::Succeeded { hits } if *hits > 0)
    );
    assert!(
        card_with_badge(&results, "royalroad", "21220")
            .title
            .contains("Mother of Learning"),
        "the healthy provider still produced cards"
    );
}

#[tokio::test]
async fn failing_provider_is_reported_without_failing_the_search() {
    let (store, _dir) = temp_store().await;
    let fetcher = Arc::new(TimedFetcher::new(
        FixtureFetcher::new()
            .with_fixture(fixture("royalroad", "search"))
            .with(
                SB_SEARCH_URL,
                500,
                &[("content-type", "text/plain")],
                "boom",
            ),
    ));
    let registry = registry_with(vec![
        wf_engines::xenforo::spacebattles(),
        wf_engines::royalroad::engine(),
    ]);
    let service = service(registry, fetcher, &store, SearchConfig::default());

    let (batches, results) = run(
        &service,
        SearchRequest::new(SearchQuery::new("mother of learning")),
    )
    .await;

    let sb = batches
        .iter()
        .find(|(p, _)| p == "spacebattles")
        .expect("spacebattles batch");
    assert!(!sb.1, "the failing provider reported an error");
    assert!(matches!(
        report_of(&results, "spacebattles"),
        ProviderStatus::Failed { .. }
    ));
    assert!(
        matches!(report_of(&results, "royalroad"), ProviderStatus::Succeeded { hits } if *hits > 0)
    );
    assert!(
        !results.cards.is_empty(),
        "the healthy provider still produced cards"
    );
}

// ---------------------------------------------------------------------------
// configuration: disabled providers and the AO3 opt-in
// ---------------------------------------------------------------------------

#[tokio::test]
async fn disabled_providers_are_skipped() {
    let (store, _dir) = temp_store().await;
    let fetcher = wha_fetcher();
    let config = SearchConfig {
        disabled: BTreeSet::from([providers::MANGADEX.clone()]),
        ..SearchConfig::default()
    };
    let service = service(wha_registry(), Arc::clone(&fetcher), &store, config);

    let (batches, results) = run(
        &service,
        SearchRequest::new(SearchQuery::new("witch hat atelier")),
    )
    .await;

    assert!(
        batches.iter().all(|(p, _)| p != "mangadex"),
        "mangadex never ran"
    );
    assert_eq!(results.providers.len(), 1);
    assert!(
        matches!(report_of(&results, "atsu"), ProviderStatus::Succeeded { hits } if *hits == 3)
    );
    assert!(results.cards.iter().all(|card| {
        card.badges
            .iter()
            .all(|b| b.provider != providers::MANGADEX)
    }));
    // And it never even opened a connection (the fetcher logs every request).
    assert!(fetcher.request_to("https://api.mangadex.org/").is_none());
}

#[tokio::test]
async fn ao3_searched_only_when_explicitly_requested() {
    let (store, _dir) = temp_store().await;
    let fetcher = Arc::new(TimedFetcher::new(FixtureFetcher::new()));
    let registry = registry_with(vec![
        wf_engines::ao3::engine(),
        wf_engines::royalroad::engine(),
    ]);
    let service = service(
        registry,
        Arc::clone(&fetcher),
        &store,
        SearchConfig::default(),
    );

    // Default: AO3 is excluded from the fan-out and never contacted.
    let default_request = SearchRequest::new(SearchQuery::new("mother of learning"));
    let wanted = service.eligible(&default_request);
    assert!(wanted.iter().all(|(p, _)| p != &providers::AO3));
    let (batches, results) = run(&service, default_request).await;
    assert!(batches.iter().all(|(p, _)| p != "ao3"));
    assert!(
        results
            .providers
            .iter()
            .all(|r| r.provider != providers::AO3)
    );
    assert!(fetcher.request_to("https://archiveofourown.org/").is_none());

    // Explicit request: AO3 is included (and contacted).
    let explicit = SearchRequest::new(SearchQuery::new("mother of learning")).including_ao3();
    let wanted = service.eligible(&explicit);
    assert!(wanted.iter().any(|(p, _)| p == &providers::AO3));
    let (batches, _) = run(&service, explicit).await;
    assert!(
        batches.iter().any(|(p, _)| p == "ao3"),
        "explicit request includes AO3"
    );
    assert!(fetcher.request_to("https://archiveofourown.org/").is_some());
}

// ---------------------------------------------------------------------------
// tracked detection
// ---------------------------------------------------------------------------

#[tokio::test]
async fn tracked_is_marked_by_source_id() {
    let (store, _dir) = temp_store().await;
    let work_id = insert_work(&store, &NewWork::text("Mother of Learning")).await;
    insert_source(
        &store,
        &source_for(
            work_id,
            "royalroad",
            "21220",
            "https://www.royalroad.com/fiction/21220/mother-of-learning",
        ),
    )
    .await;

    let fetcher = Arc::new(TimedFetcher::new(
        FixtureFetcher::new().with_fixture(fixture("royalroad", "search")),
    ));
    let registry = registry_with(vec![wf_engines::royalroad::engine()]);
    let service = service(registry, fetcher, &store, SearchConfig::default());

    let (_batches, results) = run(
        &service,
        SearchRequest::new(SearchQuery::new("mother of learning")),
    )
    .await;

    let mol = card_with_badge(&results, "royalroad", "21220");
    let tracked = mol
        .tracked
        .clone()
        .expect("the library copy is found by (provider, ext_id)");
    assert_eq!(tracked.work_id, work_id);
    assert_eq!(tracked.by, TrackBy::SourceId);
    // Other Royal Road hits are not in the library.
    let untracked = results
        .cards
        .iter()
        .find(|card| card.tracked.is_none())
        .expect("at least one untracked card among the RR results");
    assert_eq!(untracked.badges.len(), 1);
}

#[tokio::test]
async fn tracked_is_marked_by_title() {
    let (store, _dir) = temp_store().await;
    let mut work = NewWork::comic("Witch Hat Atelier");
    work.author = "SHIRAHAMA Kamome".to_string();
    let work_id = insert_work(&store, &work).await;

    let service = service(
        wha_registry(),
        wha_fetcher(),
        &store,
        SearchConfig::default(),
    );
    let (_batches, results) = run(
        &service,
        SearchRequest::new(SearchQuery::new("witch hat atelier")),
    )
    .await;

    let wha = card_with_badge(&results, "atsu", "2VgNt");
    let tracked = wha
        .tracked
        .clone()
        .expect("the library copy is found by normalised title");
    assert_eq!(tracked.work_id, work_id);
    assert_eq!(tracked.by, TrackBy::Title);
}

// ---------------------------------------------------------------------------
// alternates and linking
// ---------------------------------------------------------------------------

#[tokio::test]
async fn alternates_come_back_with_confidence_and_evidence() {
    let (store, _dir) = temp_store().await;

    // Tracked on MangaDex only; atsu should be proposed by title.
    let mut main = NewWork::comic("Witch Hat Atelier");
    main.author = "SHIRAHAMA Kamome".to_string();
    let main_id = insert_work(&store, &main).await;
    insert_source(
        &store,
        &source_for(
            main_id,
            "mangadex",
            "67e7453b-9ee5-4ae5-9316-215b03e4a71d",
            "https://mangadex.org/title/67e7453b-9ee5-4ae5-9316-215b03e4a71d",
        ),
    )
    .await;

    // Tracked on atsu only; the MangaDex kitchen entry shares the AniList id.
    let mut kitchen = NewWork::comic("Witch Hat Atelier Kitchen");
    kitchen.author = "SHIRAHAMA Kamome".to_string();
    kitchen
        .ext_ids
        .insert("anilist".to_string(), "115132".to_string());
    let kitchen_id = insert_work(&store, &kitchen).await;
    insert_source(
        &store,
        &source_for(kitchen_id, "atsu", "XM4un", "https://atsu.moe/manga/XM4un"),
    )
    .await;

    // The metasearch route queries with the work's title, so the recorded
    // payloads are re-registered under the URLs the engines build for the
    // title-case names (the recorded payloads carry both series, so the same
    // body answers the kitchen-title query too).
    let mangadex_search_url = |title: &str| {
        format!(
            "https://api.mangadex.org/manga?title={title}&limit=25&hasAvailableChapters=true&\
contentRating%5B%5D=safe&contentRating%5B%5D=suggestive&contentRating%5B%5D=erotica&includes%5B%5D=cover_art"
        )
    };
    let atsu_search_url = |title: &str| {
        format!(
            "https://atsu.moe/collections/manga/documents/search?q={title}&query_by=title&per_page=25"
        )
    };
    let fetcher = Arc::new(TimedFetcher::new(
        FixtureFetcher::new()
            .with_fixture(fixture_at(
                fixture("mangadex", "search"),
                &mangadex_search_url("Witch+Hat+Atelier"),
            ))
            .with_fixture(fixture_at(
                fixture("mangadex", "search"),
                &mangadex_search_url("Witch+Hat+Atelier+Kitchen"),
            ))
            .with_fixture(fixture_at(
                fixture("atsu", "ts_search"),
                &atsu_search_url("Witch+Hat+Atelier"),
            ))
            .with_fixture(fixture_at(
                fixture("atsu", "ts_search"),
                &atsu_search_url("Witch+Hat+Atelier+Kitchen"),
            )),
    ));
    let service = service(
        wha_registry(),
        Arc::clone(&fetcher),
        &store,
        SearchConfig::default(),
    );

    let main_alternates = service.find_alternates(main_id).await.expect("alternates");
    let main_cand = candidate_of(&main_alternates, "atsu", "2VgNt");
    assert!(main_cand.confidence >= 0.85, "title+author match is strong");
    assert!(main_cand.evidence.iter().any(
        |e| matches!(e, LinkEvidence::NormalisedTitle { title } if title == "Witch Hat Atelier")
    ));
    assert!(
        main_alternates
            .iter()
            .all(|c| c.source.provider != providers::MANGADEX
                || c.source.ext_id != "67e7453b-9ee5-4ae5-9316-215b03e4a71d"),
        "the already-tracked source is never proposed"
    );

    let kitchen_alternates = service
        .find_alternates(kitchen_id)
        .await
        .expect("alternates");
    let kitchen_cand = candidate_of(
        &kitchen_alternates,
        "mangadex",
        "77566ea5-33a0-43e2-ba5b-ff7af8c397c9",
    );
    assert!(kitchen_cand.confidence >= 0.95);
    assert!(
        kitchen_cand
            .evidence
            .iter()
            .any(|e| matches!(e, LinkEvidence::SharedExtId { key, value }
        if key == "anilist" && value == "115132"))
    );
    // Candidates are ordered strongest first.
    let confidences: Vec<f64> = kitchen_alternates.iter().map(|c| c.confidence).collect();
    let mut sorted = confidences.clone();
    sorted.sort_by(|a, b| b.partial_cmp(a).expect("confidence"));
    assert_eq!(confidences, sorted);
}

#[tokio::test]
async fn noveldex_mapping_used_with_key_and_skipped_without_one() {
    let (store, _dir) = temp_store().await;

    // A work tracked on Royal Road: the v1 mapping should propose its
    // NovelDex mirror.
    let mol_id = insert_work(&store, &NewWork::text("Mother of Learning")).await;
    insert_source(
        &store,
        &source_for(
            mol_id,
            "royalroad",
            "21220",
            "https://www.royalroad.com/fiction/21220/mother-of-learning",
        ),
    )
    .await;

    // A work tracked on NovelDex: the v1 series record should lead back to
    // its Royal Road original.
    let mirror_id = insert_work(&store, &NewWork::text("Mother of Learning")).await;
    insert_source(
        &store,
        &source_for(
            mirror_id,
            "noveldex",
            "mother-of-learning",
            "https://noveldex.io/series/novel/mother-of-learning",
        ),
    )
    .await;

    let origin = Url::parse("https://noveldex.io/").unwrap();
    let mut search_endpoint = origin.join("api/v1/search").unwrap();
    search_endpoint.query_pairs_mut().append_pair(
        "source_url",
        "https://www.royalroad.com/fiction/21220/mother-of-learning",
    );
    let detail_url = "https://noveldex.io/api/v1/series/mother-of-learning";
    let search_body = "{\"results\":[{\"slug\":\"mother-of-learning\",\"title\":\"Mother of Learning\",\
\"type\":\"WEB_NOVEL\",\"url\":\"https://noveldex.io/series/novel/mother-of-learning\"}]}";
    let detail_body = "{\"slug\":\"mother-of-learning\",\"title\":\"Mother of Learning\",\
\"source_url\":\"https://www.royalroad.com/fiction/21220/mother-of-learning\",\"source_site\":\"royalroad\"}";

    let make_fetcher = || {
        Arc::new(TimedFetcher::new(
            FixtureFetcher::new()
                .with_fixture(fixture("royalroad", "search"))
                .with(
                    search_endpoint.as_str(),
                    200,
                    &[("content-type", "application/json")],
                    search_body,
                )
                .with(
                    detail_url,
                    200,
                    &[("content-type", "application/json")],
                    detail_body,
                ),
        ))
    };

    // Without a key: the v1 endpoints are never contacted.
    let plain = service(
        registry_with(vec![
            wf_engines::royalroad::engine(),
            wf_engines::noveldex::engine(),
        ]),
        make_fetcher(),
        &store,
        SearchConfig::default(),
    );
    let without_key = plain.find_alternates(mol_id).await.expect("alternates");
    assert!(
        without_key.iter().all(|c| !c
            .evidence
            .iter()
            .any(|e| matches!(e, LinkEvidence::ProviderMapping { .. }))),
        "no provider mapping without a key"
    );

    // With a key: both mapping directions produce candidates, and the key
    // travels as a bearer token.
    let config = SearchConfig {
        credentials: BTreeMap::from([(
            providers::NOVELDEX.clone(),
            wf_engine::Credentials {
                secrets: BTreeMap::from([("api_key".to_string(), "ndx_sk_test".to_string())]),
                ..Default::default()
            },
        )]),
        ..SearchConfig::default()
    };
    let keyed_fetcher = make_fetcher();
    let keyed = service(
        registry_with(vec![
            wf_engines::royalroad::engine(),
            wf_engines::noveldex::engine(),
        ]),
        Arc::clone(&keyed_fetcher),
        &store,
        config,
    );

    let mol_alternates = keyed.find_alternates(mol_id).await.expect("alternates");
    let mirror_cand = candidate_of(&mol_alternates, "noveldex", "mother-of-learning");
    assert!(mirror_cand.confidence >= 0.9);
    assert!(mirror_cand.evidence.iter().any(
        |e| matches!(e, LinkEvidence::ProviderMapping { provider } if provider == "noveldex")
    ));

    let mirror_alternates = keyed.find_alternates(mirror_id).await.expect("alternates");
    let original_cand = candidate_of(&mirror_alternates, "royalroad", "21220");
    assert!(original_cand.evidence.iter().any(
        |e| matches!(e, LinkEvidence::ProviderMapping { provider } if provider == "noveldex")
    ));

    let request = keyed_fetcher
        .request_to("https://noveldex.io/api/v1/")
        .expect("v1 endpoints were contacted");
    let auth = request
        .headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .expect("authorization header");
    assert_eq!(auth, "Bearer ndx_sk_test");
}

#[tokio::test]
async fn find_alternates_of_a_missing_work_is_not_found() {
    let (store, _dir) = temp_store().await;
    let fetcher = Arc::new(TimedFetcher::new(FixtureFetcher::new()));
    let service = service(
        registry_with(Vec::new()),
        fetcher,
        &store,
        SearchConfig::default(),
    );
    let err = service
        .find_alternates(WorkId(4242))
        .await
        .expect_err("missing work");
    assert!(matches!(err, Error::NotFound(_)));
}
