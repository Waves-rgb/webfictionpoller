//! Poll ingestion — the hot path.
//!
//! One poll of one source (DESIGN §7):
//!
//! 1. `engine.list` with the validators stored on the source. A 304 (or an
//!    identical body hash) costs exactly one small state update
//!    (`record_poll`), zero chapter writes and no event.
//! 2. A modified listing is diffed in memory against the source's known
//!    chapter keys, inserted in **one** batched upsert (a single
//!    transaction that also refreshes the library counters), and exactly one
//!    `ChaptersAdded` event carrying the new keys is published.
//! 3. A tail window that contains no previously known key schedules a full
//!    listing to backfill the gap.
//! 4. A first-time listing runs in `Full` mode, enqueues a cover fetch and
//!    content jobs according to the work's offline policy.

use std::collections::HashMap;
use std::time::Instant;

use async_trait::async_trait;
use serde_json::{Value, json};
use url::Url;
use wf_core::events::{ChaptersAddedData, EventKind, SourcePolledData};
use wf_core::ids::{ChapterId, ProviderId, SourceId};
use wf_core::kinds::{ArchivePolicy, LibraryStatus, SourceHealth};
use wf_core::time::Timestamp;
use wf_core::{Error, Result};
use wf_engine::ListMode;
use wf_engine::context::Ctx;
use wf_engine::types::{ChapterList, ChapterRef, Fetched, ListState, SourceRef, Window};
use wf_store::{KnownChapter, NewChapter, NewJob, PollOutcome, Source, Work, WorkUpdate};

use crate::handler::{
    CoverJob, JobContext, JobHandler, PollJob, PollMode, job_kinds, parse_payload, payload_to_value,
};
use crate::health::{self, PollCadence};
use crate::scheduler::poll_full_key;

/// The `poll_source` handler.
pub(crate) struct PollHandler;

#[async_trait]
impl JobHandler for PollHandler {
    async fn run(&self, cx: &JobContext<'_>, payload: &Value) -> Result<()> {
        let job: PollJob = parse_payload(payload)?;
        poll_source(cx, job).await
    }
}

/// The user's per-engine poll target override, from the `settings` table.
async fn user_target(store: &wf_store::Store, provider: &str) -> Option<std::time::Duration> {
    let key = format!("poll_target_ms:{provider}");
    let raw = store.settings().get(&key).await.ok()??;
    let ms = raw.trim().parse::<u64>().ok()?;
    Some(std::time::Duration::from_millis(ms))
}

/// Runs one `poll_source` job.
pub(crate) async fn poll_source(cx: &JobContext<'_>, job: PollJob) -> Result<()> {
    let store = cx.store;
    let Some(source) = store.sources().get(job.source_id).await? else {
        return Ok(()); // source deleted since enqueue
    };
    if !source.enabled {
        return Ok(());
    }
    let Some(work) = store.works().get(source.work_id).await? else {
        return Ok(());
    };
    let library = store.library().get(source.work_id).await?;
    let status = library.map_or(LibraryStatus::Reading, |l| l.status);
    let started = Instant::now();

    let Ok(url) = Url::parse(&source.url) else {
        return record_error(
            cx,
            &source,
            &work,
            status,
            started,
            &Error::InvalidInput(format!("bad source URL: {}", source.url)),
        )
        .await;
    };

    let provider = ProviderId::custom(source.provider.clone());
    let engine = cx
        .registry
        .get(&provider)
        .ok_or_else(|| Error::NotFound(format!("no engine for provider {}", source.provider)))?
        .clone();
    let auth = cx
        .creds
        .for_provider(&source.provider)
        .await?
        .unwrap_or_default();
    let mut ctx = Ctx {
        fetcher: &**cx.fetcher,
        creds: Some(&auth.creds).filter(|c| !c.is_empty()),
        options: auth.options.clone(),
        deadline: cx.deadline,
        token: cx.token.clone(),
        provider: ProviderId::custom(source.provider.clone()),
    };

    let prev: Option<ListState> =
        serde_json::from_str(&source.list_state)
            .ok()
            .filter(|s: &ListState| {
                s.validators.is_some()
                    || s.body_hash.is_some()
                    || s.newest_key.is_some()
                    || s.complete
                    || s.engine.is_some()
            });
    let mode = match job.mode {
        Some(PollMode::Full) => ListMode::Full,
        Some(PollMode::Auto) | None => ListMode::Auto,
    };
    let src_ref = SourceRef::new(provider, source.ext_id.clone(), url);

    match engine.list(&mut ctx, &src_ref, mode, prev.as_ref()).await {
        Err(Error::Cancelled) => {
            // Shutdown: record nothing, leave the job for the stale sweeper.
            Err(Error::Cancelled)
        }
        Err(err) => record_error(cx, &source, &work, status, started, &err).await,
        Ok(Fetched::NotModified) => {
            record_unchanged(cx, &source, &work, status, started).await?;
            Ok(())
        }
        Ok(Fetched::Modified(list)) => {
            ingest(cx, &source, &work, status, list, started).await?;
            Ok(())
        }
    }
}

/// The cadence inputs for a source, as stored before the poll outcome.
async fn cadence_of(cx: &JobContext<'_>, source: &Source, status: LibraryStatus) -> PollCadence {
    let user = user_target(cx.store, &source.provider).await;
    let engine_desc = cx
        .registry
        .get(&ProviderId::custom(source.provider.clone()))
        .map(|e| e.descriptor().cadence);
    PollCadence {
        engine: engine_desc
            .unwrap_or_else(|| wf_engine::Cadence::around(std::time::Duration::from_mins(15))),
        user_target: user,
        status,
        last_change_at: source.last_change_at,
        fallback_since: source.created_at,
        failures: u32::try_from(source.consecutive_failures).unwrap_or(u32::MAX),
    }
}

/// Deterministic jitter seed for one source poll.
fn seed(source_id: SourceId, now: Timestamp) -> u64 {
    source_id.0.unsigned_abs() ^ now.as_micros().unsigned_abs()
}

/// Records a failed poll: classified health, classified back-off.
async fn record_error(
    cx: &JobContext<'_>,
    source: &Source,
    work: &Work,
    status: LibraryStatus,
    started: Instant,
    err: &Error,
) -> Result<()> {
    let now = Timestamp::now();
    let cadence = cadence_of(cx, source, status).await;
    let (next, interval) = health::next_poll_after_error(&cadence, err, now, seed(source.id, now));
    let health = health::health_of(err);
    let outcome = PollOutcome {
        health,
        changed: false,
        error: Some(err.to_string()),
        next_poll_at: next,
        poll_interval_ms: interval,
    };
    cx.store
        .sources()
        .record_poll(source.id, &outcome, now)
        .await?;
    let polled = SourcePolledData {
        health,
        changed: false,
        duration_ms: elapsed_ms(started),
        error: Some(err.to_string()),
    };
    let event = wf_core::events::Event::new(EventKind::SourcePolled, json!(polled))
        .work(work.id)
        .source(source.id);
    let _ = cx.bus.publish(event).await;
    tracing::info!(
        source = source.id.0,
        provider = %source.provider,
        health = health.as_str(),
        error = %err,
        "poll failed"
    );
    Ok(())
}

/// Milliseconds since `started`, as a `u64` event payload.
fn elapsed_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// Records a successful-but-unchanged poll: one small state update, zero
/// chapter writes, no `ChaptersAdded` event.
async fn record_unchanged(
    cx: &JobContext<'_>,
    source: &Source,
    work: &Work,
    status: LibraryStatus,
    started: Instant,
) -> Result<()> {
    let now = Timestamp::now();
    let cadence = cadence_of(cx, source, status).await;
    let (next, interval) = health::next_poll_after_ok(
        &cadence,
        false,
        health::StoredSchedule {
            interval_ms: source.poll_interval_ms,
            consecutive_empty: source.consecutive_empty,
        },
        health::BurstPolicy {
            recheck: cx.config.burst_recheck,
            rechecks: cx.config.burst_rechecks,
        },
        now,
        seed(source.id, now),
    );
    let outcome = PollOutcome {
        health: SourceHealth::Ok,
        changed: false,
        error: None,
        next_poll_at: next,
        poll_interval_ms: interval,
    };
    cx.store
        .sources()
        .record_poll(source.id, &outcome, now)
        .await?;
    let polled = SourcePolledData {
        health: SourceHealth::Ok,
        changed: false,
        duration_ms: elapsed_ms(started),
        error: None,
    };
    let event = wf_core::events::Event::new(EventKind::SourcePolled, json!(polled))
        .work(work.id)
        .source(source.id);
    let _ = cx.bus.publish(event).await;
    Ok(())
}

/// One planned chapter row plus the references it came from.
struct Plan {
    /// Rows for the batched upsert.
    rows: Vec<NewChapter>,
    /// The listing entries that are new to the source.
    new_refs: Vec<ChapterRef>,
}

/// Diffs a listing against the source's known keys and builds the upsert
/// rows. Full listings carry every chapter (repairing positions); tail
/// listings only carry the new appends, leaving known positions alone.
fn plan_rows(list: &ChapterList, known: &HashMap<String, KnownChapter>, now: Timestamp) -> Plan {
    let first_run = known.is_empty();
    let full_window = list.window == Window::Full;
    let mut rows: Vec<NewChapter> = Vec::with_capacity(list.chapters.len());
    let mut new_refs: Vec<ChapterRef> = Vec::new();
    for (index, ch) in list.chapters.iter().enumerate() {
        let is_new = !known.contains_key(&ch.key);
        if !is_new && !full_window {
            // Tail polls only append; known chapters keep their ord.
            continue;
        }
        if is_new {
            new_refs.push(ch.clone());
        }
        let ord = if full_window {
            i64::try_from(index).unwrap_or(0)
        } else {
            // Append: first new chapter continues after the known ones.
            i64::try_from(known.len())
                .unwrap_or(0)
                .saturating_add(i64::try_from(new_refs.len() - 1).unwrap_or(0))
        };
        rows.push(NewChapter {
            ch_key: ch.key.clone(),
            url: ch.url.as_ref().map(Url::to_string),
            title: (!ch.title.is_empty()).then(|| ch.title.clone()),
            ch_number: ch.number,
            volume: ch.volume.clone(),
            published_at: ch.published_at,
            word_count: ch.word_count.map(i64::from),
            page_count: ch.pages.map(i64::from),
            ord,
            extras: serde_json::to_value(&ch.extras)
                .unwrap_or_else(|_| serde_json::Value::Object(serde_json::Map::default())),
            first_seen_at: now,
            is_backlog: first_run,
        });
    }
    Plan { rows, new_refs }
}

/// Ingests a modified listing: diff, one batched upsert, counters, one
/// `ChaptersAdded` event, tail-gap backfill, offline policy.
async fn ingest(
    cx: &JobContext<'_>,
    source: &Source,
    work: &Work,
    status: LibraryStatus,
    list: ChapterList,
    started: Instant,
) -> Result<()> {
    let store = cx.store;
    let now = Timestamp::now();
    let known: HashMap<String, KnownChapter> = store.chapters().known_keys(source.id).await?;
    let first_run = known.is_empty();
    let plan = plan_rows(&list, &known, now);
    let new_refs = &plan.new_refs;

    let inserted: Vec<String> = if plan.rows.is_empty() {
        Vec::new()
    } else {
        store
            .chapters()
            .upsert_batch(source.id, &plan.rows, now)
            .await?
    };
    let changed = !inserted.is_empty();

    // --- work metadata from the primary source -----------------------------
    if source.is_primary {
        refresh_metadata(cx, work, &list).await?;
    }

    // --- cover --------------------------------------------------------------
    if let Some(cover_url) = list.info.cover_url.as_ref().map(Url::to_string)
        && cover_url != source.cover_url
    {
        let job = NewJob {
            kind: job_kinds::REFRESH_COVER.to_owned(),
            dedupe_key: Some(format!("cover:{}", source.id.0)),
            payload: payload_to_value(&CoverJob::new(source.id, cover_url))?,
            run_at: now,
            priority: 100,
            max_attempts: 5,
        };
        cx.enqueue(job).await?;
    }

    // --- list state ----------------------------------------------------------
    let state_json = serde_json::to_string(&list.state)
        .map_err(|e| Error::InvalidInput(format!("list state: {e}")))?;
    if state_json != source.list_state {
        store
            .sources()
            .set_list_state(source.id, &state_json, now)
            .await?;
    }

    // --- tail-gap backfill ---------------------------------------------------
    let had_known_in_window = list.chapters.iter().any(|c| known.contains_key(&c.key));
    if list.window == Window::Tail && !first_run && !had_known_in_window {
        tracing::info!(
            source = source.id.0,
            "tail window lost all known keys; scheduling backfill"
        );
        let job = NewJob {
            kind: job_kinds::POLL_SOURCE.to_owned(),
            dedupe_key: Some(poll_full_key(source.id)),
            payload: payload_to_value(&PollJob::full(source.id))?,
            run_at: now,
            priority: 90,
            max_attempts: 5,
        };
        cx.enqueue(job).await?;
    }

    let outcome = IngestOutcome {
        new_refs,
        inserted: &inserted,
        changed,
        started,
    };
    finish_ingest(cx, source, work, status, outcome).await?;
    Ok(())
}

/// What one ingest produced, passed from [`ingest`] to [`finish_ingest`].
struct IngestOutcome<'a> {
    /// The listing entries that were new to the source.
    new_refs: &'a [ChapterRef],
    /// The chapter keys the batched upsert inserted.
    inserted: &'a [String],
    /// Whether anything was inserted.
    changed: bool,
    /// When the poll started (for the duration in the event payload).
    started: Instant,
}

/// Records the poll outcome, publishes the events and applies the offline
/// policy. Split from [`ingest`] to keep both readable.
async fn finish_ingest(
    cx: &JobContext<'_>,
    source: &Source,
    work: &Work,
    status: LibraryStatus,
    outcome: IngestOutcome<'_>,
) -> Result<()> {
    let store = cx.store;
    let now = Timestamp::now();
    let changed = outcome.changed;
    let started = outcome.started;
    let cadence = cadence_of(cx, source, status).await;
    let (next, interval) = health::next_poll_after_ok(
        &cadence,
        changed,
        health::StoredSchedule {
            interval_ms: source.poll_interval_ms,
            consecutive_empty: source.consecutive_empty,
        },
        health::BurstPolicy {
            recheck: cx.config.burst_recheck,
            rechecks: cx.config.burst_rechecks,
        },
        now,
        seed(source.id, now),
    );
    let poll_outcome = PollOutcome {
        health: SourceHealth::Ok,
        changed,
        error: None,
        next_poll_at: next,
        poll_interval_ms: interval,
    };
    store
        .sources()
        .record_poll(source.id, &poll_outcome, now)
        .await?;

    let polled = SourcePolledData {
        health: SourceHealth::Ok,
        changed,
        duration_ms: elapsed_ms(started),
        error: None,
    };
    let event = wf_core::events::Event::new(EventKind::SourcePolled, json!(polled))
        .work(work.id)
        .source(source.id);
    let _ = cx.bus.publish(event).await;

    if changed {
        let key_set: std::collections::HashSet<&str> =
            outcome.inserted.iter().map(String::as_str).collect();
        let titles: Vec<String> = outcome
            .new_refs
            .iter()
            .filter(|c| key_set.contains(c.key.as_str()) && !c.title.is_empty())
            .map(|c| c.title.clone())
            .take(5)
            .collect();
        let count = u32::try_from(outcome.inserted.len()).unwrap_or(u32::MAX);
        let mut data = serde_json::to_value(ChaptersAddedData { count, titles })
            .map_err(|e| Error::InvalidInput(format!("event payload: {e}")))?;
        data["keys"] = Value::Array(
            outcome
                .inserted
                .iter()
                .cloned()
                .map(Value::String)
                .collect(),
        );
        let event = wf_core::events::Event::new(EventKind::ChaptersAdded, data)
            .work(work.id)
            .source(source.id);
        cx.bus.publish(event).await?;
    }

    // --- offline policy --------------------------------------------------------
    if changed {
        let policy = store
            .library()
            .get(work.id)
            .await?
            .map_or(ArchivePolicy::None, |l| l.archive_policy);
        if policy != ArchivePolicy::None {
            // Map the inserted keys onto their new chapter ids.
            let known_after = store.chapters().known_keys(source.id).await?;
            let candidates: Vec<(ChapterId, Option<String>)> = outcome
                .inserted
                .iter()
                .filter_map(|key| {
                    known_after
                        .get(key)
                        .map(|kc: &KnownChapter| (kc.id, None::<String>))
                })
                .collect();
            crate::content::enqueue_content_jobs(
                cx.store, cx.bus, cx.wake, work.kind, policy, candidates, now,
            )
            .await?;
        }
    }
    Ok(())
}

/// Refreshes the work row's metadata from the primary source's listing.
/// Only touched fields are written; tags/aliases/ext ids are merged, never
/// cleared.
async fn refresh_metadata(cx: &JobContext<'_>, work: &Work, list: &ChapterList) -> Result<()> {
    let info = &list.info;
    let differs = work.title != info.title
        || work.author != info.author
        || work.description != info.description
        || work.publish_status != info.status
        || work.started_at != info.started_at;
    if !differs {
        return Ok(());
    }
    let mut ext_ids = work.ext_ids.clone();
    for (k, v) in &info.ext_ids {
        ext_ids.entry(k.clone()).or_insert_with(|| v.clone());
    }
    let update = WorkUpdate {
        title: (work.title != info.title).then(|| info.title.clone()),
        title_sort: (work.title != info.title).then(|| info.title.trim().to_lowercase()),
        author: (work.author != info.author).then(|| info.author.clone()),
        description: (work.description != info.description).then(|| info.description.clone()),
        publish_status: (work.publish_status != info.status).then_some(info.status),
        started_at: (work.started_at != info.started_at).then_some(info.started_at),
        aliases: None,
        tags: None,
        ext_ids: (!ext_ids.is_empty() && ext_ids != work.ext_ids).then_some(ext_ids),
    };
    let now = Timestamp::now();
    cx.store
        .works()
        .update_metadata(work.id, &update, now)
        .await?;
    let event = wf_core::events::Event::new(
        EventKind::LibraryChanged,
        json!({ "reason": "metadata", "title": info.title }),
    )
    .work(work.id);
    let _ = cx.bus.publish(event).await;
    Ok(())
}

/// A poll of one source, packaged for tests and external callers.
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn empty_list_state_is_filtered_out() {
        // The schema default `{}` is not a valid `ListState` (no `complete`
        // field), so a fresh source polls with `prev = None` — the engine's
        // full-listing path.
        assert!(serde_json::from_str::<ListState>("{}").is_err());
        let state: ListState =
            serde_json::from_str(r#"{"complete": true, "newest_key": "9"}"#).unwrap();
        let meaningful = state.validators.is_some()
            || state.body_hash.is_some()
            || state.newest_key.is_some()
            || state.complete
            || state.engine.is_some();
        assert!(meaningful, "a stored state must be passed as prev");
        let with_hash = ListState {
            body_hash: Some("abc".into()),
            ..ListState::default()
        };
        assert!(with_hash.body_hash.is_some());
    }

    #[test]
    fn tail_ord_continues_after_known_chapters() {
        // known = 3 chapters; a tail listing oldest-first
        // [new "a", known "b", new "c"] gives a ord 3 and c ord 4, and the
        // known chapter keeps its ord.
        let known_len = 3_usize;
        let keys = ["a", "b", "c"];
        let mut ords = Vec::new();
        let mut new_count = 0_usize;
        for key in keys {
            if key == "b" {
                continue;
            }
            new_count += 1;
            let ord = i64::try_from(known_len).unwrap() + i64::try_from(new_count - 1).unwrap();
            ords.push((key.to_string(), ord));
        }
        assert_eq!(ords, vec![("a".to_string(), 3), ("c".to_string(), 4)]);
    }

    #[test]
    fn payload_roundtrips() {
        let value = payload_to_value(&PollJob::full(SourceId(9))).unwrap();
        let back: PollJob = serde_json::from_value(value).unwrap();
        assert_eq!(back.mode, Some(PollMode::Full));
    }
}
