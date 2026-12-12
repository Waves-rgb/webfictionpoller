//! Account sync: pull the remote library and reading progress, link remote
//! series to local works, and merge both sides with last-write-wins by
//! timestamp.
//!
//! - **Pull** is the official API's only capability: the documented scope
//!   catalog carries no write scopes ("No write scopes exist in the
//!   documented set — progress write-back is not part of the official API",
//!   report 04 §3.2). Local changes that are newer than the remote side are
//!   never lost: they stay local, their sync link is marked dirty, and the
//!   case is reported as a conflict.
//! - **Push** exists only on the unofficial rich path
//!   (`POST /api/read/syncProgress`, report 04 §4) and runs only when the
//!   user enabled `AtsuConfig::write_back`.
//! - **Linking** order: an existing `sync_links` row, then the local atsu
//!   source with the same site id, then `AniList` and MAL ids (recovered from
//!   the anonymous `/api/manga/page` identity block), then normalised title
//!   plus author, then give up (reported as unlinked).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use wf_core::events::{Event, EventKind};
use wf_core::ids::{ChapterId, WorkId};
use wf_core::time::Timestamp;
use wf_core::{Error, Result};
use wf_engine::types::ext_ids;
use wf_store::{Chapter, LibraryItem, LibraryQuery, NewSyncLink, ProgressOrigin, Store, SyncLink};

use crate::PROVIDER;
use crate::client::{AtsuApi, HttpCore, RemoteIdentity, RemoteSeries, map_remote_status};
use crate::config::{AtsuConfig, SyncDirection};
use crate::crypto::SecretCipher;
use crate::oauth::TokenHandle;
use crate::rich::{ProgressWriteRow, RichBookmark, RichChapterRow, RichClient};

/// Upper bound on library rows scanned for linking (the whole library).
const LIBRARY_SCAN_LIMIT: i64 = 10_000;

/// Which side won a last-write-wins comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Winner {
    /// The local state was kept (and the link marked dirty for a later push).
    Local,
    /// The remote state was applied.
    Remote,
}

/// What disagreed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictKind {
    /// Reading progress (last chapter read / per-chapter rows).
    Progress,
    /// Library status.
    Status,
    /// Rating (rich path only).
    Rating,
}

/// One last-write-wins resolution. Every non-trivial disagreement is
/// reported, whichever side won: the local side is never silently
/// overwritten or lost.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Conflict {
    /// The linked local work.
    pub work_id: WorkId,
    /// The remote series id.
    pub ext_id: String,
    /// What disagreed.
    pub kind: ConflictKind,
    /// Who won by timestamp (ties keep the local side).
    pub winner: Winner,
    /// Local timestamp of the competing state, when one existed.
    pub local_at: Option<Timestamp>,
    /// Remote timestamp of the competing state, when one existed.
    pub remote_at: Option<Timestamp>,
    /// Human-readable summary (no secrets).
    pub detail: String,
}

/// A remote series that could not be linked to any local work.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnlinkedSeries {
    /// Remote series id.
    pub ext_id: String,
    /// Remote title (when known).
    pub title: String,
    /// Why linking gave up.
    pub reason: String,
}

/// The result of one [`run_account`] round.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SyncReport {
    /// The account that ran.
    pub account_id: i64,
    /// `official` or `rich` (from the account row).
    pub mode: String,
    /// Configured direction.
    pub direction: SyncDirection,
    /// Whether the unofficial write-back was enabled.
    pub write_back: bool,
    /// Remote library rows seen (bookmarks).
    pub remote_library: usize,
    /// Remote history rows seen.
    pub remote_history: usize,
    /// Works linked for the first time this run.
    pub linked: usize,
    /// Links that already existed and were refreshed.
    pub refreshed: usize,
    /// Remote progress applications (pull).
    pub progress_applied: usize,
    /// Remote status applications (pull).
    pub status_applied: usize,
    /// Remote rating applications (rich path only).
    pub ratings_applied: usize,
    /// Rows written to the site (unofficial rich write-back only).
    pub pushed: usize,
    /// Every last-write-wins resolution, both directions.
    pub conflicts: Vec<Conflict>,
    /// Remote series that could not be linked.
    pub unlinked: Vec<UnlinkedSeries>,
    /// Non-fatal notes (unsupported capabilities, skipped rows).
    pub notes: Vec<String>,
}

impl SyncReport {
    /// Appends a note (deduplicated).
    fn note(&mut self, text: impl Into<String>) {
        let text = text.into();
        if !self.notes.contains(&text) {
            self.notes.push(text);
        }
    }

    /// Whether any conflict left local changes on `work_id` to push.
    fn pending_push(&self, work_id: WorkId) -> bool {
        self.conflicts.iter().any(|c| {
            c.work_id == work_id && c.kind == ConflictKind::Progress && c.winner == Winner::Local
        })
    }
}

// ---------------------------------------------------------------------------
// entry point
// ---------------------------------------------------------------------------

/// Runs one sync round for one atsu.moe account: pull the remote library and
/// history (official) or bookmarks/progress/ratings (rich), link remote
/// series to local works, apply last-write-wins by timestamp in the
/// configured direction, persist link state and append a `SyncChanged` event.
///
/// The account row's `mode` selects the path: `rich` (unofficial, needs a
/// session cookie in the config) or anything else for the official OAuth
/// path. On success the account is marked `connected` with a fresh
/// `last_sync_at`; on failure it is marked `error` with the message.
///
/// # Errors
/// Authentication (missing/rejected tokens), rate limiting, transport and
/// storage errors; the error type lets the job queue decide on retry.
pub async fn run_account(
    store: &Store,
    config: &AtsuConfig,
    account_id: i64,
) -> Result<SyncReport> {
    let account = store
        .sync()
        .account_get(account_id)
        .await?
        .ok_or_else(|| Error::NotFound(format!("sync account {account_id}")))?;
    if account.provider != PROVIDER {
        return Err(Error::invalid(format!(
            "account {account_id} is a {} account, not {PROVIDER}",
            account.provider
        )));
    }

    let core = HttpCore::new(config)?;
    let cipher = SecretCipher::new(config.encryption_key.clone())?;
    let rich = account.mode.trim().eq_ignore_ascii_case("rich");

    let result = if rich {
        run_rich(store, config, &core, account_id).await
    } else {
        run_official(store, config, &core, &cipher, account_id).await
    };

    let now = Timestamp::now();
    match &result {
        Ok(report) => {
            store
                .sync()
                .account_set_status(account_id, "connected", None, Some(now), now)
                .await?;
            let event = Event::new(
                EventKind::SyncChanged,
                serde_json::json!({
                    "provider": PROVIDER,
                    "account_id": account_id,
                    "mode": report.mode,
                    "direction": report.direction.as_str(),
                    "linked": report.linked,
                    "progress_applied": report.progress_applied,
                    "status_applied": report.status_applied,
                    "ratings_applied": report.ratings_applied,
                    "pushed": report.pushed,
                    "conflicts": report.conflicts.len(),
                    "unlinked": report.unlinked.len(),
                }),
            );
            store.events().append(&event).await?;
        }
        Err(err) => {
            // Persist the failure for the UI; never swallow the error.
            store
                .sync()
                .account_set_status(account_id, "error", Some(&err.to_string()), None, now)
                .await?;
        }
    }
    result
}

/// Aggregated remote state for one series (library + history rows).
#[derive(Debug, Clone, Default)]
struct RemoteSeriesState {
    series: RemoteSeries,
    /// Raw remote status and its (bookmark) timestamp.
    status: Option<(String, Timestamp)>,
    progress: Option<RemoteProgress>,
}

/// The remote reading progress of one series.
#[derive(Debug, Clone)]
struct RemoteProgress {
    chapter_id: String,
    chapter_number: Option<f64>,
    read_at: Timestamp,
}

// ---------------------------------------------------------------------------
// official path
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_lines)]
async fn run_official(
    store: &Store,
    config: &AtsuConfig,
    core: &HttpCore,
    cipher: &SecretCipher,
    account_id: i64,
) -> Result<SyncReport> {
    let tokens = TokenHandle::load(store, config, account_id, cipher.clone(), core.clone()).await?;
    let api = AtsuApi::new(core.clone(), config, tokens)?;
    let library = api.library().await?;
    let history = api.history().await?;

    let mut report = SyncReport {
        account_id,
        mode: "official".to_string(),
        direction: config.direction,
        write_back: false,
        remote_library: library.len(),
        remote_history: history.len(),
        ..SyncReport::default()
    };

    let mut states: BTreeMap<String, RemoteSeriesState> = BTreeMap::new();
    for entry in library {
        let state = states.entry(entry.series.id.clone()).or_default();
        state.series = entry.series.clone();
        let added_at = entry.added_at.map_or(Timestamp::UNIX_EPOCH, |t| t.0);
        state.status = Some((entry.status.clone(), added_at));
    }
    for entry in history {
        let state = states.entry(entry.series.id.clone()).or_default();
        if state.series.id.is_empty() {
            state.series = entry.series.clone();
        }
        let Some(read_at) = entry.read_at.map(|t| t.0) else {
            continue;
        };
        let progress = RemoteProgress {
            chapter_id: entry.chapter.id.clone(),
            chapter_number: entry.chapter.number,
            read_at,
        };
        // The endpoint returns the last chapter read per series; keep the
        // newest anyway (guards against odd server orderings).
        if state
            .progress
            .as_ref()
            .is_none_or(|p| p.read_at < progress.read_at)
        {
            state.progress = Some(progress);
        }
    }

    let links = store.sync().links_for_account(account_id).await?;
    let items = library_items(store).await?;
    let now = Timestamp::now();

    for (ext_id, state) in &states {
        let identity = match api.series_identity(ext_id).await {
            Ok(identity) => identity,
            Err(err) => {
                report.note(format!(
                    "identity lookup for {ext_id} failed: {err}; linking fell back to existing links and site ids"
                ));
                None
            }
        };
        let decision =
            resolve_link(store, &links, &items, &state.series, identity.as_ref()).await?;
        match decision {
            LinkDecision::Unlinked(reason) => {
                report.unlinked.push(UnlinkedSeries {
                    ext_id: ext_id.clone(),
                    title: state.series.title.clone(),
                    reason: reason.to_string(),
                });
                continue;
            }
            LinkDecision::Existing(link_id, work_id) => {
                report.refreshed += 1;
                apply_official(store, config, &mut report, work_id, ext_id, state, now).await?;
                store
                    .sync()
                    .link_seen(link_id, now, report.pending_push(work_id))
                    .await?;
            }
            LinkDecision::Attach(work_id) => {
                report.linked += 1;
                apply_official(store, config, &mut report, work_id, ext_id, state, now).await?;
            }
        }
        persist_link(
            store,
            account_id,
            work_id_of(&decision),
            ext_id,
            state,
            report.pending_push(work_id_of(&decision)),
            now,
        )
        .await?;
    }

    if report
        .conflicts
        .iter()
        .any(|c| c.kind == ConflictKind::Progress && c.winner == Winner::Local)
    {
        report.note(
            "the official atsu.moe API has no write scopes (report 04 §3.2); \
             local changes stay local and their links are marked dirty for the rich path",
        );
    }

    Ok(report)
}

/// Applies the remote state of one series to its local work (official path:
/// the library status first, then the reading progress — status comparisons
/// use `library.updated_at`, which progress applications bump).
async fn apply_official(
    store: &Store,
    config: &AtsuConfig,
    report: &mut SyncReport,
    work_id: WorkId,
    ext_id: &str,
    state: &RemoteSeriesState,
    now: Timestamp,
) -> Result<()> {
    let chapters = atsu_chapters(store, work_id).await?;

    if let Some((raw_status, remote_at)) = &state.status {
        apply_status_lww(store, report, work_id, ext_id, raw_status, *remote_at, now).await?;
    }
    if let Some(progress) = &state.progress {
        apply_progress_lww(
            store, config, report, work_id, ext_id, &chapters, progress, now,
        )
        .await?;
    }
    Ok(())
}

/// Status last-write-wins: the remote timestamp (bookmark `addedAt` on the
/// official path, `updatedAt` on the rich path) against the library row's
/// `updated_at`. Ties keep the local side.
async fn apply_status_lww(
    store: &Store,
    report: &mut SyncReport,
    work_id: WorkId,
    ext_id: &str,
    raw_status: &str,
    remote_at: Timestamp,
    now: Timestamp,
) -> Result<()> {
    if !report.direction.pulls() {
        return Ok(());
    }
    let remote_status = map_remote_status(raw_status);
    let row = store.library().get(work_id).await?;
    match row {
        None => {
            // First time tracking: adopt the remote status outright.
            store.library().track(work_id, remote_status, now).await?;
            report.status_applied += 1;
        }
        Some(row) => {
            if row.status == remote_status {
                return Ok(());
            }
            if remote_at > row.updated_at {
                store
                    .library()
                    .set_status(work_id, remote_status, now)
                    .await?;
                report.status_applied += 1;
                report.conflicts.push(Conflict {
                    work_id,
                    ext_id: ext_id.to_string(),
                    kind: ConflictKind::Status,
                    winner: Winner::Remote,
                    local_at: Some(row.updated_at),
                    remote_at: Some(remote_at),
                    detail: format!(
                        "remote status {raw_status} at {} is newer; applied over the local {:?}",
                        remote_at.to_rfc3339(),
                        row.status.as_str()
                    ),
                });
            } else {
                report.conflicts.push(Conflict {
                    work_id,
                    ext_id: ext_id.to_string(),
                    kind: ConflictKind::Status,
                    winner: Winner::Local,
                    local_at: Some(row.updated_at),
                    remote_at: Some(remote_at),
                    detail: format!(
                        "local status {:?} at {} kept; remote {} at {} is not newer",
                        row.status.as_str(),
                        row.updated_at.to_rfc3339(),
                        raw_status,
                        remote_at.to_rfc3339()
                    ),
                });
            }
        }
    }
    Ok(())
}

/// Progress LWW on the official path: history is "last chapter read per
/// series", so a newer remote stamp marks everything through that chapter
/// read; an older one is ignored and reported.
#[allow(clippy::too_many_arguments)]
async fn apply_progress_lww(
    store: &Store,
    config: &AtsuConfig,
    report: &mut SyncReport,
    work_id: WorkId,
    ext_id: &str,
    chapters: &[Chapter],
    progress: &RemoteProgress,
    now: Timestamp,
) -> Result<()> {
    if !config.direction.pulls() {
        return Ok(());
    }
    let matched = chapters
        .iter()
        .find(|c| c.ch_key == progress.chapter_id)
        .or_else(|| {
            progress.chapter_number.and_then(|number| {
                chapters.iter().find(|c| {
                    c.ch_number
                        .is_some_and(|n| (n - number).abs() < f64::EPSILON)
                })
            })
        });
    let Some(matched) = matched else {
        report.note(format!(
            "remote chapter {} of {ext_id} has no local counterpart; progress not applied",
            progress.chapter_id
        ));
        return Ok(());
    };

    let local_at = matched.progress_at.max(matched.read_at);
    let Some(local_at) = local_at else {
        // Nothing local yet: take the remote read-through.
        apply_read_through(
            store, report, work_id, ext_id, chapters, matched.id, progress, now,
        )
        .await?;
        return Ok(());
    };
    if progress.read_at > local_at {
        apply_read_through(
            store, report, work_id, ext_id, chapters, matched.id, progress, now,
        )
        .await?;
    } else {
        let (winner, detail) = if progress.read_at < local_at {
            (
                Winner::Local,
                format!(
                    "local read state for chapter {} is newer ({}); remote history at {} ignored (the official API cannot push)",
                    matched.ch_key,
                    local_at.to_rfc3339(),
                    progress.read_at.to_rfc3339()
                ),
            )
        } else {
            (
                Winner::Local,
                format!(
                    "chapter {} timestamps tie ({}); the local state was kept",
                    matched.ch_key,
                    local_at.to_rfc3339()
                ),
            )
        };
        report.conflicts.push(Conflict {
            work_id,
            ext_id: ext_id.to_string(),
            kind: ConflictKind::Progress,
            winner,
            local_at: Some(local_at),
            remote_at: Some(progress.read_at),
            detail,
        });
    }
    Ok(())
}

/// Marks everything up to the matched chapter read at the remote timestamp
/// (history is "last chapter read", so earlier chapters were read too) and
/// records the resolution.
#[allow(clippy::too_many_arguments)]
async fn apply_read_through(
    store: &Store,
    report: &mut SyncReport,
    work_id: WorkId,
    ext_id: &str,
    chapters: &[Chapter],
    matched_id: ChapterId,
    progress: &RemoteProgress,
    now: Timestamp,
) -> Result<()> {
    let Some(matched) = chapters.iter().find(|c| c.id == matched_id) else {
        return Ok(());
    };
    let ids: Vec<ChapterId> = chapters
        .iter()
        .filter(|c| c.ord <= matched.ord)
        .map(|c| c.id)
        .collect();
    store
        .progress()
        .set_progress(&ids, 1.0, Some(progress.read_at), ProgressOrigin::Atsu, now)
        .await?;
    report.progress_applied += 1;
    report.conflicts.push(Conflict {
        work_id,
        ext_id: ext_id.to_string(),
        kind: ConflictKind::Progress,
        winner: Winner::Remote,
        local_at: matched.progress_at.max(matched.read_at),
        remote_at: Some(progress.read_at),
        detail: format!(
            "remote history (chapter {}, read {}) is newer; marked {} local chapter(s) read through it",
            matched.ch_key,
            progress.read_at.to_rfc3339(),
            ids.len()
        ),
    });
    Ok(())
}

// ---------------------------------------------------------------------------
// rich path (unofficial)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_lines)]
async fn run_rich(
    store: &Store,
    config: &AtsuConfig,
    core: &HttpCore,
    account_id: i64,
) -> Result<SyncReport> {
    let cookie = config
        .session_cookie
        .clone()
        .ok_or_else(|| Error::invalid("rich mode needs a session cookie in the configuration"))?;
    let rich = RichClient::new(core.clone(), config, cookie)?;

    let mut report = SyncReport {
        account_id,
        mode: "rich".to_string(),
        direction: config.direction,
        write_back: config.write_back,
        ..SyncReport::default()
    };

    let links = store.sync().links_for_account(account_id).await?;
    let items = library_items(store).await?;

    // 1. Resolve the remote library (bookmarks) to local works.
    let bookmarks = rich.bookmarks().await?;
    report.remote_library = bookmarks.len();
    let mut linked: Vec<(WorkId, String)> = links
        .iter()
        .map(|l| (WorkId(l.work_id.0), l.ext_id.clone()))
        .collect();
    for bookmark in &bookmarks {
        if linked.iter().any(|(_, ext)| *ext == bookmark.series_id) {
            continue;
        }
        let series = RemoteSeries {
            id: bookmark.series_id.clone(),
            title: bookmark.title.clone().unwrap_or_default(),
            english_title: None,
            url: None,
        };
        let identity = match rich.manga_identity(&bookmark.series_id).await {
            Ok(identity) => identity,
            Err(err) => {
                report.note(format!(
                    "identity lookup for {} failed: {err}",
                    bookmark.series_id
                ));
                None
            }
        };
        let decision = resolve_link(store, &links, &items, &series, identity.as_ref()).await?;
        match decision {
            LinkDecision::Attach(work_id) => {
                report.linked += 1;
                persist_link(
                    store,
                    account_id,
                    work_id,
                    &bookmark.series_id,
                    &RemoteSeriesState {
                        series,
                        status: bookmark
                            .bookmark_status
                            .clone()
                            .map(|s| (s, bookmark.updated_at.unwrap_or(Timestamp::UNIX_EPOCH))),
                        progress: None,
                    },
                    false,
                    Timestamp::now(),
                )
                .await?;
                linked.push((work_id, bookmark.series_id.clone()));
            }
            LinkDecision::Unlinked(reason) => {
                report.unlinked.push(UnlinkedSeries {
                    ext_id: bookmark.series_id.clone(),
                    title: bookmark.title.clone().unwrap_or_default(),
                    reason: reason.to_string(),
                });
            }
            // Already linked before this loop; handled in step 2.
            LinkDecision::Existing(_, _) => {}
        }
    }

    // 2. Per-chapter progress, statuses and ratings for every linked work.
    let refreshed_links = store.sync().links_for_account(account_id).await?;
    for (work_id, ext_id) in &linked {
        let link_id = refreshed_links
            .iter()
            .find(|l| l.ext_id == *ext_id)
            .map(|l| l.id);
        let outcome = apply_rich_series(
            store,
            config,
            &rich,
            &mut report,
            *work_id,
            ext_id,
            &bookmarks,
            Timestamp::now(),
        )
        .await;
        match outcome {
            Ok(()) => {
                if let Some(link_id) = link_id {
                    store
                        .sync()
                        .link_seen(link_id, Timestamp::now(), report.pending_push(*work_id))
                        .await?;
                }
            }
            Err(Error::NotFound(_)) => {
                report.note(format!(
                    "series {ext_id} vanished from the remote library; link kept for the next run"
                ));
            }
            Err(e) => return Err(e),
        }
    }

    Ok(report)
}

/// Progress + status + rating merge for one linked series on the rich path.
/// Order matters: status and rating compare against `library.updated_at`,
/// which progress applications bump, so they run first.
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
async fn apply_rich_series(
    store: &Store,
    config: &AtsuConfig,
    rich: &RichClient,
    report: &mut SyncReport,
    work_id: WorkId,
    ext_id: &str,
    bookmarks: &[RichBookmark],
    now: Timestamp,
) -> Result<()> {
    let chapters = atsu_chapters(store, work_id).await?;
    let rows = rich.all_chapters(ext_id).await?;
    let with_progress = rows.iter().filter(|r| r.progress.is_some()).count();
    report.remote_history += with_progress;
    if chapters.is_empty() && with_progress > 0 {
        report.note(format!(
            "linked work for {ext_id} has no local atsu chapters yet; per-chapter progress not applied"
        ));
    }

    if config.direction.pulls() {
        // Status and rating from the bookmark row (before progress, which
        // bumps `library.updated_at`).
        if let Some(bookmark) = bookmarks.iter().find(|b| b.series_id == *ext_id) {
            if let Some(raw_status) = bookmark.bookmark_status.as_deref() {
                let remote_at = bookmark.updated_at.unwrap_or(Timestamp::UNIX_EPOCH);
                apply_status_lww(store, report, work_id, ext_id, raw_status, remote_at, now)
                    .await?;
            }
            if let Some(rating) = bookmark.rating {
                let row = store.library().get(work_id).await?;
                let newer = row
                    .as_ref()
                    .is_none_or(|r| bookmark.updated_at.is_none_or(|at| at > r.updated_at));
                if newer && row.is_none_or(|r| (r.rating - rating).abs() > f64::EPSILON) {
                    store.library().set_rating(work_id, rating, now).await?;
                    report.ratings_applied += 1;
                }
            }
        }

        // Per-chapter progress: remote ts vs the chapter's own local stamps.
        let mut local_newest: Option<Timestamp> = None;
        let mut remote_newest: Option<Timestamp> = None;
        let mut applied = 0usize;
        for row in &rows {
            let Some(progress) = &row.progress else {
                continue;
            };
            let Some(remote_at) = progress.ts.map(|t| t.0).or(row.created_at.map(|t| t.0)) else {
                continue;
            };
            remote_newest =
                Some(remote_newest.map_or(remote_at, |old: Timestamp| old.max(remote_at)));
            let Some(local) = chapters.iter().find(|c| c.ch_key == row.id) else {
                continue;
            };
            let local_at = local.progress_at.max(local.read_at);
            local_newest = local_at.map_or(local_newest, |t: Timestamp| {
                Some(local_newest.map_or(t, |old| old.max(t)))
            });
            if local_at.is_some_and(|t| remote_at <= t) {
                continue; // Local already has this state or a newer one.
            }
            store
                .progress()
                .set_progress(
                    &[local.id],
                    progress.local_fraction(),
                    progress.is_complete().then_some(remote_at),
                    ProgressOrigin::Atsu,
                    now,
                )
                .await?;
            applied += 1;
        }
        report.progress_applied += applied;

        if applied > 0 {
            report.conflicts.push(Conflict {
                work_id,
                ext_id: ext_id.to_string(),
                kind: ConflictKind::Progress,
                winner: Winner::Remote,
                local_at: local_newest,
                remote_at: remote_newest,
                detail: format!("applied {applied} remote chapter progress row(s)"),
            });
        } else if let (Some(local), Some(remote)) = (local_newest, remote_newest)
            && local > remote
            && config.direction.pushes()
        {
            report.conflicts.push(Conflict {
                work_id,
                ext_id: ext_id.to_string(),
                kind: ConflictKind::Progress,
                winner: Winner::Local,
                local_at: Some(local),
                remote_at: Some(remote),
                detail: "local progress is newer than the site's; push handled below".to_string(),
            });
        }
    }

    // Optional unofficial write-back.
    if config.direction.pushes() && config.write_back {
        push_rich_progress(rich, report, work_id, ext_id, &chapters, &rows).await?;
    }
    Ok(())
}

/// Builds `syncProgress` rows from local chapters that are newer than the
/// site's rows and writes them (**unofficial**, only when enabled).
async fn push_rich_progress(
    rich: &RichClient,
    report: &mut SyncReport,
    work_id: WorkId,
    ext_id: &str,
    chapters: &[Chapter],
    rows: &[RichChapterRow],
) -> Result<()> {
    let mut out: Vec<ProgressWriteRow> = Vec::new();
    for chapter in chapters {
        let Some(at) = chapter.progress_at.or(chapter.read_at) else {
            continue;
        };
        let remote_at = remote_row_time(rows, &chapter.ch_key);
        if remote_at.is_some_and(|remote| remote >= at) {
            continue; // The site already has this state (or newer).
        }
        let Some(scanlation_id) = chapter
            .extras
            .get("source")
            .and_then(serde_json::Value::as_str)
            .map(ToString::to_string)
        else {
            report.note(format!(
                "local chapter {} of {ext_id} has no scanlation id recorded; write-back skipped for it",
                chapter.ch_key
            ));
            continue;
        };
        // The site's completion rule: page = pages-1, frac = 1 (report 04 §4).
        // Partial progress maps a local 0..1 fraction onto (page, frac).
        let pages = chapter.page_count.unwrap_or(1).max(1);
        let pages_f = crate::rich::pages_f64(pages);
        let progress = chapter.progress.clamp(0.0, 1.0);
        let complete = progress >= 1.0;
        #[allow(clippy::cast_possible_truncation)] // floored and clamped below
        let page = if complete {
            pages - 1
        } else {
            let raw = (progress * pages_f).floor() as i64;
            raw.clamp(0, pages - 1)
        };
        let frac = if complete {
            1.0
        } else {
            (progress * pages_f) - f64::from(u32::try_from(page).unwrap_or(0))
        };
        out.push(ProgressWriteRow {
            manga_scanlation_id: scanlation_id,
            manga_id: ext_id.to_string(),
            chapter_id: chapter.ch_key.clone(),
            page,
            pages,
            frac: frac.clamp(0.0, 1.0),
            ts: at.as_millis(),
            strip: false,
        });
    }
    if out.is_empty() {
        return Ok(());
    }
    let count = out.len();
    rich.write_progress(&out).await?;
    report.pushed += count;
    tracing::debug!(
        work = work_id.0,
        series = ext_id,
        pushed = count,
        "atsu write-back"
    );
    Ok(())
}

/// The remote timestamp of one chapter row (progress `ts`, else `createdAt`).
fn remote_row_time(rows: &[RichChapterRow], ch_key: &str) -> Option<Timestamp> {
    rows.iter().find(|r| r.id == ch_key).and_then(|r| {
        r.progress
            .as_ref()
            .and_then(|p| p.ts)
            .map(|t| t.0)
            .or(r.created_at.map(|t| t.0))
    })
}

// ---------------------------------------------------------------------------
// linking
// ---------------------------------------------------------------------------

enum LinkDecision {
    /// An existing link row (id) for this account/work.
    Existing(i64, WorkId),
    /// Attach this remote series to a local work (no link row yet).
    Attach(WorkId),
    /// No local counterpart.
    Unlinked(&'static str),
}

fn work_id_of(decision: &LinkDecision) -> WorkId {
    match decision {
        LinkDecision::Existing(_, work_id) | LinkDecision::Attach(work_id) => *work_id,
        LinkDecision::Unlinked(_) => WorkId(0),
    }
}

/// Persists (or refreshes) the link row for one resolved series.
async fn persist_link(
    store: &Store,
    account_id: i64,
    work_id: WorkId,
    ext_id: &str,
    state: &RemoteSeriesState,
    dirty: bool,
    now: Timestamp,
) -> Result<()> {
    let remote_updated_at = [
        state.status.as_ref().map(|(_, at)| *at),
        state.progress.as_ref().map(|p| p.read_at),
    ]
    .into_iter()
    .flatten()
    .max();
    store
        .sync()
        .link(&NewSyncLink {
            account_id,
            work_id,
            ext_id: ext_id.to_string(),
            remote_status: state.status.as_ref().map(|(raw, _)| raw.clone()),
            remote_updated_at,
            last_seen_at: Some(now),
            dirty,
        })
        .await
}

/// The work's chapters at the atsu provider, if it has an atsu source.
async fn atsu_chapters(store: &Store, work_id: WorkId) -> Result<Vec<Chapter>> {
    let sources = store.sources().list_for_work(work_id).await?;
    let Some(source) = sources.iter().find(|s| s.provider == PROVIDER) else {
        return Ok(Vec::new());
    };
    store.chapters().list_for_source(source.id).await
}

/// The whole library for id/title matching.
async fn library_items(store: &Store) -> Result<Vec<LibraryItem>> {
    store
        .library()
        .list(&LibraryQuery {
            limit: LIBRARY_SCAN_LIMIT,
            ..LibraryQuery::default()
        })
        .await
}

/// Resolves a remote series to a local work: existing link, local atsu
/// source id, AniList/MAL ids, then normalised title + author.
async fn resolve_link(
    store: &Store,
    links: &[SyncLink],
    items: &[LibraryItem],
    series: &RemoteSeries,
    identity: Option<&RemoteIdentity>,
) -> Result<LinkDecision> {
    // 1. An existing link row wins (stable across renames).
    if let Some(link) = links.iter().find(|l| l.ext_id == series.id) {
        return Ok(LinkDecision::Existing(link.id, WorkId(link.work_id.0)));
    }
    // 2. A local atsu source with the same site id is the same work.
    if let Some(source) = store
        .sources()
        .by_provider_ext(PROVIDER, &series.id)
        .await?
    {
        return Ok(LinkDecision::Attach(source.work_id));
    }
    let Some(identity) = identity else {
        return Ok(LinkDecision::Unlinked("no identity block available"));
    };
    // 3. AniList id.
    if let Some(anilist) = non_empty(identity.anilist_id.as_deref())
        && let Some(item) = items.iter().find(|it| {
            it.ext_ids
                .get(ext_ids::ANILIST)
                .is_some_and(|v| v == anilist)
        })
    {
        return Ok(LinkDecision::Attach(item.work_id));
    }
    // 4. MAL id.
    if let Some(mal) = non_empty(identity.mal_id.as_deref())
        && let Some(item) = items
            .iter()
            .find(|it| it.ext_ids.get(ext_ids::MAL).is_some_and(|v| v == mal))
    {
        return Ok(LinkDecision::Attach(item.work_id));
    }
    // 5. Normalised title + author (both required; gives up otherwise).
    let author = identity.primary_author();
    let remote_titles = [series.title.as_str(), identity.title.as_str()]
        .into_iter()
        .chain(identity.english_title.iter().map(String::as_str))
        .chain(series.english_title.iter().map(String::as_str))
        .filter(|t| !t.trim().is_empty())
        .map(normalise_title)
        .collect::<Vec<_>>();
    if !remote_titles.is_empty()
        && let Some(author) = author.filter(|a| !normalise_title(a).is_empty())
        && let Some(item) = items.iter().find(|it| {
            remote_titles.contains(&normalise_title(&it.title))
                && normalise_title(&it.author) == normalise_title(author)
        })
    {
        return Ok(LinkDecision::Attach(item.work_id));
    }
    Ok(LinkDecision::Unlinked(
        "no id, source or title+author match",
    ))
}

/// Filters out empty/whitespace optionals.
fn non_empty(value: Option<&str>) -> Option<&str> {
    value.filter(|v| !v.trim().is_empty())
}

/// Normalises a title/author for comparison: lowercase alphanumeric runs.
#[must_use]
pub fn normalise_title(value: &str) -> String {
    value
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect::<String>()
        .to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalisation_is_alphanumeric_lowercase() {
        assert_eq!(normalise_title("Witch Hat Atelier!"), "witchhatatelier");
        assert_eq!(normalise_title("とんぼ綴り"), normalise_title("とんぼ綴り"));
        assert_eq!(normalise_title("  A-B_C  "), "abc");
        assert!(normalise_title(" ... ").is_empty());
    }
}
