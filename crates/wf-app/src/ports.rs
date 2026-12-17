//! The adapters that join the HTTP layer's ports to the crates behind them:
//! the event stream, the job queue, metasearch and content on demand.
//!
//! `wf-web` names what it needs as four object-safe traits and never
//! depends on `wf-sync` or `wf-search`. This module is the only place the
//! two meet.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt as _;
use futures::stream::BoxStream;
use wf_core::Result;
use wf_core::events::Event;
use wf_core::fetch::Fetcher;
use wf_core::ids::{ChapterId, JobId, ProviderId};
use wf_core::time::Timestamp;
use wf_engine::{Registry, SearchQuery};
use wf_search::{SearchConfig, SearchEvent, SearchRequest, SearchService};
use wf_store::{Job, NewJob, Store};
use wf_sync::{CredentialsSource, EventBus, Sync};
use wf_web::ports::job_kinds;
use wf_web::ports::{
    CardSource, ContentOnDemand, EventSink, EventStream, JobControl, JobRequest, JobView, Search,
    SearchCard, SearchEngine, SearchHit, SearchUpdate, TrackedCard,
};

/// What metasearch is given besides the engines.
#[derive(Debug, Clone)]
pub struct SearchSettings {
    /// How long one engine may take before its results are given up on.
    pub timeout: Duration,
    /// Engines left out of every search, by provider id.
    pub disabled: BTreeSet<String>,
}

impl Default for SearchSettings {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(6),
            disabled: BTreeSet::new(),
        }
    }
}

/// `/api/v2/events`: what was recorded after a sequence number, then what
/// happens next.
#[derive(Clone)]
pub struct RecordedEvents {
    store: Store,
    bus: EventBus,
}

impl RecordedEvents {
    /// Over the store that records events and the bus that broadcasts them.
    #[must_use]
    pub const fn new(store: Store, bus: EventBus) -> Self {
        Self { store, bus }
    }
}

#[async_trait]
impl EventStream for RecordedEvents {
    fn subscribe(&self, after: i64) -> BoxStream<'static, Event> {
        // The bus replays after a sequence number and never sends it again.
        Box::pin(self.bus.subscribe(after))
    }

    async fn latest_seq(&self) -> Result<i64> {
        self.store.events().latest_seq().await
    }
}

#[async_trait]
impl EventSink for RecordedEvents {
    async fn publish(&self, event: Event) -> Result<()> {
        self.bus.publish(event).await.map(|_| ())
    }
}

/// The durable queue as the web layer sees it.
#[derive(Clone)]
pub struct Queue {
    sync: Sync,
}

impl Queue {
    /// Over the engine whose workers run the jobs.
    #[must_use]
    pub const fn new(sync: Sync) -> Self {
        Self { sync }
    }
}

/// How soon a job runs beside the others (lower is sooner). The engine
/// queues its own traffic at 100; what the owner is waiting for runs ahead
/// of it.
fn weight(kind: &str) -> i64 {
    if kind == job_kinds::TRACK_SOURCE || kind == job_kinds::IMPORT_OPML {
        50
    } else {
        100
    }
}

/// Attempts allowed before a job the web layer asked for is given up.
const MAX_ATTEMPTS: i64 = 5;

fn new_job(job: JobRequest) -> NewJob {
    NewJob {
        priority: weight(&job.kind),
        kind: job.kind,
        dedupe_key: job.dedupe_key,
        payload: job.payload,
        run_at: Timestamp::now(),
        max_attempts: MAX_ATTEMPTS,
    }
}

fn view(job: Job) -> JobView {
    JobView {
        id: job.id,
        kind: job.kind,
        dedupe_key: job.dedupe_key,
        payload: job.payload,
        state: job.state,
        run_at: job.run_at,
        attempts: job.attempts,
        max_attempts: job.max_attempts,
        last_error: job.last_error,
        created_at: job.created_at,
        updated_at: job.updated_at,
    }
}

#[async_trait]
impl JobControl for Queue {
    async fn enqueue(&self, job: JobRequest) -> Result<JobId> {
        self.sync.enqueue_job(new_job(job)).await
    }

    async fn run_now(&self, job: JobRequest) -> Result<JobId> {
        self.sync.run_job_now(new_job(job)).await
    }

    async fn list(&self, limit: usize) -> Result<Vec<JobView>> {
        let jobs = self.sync.store().jobs().recent(limit).await?;
        Ok(jobs.into_iter().map(view).collect())
    }

    async fn get(&self, id: JobId) -> Result<Option<JobView>> {
        Ok(self.sync.store().jobs().get(id).await?.map(view))
    }

    async fn retry(&self, id: JobId) -> Result<bool> {
        self.sync.retry_job(id).await
    }

    async fn cancel(&self, id: JobId) -> Result<bool> {
        self.sync.cancel_job(id).await
    }
}

/// Metasearch over every engine that can search.
pub struct Metasearch {
    registry: Registry,
    fetcher: Arc<dyn Fetcher>,
    store: Store,
    credentials: Arc<dyn CredentialsSource>,
    settings: SearchSettings,
}

impl Metasearch {
    /// Over the engines, the fetch pipeline, the library and whatever
    /// credentials the providers are configured with.
    #[must_use]
    pub fn new(
        registry: Registry,
        fetcher: Arc<dyn Fetcher>,
        store: Store,
        credentials: Arc<dyn CredentialsSource>,
        settings: SearchSettings,
    ) -> Self {
        Self {
            registry,
            fetcher,
            store,
            credentials,
            settings,
        }
    }

    /// A service over the credentials as they stand now, so a cookie
    /// changed in the database is the one the next search uses.
    async fn service(&self) -> Result<SearchService> {
        let mut config = SearchConfig {
            timeout: self.settings.timeout,
            ..SearchConfig::default()
        };
        for provider in &self.settings.disabled {
            config.disabled.insert(ProviderId::custom(provider.clone()));
        }
        for provider in self.registry.ids() {
            if let Some(auth) = self.credentials.for_provider(provider.as_str()).await? {
                config.credentials.insert(provider.clone(), auth.creds);
                config.options.insert(provider.clone(), auth.options);
            }
        }
        Ok(SearchService::with_config(
            self.registry.clone(),
            Arc::clone(&self.fetcher),
            self.store.clone(),
            config,
        ))
    }
}

fn hit_view(hit: &wf_engine::types::SearchHit) -> SearchHit {
    SearchHit {
        provider: hit.source.provider.to_string(),
        ext_id: hit.source.ext_id.clone(),
        url: hit.source.url.to_string(),
        title: hit.info.title.clone(),
        author: hit.info.author.clone(),
        cover_url: hit
            .info
            .cover_url
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_default(),
        kind: hit.info.kind.as_str().to_owned(),
        description: hit.info.description.clone(),
    }
}

fn card_view(card: &wf_search::SearchCard) -> SearchCard {
    SearchCard {
        title: card.title.clone(),
        author: card.authors.join(", "),
        cover_url: card
            .badges
            .iter()
            .find_map(|badge| badge.cover_url.as_ref())
            .map(ToString::to_string)
            .unwrap_or_default(),
        kind: card.kind.as_str().to_owned(),
        sources: card
            .badges
            .iter()
            .map(|badge| CardSource {
                provider: badge.provider.to_string(),
                ext_id: badge.ext_id.clone(),
                url: badge.url.to_string(),
            })
            .collect(),
        ext_ids: serde_json::to_value(&card.ext_ids).unwrap_or(serde_json::Value::Null),
        summary: card.summary.clone(),
        chapter_count: card.chapter_count,
        updated_at: card.updated_at.map(Timestamp::to_rfc3339),
        tracked: card.tracked.as_ref().map(|tracked| TrackedCard {
            work_id: tracked.work_id.0,
            by: match tracked.by {
                wf_search::TrackBy::SourceId => "source_id",
                wf_search::TrackBy::Title => "title",
            }
            .to_owned(),
        }),
    }
}

#[async_trait]
impl Search for Metasearch {
    async fn search(
        &self,
        query: &str,
        provider: Option<&str>,
    ) -> Result<BoxStream<'static, Result<SearchUpdate>>> {
        self.run(query, provider, false).await
    }

    async fn search_including_ao3(
        &self,
        query: &str,
        provider: Option<&str>,
    ) -> Result<BoxStream<'static, Result<SearchUpdate>>> {
        self.run(query, provider, true).await
    }

    fn engines(&self) -> Vec<SearchEngine> {
        self.registry
            .all()
            .iter()
            .filter(|engine| engine.descriptor().capabilities.search)
            .map(|engine| {
                let descriptor = engine.descriptor();
                SearchEngine {
                    provider: descriptor.provider.as_str().to_owned(),
                    name: descriptor.display_name.clone(),
                    disabled: self
                        .settings
                        .disabled
                        .contains(descriptor.provider.as_str()),
                    on_request: descriptor.provider == wf_core::ids::providers::AO3,
                }
            })
            .collect()
    }
}

impl Metasearch {
    /// One query, fanned out; with AO3 only when asked.
    async fn run(
        &self,
        query: &str,
        provider: Option<&str>,
        include_ao3: bool,
    ) -> Result<BoxStream<'static, Result<SearchUpdate>>> {
        let service = self.service().await?;
        let mut request = SearchRequest::new(SearchQuery::new(query.to_owned()));
        if let Some(provider) = provider {
            request = request.restricting_to(BTreeSet::from([ProviderId::custom(provider)]));
        }
        if include_ao3 {
            request = request.including_ao3();
        }
        let updates = service.search_with(&request).map(|event| {
            Ok(match event {
                SearchEvent::Batch(batch) => {
                    // An engine that failed says why; the merged cards still
                    // arrive when every engine reported.
                    let (hits, error) = match batch.outcome {
                        Ok(hits) => (hits.iter().map(hit_view).collect(), None),
                        Err(err) => (Vec::new(), Some(err.to_string())),
                    };
                    SearchUpdate::Hits {
                        provider: batch.provider.to_string(),
                        hits,
                        error,
                    }
                }
                SearchEvent::Merged(results) => SearchUpdate::Cards {
                    cards: results.cards.iter().map(card_view).collect(),
                },
            })
        });
        Ok(updates.boxed())
    }
}

/// Content on demand: an uncached chapter fetched under a deadline.
#[derive(Clone)]
pub struct OnDemand {
    sync: Sync,
}

#[async_trait]
impl ContentOnDemand for OnDemand {
    async fn fetch_content(&self, chapter_id: ChapterId, deadline: Duration) -> Result<()> {
        self.sync
            .ensure_content(chapter_id, deadline)
            .await
            .map(|_| ())
    }
}

/// The four ports over one sync engine.
#[must_use]
pub fn ports(
    sync: &Sync,
    fetcher: Arc<dyn Fetcher>,
    credentials: Arc<dyn CredentialsSource>,
    search: SearchSettings,
) -> wf_web::Ports {
    let recorded = Arc::new(RecordedEvents::new(
        sync.store().clone(),
        sync.bus().clone(),
    ));
    wf_web::Ports {
        events: Some(recorded.clone()),
        sink: Some(recorded),
        jobs: Some(Arc::new(Queue::new(sync.clone()))),
        search: Some(Arc::new(Metasearch::new(
            sync.registry().clone(),
            fetcher,
            sync.store().clone(),
            credentials,
            search,
        ))),
        content: Some(Arc::new(OnDemand { sync: sync.clone() })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_owner_waits_for_runs_ahead_of_routine_traffic() {
        assert_eq!(weight(job_kinds::TRACK_SOURCE), 50);
        assert_eq!(weight(job_kinds::IMPORT_OPML), 50);
        assert_eq!(weight(job_kinds::POLL_SOURCE), 100);
        assert_eq!(weight("fetch_content"), 100);
    }
}
