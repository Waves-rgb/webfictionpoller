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
//! 5. A full listing of a source that has chapters files what comes before
//!    the last chapter on hand as backlog: history, never news.
//! 6. A request this instance's own pacing refused was not attempted
//!    ([`Error::Deferred`]): nothing is recorded against the source, and the
//!    job comes back when the request would be let through.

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
use wf_engine::types::{ChapterList, Fetched, ListState, SourceRef, Window};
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
    // A dropped work is not polled for updates. The scheduler never lists
    // its sources; this is for a job that was queued before the drop, or
    // forced by hand since.
    if library.as_ref().is_some_and(|l| l.dropped_at.is_some()) {
        tracing::debug!(source = source.id.0, "not polled: the work is dropped");
        return Ok(());
    }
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
    let Some(engine) = cx.registry.get(&provider).cloned() else {
        // An unloaded engine is a condition of this deployment, not a reason
        // to fail the job five times: say it on the source and back off.
        return record_error(
            cx,
            &source,
            &work,
            status,
            started,
            &Error::NotFound(format!(
                "no engine handles provider {} (is its definition valid?)",
                source.provider
            )),
        )
        .await;
    };
    let auth = match cx.creds.for_provider(&source.provider).await {
        Ok(auth) => auth.unwrap_or_default(),
        // A stored secret that does not open is the owner's to enter again;
        // no retry of this job will open it. It is said on the source, which
        // backs off like any failing source. Sent up as the job's own error
        // it only left a dead job beside a source whose next poll was never
        // set, so the scheduler queued it again at once.
        Err(err @ Error::InvalidInput(_)) => {
            return record_error(cx, &source, &work, status, started, &err).await;
        }
        Err(err) => return Err(err),
    };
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
        // Nothing was asked of the site (our rate bucket, a pause, the
        // breaker, a busy solver, fetching switched off): the source keeps
        // its record, and the runner brings the job back when it can go.
        Err(err @ Error::Deferred { .. }) => Err(err),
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

/// Chapters an earlier, interrupted poll of this source inserted but never
/// announced: discovered after the source's last recorded poll, and not
/// backlog. (Imported chapters and a first listing are backlog, and are
/// never announced.)
async fn unannounced(store: &wf_store::Store, source: &Source) -> Result<Vec<wf_store::Chapter>> {
    let since = source.last_polled_at.unwrap_or(Timestamp::UNIX_EPOCH);
    Ok(store
        .chapters()
        .first_seen_after(source.id, since)
        .await?
        .into_iter()
        .filter(|chapter| !chapter.is_backlog)
        .collect())
}

/// Tells the library what arrived and starts the offline copies the work's
/// policy asks for, once per chapter. Returns how many chapters it announced.
///
/// `New` fetches the chapters that arrived after tracking. `All` also
/// fetches everything the work still lacks, but only on the work's first
/// listing (the owner chose it when adding the work): downloading the
/// backlog of an established library is never something a poll starts.
async fn announce(
    cx: &JobContext<'_>,
    source: &Source,
    work: &Work,
    first_listing: bool,
) -> Result<usize> {
    let store = cx.store;
    let arrivals = unannounced(store, source).await?;
    let policy = store
        .library()
        .get(work.id)
        .await?
        .map_or(ArchivePolicy::None, |row| row.archive_policy);
    if policy != ArchivePolicy::None {
        let candidates: Vec<(ChapterId, Option<String>)> = match policy {
            ArchivePolicy::All if first_listing => store
                .chapters()
                .lacking_content(work.id, false)
                .await?
                .into_iter()
                .map(|(id, _)| (id, None))
                .collect(),
            _ => arrivals
                .iter()
                .map(|chapter| (chapter.id, chapter.content_key.clone()))
                .collect(),
        };
        crate::content::enqueue_content_jobs(
            store,
            cx.bus,
            cx.wake,
            work.kind,
            policy,
            candidates,
            Timestamp::now(),
        )
        .await?;
    }
    if arrivals.is_empty() {
        return Ok(0);
    }
    let titles: Vec<String> = arrivals
        .iter()
        .filter_map(|chapter| chapter.title.clone())
        .filter(|title| !title.is_empty())
        .take(5)
        .collect();
    let count = u32::try_from(arrivals.len()).unwrap_or(u32::MAX);
    let mut data = serde_json::to_value(ChaptersAddedData { count, titles })
        .map_err(|e| Error::InvalidInput(format!("event payload: {e}")))?;
    data["keys"] = Value::Array(
        arrivals
            .iter()
            .map(|chapter| Value::String(chapter.ch_key.clone()))
            .collect(),
    );
    cx.bus
        .publish(
            wf_core::events::Event::new(EventKind::ChaptersAdded, data)
                .work(work.id)
                .source(source.id),
        )
        .await?;
    Ok(arrivals.len())
}

/// Records a poll that reached the site (the commit point of the poll) and
/// tells the live stream. A poll that found nothing is routine: heard live
/// and not kept, so an unchanged poll costs exactly one small row update.
async fn record_ok(
    cx: &JobContext<'_>,
    source: &Source,
    work: &Work,
    status: LibraryStatus,
    started: Instant,
    changed: bool,
) -> Result<()> {
    let now = Timestamp::now();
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
    let outcome = PollOutcome {
        health: SourceHealth::Ok,
        changed,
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
        changed,
        duration_ms: elapsed_ms(started),
        error: None,
    };
    let event = wf_core::events::Event::new(EventKind::SourcePolled, json!(polled))
        .work(work.id)
        .source(source.id);
    if changed {
        let _ = cx.bus.publish(event).await;
    } else {
        cx.bus.signal(event);
    }
    Ok(())
}

/// Records an unchanged poll. Chapters an interrupted earlier poll left
/// unannounced are announced here too.
async fn record_unchanged(
    cx: &JobContext<'_>,
    source: &Source,
    work: &Work,
    status: LibraryStatus,
    started: Instant,
) -> Result<()> {
    let arrivals = announce(cx, source, work, false).await?;
    record_ok(cx, source, work, status, started, arrivals > 0).await
}

/// The position of the `new_index`-th new chapter in a tail listing: it
/// continues after the highest position on hand. (Counting the known chapters
/// would do for a list numbered from zero; a carried or backfilled source's
/// positions need not start there.)
fn append_ord(after: i64, new_index: usize) -> i64 {
    after.saturating_add(i64::try_from(new_index).unwrap_or(0))
}

/// Where a tail listing's new chapters start: one past the highest position
/// on hand.
fn next_ord(known: &HashMap<String, KnownChapter>) -> i64 {
    known
        .values()
        .map(|chapter| chapter.ord)
        .max()
        .map_or(0, |ord| ord.saturating_add(1))
}

/// Diffs a listing against the source's known keys and builds the upsert
/// rows. Full listings carry every chapter (repairing positions); tail
/// listings only carry the new appends, leaving known positions alone.
///
/// A chapter is news only when it comes after everything on hand. In a full
/// listing of a source that has chapters, everything up to the last one on
/// hand is history — the part of the list this instance never had — and is
/// filed as backlog, as a first listing is. Otherwise the first full listing
/// of a carried source would announce its whole past as unread arrivals: the
/// legacy app kept a Royal Road story's ten newest chapters, so the other
/// fifty arrived as "new".
fn plan_rows(
    list: &ChapterList,
    known: &HashMap<String, KnownChapter>,
    now: Timestamp,
) -> Vec<NewChapter> {
    let first_run = known.is_empty();
    let full_window = list.window == Window::Full;
    // The last place in a full listing that is already on hand, if any is.
    let last_on_hand = if first_run {
        None
    } else {
        list.chapters
            .iter()
            .rposition(|ch| known.contains_key(&ch.key))
    };
    let after = next_ord(known);
    let mut rows: Vec<NewChapter> = Vec::with_capacity(list.chapters.len());
    for (index, ch) in list.chapters.iter().enumerate() {
        let is_new = !known.contains_key(&ch.key);
        if !is_new && !full_window {
            // Tail polls only append; known chapters keep their ord.
            continue;
        }
        let ord = if full_window {
            i64::try_from(index).unwrap_or(0)
        } else {
            append_ord(after, rows.len())
        };
        // History: a first listing's chapters, or — in a full listing —
        // whatever lies up to the last chapter on hand. A full listing that
        // matches nothing on hand is all history: nothing in it can be
        // shown to have come after what was known.
        let history = if !is_new {
            false
        } else if first_run {
            true
        } else {
            full_window && last_on_hand.is_none_or(|last| index <= last)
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
            is_backlog: history,
        });
    }
    rows
}

/// Ingests a modified listing: diff, one batched upsert, counters, the
/// announcement, the tail-gap backfill and the offline policy.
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
    let rows = plan_rows(&list, &known, now);

    let inserted: Vec<String> = if rows.is_empty() {
        Vec::new()
    } else {
        store.chapters().upsert_batch(source.id, &rows, now).await?
    };
    // News is what was inserted and is not history. A work's first listing
    // is a change of its own (the shelf gained a story); filing history into
    // a source that has chapters is not — no burst of re-checks for it.
    let news = rows
        .iter()
        .any(|row| !row.is_backlog && inserted.contains(&row.ch_key));
    let listed_something_new = !inserted.is_empty() && (first_run || news);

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

    // --- what arrived ----------------------------------------------------------
    let arrivals = announce(cx, source, work, first_run).await?;
    let changed = listed_something_new || arrivals > 0;

    // --- the poll itself, recorded last ----------------------------------------
    // Until this succeeds the source is still due, so an interruption above
    // only costs another poll: the chapters are already stored, and
    // `announce` finds them through their discovery time.
    record_ok(cx, source, work, status, started, changed).await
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
    use wf_engine::types::{ChapterRef, SeriesInfo};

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

    fn listing(keys: &[&str], window: Window) -> ChapterList {
        ChapterList {
            window,
            chapters: keys
                .iter()
                .enumerate()
                .map(|(i, key)| {
                    let mut reference =
                        ChapterRef::new((*key).to_string(), format!("Chapter {}", i + 1));
                    reference.number = Some(u32::try_from(i).map_or(0.0, f64::from) + 1.0);
                    reference
                })
                .collect(),
            state: ListState::default(),
            ..empty_list()
        }
    }

    fn empty_list() -> ChapterList {
        ChapterList {
            info: SeriesInfo::default(),
            chapters: Vec::new(),
            state: ListState::default(),
            window: Window::Full,
        }
    }

    fn known(keys: &[&str]) -> HashMap<String, KnownChapter> {
        let placed: Vec<(&str, i64)> = keys
            .iter()
            .enumerate()
            .map(|(i, key)| ((*key), i64::try_from(i).unwrap_or(0)))
            .collect();
        known_at(&placed)
    }

    /// Known chapters at the positions given.
    fn known_at(placed: &[(&str, i64)]) -> HashMap<String, KnownChapter> {
        placed
            .iter()
            .enumerate()
            .map(|(i, (key, ord))| {
                (
                    (*key).to_string(),
                    KnownChapter {
                        id: ChapterId(i64::try_from(i).unwrap_or(i64::MAX - 1) + 1),
                        published_at: None,
                        ord: *ord,
                    },
                )
            })
            .collect()
    }

    #[test]
    fn tail_ord_continues_after_known_chapters() {
        // known = 3 chapters; a tail listing oldest-first
        // [new "a", known "b", new "c"] gives a ord 3 and c ord 4, and the
        // known chapter keeps its ord.
        // (three chapters are known; only "b" is inside the tail window)
        let list = listing(&["a", "b", "c"], Window::Tail);
        let rows = plan_rows(&list, &known(&["x", "y", "b"]), Timestamp::UNIX_EPOCH);
        let ords: Vec<(String, i64)> = rows
            .iter()
            .map(|row| (row.ch_key.clone(), row.ord))
            .collect();
        assert_eq!(ords, vec![("a".to_string(), 3), ("c".to_string(), 4)]);
    }

    #[test]
    fn tail_appends_continue_after_the_highest_position_on_hand() {
        // A carried Royal Road source: only its ten newest chapters were
        // ever stored, numbered 53..62 once its full listing repaired them.
        // What arrives next belongs after 62, not at position 10.
        let list = listing(&["63", "62"], Window::Tail);
        let rows = plan_rows(
            &list,
            &known_at(&[("53", 53), ("62", 62)]),
            Timestamp::UNIX_EPOCH,
        );
        assert_eq!(rows.len(), 1, "the known chapter is left alone");
        assert_eq!((rows[0].ch_key.as_str(), rows[0].ord), ("63", 63));
        assert!(!rows[0].is_backlog, "and it is news");
    }

    #[test]
    fn a_full_listing_files_what_came_before_the_known_chapters_as_history() {
        // The same source, given its full listing: four chapters, of which
        // only the last two were on hand.
        let list = listing(&["k1", "k2", "k3", "k4"], Window::Full);
        let rows = plan_rows(&list, &known(&["k3", "k4"]), Timestamp::UNIX_EPOCH);
        let filed: Vec<(&str, bool)> = rows
            .iter()
            .map(|row| (row.ch_key.as_str(), row.is_backlog))
            .collect();
        assert_eq!(
            filed,
            vec![("k1", true), ("k2", true), ("k3", false), ("k4", false)],
            "the two older chapters are history; the two on hand are only re-positioned"
        );
        assert_eq!(rows[0].ord, 0);
        assert_eq!(rows[3].ord, 3, "positions follow the full listing");
    }

    #[test]
    fn a_full_listing_announces_only_what_comes_after_the_known_chapters() {
        let list = listing(&["k1", "k2", "k3", "k4"], Window::Full);
        let known = known(&["k1", "k2"]);
        let rows = plan_rows(&list, &known, Timestamp::UNIX_EPOCH);
        // Among the chapters that are new to the shelf.
        let news: Vec<&str> = rows
            .iter()
            .filter(|row| !row.is_backlog && !known.contains_key(&row.ch_key))
            .map(|row| row.ch_key.as_str())
            .collect();
        assert_eq!(news, vec!["k3", "k4"]);
    }

    #[test]
    fn a_full_listing_matching_nothing_on_hand_is_all_history() {
        // Nothing in it can be shown to have come after what was known, so
        // none of it is announced.
        let list = listing(&["n1", "n2"], Window::Full);
        let rows = plan_rows(&list, &known(&["old"]), Timestamp::UNIX_EPOCH);
        assert_eq!(rows.len(), 2);
        assert!(
            rows.iter().all(|row| row.is_backlog),
            "nothing is news when nothing is placed"
        );
    }

    #[test]
    fn first_listing_is_backlog_and_a_later_one_is_not() {
        let list = listing(&["a", "b"], Window::Full);
        let first = plan_rows(&list, &known(&[]), Timestamp::UNIX_EPOCH);
        assert!(
            first.iter().all(|row| row.is_backlog),
            "chapters that exist when a work is added are backlog"
        );
        // A full listing carries every chapter again, to repair positions.
        let again = plan_rows(&list, &known(&["a"]), Timestamp::UNIX_EPOCH);
        assert_eq!(again.len(), 2);
        assert!(
            again.iter().all(|row| !row.is_backlog),
            "after the first listing nothing is backlog"
        );
        // A tail listing carries only what is new.
        let tail = listing(&["c"], Window::Tail);
        let rows = plan_rows(&tail, &known(&["a", "b"]), Timestamp::UNIX_EPOCH);
        assert_eq!(rows.len(), 1);
        assert!(!rows[0].is_backlog, "a chapter that arrives later is news");
        assert_eq!(rows[0].ord, 2, "it continues after the known chapters");
    }

    #[test]
    fn payload_roundtrips() {
        let value = payload_to_value(&PollJob::full(SourceId(9))).unwrap();
        let back: PollJob = serde_json::from_value(value).unwrap();
        assert_eq!(back.mode, Some(PollMode::Full));
    }
}
