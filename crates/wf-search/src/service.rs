//! The metasearch service: one query, every provider, merged cards.
//!
//! [`SearchService::search`] fans the query out to every engine in the
//! [`Registry`] that can search (DESIGN.md §9):
//!
//! - one spawned task per provider, running under a bounded concurrency;
//! - a per-provider timeout (4–8 s, configurable) so one slow site cannot
//!   hold the whole search;
//! - hits are streamed out as each provider answers ([`SearchEvent::Batch`]),
//!   followed by one final [`SearchEvent::Merged`] with the merged cards and
//!   a per-provider report — a failing or hanging provider never fails the
//!   whole search;
//! - providers disabled in [`SearchConfig`] are skipped; AO3 is searched only
//!   when explicitly requested ([`SearchRequest::including_ao3`]) because it
//!   is slow and rate-limited;
//! - merged cards carry a `tracked` flag resolved against the local library:
//!   by `(provider, ext_id)` first, then by normalised title. The library's
//!   own full-text search lives in `wf-store` and is not duplicated here.

use std::collections::{BTreeMap, BTreeSet};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use futures::Stream;
use tokio::sync::{Semaphore, mpsc};
use wf_core::Error;
use wf_core::fetch::{FetchRequest, Fetcher};
use wf_core::ids::providers::AO3;
use wf_core::ids::{ProviderId, WorkId};
use wf_engine::types::SearchHit;
use wf_engine::{Ctx, EngineOptions, Registry, SearchQuery};
use wf_store::Store;
use wf_store::Work;

use crate::cards::{SearchCard, TrackBy, TrackedInfo};
use crate::merge::merge_hits;
use crate::normalise::normalise_title;

/// Library rows examined when matching a card by title.
const TRACKED_TITLE_LIMIT: i64 = 10;

/// Tuning and wiring for [`SearchService`].
#[derive(Debug, Clone)]
pub struct SearchConfig {
    /// Per-provider timeout. Default: 6 s (inside the 4–8 s range DESIGN
    /// prescribes).
    pub timeout: Duration,
    /// Timeout for AO3 alone, which answers in 5–8 s even when healthy.
    /// Default: 8 s.
    pub ao3_timeout: Duration,
    /// How many provider searches run at once. Default: 4.
    pub max_concurrent: usize,
    /// Providers skipped entirely (per-provider enable/disable switches).
    pub disabled: BTreeSet<ProviderId>,
    /// Per-provider credentials (cookies, API keys), as configured by the
    /// operator. `NovelDex` linking needs `secrets["api_key"]`.
    pub credentials: BTreeMap<ProviderId, wf_engine::Credentials>,
    /// Per-provider engine options (languages, content ratings, …).
    pub options: BTreeMap<ProviderId, Arc<EngineOptions>>,
}

impl Default for SearchConfig {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(6),
            ao3_timeout: Duration::from_secs(8),
            max_concurrent: 4,
            disabled: BTreeSet::new(),
            credentials: BTreeMap::new(),
            options: BTreeMap::new(),
        }
    }
}

/// Everything one fan-out run needs beyond the query itself.
#[derive(Debug, Clone, Default)]
pub struct SearchRequest {
    /// The query handed to every provider.
    pub query: SearchQuery,
    /// Search AO3 too. Off by default: it is slow and 429-prone.
    pub include_ao3: bool,
    /// Restrict the fan-out to these providers (when set).
    pub providers: Option<BTreeSet<ProviderId>>,
}

impl SearchRequest {
    /// A default request for `query` (AO3 excluded, every enabled provider).
    #[must_use]
    pub fn new(query: impl Into<SearchQuery>) -> Self {
        Self {
            query: query.into(),
            include_ao3: false,
            providers: None,
        }
    }

    /// Also search AO3.
    #[must_use]
    pub fn including_ao3(mut self) -> Self {
        self.include_ao3 = true;
        self
    }

    /// Restrict the fan-out to the given providers.
    #[must_use]
    pub fn restricting_to(mut self, providers: BTreeSet<ProviderId>) -> Self {
        self.providers = Some(providers);
        self
    }
}

impl From<&SearchQuery> for SearchRequest {
    fn from(query: &SearchQuery) -> Self {
        Self::new(query.clone())
    }
}

impl From<SearchQuery> for SearchRequest {
    fn from(query: SearchQuery) -> Self {
        Self::new(query)
    }
}

/// One provider's answer, as soon as it arrived.
#[derive(Debug)]
pub struct SearchBatch {
    /// The provider that answered.
    pub provider: ProviderId,
    /// Its hits, or why it failed. A provider error never fails the search.
    pub outcome: Result<Vec<SearchHit>, Error>,
}

/// How one provider fared in a completed search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderStatus {
    /// Answered with this many hits.
    Succeeded {
        /// Number of hits returned.
        hits: usize,
    },
    /// Failed with this error.
    Failed {
        /// The provider's error.
        error: Error,
    },
    /// Exceeded the per-provider timeout.
    TimedOut,
}

/// A provider's identity and how it fared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderReport {
    /// The provider.
    pub provider: ProviderId,
    /// What happened.
    pub status: ProviderStatus,
}

/// The final result of a search: merged cards plus per-provider reports.
#[derive(Debug)]
pub struct SearchResults {
    /// Duplicates merged into one card, "already in library" resolved.
    pub cards: Vec<SearchCard>,
    /// One report per provider that took part, sorted by provider id.
    pub providers: Vec<ProviderReport>,
}

/// An item of the search stream.
#[derive(Debug)]
pub enum SearchEvent {
    /// A provider answered; its hits, hot off the wire.
    Batch(SearchBatch),
    /// Every provider reported; here are the merged cards.
    Merged(SearchResults),
}

/// The stream [`SearchService::search`] returns.
///
/// Dropping the stream cancels the in-flight provider tasks (each task also
/// carries its own timeout, so a dropped search is bounded either way).
pub struct SearchStream {
    rx: mpsc::Receiver<SearchBatch>,
    store: Store,
    hits: Vec<SearchHit>,
    reports: Vec<ProviderReport>,
    merging: Option<Pin<Box<dyn Future<Output = SearchEvent> + Send>>>,
    merged_sent: bool,
    /// Cancels the run's token; type-erased because the token type itself
    /// belongs to `tokio-util`, which is not a direct dependency here.
    cancel_run: Box<dyn Fn() + Send + Sync>,
}

impl Drop for SearchStream {
    fn drop(&mut self) {
        (self.cancel_run)();
    }
}

impl std::fmt::Debug for SearchStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SearchStream")
            .field("hits_so_far", &self.hits.len())
            .field("reports", &self.reports.len())
            .finish_non_exhaustive()
    }
}

impl Stream for SearchStream {
    type Item = SearchEvent;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<SearchEvent>> {
        let this = self.get_mut();
        loop {
            if let Some(fut) = this.merging.as_mut() {
                match fut.as_mut().poll(cx) {
                    Poll::Ready(event) => {
                        this.merging = None;
                        return Poll::Ready(Some(event));
                    }
                    Poll::Pending => return Poll::Pending,
                }
            }
            match this.rx.poll_recv(cx) {
                Poll::Ready(Some(batch)) => {
                    match &batch.outcome {
                        Ok(hits) => {
                            this.hits.extend(hits.iter().cloned());
                            this.reports.push(ProviderReport {
                                provider: batch.provider.clone(),
                                status: ProviderStatus::Succeeded { hits: hits.len() },
                            });
                        }
                        Err(error) => {
                            let status = if matches!(error, Error::Timeout(_)) {
                                ProviderStatus::TimedOut
                            } else {
                                ProviderStatus::Failed {
                                    error: error.clone(),
                                }
                            };
                            this.reports.push(ProviderReport {
                                provider: batch.provider.clone(),
                                status,
                            });
                        }
                    }
                    return Poll::Ready(Some(SearchEvent::Batch(batch)));
                }
                Poll::Ready(None) => {
                    if this.merged_sent {
                        return Poll::Ready(None);
                    }
                    this.merged_sent = true;
                    let hits = std::mem::take(&mut this.hits);
                    let mut reports = std::mem::take(&mut this.reports);
                    reports.sort_by(|a, b| a.provider.cmp(&b.provider));
                    let store = this.store.clone();
                    this.merging = Some(Box::pin(async move {
                        let cards = mark_tracked(&store, merge_hits(hits)).await;
                        SearchEvent::Merged(SearchResults {
                            cards,
                            providers: reports,
                        })
                    }));
                }
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

/// Metasearch over the registry's search-capable engines.
#[derive(Clone)]
pub struct SearchService {
    /// The engines to fan out to.
    pub(crate) registry: Registry,
    /// The outbound-fetch port.
    pub(crate) fetcher: Arc<dyn Fetcher>,
    /// The local library.
    pub(crate) store: Store,
    /// Tuning and wiring.
    pub(crate) config: SearchConfig,
}

impl std::fmt::Debug for SearchService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SearchService")
            .field("registry", &self.registry)
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl SearchService {
    /// Builds a service with the default [`SearchConfig`].
    #[must_use]
    pub fn new(registry: Registry, fetcher: Arc<dyn Fetcher>, store: Store) -> Self {
        Self::with_config(registry, fetcher, store, SearchConfig::default())
    }

    /// Builds a service with explicit configuration.
    #[must_use]
    pub fn with_config(
        registry: Registry,
        fetcher: Arc<dyn Fetcher>,
        store: Store,
        config: SearchConfig,
    ) -> Self {
        Self {
            registry,
            fetcher,
            store,
            config,
        }
    }

    /// The service configuration.
    #[must_use]
    pub fn config(&self) -> &SearchConfig {
        &self.config
    }

    /// Metasearch: every enabled provider, AO3 excluded.
    ///
    /// The returned stream yields one [`SearchEvent::Batch`] per provider as
    /// it answers, then exactly one [`SearchEvent::Merged`].
    #[must_use]
    pub fn search(&self, query: &SearchQuery) -> SearchStream {
        self.search_with(&SearchRequest::from(query))
    }

    /// Metasearch with explicit options (AO3 opt-in, provider subset).
    #[must_use]
    pub fn search_with(&self, request: &SearchRequest) -> SearchStream {
        let targets = self.eligible(request);
        let (tx, rx) = mpsc::channel(targets.len().max(1));
        // Minted through `FetchRequest` because `tokio-util` is not a direct
        // dependency of this crate; the placeholder URL never leaves the
        // process and only the token is used (same trick as the engine test
        // kit).
        let cancel = FetchRequest::get("https://search.invalid/").token;
        let semaphore = Arc::new(Semaphore::new(self.config.max_concurrent.max(1)));

        for (provider, engine) in targets {
            let permit = Arc::clone(&semaphore);
            let sender = tx.clone();
            let token = cancel.child_token();
            let fetcher = Arc::clone(&self.fetcher);
            let creds = self.config.credentials.get(&provider).cloned();
            let options = self
                .config
                .options
                .get(&provider)
                .cloned()
                .unwrap_or_else(EngineOptions::empty);
            let query = request.query.clone();
            let timeout = if provider == AO3 {
                self.config.ao3_timeout
            } else {
                self.config.timeout
            };

            tokio::spawn(async move {
                let _permit = permit.acquire_owned().await;
                let deadline = Instant::now() + timeout;
                let mut cx = Ctx {
                    fetcher: fetcher.as_ref(),
                    creds: creds.as_ref(),
                    options,
                    deadline,
                    token,
                    provider: provider.clone(),
                };
                let outcome =
                    match tokio::time::timeout(timeout, engine.search(&mut cx, &query)).await {
                        Ok(result) => result,
                        Err(_) => Err(Error::Timeout(format!(
                            "{provider} search timed out after {timeout:?}"
                        ))),
                    };
                let _ = sender.send(SearchBatch { provider, outcome }).await;
            });
        }
        // Dropping this sender closes the channel once every spawned task has
        // reported; the stream then emits the merged results.
        drop(tx);

        let cancel_run: Box<dyn Fn() + Send + Sync> = {
            let cancel = cancel.clone();
            Box::new(move || cancel.cancel())
        };

        SearchStream {
            rx,
            store: self.store.clone(),
            hits: Vec::new(),
            reports: Vec::new(),
            merging: None,
            merged_sent: false,
            cancel_run,
        }
    }

    /// The providers this request would fan out to, in registry order.
    #[must_use]
    pub fn eligible(
        &self,
        request: &SearchRequest,
    ) -> Vec<(ProviderId, Arc<dyn wf_engine::Engine>)> {
        self.registry
            .all()
            .iter()
            .filter(|engine| engine.descriptor().capabilities.search)
            .filter(|engine| !self.config.disabled.contains(&engine.descriptor().provider))
            .filter(|engine| request.include_ao3 || engine.descriptor().provider != AO3)
            .filter(|engine| {
                request
                    .providers
                    .as_ref()
                    .is_none_or(|set| set.contains(&engine.descriptor().provider))
            })
            .map(|engine| (engine.descriptor().provider.clone(), Arc::clone(engine)))
            .collect()
    }
}

/// Fills in the `tracked` flag of every card from the local library.
async fn mark_tracked(store: &Store, cards: Vec<SearchCard>) -> Vec<SearchCard> {
    let mut out = Vec::with_capacity(cards.len());
    for card in cards {
        let tracked = tracked_of(store, &card).await;
        out.push(SearchCard { tracked, ..card });
    }
    out
}

/// Looks one card up in the library: by `(provider, ext_id)` first, then by
/// normalised title (title and aliases). A library read error is logged and
/// reported as "not tracked": one bad read must not sink the search result.
async fn tracked_of(store: &Store, card: &SearchCard) -> Option<TrackedInfo> {
    for badge in &card.badges {
        match store
            .sources()
            .by_provider_ext(badge.provider.as_str(), &badge.ext_id)
            .await
        {
            Ok(Some(source)) => {
                return Some(TrackedInfo {
                    work_id: source.work_id,
                    by: TrackBy::SourceId,
                });
            }
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(
                    provider = %badge.provider,
                    %error,
                    "library source lookup failed during metasearch"
                );
                return None;
            }
        }
    }

    let norm = normalise_title(&card.title);
    let works: Vec<Work> = match store.works().search(&card.title, TRACKED_TITLE_LIMIT).await {
        Ok(works) => works,
        Err(error) => {
            tracing::warn!(%error, "library title search failed during metasearch");
            return None;
        }
    };
    let mut best: Option<WorkId> = None;
    for work in works {
        let matches = normalise_title(&work.title) == norm
            || work
                .aliases
                .iter()
                .any(|alias| normalise_title(alias) == norm);
        if matches && best.is_none_or(|id| work.id < id) {
            best = Some(work.id);
        }
    }
    best.map(|work_id| TrackedInfo {
        work_id,
        by: TrackBy::Title,
    })
}
