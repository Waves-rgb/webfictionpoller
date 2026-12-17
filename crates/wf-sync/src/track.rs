//! Tracking a work known only by its location: a pasted URL, an OPML entry.
//!
//! The job creates the work, its first source and its library row without
//! touching the network, then queues the first poll, which fills in the
//! title, the author, the cover and the chapters. Running it twice for the
//! same location changes nothing. A location no engine handles fails the
//! job at once: the runner does not retry what cannot succeed.

use async_trait::async_trait;
use serde_json::{Value, json};
use url::Url;
use wf_core::Result;
use wf_core::error::Error;
use wf_core::events::{Event, EventKind};
use wf_core::ids::{ProviderId, SourceId, WorkId};
use wf_core::kinds::{ArchivePolicy, Kind, LibraryStatus, PublishStatus};
use wf_core::time::Timestamp;
use wf_engine::Registry;
use wf_engine::types::SourceRef;
use wf_store::{NewSource, NewWork, Store};

use crate::handler::{JobContext, JobHandler, TrackSourceJob, parse_payload};

/// The `track_source` (and `import_opml`) handler.
pub(crate) struct TrackSourceHandler;

#[async_trait]
impl JobHandler for TrackSourceHandler {
    async fn run(&self, cx: &JobContext<'_>, payload: &Value) -> Result<()> {
        let job: TrackSourceJob = parse_payload(payload)?;
        match track(cx.store, cx.registry, &job).await? {
            Tracked::Now { work_id, source_id } => {
                // The first poll runs right away: one new work is not a
                // boot storm.
                crate::scheduler::enqueue_check_now(cx.store, cx.bus, cx.wake, source_id).await?;
                cx.bus
                    .publish(
                        Event::new(EventKind::LibraryChanged, json!({ "reason": "tracked" }))
                            .work(work_id),
                    )
                    .await?;
                Ok(())
            }
            // It was dropped, and is asked for again: it comes back as it
            // was, and is checked at once for what it missed.
            Tracked::Restored { work_id, source_id } => {
                crate::scheduler::enqueue_check_now(cx.store, cx.bus, cx.wake, source_id).await?;
                cx.bus
                    .publish(
                        Event::new(EventKind::LibraryChanged, json!({ "reason": "restored" }))
                            .work(work_id),
                    )
                    .await?;
                Ok(())
            }
            // Tracked already: nothing to add, and no poll to force.
            Tracked::Already => Ok(()),
        }
    }
}

/// What a track request did.
enum Tracked {
    /// The work is tracked as of now.
    Now {
        work_id: WorkId,
        source_id: SourceId,
    },
    /// It was tracked already.
    Already,
    /// It was tracked, and dropped since: asking for its location again
    /// brought it back to the shelves as it was.
    Restored {
        work_id: WorkId,
        source_id: SourceId,
    },
}

/// Starts tracking the work at the job's location.
async fn existing_source_outcome(store: &Store, existing: &wf_store::Source) -> Result<Tracked> {
    let dropped = store
        .library()
        .get(existing.work_id)
        .await?
        .is_some_and(|library| library.dropped_at.is_some());
    if !dropped {
        return Ok(Tracked::Already);
    }
    store
        .library()
        .restore(existing.work_id, Timestamp::now())
        .await?;
    tracing::info!(work = existing.work_id.0, "a dropped work is tracked again");
    Ok(Tracked::Restored {
        work_id: existing.work_id,
        source_id: existing.id,
    })
}

async fn track(store: &Store, registry: &Registry, job: &TrackSourceJob) -> Result<Tracked> {
    let url = Url::parse(job.url.trim())
        .map_err(|e| Error::InvalidInput(format!("not a URL: {} ({e})", job.url)))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(Error::InvalidInput(format!(
            "only http and https locations can be tracked: {url}"
        )));
    }
    // Provider and site id: as given, else from the engine that owns the URL.
    let reference = match (&job.provider, &job.ext_id) {
        (Some(provider), Some(ext_id))
            if !provider.trim().is_empty() && !ext_id.trim().is_empty() =>
        {
            SourceRef::new(ProviderId::custom(provider.trim()), ext_id.trim(), url)
        }
        _ => registry
            .by_url(&url)
            .map(|(_, reference)| reference)
            .ok_or_else(|| {
                Error::InvalidInput(format!("no engine handles this location: {url}"))
            })?,
    };
    let engine = registry.get(&reference.provider).ok_or_else(|| {
        Error::InvalidInput(format!(
            "no engine for provider {}",
            reference.provider.as_str()
        ))
    })?;
    if let Some(existing) = store
        .sources()
        .by_provider_ext(reference.provider.as_str(), &reference.ext_id)
        .await?
    {
        return existing_source_outcome(store, &existing).await;
    }

    let now = Timestamp::now();
    let kind = engine.descriptor().kind;
    let title = match job.title.as_deref().map(str::trim) {
        Some(title) if !title.is_empty() => title.to_owned(),
        _ => "Untitled".to_owned(),
    };
    let mut work = match kind {
        Kind::Comic => NewWork::comic(title.clone()),
        Kind::Text => NewWork::text(title.clone()),
    };
    work.title_sort = Some(title.trim().to_lowercase());
    let work_id = store.works().insert(&work, now).await?;
    let new_source = NewSource {
        work_id,
        provider: reference.provider.as_str().to_owned(),
        ext_id: reference.ext_id.clone(),
        url: reference.url.to_string(),
        title: Some(title),
        author: None,
        description: None,
        cover_url: String::new(),
        kind,
        publish_status: PublishStatus::Unknown,
        is_primary: true,
        priority: 100,
        enabled: true,
    };
    let source_id = match store.sources().insert(&new_source, now).await {
        Ok(id) => id,
        Err(err) => {
            // Two adds of one location raced and the other won (a source
            // identity is unique), or the insert simply failed. Either way
            // the work created a moment ago is empty, and an empty work is
            // never left behind. Deleting it can only touch rows of this
            // add: nothing else can reference a work created just now.
            if let Err(e) = store.works().delete(work_id).await {
                tracing::warn!(work = work_id.0, error = %e, "an empty work could not be removed");
            }
            if store
                .sources()
                .by_provider_ext(new_source.provider.as_str(), &new_source.ext_id)
                .await?
                .is_some()
            {
                return Ok(Tracked::Already);
            }
            return Err(err);
        }
    };
    store
        .library()
        .track(work_id, LibraryStatus::Reading, now)
        .await?;
    let policy = default_policy(store).await?;
    if policy != ArchivePolicy::None {
        store
            .library()
            .set_archive_policy(work_id, policy, now)
            .await?;
    }
    Ok(Tracked::Now { work_id, source_id })
}

/// The offline policy newly tracked works start with: the setting
/// `default_archive_policy` (`none`, `new`, `all`), else the legacy
/// `archive_all` flag, whose working meaning was "archive new chapters".
pub(crate) async fn default_policy(store: &Store) -> Result<ArchivePolicy> {
    if let Some(value) = store.settings().get("default_archive_policy").await? {
        return Ok(ArchivePolicy::parse(value.trim()));
    }
    let legacy_all = store
        .settings()
        .get("archive_all")
        .await?
        .is_some_and(|value| value.trim() == "true");
    Ok(if legacy_all {
        ArchivePolicy::New
    } else {
        ArchivePolicy::None
    })
}
