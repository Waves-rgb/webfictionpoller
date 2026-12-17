//! Alternates and linking: "Also on…" candidates for a tracked work
//! (ARCHITECTURE.md §9, `docs/breakdown/06` §5.1).
//!
//! Two routes produce candidates:
//!
//! 1. **`NovelDex` mapping.** With a v1 API key (`secrets["api_key"]`),
//!    `NovelDex`'s versioned API maps novels to their other hosting sites:
//!    `/api/v1/search?source_url=…` finds the `NovelDex` mirror imported from a
//!    tracked Royal Road (or other) source, and `/api/v1/series/{slug}`
//!    carries `source_url`/`source_site` back to the original site. Without a
//!    key the route is skipped, never attempted.
//! 2. **Metasearch.** The work's title is fanned out (same rules as user
//!    search: timeouts, disabled providers, AO3 opt-out) and every hit is
//!    matched against the work — shared external id, normalised title, or
//!    fuzzy title gated on the author surname — with a confidence and the
//!    evidence for each match.
//!
//! This is a plain async function with no job logic inside; the job queue in
//! `wf-sync` calls it.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::time::Instant;

use futures::StreamExt;
use serde::{Deserialize, Serialize};
use url::Url;
use wf_core::fetch::{Accept, FetchRequest, RouteClass, parse_url_or_blank};
use wf_core::ids::WorkId;
use wf_core::ids::providers::NOVELDEX;
use wf_core::{Error, Result};
use wf_engine::types::{SearchHit, SearchQuery, SourceRef};
use wf_engine::{Ctx, EngineOptions};
use wf_store::Work;

use crate::merge::{
    FUZZY_GATE, MERGE_KEYS, TitleMatcher, authors_agree, surnames_of, titles_nested,
};
use crate::normalise::normalise_title;
use crate::service::{SearchEvent, SearchRequest, SearchService};

/// Evidence strength of a shared external id (`anilist`, `mal`, …).
const CONF_SHARED_EXT_ID: f64 = 0.95;
/// Evidence strength of the `NovelDex` `source_url` mapping.
const CONF_PROVIDER_MAPPING: f64 = 0.95;
/// Evidence strength of an exact normalised-title match.
const CONF_NORMALISED_TITLE: f64 = 0.75;
/// Evidence strength of an exact normalised-title match whose author surname
/// also agrees.
const CONF_NORMALISED_TITLE_AUTHOR: f64 = 0.85;
/// Fuzzy matches start here and scale with the similarity.
const CONF_FUZZY_BASE: f64 = 0.5;
/// How much similarity adds to a fuzzy match (similarity is 0..=1, so a fuzzy
/// confidence lands in 0.5..=0.9).
const CONF_FUZZY_SCALE: f64 = 0.4;

/// Why a source was offered as an alternate for a work.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkEvidence {
    /// The work and the hit carry the same external id.
    SharedExtId {
        /// Which id (`anilist`, `mal`, `manga_updates`).
        key: String,
        /// The shared value.
        value: String,
    },
    /// Titles match after [`normalise_title`].
    NormalisedTitle {
        /// The hit's display title.
        title: String,
    },
    /// Titles match fuzzily (nucleo-matcher) and the author surname agrees.
    FuzzyTitle {
        /// Normalised similarity, 0.0..=1.0.
        similarity: f64,
        /// Always `true` (the gate never passes without the author).
        author_matched: bool,
    },
    /// `NovelDex`'s v1 API maps this source to another hosting site.
    ProviderMapping {
        /// The provider the evidence points at (e.g. `noveldex`).
        provider: String,
    },
}

/// A link candidate: one source that may host the same work.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AlternateCandidate {
    /// Where the candidate lives.
    pub source: SourceRef,
    /// The candidate's display title.
    pub title: String,
    /// 0.0–1.0; above ~0.9 auto-linking is reasonable, below needs review.
    pub confidence: f64,
    /// Everything that supports the link (strongest first).
    pub evidence: Vec<LinkEvidence>,
}

/// One series as `NovelDex`'s v1 API describes it (only the fields linking
/// reads; the schema carries more).
#[derive(Debug, Clone, Default, Deserialize)]
struct V1Series {
    /// `NovelDex` slug.
    #[serde(default)]
    slug: String,
    /// Display title.
    #[serde(default)]
    title: Option<String>,
    /// Site URL, when the response carries one.
    #[serde(default)]
    url: Option<String>,
    /// URL of the original site this series was imported from.
    #[serde(default)]
    source_url: Option<String>,
    /// Name of the original site (`royalroad`, …), used in debug logs.
    #[serde(default)]
    source_site: Option<String>,
}

/// Accumulates candidates keyed by `(provider, ext_id)`, merging evidence.
#[derive(Debug, Default)]
struct Candidates {
    map: BTreeMap<(String, String), AlternateCandidate>,
}

impl Candidates {
    /// Offers a candidate; later evidence merges into an existing entry and
    /// the confidence keeps the maximum.
    fn offer(&mut self, candidate: AlternateCandidate) {
        let key = (
            candidate.source.provider.to_string(),
            candidate.source.ext_id.clone(),
        );
        match self.map.get_mut(&key) {
            Some(existing) => {
                existing.confidence = existing.confidence.max(candidate.confidence);
                for evidence in candidate.evidence {
                    if !existing.evidence.contains(&evidence) {
                        existing.evidence.push(evidence);
                    }
                }
                if existing.title.is_empty() {
                    existing.title = candidate.title;
                }
            }
            None => {
                self.map.insert(key, candidate);
            }
        }
    }

    /// The candidates, strongest first (ties by provider, then ext id).
    fn into_sorted(self) -> Vec<AlternateCandidate> {
        let mut list: Vec<AlternateCandidate> = self.map.into_values().collect();
        list.sort_by(|a, b| {
            b.confidence
                .partial_cmp(&a.confidence)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.source.provider.cmp(&b.source.provider))
                .then_with(|| a.source.ext_id.cmp(&b.source.ext_id))
        });
        list
    }
}

impl SearchService {
    /// Every link candidate for one tracked work, strongest first.
    ///
    /// Sources the work already tracks are never candidates.
    pub async fn find_alternates(&self, work_id: WorkId) -> Result<Vec<AlternateCandidate>> {
        let work = self
            .store
            .works()
            .get(work_id)
            .await?
            .ok_or_else(|| Error::NotFound(format!("work {work_id}")))?;
        let sources = self.store.sources().list_for_work(work_id).await?;
        let tracked: BTreeSet<(String, String)> = sources
            .iter()
            .map(|s| (s.provider.clone(), s.ext_id.clone()))
            .collect();

        let mut candidates = Candidates::default();
        self.offer_noveldex_mapping(&work, &sources, &tracked, &mut candidates)
            .await;
        self.offer_metasearch_matches(&work, &tracked, &mut candidates)
            .await;
        Ok(candidates.into_sorted())
    }

    /// Route 1: the `NovelDex` v1 cross-source mapping. Runs only when an API
    /// key is configured; failures are logged, never propagated.
    async fn offer_noveldex_mapping(
        &self,
        work: &Work,
        sources: &[wf_store::Source],
        tracked: &BTreeSet<(String, String)>,
        candidates: &mut Candidates,
    ) {
        let Some(key) = self.noveldex_key().map(ToOwned::to_owned) else {
            tracing::debug!("NovelDex v1 API key not configured; skipping cross-source mapping");
            return;
        };
        let Some(noveldex) = self.registry.get(&NOVELDEX) else {
            tracing::debug!("NovelDex engine not registered; skipping cross-source mapping");
            return;
        };
        let origin = noveldex.descriptor().homepage.clone();

        for source in sources {
            if source.provider == NOVELDEX.as_str() {
                // NovelDex → original site: the series record names its source.
                let detail = match self.noveldex_series(&origin, &key, &source.ext_id).await {
                    Ok(detail) => detail,
                    Err(error) => {
                        tracing::warn!(slug = %source.ext_id, %error, "NovelDex series lookup failed");
                        continue;
                    }
                };
                let Some(original) = detail.source_url.filter(|u| !u.trim().is_empty()) else {
                    continue;
                };
                let url = parse_url_or_blank(&original);
                let Some((_, source_ref)) = self.registry.by_url(&url) else {
                    tracing::debug!(
                        %url,
                        site = ?detail.source_site,
                        "NovelDex source_url not a recognised site; skipped"
                    );
                    continue;
                };
                if tracked.contains(&(source_ref.provider.to_string(), source_ref.ext_id.clone())) {
                    continue;
                }
                candidates.offer(AlternateCandidate {
                    title: work.title.clone(),
                    confidence: CONF_PROVIDER_MAPPING,
                    evidence: vec![LinkEvidence::ProviderMapping {
                        provider: NOVELDEX.to_string(),
                    }],
                    source: source_ref,
                });
            } else {
                // Original site → NovelDex mirror: search the raw link.
                let mirrors = match self
                    .noveldex_by_source_url(&origin, &key, &source.url)
                    .await
                {
                    Ok(mirrors) => mirrors,
                    Err(error) => {
                        tracing::warn!(url = %source.url, %error, "NovelDex source_url search failed");
                        continue;
                    }
                };
                for mirror in mirrors {
                    if mirror.slug.trim().is_empty()
                        || tracked.contains(&(NOVELDEX.to_string(), mirror.slug.clone()))
                    {
                        continue;
                    }
                    let url = mirror
                        .url
                        .as_deref()
                        .map(str::trim)
                        .filter(|u| !u.is_empty())
                        .and_then(|u| Url::parse(u).ok())
                        .or_else(|| series_site_url(&origin, &mirror.slug).ok());
                    let Some(url) = url else { continue };
                    candidates.offer(AlternateCandidate {
                        title: mirror.title.clone().unwrap_or_else(|| work.title.clone()),
                        confidence: CONF_PROVIDER_MAPPING,
                        evidence: vec![LinkEvidence::ProviderMapping {
                            provider: NOVELDEX.to_string(),
                        }],
                        source: SourceRef::new(NOVELDEX.clone(), mirror.slug.clone(), url),
                    });
                }
            }
        }
    }

    /// Route 2: metasearch the work's title and match hits against the work.
    async fn offer_metasearch_matches(
        &self,
        work: &Work,
        tracked: &BTreeSet<(String, String)>,
        candidates: &mut Candidates,
    ) {
        let query = SearchQuery {
            kind: Some(work.kind),
            ..SearchQuery::new(work.title.clone())
        };
        let request = SearchRequest::from(query);
        let mut stream = self.search_with(&request);
        let mut hits: Vec<SearchHit> = Vec::new();
        while let Some(event) = stream.next().await {
            if let SearchEvent::Batch(batch) = event {
                match batch.outcome {
                    Ok(batch_hits) => hits.extend(batch_hits),
                    Err(error) => tracing::debug!(
                        provider = %batch.provider,
                        %error,
                        "provider failed during alternate search"
                    ),
                }
            }
        }

        let mut matcher = TitleMatcher::new();
        for hit in hits {
            if tracked.contains(&(hit.source.provider.to_string(), hit.source.ext_id.clone())) {
                continue;
            }
            if let Some((confidence, evidence)) = match_hit(work, &hit, &mut matcher) {
                candidates.offer(AlternateCandidate {
                    source: hit.source.clone(),
                    title: hit.info.title.clone(),
                    confidence,
                    evidence,
                });
            }
        }
    }

    /// The configured `NovelDex` v1 key, when present and non-empty.
    fn noveldex_key(&self) -> Option<&str> {
        self.config
            .credentials
            .get(&NOVELDEX)
            .and_then(|creds| creds.secret("api_key"))
            .filter(|key| !key.trim().is_empty())
    }

    /// A per-call context for the `NovelDex` v1 API.
    fn v1_ctx(&self) -> Ctx<'_> {
        Ctx {
            fetcher: self.fetcher.as_ref(),
            creds: self.config.credentials.get(&NOVELDEX),
            options: self
                .config
                .options
                .get(&NOVELDEX)
                .cloned()
                .unwrap_or_else(EngineOptions::empty),
            deadline: Instant::now() + self.config.timeout,
            // Minted through `FetchRequest` because `tokio-util` is not a
            // direct dependency of this crate (see the note in service.rs).
            token: FetchRequest::get("https://search.invalid/").token,
            provider: NOVELDEX.clone(),
        }
    }

    /// `GET /api/v1/series/{slug}` — the record carries `source_url`.
    async fn noveldex_series(&self, origin: &Url, key: &str, slug: &str) -> Result<V1Series> {
        let url = origin.join(&format!("api/v1/series/{slug}"))?;
        let value = self.v1_get(url, key).await?;
        let series = series_from_value(&value).ok_or_else(|| {
            Error::parse(format!(
                "NovelDex series {slug}: no series object in response"
            ))
        })?;
        serde_json::from_value(series.clone())
            .map_err(|e| Error::parse(format!("NovelDex series {slug}: {e}")))
    }

    /// `GET /api/v1/search?source_url=…` — the mirrors imported from a URL.
    async fn noveldex_by_source_url(
        &self,
        origin: &Url,
        key: &str,
        source_url: &str,
    ) -> Result<Vec<V1Series>> {
        let mut url = origin.join("api/v1/search")?;
        url.query_pairs_mut().append_pair("source_url", source_url);
        let value = self.v1_get(url, key).await?;
        let mirrors: Vec<V1Series> = array_from_value(&value)
            .into_iter()
            .filter_map(|item| serde_json::from_value(item).ok())
            .collect();
        Ok(mirrors)
    }

    /// Authenticated GET returning JSON.
    async fn v1_get(&self, url: Url, key: &str) -> Result<serde_json::Value> {
        let cx = self.v1_ctx();
        let doc = cx
            .get(&url)
            .route(RouteClass::Api)
            .accept(Accept::Json)
            .header("authorization", format!("Bearer {key}"))
            .send_doc()
            .await?;
        doc.json()
    }
}

/// The series object of a v1 response: either the body itself or nested under
/// `series`/`data`.
fn series_from_value(value: &serde_json::Value) -> Option<&serde_json::Value> {
    match value {
        serde_json::Value::Object(map)
            if map.contains_key("slug") || map.contains_key("source_url") =>
        {
            Some(value)
        }
        _ => value.get("series").or_else(|| value.get("data")),
    }
}

/// The result array of a v1 search response: a bare array, or `results`/`data`
/// inside an object.
fn array_from_value(value: &serde_json::Value) -> Vec<serde_json::Value> {
    match value {
        serde_json::Value::Array(items) => items.clone(),
        serde_json::Value::Object(map) => map
            .get("results")
            .or_else(|| map.get("data"))
            .and_then(serde_json::Value::as_array)
            .cloned()
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// The `NovelDex` site URL of a slug (fallback when the response has no URL).
fn series_site_url(origin: &Url, slug: &str) -> Result<Url> {
    Ok(origin.join(&format!("series/novel/{slug}"))?)
}

/// Matches one hit against a work. Returns the confidence and the evidence
/// when they plausibly are the same work.
pub(crate) fn match_hit(
    work: &Work,
    hit: &SearchHit,
    matcher: &mut TitleMatcher,
) -> Option<(f64, Vec<LinkEvidence>)> {
    let mut evidence = Vec::new();
    let mut confidence: f64 = 0.0;

    for key in MERGE_KEYS {
        if let (Some(mine), Some(theirs)) = (work.ext_ids.get(key), hit.info.ext_ids.get(key))
            && !mine.trim().is_empty()
            && mine == theirs
        {
            evidence.push(LinkEvidence::SharedExtId {
                key: key.to_string(),
                value: mine.clone(),
            });
            confidence = confidence.max(CONF_SHARED_EXT_ID);
        }
    }

    let work_titles: Vec<String> = std::iter::once(work.title.as_str())
        .chain(work.aliases.iter().map(String::as_str))
        .map(normalise_title)
        .collect();
    let hit_titles: Vec<String> = std::iter::once(hit.info.title.as_str())
        .chain(hit.info.aliases.iter().map(String::as_str))
        .map(normalise_title)
        .collect();
    let author_match = authors_agree(&surnames_of(&work.author), &surnames_of(&hit.info.author));

    let mut title_matched = false;
    'titles: for wt in &work_titles {
        for ht in &hit_titles {
            if !wt.is_empty() && wt == ht {
                evidence.push(LinkEvidence::NormalisedTitle {
                    title: hit.info.title.clone(),
                });
                confidence = confidence.max(if author_match {
                    CONF_NORMALISED_TITLE_AUTHOR
                } else {
                    CONF_NORMALISED_TITLE
                });
                title_matched = true;
                break 'titles;
            }
        }
    }

    if !title_matched {
        for wt in &work_titles {
            for ht in &hit_titles {
                if wt.is_empty() || ht.is_empty() || titles_nested(wt, ht) {
                    continue;
                }
                if let Some(similarity) = matcher.similarity(wt, ht)
                    && similarity >= FUZZY_GATE
                    && author_match
                {
                    evidence.push(LinkEvidence::FuzzyTitle {
                        similarity,
                        author_matched: true,
                    });
                    confidence = confidence.max(CONF_FUZZY_BASE + CONF_FUZZY_SCALE * similarity);
                }
            }
        }
    }

    (!evidence.is_empty()).then_some((confidence, evidence))
}
