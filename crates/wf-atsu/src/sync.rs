//! Account sync: pull the remote library and reading progress, link remote
//! series to local works, and merge both sides so that nothing read or
//! decided here is ever lost or rewritten, and a round in which neither side
//! moved reports nothing.
//!
//! **Reading progress** (official history names, per series, the last
//! chapter read and when). Position comes before clocks: when atsu.moe has
//! read further than anything read here, that is new information and the
//! chapters up to it are recorded as read there, whatever the two clocks
//! say. When the owner is at least as far here, atsu.moe only adds chapters
//! skipped here, and only when it read them after the latest local change.
//! A chapter atsu.moe has started but not finished is opened at its first
//! page, never marked read. A chapter already read here keeps its original
//! read date and origin, and the continue-reading position only moves
//! forward, to atsu.moe's chapter, never back to an earlier one.
//!
//! **Idempotence.** Applying the same remote state twice changes nothing the
//! second time. A disagreement that cannot be resolved here (reading the
//! official API has no way to push) is reported once, when it first appears,
//! and then lives as the link's `dirty` flag, which is only set when the
//! configured direction pushes.
//!
//! **Status.** Neither path carries a status-change time (the official API
//! gives the bookmark date only), so statuses are compared against what the
//! previous round observed on atsu.moe: a status that changed there since
//! the last look is applied, unless the local status also changed in the
//! meantime. The first round has no history and applies atsu.moe's status
//! only when the bookmark is newer than the last local change. A spelling
//! this tracker does not know leaves the local status alone.
//!
//! **Linking** order: an existing `sync_links` row, then the local atsu.moe
//! source with the same site id, then `AniList` and MAL ids, then normalised
//! title plus author. Identity blocks cost one request each, so they are
//! looked up only for series that are not linked yet and then cached on the
//! account (`sync_accounts.options`) for a week: never-fetched series first,
//! then least recently fetched, stopping at the first rate limit. The rest
//! carry over to the next round.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use wf_core::events::{Event, EventKind};
use wf_core::ids::WorkId;
use wf_core::time::Timestamp;
use wf_core::{Error, Result};
use wf_engine::types::ext_ids;
use wf_store::{
    Chapter, LibraryItem, LibraryQuery, LibraryRow, NewSyncLink, ProgressOrigin, RemoteProgress,
    Store, SyncAccount, SyncLink,
};

use crate::PROVIDER;
use crate::client::{AtsuApi, HttpCore, RemoteIdentity, RemoteSeries, map_remote_status};
use crate::config::{AtsuConfig, SyncDirection};
use crate::crypto::SecretCipher;
use crate::oauth::TokenHandle;
use crate::rich::{ProgressWriteRow, RichBookmark, RichChapterRow, RichClient};

/// Upper bound on library rows scanned for linking (the whole library).
const LIBRARY_SCAN_LIMIT: i64 = 10_000;

/// How long a cached identity block is trusted before it is fetched again.
const IDENTITY_TTL: Duration = Duration::from_hours(7 * 24);

/// Identity lookups that fail for another reason than the rate limit before
/// the round stops asking (the site is down or the route moved).
const MAX_LOOKUP_FAILURES: usize = 3;

/// Rows per `syncProgress` write; the site's own reader posts small batches.
const WRITE_BATCH: usize = 100;

/// Key under `sync_accounts.options` holding the identity cache.
const OPTIONS_IDENTITIES: &str = "identityCache";

const LOOKUP_FAILED: &str = "its identity lookup failed this round; it is retried next round";

/// Why a series the round stopped asking about is unlinked.
const LOOKUP_DEFERRED: &str = "it was not looked up this round because atsu.moe's request limit was reached; it is linked in a later round";

/// Which side won a comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Winner {
    /// The local state was kept.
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

/// One resolution of a disagreement between the two sides. Nothing is ever
/// silently overwritten: every applied or kept difference is listed once,
/// when it is decided.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Conflict {
    /// The linked local work.
    pub work_id: WorkId,
    /// The remote series id.
    pub ext_id: String,
    /// What disagreed.
    pub kind: ConflictKind,
    /// Who won.
    pub winner: Winner,
    /// Local timestamp of the competing state, when one existed.
    pub local_at: Option<Timestamp>,
    /// Remote timestamp of the competing state, when one existed.
    pub remote_at: Option<Timestamp>,
    /// Human-readable summary (no secrets).
    pub detail: String,
}

/// A remote series that is not linked to any local work.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnlinkedSeries {
    /// Remote series id.
    pub ext_id: String,
    /// Remote title (when known).
    pub title: String,
    /// Why it is not linked.
    pub reason: String,
}

/// The result of one sync round.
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
    /// Remote history rows seen (official), or remote chapter rows that
    /// carry progress (rich).
    pub remote_history: usize,
    /// Works linked for the first time this round.
    pub linked: usize,
    /// Links that already existed and were merged again.
    pub refreshed: usize,
    /// Remote progress applications: series (official) or chapters (rich).
    pub progress_applied: usize,
    /// Remote status applications.
    pub status_applied: usize,
    /// Remote rating applications (rich path only).
    pub ratings_applied: usize,
    /// Rows written to the site (unofficial rich write-back only).
    pub pushed: usize,
    /// Every difference decided this round.
    pub conflicts: Vec<Conflict>,
    /// Remote series that are not linked to a local work.
    pub unlinked: Vec<UnlinkedSeries>,
    /// Non-fatal notes (unsupported capabilities, skipped rows).
    pub notes: Vec<String>,
    /// Identity blocks fetched from the site this round (one request each).
    pub identities_fetched: usize,
    /// Series whose identity lookup was put off to a later round.
    pub identities_deferred: usize,
}

impl SyncReport {
    /// Appends a note (deduplicated).
    fn note(&mut self, text: impl Into<String>) {
        let text = text.into();
        if !self.notes.contains(&text) {
            self.notes.push(text);
        }
    }
}

// ---------------------------------------------------------------------------
// entry point
// ---------------------------------------------------------------------------

/// Runs one sync round for one atsu.moe account with its own request budget.
///
/// See [`run_account_with`] when several rounds (or several accounts) should
/// share one budget, which is the polite way to run them.
///
/// # Errors
/// As [`run_account_with`].
pub async fn run_account(
    store: &Store,
    config: &AtsuConfig,
    account_id: i64,
) -> Result<SyncReport> {
    run_account_with(store, config, HttpCore::new(config)?, account_id).await
}

/// Runs one sync round for one atsu.moe account: pull the remote library and
/// history (official) or bookmarks and per-chapter progress (rich), link
/// remote series to local works, merge both sides, persist link state and
/// append a `SyncChanged` event.
///
/// The account row's `mode` selects the path: `rich` (unofficial, needs a
/// session cookie in the config) or anything else for the official OAuth
/// path. On success the account is marked `connected` with a fresh
/// `last_sync_at`; on failure it is marked `error` with the message, or
/// `disconnected` when atsu.moe rejected the credentials.
///
/// # Errors
/// Authentication (missing/rejected credentials), rate limiting, transport
/// and storage errors; the error type lets the job queue decide on retry.
pub async fn run_account_with(
    store: &Store,
    config: &AtsuConfig,
    core: HttpCore,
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

    let cipher = SecretCipher::new(config.encryption_key.clone())?;
    let rich = account.mode.trim().eq_ignore_ascii_case("rich");
    let result = if rich {
        let mut round = Round::new(store, config, &account, account_id).await?;
        let mut report = SyncReport {
            account_id,
            mode: "rich".to_string(),
            direction: config.direction,
            write_back: config.write_back,
            ..SyncReport::default()
        };
        let outcome = run_rich(&mut round, &mut report, &core, config).await;
        outcome.map(|()| report)
    } else {
        run_official(store, config, &core, &cipher, &account, account_id).await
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
                    "refreshed": report.refreshed,
                    "progress_applied": report.progress_applied,
                    "status_applied": report.status_applied,
                    "ratings_applied": report.ratings_applied,
                    "pushed": report.pushed,
                    "conflicts": report.conflicts.len(),
                    "unlinked": report.unlinked.len(),
                    "identities_fetched": report.identities_fetched,
                    "identities_deferred": report.identities_deferred,
                }),
            );
            store.events().append(&event).await?;
        }
        Err(err) => {
            // Persist the failure for the UI; never swallow the error.
            let status = if matches!(err, Error::Unauthenticated(_)) {
                "disconnected"
            } else {
                "error"
            };
            store
                .sync()
                .account_set_status(account_id, status, Some(&err.to_string()), None, now)
                .await?;
        }
    }
    result
}

// ---------------------------------------------------------------------------
// the round: links, library, identity cache
// ---------------------------------------------------------------------------

/// How one remote series resolved against the local library.
#[derive(Debug, Clone)]
enum Resolved {
    /// An existing link row, as it was when the round started.
    Linked(SyncLink),
    /// Linked by this round; its link row is written after the merge.
    Fresh(WorkId),
    /// No local counterpart.
    Unlinked(&'static str),
}

/// The client a round asks for identity blocks.
enum Remote<'a> {
    Official(&'a AtsuApi),
    Rich(&'a RichClient),
}

impl Remote<'_> {
    async fn identity(&self, ext_id: &str) -> Result<Option<RemoteIdentity>> {
        match self {
            Self::Official(api) => api.series_identity(ext_id).await,
            Self::Rich(rich) => rich.manga_identity(ext_id).await,
        }
    }
}

/// Identity blocks already looked up for this account, kept on the account
/// row so a series is asked for at most once a week.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct IdentityCache {
    #[serde(default)]
    series: BTreeMap<String, CachedIdentity>,
}

/// One cached identity block. `identity` is `None` when the site has none
/// for the series; that answer is cached too, so it is not asked for again.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedIdentity {
    #[serde(default)]
    identity: Option<RemoteIdentity>,
    fetched_at: Timestamp,
}

impl IdentityCache {
    /// The cached block for a series while it is fresh.
    fn fresh(&self, ext_id: &str, now: Timestamp) -> Option<&CachedIdentity> {
        self.series
            .get(ext_id)
            .filter(|entry| now < entry.fetched_at.plus(IDENTITY_TTL))
    }

    /// When a series was last looked up (`None`: never).
    fn fetched_at(&self, ext_id: &str) -> Option<Timestamp> {
        self.series.get(ext_id).map(|entry| entry.fetched_at)
    }

    fn record(&mut self, ext_id: &str, identity: Option<RemoteIdentity>, now: Timestamp) {
        self.series.insert(
            ext_id.to_string(),
            CachedIdentity {
                identity,
                fetched_at: now,
            },
        );
    }

    /// Forgets stale blocks of series the remote side no longer lists.
    fn prune(&mut self, seen: &BTreeSet<String>, now: Timestamp) -> bool {
        let before = self.series.len();
        self.series
            .retain(|id, entry| seen.contains(id) || now < entry.fetched_at.plus(IDENTITY_TTL));
        before != self.series.len()
    }
}

/// Everything one sync round shares.
struct Round<'a> {
    store: &'a Store,
    config: &'a AtsuConfig,
    account_id: i64,
    /// The account's options as they were when the round started.
    options: serde_json::Value,
    /// Links as they were when the round started: the baseline against
    /// which remote and local changes are told apart.
    links: Vec<SyncLink>,
    /// The whole local library, for matching by id and by title.
    items: Vec<LibraryItem>,
    identities: IdentityCache,
    seen: BTreeSet<String>,
    now: Timestamp,
    fetched: usize,
    deferred: usize,
    failed: usize,
    last_error: Option<String>,
    cache_changed: bool,
}

impl<'a> Round<'a> {
    async fn new(
        store: &'a Store,
        config: &'a AtsuConfig,
        account: &SyncAccount,
        account_id: i64,
    ) -> Result<Self> {
        let links = store.sync().links_for_account(account_id).await?;
        let items = library_items(store).await?;
        // A damaged cache only costs requests: start over rather than fail.
        let identities = account
            .options
            .get(OPTIONS_IDENTITIES)
            .and_then(|value| serde_json::from_value(value.clone()).ok())
            .unwrap_or_default();
        Ok(Self {
            store,
            config,
            account_id,
            options: account.options.clone(),
            links,
            items,
            identities,
            seen: BTreeSet::new(),
            now: Timestamp::now(),
            fetched: 0,
            deferred: 0,
            failed: 0,
            last_error: None,
            cache_changed: false,
        })
    }

    /// The link row of one remote series as it was when the round started.
    fn link_of(&self, ext_id: &str) -> Option<SyncLink> {
        self.links.iter().find(|l| l.ext_id == ext_id).cloned()
    }

    /// Resolves one remote series as far as the given evidence allows.
    fn resolve(
        &self,
        series: &RemoteSeries,
        source: Option<WorkId>,
        identity: Option<&RemoteIdentity>,
    ) -> Resolved {
        // 1. An existing link row wins (stable across renames).
        if let Some(link) = self.links.iter().find(|l| l.ext_id == series.id) {
            return Resolved::Linked(link.clone());
        }
        // 2. A local atsu.moe source with the same site id is the same work.
        if let Some(work_id) = source {
            return Resolved::Fresh(work_id);
        }
        // 3-5. Ids, then title and author.
        let Some(identity) = identity else {
            return Resolved::Unlinked(
                "the site offers no identity block for this series and no local work carries its id",
            );
        };
        if let Some(work_id) = self.by_identity(series, identity) {
            return Resolved::Fresh(work_id);
        }
        Resolved::Unlinked("no local work shares its ids, source, or title and author")
    }

    /// `AniList` id, then MAL id, then normalised title plus author (both are
    /// required; a title alone gives up).
    fn by_identity(&self, series: &RemoteSeries, identity: &RemoteIdentity) -> Option<WorkId> {
        if let Some(anilist) = non_empty(identity.anilist_id.as_deref())
            && let Some(item) = self.items.iter().find(|it| {
                it.ext_ids
                    .get(ext_ids::ANILIST)
                    .is_some_and(|known| known == anilist)
            })
        {
            return Some(item.work_id);
        }
        if let Some(mal) = non_empty(identity.mal_id.as_deref())
            && let Some(item) = self.items.iter().find(|it| {
                it.ext_ids
                    .get(ext_ids::MAL)
                    .is_some_and(|known| known == mal)
            })
        {
            return Some(item.work_id);
        }
        let author = identity
            .primary_author()
            .filter(|author| !normalise_title(author).is_empty())?;
        let remote_titles: BTreeSet<String> = [series.title.as_str(), identity.title.as_str()]
            .into_iter()
            .chain(identity.english_title.iter().map(String::as_str))
            .chain(series.english_title.iter().map(String::as_str))
            .map(normalise_title)
            .filter(|title| !title.is_empty())
            .collect();
        self.items
            .iter()
            .find(|it| {
                remote_titles.contains(&normalise_title(&it.title))
                    && normalise_title(&it.author) == normalise_title(author)
            })
            .map(|it| it.work_id)
    }

    /// Links every remote series. A link, a local source or a fresh cached
    /// identity block settles a series without the network; every other
    /// series costs one identity lookup, never-fetched first and then least
    /// recently fetched, and the lookups stop at the first rate limit.
    async fn link_all(
        &mut self,
        remote: &Remote<'_>,
        series: &[RemoteSeries],
    ) -> Result<Vec<(String, Resolved)>> {
        let mut out = Vec::with_capacity(series.len());
        let mut to_fetch = Vec::new();
        for (index, entry) in series.iter().enumerate() {
            self.seen.insert(entry.id.clone());
            let source = self
                .store
                .sources()
                .by_provider_ext(PROVIDER, &entry.id)
                .await?
                .map(|source| source.work_id);
            let cached = self.identities.fresh(&entry.id, self.now);
            let settled = self.resolve(
                entry,
                source,
                cached.and_then(|entry| entry.identity.as_ref()),
            );
            match settled {
                Resolved::Unlinked(_) if cached.is_none() => {
                    to_fetch.push((self.identities.fetched_at(&entry.id), index));
                }
                settled => out.push((entry.id.clone(), settled)),
            }
        }
        // `None` sorts before `Some`: series never asked for go first.
        to_fetch.sort_unstable();

        let total = to_fetch.len();
        let mut done = 0usize;
        let mut stopped: Option<&'static str> = None;
        for (_, index) in &to_fetch {
            let entry = &series[*index];
            let ext_id = entry.id.clone();
            let identity = match remote.identity(&ext_id).await {
                Ok(identity) => identity,
                Err(Error::RateLimited { .. }) => {
                    // The gate refuses without touching the wire from here on:
                    // leave the rest for the next round instead of failing it.
                    self.deferred = total - done;
                    stopped = Some(LOOKUP_DEFERRED);
                    break;
                }
                Err(err) => {
                    self.failed += 1;
                    self.last_error = Some(err.to_string());
                    done += 1;
                    out.push((ext_id, Resolved::Unlinked(LOOKUP_FAILED)));
                    if self.failed >= MAX_LOOKUP_FAILURES {
                        self.deferred = total - done;
                        stopped = Some(LOOKUP_DEFERRED);
                        break;
                    }
                    continue;
                }
            };
            done += 1;
            self.fetched += 1;
            self.identities.record(&ext_id, identity.clone(), self.now);
            self.cache_changed = true;
            let resolved = self.resolve(entry, None, identity.as_ref());
            out.push((ext_id, resolved));
        }
        // Series the round stopped short of are still named, with the reason.
        if let Some(reason) = stopped {
            out.extend(to_fetch[done..].iter().map(|(_, index)| {
                let entry = &series[*index];
                (entry.id.clone(), Resolved::Unlinked(reason))
            }));
        }
        self.cache_changed |= self.identities.prune(&self.seen, self.now);
        Ok(out)
    }

    /// Moves the linking counters and notes into the report and saves the
    /// identity cache.
    async fn finish(&self, report: &mut SyncReport) -> Result<()> {
        report.identities_fetched = self.fetched;
        report.identities_deferred = self.deferred;
        if self.deferred > 0 {
            report.note(format!(
                "{} series could not be looked up this round because atsu.moe's request limit was reached; linking continues over the next rounds",
                self.deferred
            ));
        }
        if self.failed > 0 {
            let last = self.last_error.as_deref().unwrap_or("unknown error");
            report.note(format!(
                "{} identity lookup(s) failed{}; they are retried next round",
                self.failed,
                if self.failed == 1 {
                    format!(" ({last})")
                } else {
                    String::new()
                }
            ));
        }
        if !self.cache_changed {
            return Ok(());
        }
        let mut options = if self.options.is_object() {
            self.options.clone()
        } else {
            serde_json::json!({})
        };
        options[OPTIONS_IDENTITIES] = serde_json::to_value(&self.identities)?;
        self.store
            .sync()
            .account_set_options(self.account_id, &options, self.now)
            .await
    }

    /// Writes the link row after a merge: what the remote side showed, that
    /// it was seen now, and whether local reading is waiting for a push.
    async fn stamp_link(
        &self,
        target: Target<'_>,
        remote_status: Option<&str>,
        remote_updated_at: Option<Timestamp>,
        dirty: bool,
    ) -> Result<()> {
        self.store
            .sync()
            .link(&NewSyncLink {
                account_id: self.account_id,
                work_id: target.work_id,
                ext_id: target.ext_id.to_string(),
                remote_status: remote_status.map(ToString::to_string),
                remote_updated_at,
                last_seen_at: Some(self.now),
                dirty,
            })
            .await
    }
}

/// The local work and remote series one merge step is about.
#[derive(Debug, Clone, Copy)]
struct Target<'a> {
    work_id: WorkId,
    ext_id: &'a str,
    /// The link as it was when the round started (`None` for a new link).
    link: Option<&'a SyncLink>,
}

/// Filters out empty/whitespace optionals.
fn non_empty(value: Option<&str>) -> Option<&str> {
    value.filter(|value| !value.trim().is_empty())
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

// ---------------------------------------------------------------------------
// official path
// ---------------------------------------------------------------------------

/// Aggregated remote state for one series (library + history rows).
#[derive(Debug, Clone, Default)]
struct RemoteSeriesState {
    series: RemoteSeries,
    /// The raw remote status and the only date the official API gives for
    /// it: when the series was bookmarked.
    status: Option<(String, Timestamp)>,
    progress: Option<RemotePosition>,
}

/// The remote reading position of one series: the last chapter read there.
#[derive(Debug, Clone)]
struct RemotePosition {
    chapter_id: String,
    chapter_number: Option<f64>,
    /// Whether that chapter was finished (`false`: the owner is inside it).
    completed: bool,
    read_at: Timestamp,
}

async fn run_official(
    store: &Store,
    config: &AtsuConfig,
    core: &HttpCore,
    cipher: &SecretCipher,
    account: &SyncAccount,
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
    let mut round = Round::new(store, config, account, account_id).await?;

    let mut states: BTreeMap<String, RemoteSeriesState> = BTreeMap::new();
    for entry in library {
        let state = states.entry(entry.series.id.clone()).or_default();
        state.series = entry.series.clone();
        state.status = Some((
            entry.status,
            entry.added_at.map_or(Timestamp::UNIX_EPOCH, |at| at.0),
        ));
    }
    for entry in history {
        let state = states.entry(entry.series.id.clone()).or_default();
        if state.series.id.is_empty() {
            state.series = entry.series.clone();
        }
        let Some(read_at) = entry.read_at.map(|at| at.0) else {
            continue;
        };
        let progress = RemotePosition {
            chapter_id: entry.chapter.id.clone(),
            chapter_number: entry.chapter.number,
            completed: entry.completed,
            read_at,
        };
        // The endpoint returns the last chapter read per series; keep the
        // newest anyway (guards against odd server orderings).
        if state
            .progress
            .as_ref()
            .is_none_or(|known| known.read_at < progress.read_at)
        {
            state.progress = Some(progress);
        }
    }

    let list: Vec<RemoteSeries> = states.values().map(|s| s.series.clone()).collect();
    let resolved = round.link_all(&Remote::Official(&api), &list).await?;
    round.finish(&mut report).await?;

    for (ext_id, resolution) in resolved {
        let Some(state) = states.remove(&ext_id) else {
            continue;
        };
        let link = round.link_of(&ext_id);
        let target = Target {
            work_id: match resolution {
                Resolved::Linked(link) => link.work_id,
                Resolved::Fresh(work_id) => work_id,
                Resolved::Unlinked(reason) => {
                    report.unlinked.push(UnlinkedSeries {
                        ext_id,
                        title: state.series.title,
                        reason: reason.to_string(),
                    });
                    continue;
                }
            },
            ext_id: &ext_id,
            link: link.as_ref(),
        };
        if link.is_some() {
            report.refreshed += 1;
        } else {
            report.linked += 1;
        }
        apply_official(&round, &mut report, target, &state).await?;
    }
    Ok(report)
}

/// Merges the remote state of one series into its local work: the status
/// first, then the reading progress (status comparisons use the library
/// row's `updated_at`, which progress applications bump).
async fn apply_official(
    round: &Round<'_>,
    report: &mut SyncReport,
    target: Target<'_>,
    state: &RemoteSeriesState,
) -> Result<()> {
    let store = round.store;
    let pushes = round.config.direction.pushes();
    let was_dirty = target.link.is_some_and(|link| link.dirty);
    let mut dirty = was_dirty;
    let row = store.library().get(target.work_id).await?;

    if let Some((raw, stamp)) = &state.status {
        let status_dirty = apply_status(round, report, target, row.as_ref(), raw, *stamp).await?;
        dirty |= status_dirty;
    }

    let chapters = atsu_chapters(store, target.work_id).await?;
    if let Some(progress) = &state.progress {
        if chapters.is_empty() {
            if round.config.direction.pulls() {
                report.note(format!(
                    "{} is linked, but the work has no atsu.moe source yet; add atsu.moe as a source to sync its reading progress",
                    target.ext_id
                ));
            }
        } else {
            let ahead =
                apply_official_progress(round, report, target, &chapters, row.as_ref(), progress)
                    .await?;
            if pushes && ahead && !was_dirty {
                report_local_ahead(report, target, &chapters, progress.read_at);
                dirty = true;
            }
        }
    } else if pushes && !was_dirty && chapters.iter().any(|c| c.read_at.is_some()) {
        // Read here, never opened there, and nothing on that side to compare.
        report_local_ahead(report, target, &chapters, Timestamp::UNIX_EPOCH);
        dirty = true;
    }

    if pushes && dirty && !was_dirty {
        report.note(
            "reading done here is ahead of atsu.moe; the official API has no write scopes, so it stays local until the session path's write-back is enabled",
        );
    }
    let remote_updated_at = [
        state.status.as_ref().map(|(_, stamp)| *stamp),
        state.progress.as_ref().map(|p| p.read_at),
    ]
    .into_iter()
    .flatten()
    .max();
    round
        .stamp_link(
            target,
            state.status.as_ref().map(|(raw, _)| raw.as_str()),
            remote_updated_at,
            dirty,
        )
        .await
}

/// What atsu.moe's position would change here.
struct OfficialChange<'c> {
    /// The chapter atsu.moe names.
    matched: &'c Chapter,
    /// Unread chapters before it (read there if atsu.moe got past them).
    skipped_here: Vec<&'c Chapter>,
    /// Whether the named chapter itself must be recorded.
    wants_matched: bool,
    /// Whether the continue-reading position here lies before, or on, it.
    beyond: bool,
    /// The position to record on the named chapter.
    position: f64,
}

/// The highest position of a chapter read here.
fn read_frontier(chapters: &[Chapter]) -> Option<i64> {
    chapters
        .iter()
        .filter(|c| c.read_at.is_some())
        .map(|c| c.ord)
        .max()
}

/// The local chapter atsu.moe names: by chapter key, else by number.
fn locate<'c>(chapters: &'c [Chapter], progress: &RemotePosition) -> Option<&'c Chapter> {
    chapters
        .iter()
        .find(|c| c.ch_key == progress.chapter_id)
        .or_else(|| {
            progress.chapter_number.and_then(|number| {
                chapters.iter().find(|c| {
                    c.ch_number
                        .is_some_and(|n| (n - number).abs() < f64::EPSILON)
                })
            })
        })
}

/// Records what the owner read on atsu.moe. Returns `true` when local
/// reading lies beyond what atsu.moe knows (something only a push could
/// settle).
async fn apply_official_progress(
    round: &Round<'_>,
    report: &mut SyncReport,
    target: Target<'_>,
    chapters: &[Chapter],
    row: Option<&LibraryRow>,
    progress: &RemotePosition,
) -> Result<bool> {
    let Some(matched) = locate(chapters, progress) else {
        report.note(format!(
            "atsu.moe names chapter {} of {}, which is not in the local chapter list; its reading progress was not applied",
            progress.chapter_id, target.ext_id
        ));
        return Ok(false);
    };
    let local_ahead = read_frontier(chapters).is_some_and(|frontier| frontier > matched.ord);
    if !round.config.direction.pulls() {
        return Ok(local_ahead);
    }
    let current = match row.and_then(|row| row.current_chapter_id) {
        Some(id) => round.store.chapters().get(id).await?,
        None => None,
    };
    let seen = target.link.and_then(|link| link.last_seen_at);
    let Some(change) = official_change(chapters, matched, progress, seen, current.as_ref()) else {
        return Ok(local_ahead);
    };
    record_official(round, report, target, &change, progress).await?;
    Ok(local_ahead)
}

/// Decides whether atsu.moe's position adds anything here, and what. `None`
/// when it changes nothing.
fn official_change<'c>(
    chapters: &'c [Chapter],
    matched: &'c Chapter,
    progress: &RemotePosition,
    seen: Option<Timestamp>,
    current: Option<&Chapter>,
) -> Option<OfficialChange<'c>> {
    let skipped_here: Vec<&Chapter> = chapters
        .iter()
        .filter(|c| c.ord < matched.ord && c.read_at.is_none())
        .collect();
    let opened = matched.read_at.is_none();
    // Whether atsu.moe's chapter lies beyond, or is, the position here.
    let beyond = current
        .as_ref()
        .is_none_or(|c| c.ord < matched.ord || c.id == matched.id);
    // The named chapter itself needs recording when atsu.moe read it, or
    // opened it after anything done here (so a chapter it already opened in
    // an earlier round is not reported round after round).
    let unstamped = matched
        .progress_at
        .max(matched.read_at)
        .is_none_or(|at| at < progress.read_at);
    let wants_matched = opened && (progress.completed || (unstamped && beyond));
    if skipped_here.is_empty() && !wants_matched {
        return None;
    }

    let adds = if read_frontier(chapters).is_none_or(|frontier| matched.ord > frontier) {
        // atsu.moe has read further than anything read here: new
        // information, whatever the two clocks say.
        true
    } else {
        // The owner is at least as far here. Only chapters skipped here can
        // be added, and only when atsu.moe read them after the latest local
        // change: a skip that predates it was a decision.
        let remote_is_new = seen.is_none_or(|seen| progress.read_at > seen);
        let local_newest = chapters
            .iter()
            .filter_map(|c| c.progress_at.max(c.read_at))
            .max();
        remote_is_new && local_newest.is_none_or(|latest| progress.read_at > latest)
    };
    adds.then_some(OfficialChange {
        matched,
        skipped_here,
        wants_matched,
        beyond,
        position: if progress.completed { 1.0 } else { 0.0 },
    })
}

/// Writes one decided change and reports it.
async fn record_official(
    round: &Round<'_>,
    report: &mut SyncReport,
    target: Target<'_>,
    change: &OfficialChange<'_>,
    progress: &RemotePosition,
) -> Result<()> {
    let store = round.store;
    let matched = change.matched;
    let read_at = progress.read_at;
    let finished = progress.completed.then_some(read_at);
    let mut rows: Vec<RemoteProgress> = change
        .skipped_here
        .iter()
        .map(|chapter| read_there(chapter, read_at))
        .collect();
    if change.wants_matched {
        rows.push(RemoteProgress {
            id: matched.id,
            progress: change.position,
            read_at: finished,
            at: read_at,
        });
    }
    store
        .progress()
        .apply_remote(&rows, ProgressOrigin::Atsu, round.now)
        .await?;
    // The continue-reading position follows atsu.moe only forward.
    if change.wants_matched && change.beyond {
        store
            .progress()
            .set_progress(
                &[matched.id],
                change.position,
                finished,
                ProgressOrigin::Atsu,
                round.now,
            )
            .await?;
    }
    report.progress_applied += 1;
    let detail = if progress.completed {
        format!(
            "read through chapter {} on atsu.moe; {} chapter(s) recorded as read",
            matched.ch_key,
            rows.len()
        )
    } else {
        format!(
            "started chapter {} on atsu.moe; {} earlier chapter(s) recorded as read and the chapter opened at its first page",
            matched.ch_key,
            rows.len().saturating_sub(1)
        )
    };
    report.conflicts.push(Conflict {
        work_id: target.work_id,
        ext_id: target.ext_id.to_string(),
        kind: ConflictKind::Progress,
        winner: Winner::Remote,
        local_at: None,
        remote_at: Some(read_at),
        detail,
    });
    Ok(())
}

/// A chapter atsu.moe read through, recorded as read at the remote time.
fn read_there(chapter: &Chapter, at: Timestamp) -> RemoteProgress {
    RemoteProgress {
        id: chapter.id,
        progress: 1.0,
        read_at: Some(at),
        at,
    }
}

/// Reports, once, reading done here that atsu.moe does not have.
fn report_local_ahead(
    report: &mut SyncReport,
    target: Target<'_>,
    chapters: &[Chapter],
    remote_at: Timestamp,
) {
    let latest = chapters
        .iter()
        .filter_map(|c| c.progress_at.max(c.read_at))
        .max();
    report.conflicts.push(Conflict {
        work_id: target.work_id,
        ext_id: target.ext_id.to_string(),
        kind: ConflictKind::Progress,
        winner: Winner::Local,
        local_at: latest,
        remote_at: (remote_at != Timestamp::UNIX_EPOCH).then_some(remote_at),
        detail: "reading here is ahead of atsu.moe; the official API has no way to push it"
            .to_string(),
    });
}

/// Merges the remote status of one series into the local library row.
/// Returns `true` when the local status carries a change that cannot be
/// pushed (meaningful only when the direction pushes).
async fn apply_status(
    round: &Round<'_>,
    report: &mut SyncReport,
    target: Target<'_>,
    row: Option<&LibraryRow>,
    raw: &str,
    stamp: Timestamp,
) -> Result<bool> {
    let store = round.store;
    let Some(remote) = map_remote_status(raw) else {
        report.note(format!(
            "atsu.moe reports the status {raw:?} for {}, which this tracker does not know; the local status was left alone",
            target.ext_id
        ));
        return Ok(false);
    };
    if !round.config.direction.pulls() {
        return Ok(false);
    }
    let Some(row) = row else {
        // Not tracked here yet: adopt the remote status.
        store
            .library()
            .track(target.work_id, remote, round.now)
            .await?;
        report.status_applied += 1;
        return Ok(false);
    };
    if row.status == remote {
        return Ok(false);
    }

    // What the previous round saw on atsu.moe, and whether the local row
    // changed since then (a status change, or anything else that stamps it).
    let baseline = target
        .link
        .and_then(|link| link.remote_status.as_deref())
        .filter(|baseline| map_remote_status(baseline).is_some());
    let local_changed = target
        .link
        .and_then(|link| link.last_seen_at)
        .is_some_and(|seen| row.updated_at > seen);
    let (apply, reason) = match baseline {
        // First comparison: no history on either side. Only a bookmark made
        // after the last local change counts as newer.
        None => (
            stamp > row.updated_at,
            "first sync: the series was bookmarked on atsu.moe after the last local change",
        ),
        // The status changed on atsu.moe since the last look.
        Some(previous) if previous != raw => (
            !local_changed,
            if local_changed {
                "the status changed on both sides since the last sync"
            } else {
                "the status changed on atsu.moe since the last sync"
            },
        ),
        // atsu.moe did not change: the difference is a local decision, and
        // one nothing can push.
        Some(_) => {
            if local_changed && round.config.direction.pushes() {
                status_conflict(
                    report,
                    target,
                    row.updated_at,
                    stamp,
                    Winner::Local,
                    format!(
                        "the status was changed here to {}; atsu.moe cannot be written to and still says {raw}",
                        row.status.as_str()
                    ),
                );
                return Ok(true);
            }
            return Ok(false);
        }
    };
    let local = row.status.as_str();
    if apply {
        store
            .library()
            .set_status(target.work_id, remote, round.now)
            .await?;
        report.status_applied += 1;
    }
    let outcome = if apply {
        format!("status {raw} applied over the local {local}")
    } else if baseline.is_none() {
        format!(
            "the local status {local} is at least as recent as the atsu.moe bookmark ({raw}); the local status was kept"
        )
    } else {
        format!("the local {local} was kept over atsu.moe's {raw}")
    };
    status_conflict(
        report,
        target,
        row.updated_at,
        stamp,
        if apply { Winner::Remote } else { Winner::Local },
        format!("{reason}; {outcome}"),
    );
    Ok(false)
}

/// Records one status decision in the report.
fn status_conflict(
    report: &mut SyncReport,
    target: Target<'_>,
    local_at: Timestamp,
    remote_at: Timestamp,
    winner: Winner,
    detail: String,
) {
    report.conflicts.push(Conflict {
        work_id: target.work_id,
        ext_id: target.ext_id.to_string(),
        kind: ConflictKind::Status,
        winner,
        local_at: Some(local_at),
        remote_at: Some(remote_at),
        detail,
    });
}

// ---------------------------------------------------------------------------
// rich path (unofficial)
// ---------------------------------------------------------------------------

async fn run_rich(
    round: &mut Round<'_>,
    report: &mut SyncReport,
    core: &HttpCore,
    config: &AtsuConfig,
) -> Result<()> {
    let cookie = config
        .session_cookie
        .clone()
        .ok_or_else(|| Error::invalid("rich mode needs a session cookie in the configuration"))?;
    let rich = RichClient::new(core.clone(), config, cookie)?;
    let bookmarks = rich.bookmarks().await?;
    report.remote_library = bookmarks.len();

    let titles: BTreeMap<String, String> = bookmarks
        .iter()
        .map(|bookmark| {
            (
                bookmark.series_id.clone(),
                bookmark.title.clone().unwrap_or_default(),
            )
        })
        .collect();
    let list: Vec<RemoteSeries> = titles
        .iter()
        .map(|(id, title)| RemoteSeries {
            id: id.clone(),
            title: title.clone(),
            english_title: None,
            url: None,
        })
        .collect();
    let resolved = round.link_all(&Remote::Rich(&rich), &list).await?;

    // Links to series that are no longer bookmarked are kept and merged too.
    report.refreshed = round.links.len();
    let mut fresh: Vec<(WorkId, String)> = Vec::new();
    for (ext_id, resolution) in resolved {
        match resolution {
            Resolved::Fresh(work_id) => {
                report.linked += 1;
                fresh.push((work_id, ext_id));
            }
            Resolved::Unlinked(reason) => {
                let title = titles.get(&ext_id).cloned().unwrap_or_default();
                report.unlinked.push(UnlinkedSeries {
                    ext_id,
                    title,
                    reason: reason.to_string(),
                });
            }
            Resolved::Linked(_) => {}
        }
    }

    for link in &round.links {
        let target = Target {
            work_id: link.work_id,
            ext_id: link.ext_id.as_str(),
            link: Some(link),
        };
        merge_rich(round, report, &rich, target, &bookmarks).await?;
    }
    for (work_id, ext_id) in &fresh {
        let target = Target {
            work_id: *work_id,
            ext_id: ext_id.as_str(),
            link: None,
        };
        merge_rich(round, report, &rich, target, &bookmarks).await?;
    }
    round.finish(report).await
}

/// Merges one linked series on the rich path and stamps its link.
async fn merge_rich(
    round: &Round<'_>,
    report: &mut SyncReport,
    rich: &RichClient,
    target: Target<'_>,
    bookmarks: &[RichBookmark],
) -> Result<()> {
    match apply_rich_series(round, report, rich, target, bookmarks).await {
        Ok((dirty, remote_status, remote_updated_at)) => {
            round
                .stamp_link(target, remote_status.as_deref(), remote_updated_at, dirty)
                .await
        }
        // A series that vanished is not a failure of the round; its link is
        // kept in case it returns.
        Err(Error::NotFound(_)) => {
            report.note(format!(
                "series {} is no longer readable on atsu.moe; its link is kept for the next round",
                target.ext_id
            ));
            Ok(())
        }
        Err(err) => Err(err),
    }
}

type RichOutcome = (bool, Option<String>, Option<Timestamp>);

/// Merges one linked series on the rich path. Order matters: status and
/// rating compare against `library.updated_at`, which progress applications
/// bump, so they run first. Returns the link's new dirty flag and the remote
/// status to record.
async fn apply_rich_series(
    round: &Round<'_>,
    report: &mut SyncReport,
    rich: &RichClient,
    target: Target<'_>,
    bookmarks: &[RichBookmark],
) -> Result<RichOutcome> {
    let store = round.store;
    let config = round.config;
    let rows = rich.all_chapters(target.ext_id).await?;
    let chapters = atsu_chapters(store, target.work_id).await?;
    let bookmark = bookmarks.iter().find(|b| b.series_id == target.ext_id);
    let row = store.library().get(target.work_id).await?;
    let mut dirty = target.link.is_some_and(|link| link.dirty);
    let remote_status = bookmark.and_then(|b| b.bookmark_status.clone());
    let remote_updated_at = bookmark.and_then(|b| b.updated_at);

    if config.direction.pulls() {
        if let Some(bookmark) = bookmark {
            if let Some(raw) = bookmark.bookmark_status.as_deref() {
                let stamp = bookmark.updated_at.unwrap_or(Timestamp::UNIX_EPOCH);
                dirty |= apply_status(round, report, target, row.as_ref(), raw, stamp).await?;
            }
            apply_rating(
                store,
                report,
                target,
                row.as_ref(),
                bookmark.rating,
                round.now,
            )
            .await?;
        }
        if chapters.is_empty() {
            if rows.iter().any(|row| row.progress.is_some()) {
                report.note(format!(
                    "{} is linked, but the work has no atsu.moe source yet; add atsu.moe as a source to sync its reading progress",
                    target.ext_id
                ));
            }
        } else {
            apply_rich_progress(round, report, target, &chapters, row.as_ref(), &rows).await?;
        }
    }

    if !config.direction.pushes() {
        return Ok((dirty, remote_status, remote_updated_at));
    }
    if config.write_back {
        // Everything the site lacks was just sent: nothing waits any more.
        push_rich_progress(rich, report, target, &chapters, &rows).await?;
        return Ok((false, remote_status, remote_updated_at));
    }
    if !dirty && local_newer_than_remote(&chapters, &rows) {
        dirty = true;
        report.conflicts.push(Conflict {
            work_id: target.work_id,
            ext_id: target.ext_id.to_string(),
            kind: ConflictKind::Progress,
            winner: Winner::Local,
            local_at: chapters
                .iter()
                .filter_map(|c| c.progress_at.max(c.read_at))
                .max(),
            remote_at: rows
                .iter()
                .filter_map(|row| row.progress.as_ref().and_then(|p| p.ts).map(|ts| ts.0))
                .max(),
            detail:
                "reading here is ahead of atsu.moe; enable the session path's write-back to send it"
                    .to_string(),
        });
    }
    Ok((dirty, remote_status, remote_updated_at))
}

/// Adopts the remote rating only while the local work is unrated. atsu.moe
/// gives no time for a rating change, so a rating given here is never
/// overwritten with a guess about which is newer.
async fn apply_rating(
    store: &Store,
    report: &mut SyncReport,
    target: Target<'_>,
    row: Option<&LibraryRow>,
    remote: Option<f64>,
    now: Timestamp,
) -> Result<()> {
    let Some(remote) = remote.filter(|rating| (0.0..=10.0).contains(rating)) else {
        return Ok(());
    };
    if !row.is_some_and(|row| row.rating < 0.0) {
        return Ok(());
    }
    store
        .library()
        .set_rating(target.work_id, remote, now)
        .await?;
    report.ratings_applied += 1;
    report.conflicts.push(Conflict {
        work_id: target.work_id,
        ext_id: target.ext_id.to_string(),
        kind: ConflictKind::Rating,
        winner: Winner::Remote,
        local_at: None,
        remote_at: None,
        detail: format!("the work was unrated here; the atsu.moe rating {remote} was adopted"),
    });
    Ok(())
}

/// One remote position that was recorded this round.
struct Applied<'c> {
    chapter: &'c Chapter,
    progress: f64,
    read_at: Option<Timestamp>,
    at: Timestamp,
}

/// Records the per-chapter positions the owner reached on atsu.moe: only
/// chapters not read here, only positions newer than the local one. The
/// continue-reading position then follows atsu.moe's most recent reading
/// when that is more recent than the position here.
async fn apply_rich_progress(
    round: &Round<'_>,
    report: &mut SyncReport,
    target: Target<'_>,
    chapters: &[Chapter],
    row: Option<&LibraryRow>,
    rows: &[RichChapterRow],
) -> Result<()> {
    report.remote_history += rows.iter().filter(|row| row.progress.is_some()).count();
    let current = match row.and_then(|row| row.current_chapter_id) {
        Some(id) => round.store.chapters().get(id).await?,
        None => None,
    };

    let mut batch: Vec<RemoteProgress> = Vec::new();
    let mut latest: Option<Applied<'_>> = None;
    for remote in rows {
        let Some(progress) = &remote.progress else {
            continue;
        };
        // A position without a time cannot be ordered against local reading.
        let Some(at) = progress.ts.map(|ts| ts.0) else {
            continue;
        };
        let Some(local) = chapters.iter().find(|c| c.ch_key == remote.id) else {
            continue;
        };
        // Never unread a chapter, never rewrite when it was first read here.
        if local.read_at.is_some() || local.progress_at.is_some_and(|known| at <= known) {
            continue;
        }
        let position = progress.local_fraction();
        let read_at = progress.is_complete().then_some(at);
        batch.push(RemoteProgress {
            id: local.id,
            progress: position,
            read_at,
            at,
        });
        if latest.as_ref().is_none_or(|known| at > known.at) {
            latest = Some(Applied {
                chapter: local,
                progress: position,
                read_at,
                at,
            });
        }
    }
    let Some(latest) = latest else {
        return Ok(());
    };
    let count = batch.len();
    round
        .store
        .progress()
        .apply_remote(&batch, ProgressOrigin::Atsu, round.now)
        .await?;
    let here = current
        .as_ref()
        .and_then(|current| current.progress_at.max(current.read_at));
    if here.is_none_or(|here| latest.at > here) {
        round
            .store
            .progress()
            .set_progress(
                &[latest.chapter.id],
                latest.progress,
                latest.read_at,
                ProgressOrigin::Atsu,
                round.now,
            )
            .await?;
    }
    report.progress_applied += count;
    report.conflicts.push(Conflict {
        work_id: target.work_id,
        ext_id: target.ext_id.to_string(),
        kind: ConflictKind::Progress,
        winner: Winner::Remote,
        local_at: None,
        remote_at: Some(latest.at),
        detail: format!("the atsu.moe reading position was recorded on {count} chapter(s)"),
    });
    Ok(())
}

/// Whether any local reading is newer than what the site has for it.
fn local_newer_than_remote(chapters: &[Chapter], rows: &[RichChapterRow]) -> bool {
    chapters.iter().any(|chapter| {
        let Some(at) = chapter.progress_at.max(chapter.read_at) else {
            return false;
        };
        remote_row_time(rows, &chapter.ch_key).is_none_or(|remote| at > remote)
    })
}

/// Sends local reading the site lacks (**unofficial**, only when enabled),
/// in batches.
async fn push_rich_progress(
    rich: &RichClient,
    report: &mut SyncReport,
    target: Target<'_>,
    chapters: &[Chapter],
    rows: &[RichChapterRow],
) -> Result<()> {
    let mut batch: Vec<ProgressWriteRow> = Vec::new();
    let mut without_scanlation = 0usize;
    for chapter in chapters {
        let Some(at) = chapter.progress_at.max(chapter.read_at) else {
            continue;
        };
        // The site already has this state, or a newer one.
        if remote_row_time(rows, &chapter.ch_key).is_some_and(|remote| remote >= at) {
            continue;
        }
        let Some(scanlation_id) = non_empty(
            chapter
                .extras
                .get("source")
                .and_then(serde_json::Value::as_str),
        ) else {
            without_scanlation += 1;
            continue;
        };
        batch.push(write_row(chapter, target.ext_id, scanlation_id, at));
        if batch.len() == WRITE_BATCH {
            rich.write_progress(&batch).await?;
            report.pushed += batch.len();
            batch.clear();
        }
    }
    if !batch.is_empty() {
        rich.write_progress(&batch).await?;
        report.pushed += batch.len();
    }
    if without_scanlation > 0 {
        report.note(format!(
            "{without_scanlation} local chapter(s) of {} carry no scanlation id, so their progress could not be written back",
            target.ext_id
        ));
    }
    Ok(())
}

/// The site's row for a local chapter. A chapter is read here when it has a
/// `read_at`; the site's own completion shape is the last page at `frac` 1.
fn write_row(
    chapter: &Chapter,
    ext_id: &str,
    scanlation_id: &str,
    at: Timestamp,
) -> ProgressWriteRow {
    let pages = chapter.page_count.unwrap_or(1).max(1);
    let pages_f = crate::rich::pages_f64(pages);
    let complete = chapter.read_at.is_some();
    let progress = chapter.progress.clamp(0.0, 1.0);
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
    ProgressWriteRow {
        manga_scanlation_id: scanlation_id.to_string(),
        manga_id: ext_id.to_string(),
        chapter_id: chapter.ch_key.clone(),
        page,
        pages,
        frac: frac.clamp(0.0, 1.0),
        ts: at.as_millis(),
        strip: false,
    }
}

/// The remote timestamp of one chapter row (progress `ts`, else `createdAt`).
fn remote_row_time(rows: &[RichChapterRow], ch_key: &str) -> Option<Timestamp> {
    rows.iter().find(|row| row.id == ch_key).and_then(|row| {
        row.progress
            .as_ref()
            .and_then(|progress| progress.ts)
            .map(|ts| ts.0)
            .or(row.created_at.map(|ts| ts.0))
    })
}

// ---------------------------------------------------------------------------
// shared helpers
// ---------------------------------------------------------------------------

/// The work's chapters at the atsu.moe provider, if it has an atsu.moe source.
async fn atsu_chapters(store: &Store, work_id: WorkId) -> Result<Vec<Chapter>> {
    let sources = store.sources().list_for_work(work_id).await?;
    let Some(source) = sources.iter().find(|s| s.provider == PROVIDER) else {
        return Ok(Vec::new());
    };
    store.chapters().list_for_source(source.id).await
}

/// The whole library for id and title matching.
async fn library_items(store: &Store) -> Result<Vec<LibraryItem>> {
    store
        .library()
        .list(&LibraryQuery {
            search: None,
            limit: LIBRARY_SCAN_LIMIT,
            ..LibraryQuery::default()
        })
        .await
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
