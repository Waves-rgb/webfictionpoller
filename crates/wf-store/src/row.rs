//! Row structs and input types: the whole data model in one place.
//!
//! The [`row!`] macro defines each struct together with a database-generic
//! [`sqlx::FromRow`] implementation, so a single struct definition works on
//! both SQLite and Postgres rows. Columns holding domain newtypes or JSON use
//! `via` / `via_opt` parsers over the stored TEXT/BIGINT representation.

use std::collections::BTreeMap;

use sqlx::Row as _;

use serde::{Deserialize, Serialize};
use serde_json::Value;

// Re-exported so repository modules can glob-import the whole data model.
pub use wf_core::events::EventKind;
pub use wf_core::ids::{ChapterId, JobId, SourceId, UserId, WorkId};
pub use wf_core::kinds::{ArchivePolicy, Kind, LibraryStatus, PublishStatus, SourceHealth};
pub use wf_core::time::Timestamp;

// ---------------------------------------------------------------------------
// column parsers (used by the `row!` macro; all return Result<T, String>)
// ---------------------------------------------------------------------------

/// Column parsers used by the [`row`] macro. All take `&str` (or
/// `Option<&str>`) and return `Result<T, String>`; the `Result` is part of
/// the uniform parser contract even where the parse cannot fail.
/// Numeric-backed ids: the column is BIGINT, so parse from `i64`.
#[allow(clippy::unnecessary_wraps)]
pub(crate) fn parse_id_i<T: From<i64>>(v: i64) -> std::result::Result<T, String> {
    Ok(T::from(v))
}

#[allow(clippy::unnecessary_wraps)]
pub(crate) fn parse_id_opt_i<T: From<i64>>(
    v: Option<i64>,
) -> std::result::Result<Option<T>, String> {
    Ok(v.map(T::from))
}

/// Numeric-backed timestamps: the column is BIGINT, so parse from `i64`.
#[allow(clippy::unnecessary_wraps)]
pub(crate) fn parse_ts_i(v: i64) -> std::result::Result<Timestamp, String> {
    Ok(Timestamp(v))
}

#[allow(clippy::unnecessary_wraps)]
pub(crate) fn parse_ts_opt_i(v: Option<i64>) -> std::result::Result<Option<Timestamp>, String> {
    Ok(v.map(Timestamp))
}

pub(crate) fn parse_json<T: serde::de::DeserializeOwned>(
    s: &str,
) -> std::result::Result<T, String> {
    serde_json::from_str(s).map_err(|e| e.to_string())
}

#[allow(clippy::unnecessary_wraps)]
pub(crate) fn parse_kind(s: &str) -> std::result::Result<Kind, String> {
    Ok(Kind::parse(s))
}

#[allow(clippy::unnecessary_wraps)]
pub(crate) fn parse_publish(s: &str) -> std::result::Result<PublishStatus, String> {
    Ok(PublishStatus::parse(s))
}

#[allow(clippy::unnecessary_wraps)]
pub(crate) fn parse_status(s: &str) -> std::result::Result<LibraryStatus, String> {
    Ok(LibraryStatus::parse(s))
}

#[allow(clippy::unnecessary_wraps)]
pub(crate) fn parse_archive(s: &str) -> std::result::Result<ArchivePolicy, String> {
    Ok(ArchivePolicy::parse(s))
}

#[allow(clippy::unnecessary_wraps)]
pub(crate) fn parse_health(s: &str) -> std::result::Result<SourceHealth, String> {
    Ok(match s {
        "restricted" => SourceHealth::Restricted,
        "blocked" => SourceHealth::Blocked,
        "rate_limited" => SourceHealth::RateLimited,
        "not_found" => SourceHealth::NotFound,
        "gone" => SourceHealth::Gone,
        "error" => SourceHealth::Error,
        _ => SourceHealth::Ok,
    })
}

#[allow(clippy::unnecessary_wraps)]
pub(crate) fn parse_origin(s: &str) -> std::result::Result<ProgressOrigin, String> {
    Ok(ProgressOrigin::parse(s))
}

#[allow(clippy::unnecessary_wraps)]
pub(crate) fn parse_origin_opt(
    s: Option<&str>,
) -> std::result::Result<Option<ProgressOrigin>, String> {
    s.map(parse_origin).transpose()
}

#[allow(clippy::unnecessary_wraps)]
pub(crate) fn parse_page_state(s: &str) -> std::result::Result<PageState, String> {
    Ok(PageState::parse(s))
}

pub(crate) fn parse_job_state(s: &str) -> std::result::Result<JobState, String> {
    JobState::parse(s).ok_or_else(|| format!("unknown job state: {s}"))
}

pub(crate) fn parse_event_kind(s: &str) -> std::result::Result<EventKind, String> {
    let known = [
        ("chapters_added", EventKind::ChaptersAdded),
        ("chapter_content_ready", EventKind::ChapterContentReady),
        ("pages_ready", EventKind::PagesReady),
        ("library_changed", EventKind::LibraryChanged),
        ("progress_changed", EventKind::ProgressChanged),
        ("source_polled", EventKind::SourcePolled),
        ("job_changed", EventKind::JobChanged),
        ("sync_changed", EventKind::SyncChanged),
        ("poll_progress", EventKind::PollProgress),
    ];
    known
        .iter()
        .find(|(name, _)| *name == s)
        .map(|(_, kind)| *kind)
        .ok_or_else(|| format!("unknown event kind: {s}"))
}

// ---------------------------------------------------------------------------
// row definition macro
// ---------------------------------------------------------------------------

/// Fetches one column, with an optional `via` / `via_opt` parser.
macro_rules! row_field {
    ($row:expr, $ft:ty, $col:literal) => {
        $row.try_get::<$ft, _>($col)
    };
    ($row:expr, $ft:ty, $col:literal, via, $parse:path) => {
        $row.try_get::<String, _>($col).and_then(|s| {
            $parse(&s).map_err(|m| sqlx::Error::ColumnDecode {
                index: $col.to_string(),
                source: m.into(),
            })
        })
    };
    ($row:expr, $ft:ty, $col:literal, viai, $parse:path) => {
        $row.try_get::<i64, _>($col).and_then(|v| {
            $parse(v).map_err(|m| sqlx::Error::ColumnDecode {
                index: $col.to_string(),
                source: m.into(),
            })
        })
    };
    ($row:expr, $ft:ty, $col:literal, viai_opt, $parse:path) => {
        $row.try_get::<Option<i64>, _>($col).and_then(|v| {
            $parse(v).map_err(|m| sqlx::Error::ColumnDecode {
                index: $col.to_string(),
                source: m.into(),
            })
        })
    };
    ($row:expr, $ft:ty, $col:literal, via_opt, $parse:path) => {
        $row.try_get::<Option<String>, _>($col).and_then(|s| {
            $parse(s.as_deref()).map_err(|m| sqlx::Error::ColumnDecode {
                index: $col.to_string(),
                source: m.into(),
            })
        })
    };
}

/// Defines a row struct plus concrete `FromRow` implementations for both
/// backends' row types (one expansion, two impls — bounds are satisfied by
/// sqlx's concrete decode impls, so no where clause is needed).
///
/// Field syntax: `vis name: Type = "column" [mode parser]` where mode is
/// `via` (TEXT column, parser takes `&str`), `via_opt` (`Option<&str>`),
/// `viai` (BIGINT column, parser takes `i64`) or `viai_opt`
/// (`Option<i64>`). The parser is a generic function name whose target type
/// is inferred from the field; all return `Result<T, String>` — the `Result`
/// is part of the uniform parser contract even where the parse cannot fail.
macro_rules! row {
    (
        $(#[$meta:meta])*
        $vis:vis struct $name:ident {
            $(
                $(#[$fmeta:meta])*
                $fvis:vis $f:ident : $ft:ty = $col:literal
                $( $mode:ident $parse:path )?
            ),* $(,)?
        }
    ) => {
        $(#[$meta])*
        $vis struct $name {
            $(
                $(#[$fmeta])*
                $fvis $f: $ft,
            )*
        }

        macro_rules! row_impl_for {
            ($rowty:ty) => {
                impl<'r> sqlx::FromRow<'r, $rowty> for $name {
                    fn from_row(row: &'r $rowty) -> sqlx::Result<Self> {
                        Ok(Self {
                            $(
                                $f: crate::row::row_field!(
                                    row, $ft, $col $(, $mode, $parse)?
                                )?,
                            )*
                        })
                    }
                }
            };
        }
        row_impl_for!(sqlx::sqlite::SqliteRow);
        row_impl_for!(sqlx::postgres::PgRow);
    };
}

// ---------------------------------------------------------------------------
// enums owned by the store
// ---------------------------------------------------------------------------

// Make the macro and helper names path-addressable crate-wide.
#[allow(unused_imports)] // `row` is consumed through module globs.
pub(crate) use row;
#[allow(unused_imports)]
pub(crate) use row_field;

/// Where a progress value came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ProgressOrigin {
    /// The local reader.
    #[default]
    Local,
    /// The atsu.moe account sync.
    Atsu,
    /// Imported from the legacy database.
    Legacy,
}

impl ProgressOrigin {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Atsu => "atsu",
            Self::Legacy => "legacy",
        }
    }

    /// Unknown stored values fall back to [`ProgressOrigin::Local`].
    #[must_use]
    pub fn parse(s: &str) -> Self {
        match s {
            "atsu" => Self::Atsu,
            "legacy" => Self::Legacy,
            _ => Self::Local,
        }
    }
}

/// Download state of one comic page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PageState {
    /// Known but not fetched.
    #[default]
    Pending,
    /// Blob stored and ready.
    Ready,
    /// Last fetch failed.
    Error,
}

impl PageState {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Ready => "ready",
            Self::Error => "error",
        }
    }

    /// Unknown stored values fall back to [`PageState::Pending`].
    #[must_use]
    pub fn parse(s: &str) -> Self {
        match s {
            "ready" => Self::Ready,
            "error" => Self::Error,
            _ => Self::Pending,
        }
    }
}

/// Lifecycle state of a queued job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    /// Waiting to run.
    #[default]
    Queued,
    /// Claimed by a worker.
    Running,
    /// Finished successfully.
    Done,
    /// Exhausted its attempts.
    Dead,
}

impl JobState {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Done => "done",
            Self::Dead => "dead",
        }
    }

    /// Strict parse: stored states are store-written, so an unknown value is an
    /// error rather than a silent fallback.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "queued" => Some(Self::Queued),
            "running" => Some(Self::Running),
            "done" => Some(Self::Done),
            "dead" => Some(Self::Dead),
            _ => None,
        }
    }
}

/// Sort orders for the library list. All are keyset-paginated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LibrarySort {
    /// `library.updated_at`, newest first.
    #[default]
    RecentlyUpdated,
    /// `library.last_read_at`, newest first (never-read last).
    RecentlyRead,
    /// `works.title_sort`, ascending.
    Title,
    /// `library.unread_count`, highest first.
    Unread,
    /// `library.rating`, highest first (unrated `-1` last).
    Rating,
}

/// A keyset pagination sort-key value: most sorts key on BIGINT columns
/// (timestamps, counters, ratings); the title sort keys on TEXT.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum KeyVal {
    /// Numeric sort key (timestamps, counters).
    Int(i64),
    /// Floating sort key (ratings).
    Float(f64),
    /// Textual sort key (`title_sort`).
    Text(String),
}

impl From<i64> for KeyVal {
    fn from(v: i64) -> Self {
        Self::Int(v)
    }
}

impl From<f64> for KeyVal {
    fn from(v: f64) -> Self {
        Self::Float(v)
    }
}

impl From<&str> for KeyVal {
    fn from(v: &str) -> Self {
        Self::Text(v.to_owned())
    }
}

/// Keyset pagination cursor: the sort key and the tiebreaker id of the last
/// row on the previous page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeysetCursor {
    /// Value of the sort column at the last row of the previous page.
    pub key: KeyVal,
    /// Primary key at the last row of the previous page.
    pub id: i64,
}

// ---------------------------------------------------------------------------
// works
// ---------------------------------------------------------------------------

row! {
    /// One tracked title, possibly hosted on several sources.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    pub struct Work {
        pub id: WorkId = "id" viai parse_id_i,
        pub kind: Kind = "kind" via parse_kind,
        pub title: String = "title",
        pub title_sort: String = "title_sort",
        pub author: String = "author",
        pub description: String = "description",
        pub cover_key: Option<String> = "cover_key",
        pub publish_status: PublishStatus = "publish_status" via parse_publish,
        pub started_at: Option<Timestamp> = "started_at" viai_opt parse_ts_opt_i,
        pub aliases: Vec<String> = "aliases" via parse_json,
        pub tags: Vec<String> = "tags" via parse_json,
        pub ext_ids: BTreeMap<String, String> = "ext_ids" via parse_json,
        pub legacy_kind: Option<String> = "legacy_kind",
        pub legacy_id: Option<i64> = "legacy_id",
        pub created_at: Timestamp = "created_at" viai parse_ts_i,
        pub updated_at: Timestamp = "updated_at" viai parse_ts_i,
    }
}

/// A work to insert.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewWork {
    /// Prose or comic.
    pub kind: Kind,
    /// Display title.
    pub title: String,
    /// Sort title; derived from `title` when `None`.
    pub title_sort: Option<String>,
    /// Author as reported by the source.
    pub author: String,
    /// Description as reported by the source.
    pub description: String,
    /// Key of the cover row, when one exists.
    pub cover_key: Option<String>,
    /// Publication status reported by the source.
    pub publish_status: PublishStatus,
    /// When the work started publishing.
    pub started_at: Option<Timestamp>,
    /// Alternative titles.
    pub aliases: Vec<String>,
    /// Free-form tags.
    pub tags: Vec<String>,
    /// External ids (`AniList`, `MAL`, ...) for cross-source linking.
    pub ext_ids: BTreeMap<String, String>,
    /// Legacy `series`/`comic_series` kind, for the `/api/v1` shim.
    pub legacy_kind: Option<String>,
    /// Legacy `series`/`comic_series` id, for the `/api/v1` shim.
    pub legacy_id: Option<i64>,
}

impl NewWork {
    /// A text work with the given title; everything else defaults.
    #[must_use]
    pub fn text(title: impl Into<String>) -> Self {
        Self {
            kind: Kind::Text,
            title: title.into(),
            title_sort: None,
            author: String::new(),
            description: String::new(),
            cover_key: None,
            publish_status: PublishStatus::Unknown,
            started_at: None,
            aliases: Vec::new(),
            tags: Vec::new(),
            ext_ids: BTreeMap::new(),
            legacy_kind: None,
            legacy_id: None,
        }
    }

    /// A comic with the given title; everything else defaults.
    #[must_use]
    pub fn comic(title: impl Into<String>) -> Self {
        let mut this = Self::text(title);
        this.kind = Kind::Comic;
        this
    }
}

/// Metadata fields to update on an existing work. `None` leaves a field
/// untouched; `Some(None)` clears a nullable field.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorkUpdate {
    pub title: Option<String>,
    pub title_sort: Option<String>,
    pub author: Option<String>,
    pub description: Option<String>,
    pub publish_status: Option<PublishStatus>,
    pub started_at: Option<Option<Timestamp>>,
    pub aliases: Option<Vec<String>>,
    pub tags: Option<Vec<String>>,
    pub ext_ids: Option<BTreeMap<String, String>>,
}

// ---------------------------------------------------------------------------
// sources
// ---------------------------------------------------------------------------

row! {
    /// One hosting location of a work.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    pub struct Source {
        pub id: SourceId = "id" viai parse_id_i,
        pub work_id: WorkId = "work_id" viai parse_id_i,
        pub provider: String = "provider",
        pub ext_id: String = "ext_id",
        pub url: String = "url",
        pub title: Option<String> = "title",
        pub author: Option<String> = "author",
        pub description: Option<String> = "description",
        pub cover_url: String = "cover_url",
        pub kind: Kind = "kind" via parse_kind,
        pub publish_status: PublishStatus = "publish_status" via parse_publish,
        pub is_primary: bool = "is_primary",
        pub priority: i64 = "priority",
        pub enabled: bool = "enabled",
        pub list_state: String = "list_state",
        pub health: SourceHealth = "health" via parse_health,
        pub last_error: String = "last_error",
        pub last_polled_at: Option<Timestamp> = "last_polled_at" viai_opt parse_ts_opt_i,
        pub last_ok_at: Option<Timestamp> = "last_ok_at" viai_opt parse_ts_opt_i,
        pub last_change_at: Option<Timestamp> = "last_change_at" viai_opt parse_ts_opt_i,
        pub consecutive_failures: i64 = "consecutive_failures",
        pub consecutive_empty: i64 = "consecutive_empty",
        pub poll_interval_ms: i64 = "poll_interval_ms",
        pub next_poll_at: Timestamp = "next_poll_at" viai parse_ts_i,
        pub created_at: Timestamp = "created_at" viai parse_ts_i,
        pub updated_at: Timestamp = "updated_at" viai parse_ts_i,
    }
}

/// A source to insert.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewSource {
    /// The work this source hosts.
    pub work_id: WorkId,
    /// Engine id (equals the legacy provider name).
    pub provider: String,
    /// The site's own identifier for this work.
    pub ext_id: String,
    /// The work URL at this source.
    pub url: String,
    /// Source-reported title.
    pub title: Option<String>,
    /// Source-reported author.
    pub author: Option<String>,
    /// Source-reported description.
    pub description: Option<String>,
    /// Source-reported cover URL.
    pub cover_url: String,
    /// Prose or comic at this location.
    pub kind: Kind,
    /// Publication status at this location.
    pub publish_status: PublishStatus,
    /// Whether this is the work's primary source.
    pub is_primary: bool,
    /// Poll order weight (lower = sooner).
    pub priority: i64,
    /// Whether this source is polled.
    pub enabled: bool,
}

/// Outcome of one poll, recorded by `sources.record_poll`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PollOutcome {
    /// Health after the poll.
    pub health: SourceHealth,
    /// Whether the chapter list changed.
    pub changed: bool,
    /// Error message when the poll failed.
    pub error: Option<String>,
    /// When to poll again.
    pub next_poll_at: Timestamp,
    /// Cadence the scheduler computed for this source.
    pub poll_interval_ms: i64,
}

/// A source's poll bookkeeping as the legacy app recorded it, restored by
/// `sources.apply_import_state`. When the source is next polled is not part
/// of it: that is the new instance's decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportSourceState {
    /// Health as the legacy failure count classifies it.
    pub health: SourceHealth,
    /// The last error message, if it failed.
    pub last_error: String,
    /// When it last listed successfully.
    pub last_ok_at: Option<Timestamp>,
    /// When it was last tried, successfully or not.
    pub last_polled_at: Option<Timestamp>,
    /// Failures in a row.
    pub consecutive_failures: i64,
    /// The listing state the source starts with, as the JSON the engine
    /// layer stores on a source. `None` leaves the column as it is: an
    /// empty state, with which every engine's first poll is a full listing.
    /// A source the legacy app had listed is given
    /// [`LIST_STATE_LISTED`](crate::LIST_STATE_LISTED), so its first poll
    /// here is the steady-state one.
    pub list_state: Option<String>,
    /// When its listing last changed, as the legacy app knew it: the arrival
    /// of the newest chapter it recorded. The scheduler measures how dormant
    /// a source is from this; left `None`, it measures from when the source
    /// was created, and polls a serial that updated yesterday as if it had
    /// been quiet for months. `None` leaves the column as it is.
    pub last_change_at: Option<Timestamp>,
}

/// The listing state of a source that was listed before this instance knew
/// it: its chapters are on hand, and the next poll is the steady-state one
/// (a feed, revalidated) rather than the full listing a newly added work
/// gets. The same JSON as `wf_engine::types::ListState::complete()`.
pub const LIST_STATE_LISTED: &str = "{\"complete\":true}";

// ---------------------------------------------------------------------------
// chapters
// ---------------------------------------------------------------------------

row! {
    /// One chapter of one source.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    pub struct Chapter {
        pub id: ChapterId = "id" viai parse_id_i,
        pub source_id: SourceId = "source_id" viai parse_id_i,
        pub ch_key: String = "ch_key",
        pub url: Option<String> = "url",
        pub title: Option<String> = "title",
        pub ch_number: Option<f64> = "ch_number",
        pub volume: Option<String> = "volume",
        pub published_at: Option<Timestamp> = "published_at" viai_opt parse_ts_opt_i,
        pub word_count: Option<i64> = "word_count",
        pub page_count: Option<i64> = "page_count",
        pub ord: i64 = "ord",
        pub progress: f64 = "progress",
        pub progress_at: Option<Timestamp> = "progress_at" viai_opt parse_ts_opt_i,
        pub read_at: Option<Timestamp> = "read_at" viai_opt parse_ts_opt_i,
        pub progress_origin: Option<ProgressOrigin> = "progress_origin" via_opt parse_origin_opt,
        /// The first words of the passage the reader was in, kept with the
        /// fraction (`None` once anything else moved the fraction).
        pub progress_anchor: Option<String> = "progress_anchor",
        pub content_key: Option<String> = "content_key",
        pub content_hash: Option<String> = "content_hash",
        pub content_at: Option<Timestamp> = "content_at" viai_opt parse_ts_opt_i,
        pub content_error: Option<String> = "content_error",
        pub extras: Value = "extras" via parse_json,
        pub first_seen_at: Timestamp = "first_seen_at" viai parse_ts_i,
        pub is_backlog: bool = "is_backlog",
    }
}

/// One row of a chapter upsert batch. Chapters are identified by
/// `(source_id, ch_key)`; re-upserting a known key changes nothing (ord is
/// refreshed separately).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewChapter {
    /// Stable engine-derived chapter key.
    pub ch_key: String,
    /// Chapter URL at the source.
    pub url: Option<String>,
    /// Chapter title.
    pub title: Option<String>,
    /// Numeric chapter number, when the source provides one.
    pub ch_number: Option<f64>,
    /// Volume label, when the source provides one.
    pub volume: Option<String>,
    /// Publication instant at the source.
    pub published_at: Option<Timestamp>,
    /// Word count (text).
    pub word_count: Option<i64>,
    /// Page count (comics).
    pub page_count: Option<i64>,
    /// Position within the source, 0-based, oldest first.
    pub ord: i64,
    /// Engine-specific extras (e.g. legacy `premium` flag).
    pub extras: Value,
    /// When the tracker discovered this chapter.
    pub first_seen_at: Timestamp,
    /// Whether this chapter already existed when the work was added.
    pub is_backlog: bool,
}

/// Chapter fields to update on an existing row. `None` leaves a field
/// untouched; `Some(None)` clears a nullable field.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ChapterUpdate {
    pub title: Option<String>,
    pub url: Option<String>,
    pub ch_number: Option<Option<f64>>,
    pub volume: Option<Option<String>>,
    pub published_at: Option<Option<Timestamp>>,
    pub word_count: Option<Option<i64>>,
    pub page_count: Option<Option<i64>>,
}

/// One reading position observed elsewhere (another device or site) for
/// `Progress::apply_remote`. Every row of one call must belong to one work.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemoteProgress {
    /// The local chapter the observation belongs to.
    pub id: ChapterId,
    /// Position inside the chapter (0..1).
    pub progress: f64,
    /// When the chapter was finished there; `None` while it is in progress.
    pub read_at: Option<Timestamp>,
    /// When the position was last moved there. Kept as the chapter's
    /// `progress_at`, so later comparisons use the reading time rather than
    /// the time of the sync that recorded it.
    pub at: Timestamp,
}

/// A known chapter key of one source: `ch_key -> (id, published_at, ord)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnownChapter {
    /// Database key of the chapter.
    pub id: ChapterId,
    /// Publication instant, when known.
    pub published_at: Option<Timestamp>,
    /// Position within the source, as stored.
    pub ord: i64,
}

// ---------------------------------------------------------------------------
// pages, covers, blobs
// ---------------------------------------------------------------------------

row! {
    /// One page of a comic chapter (or one in-chapter image of a text chapter).
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    pub struct Page {
        pub chapter_id: ChapterId = "chapter_id" viai parse_id_i,
        pub page_index: i64 = "page_index",
        pub url: String = "url",
        pub src: Value = "src" via parse_json,
        pub blob_key: Option<String> = "blob_key",
        pub width: Option<i64> = "width",
        pub height: Option<i64> = "height",
        pub content_type: String = "content_type",
        pub state: PageState = "state" via parse_page_state,
        pub fetched_at: Option<Timestamp> = "fetched_at" viai_opt parse_ts_opt_i,
    }
}

/// A page to upsert; identified by `(chapter_id, page_index)`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewPage {
    pub chapter_id: ChapterId,
    pub page_index: i64,
    /// Original image URL (may be empty for locally generated pages).
    pub url: String,
    /// Source-specific manifest data.
    pub src: Value,
    /// Blob-store key of the fetched image, when downloaded.
    pub blob_key: Option<String>,
    /// Pixel width; `0`/`None` keeps an existing value.
    pub width: Option<i64>,
    /// Pixel height; `0`/`None` keeps an existing value.
    pub height: Option<i64>,
    pub content_type: String,
    pub state: PageState,
    pub fetched_at: Option<Timestamp>,
}

row! {
    /// A cover image.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    pub struct Cover {
        pub key: String = "key",
        pub work_id: Option<WorkId> = "work_id" viai_opt parse_id_opt_i,
        pub url: String = "url",
        pub blob_key: String = "blob_key",
        pub content_type: String = "content_type",
        pub width: Option<i64> = "width",
        pub height: Option<i64> = "height",
        pub fetched_at: Option<Timestamp> = "fetched_at" viai_opt parse_ts_opt_i,
    }
}

/// A cover to upsert, identified by its key.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewCover {
    pub key: String,
    pub work_id: Option<WorkId>,
    pub url: String,
    pub blob_key: String,
    pub content_type: String,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub fetched_at: Option<Timestamp>,
}

row! {
    /// One row of the blob catalogue (bytes themselves live in the blob store).
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    pub struct Blob {
        pub key: String = "key",
        pub kind: String = "kind",
        pub size: i64 = "size",
        pub content_type: String = "content_type",
        pub created_at: Timestamp = "created_at" viai parse_ts_i,
        pub last_access_at: Option<Timestamp> = "last_access_at" viai_opt parse_ts_opt_i,
    }
}

/// A blob catalogue entry to upsert.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewBlob {
    pub key: String,
    pub kind: String,
    pub size: i64,
    pub content_type: String,
    pub created_at: Timestamp,
    pub last_access_at: Option<Timestamp>,
}

// ---------------------------------------------------------------------------
// jobs, events
// ---------------------------------------------------------------------------

row! {
    /// One durable job.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    pub struct Job {
        pub id: JobId = "id" viai parse_id_i,
        pub kind: String = "kind",
        pub dedupe_key: Option<String> = "dedupe_key",
        pub payload: Value = "payload" via parse_json,
        pub state: JobState = "state" via parse_job_state,
        pub run_at: Timestamp = "run_at" viai parse_ts_i,
        pub priority: i64 = "priority",
        pub attempts: i64 = "attempts",
        pub max_attempts: i64 = "max_attempts",
        pub locked_by: Option<String> = "locked_by",
        pub locked_at: Option<Timestamp> = "locked_at" viai_opt parse_ts_opt_i,
        pub last_error: Option<String> = "last_error",
        pub created_at: Timestamp = "created_at" viai parse_ts_i,
        pub updated_at: Timestamp = "updated_at" viai parse_ts_i,
    }
}

/// A job to enqueue.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewJob {
    /// Job kind (`poll_source`, `fetch_content`, ...).
    pub kind: String,
    /// Deduplication key; a queued or running job with the same
    /// `(kind, dedupe_key)` makes a new enqueue a no-op.
    pub dedupe_key: Option<String>,
    /// Kind-specific payload.
    pub payload: Value,
    /// Earliest run time.
    pub run_at: Timestamp,
    /// Order weight (lower = sooner).
    pub priority: i64,
    /// Attempts allowed before the job is marked dead.
    pub max_attempts: i64,
}

impl NewJob {
    /// A job with the default attempt budget of 5.
    #[must_use]
    pub fn new(kind: impl Into<String>, run_at: Timestamp) -> Self {
        Self {
            kind: kind.into(),
            dedupe_key: None,
            payload: Value::Null,
            run_at,
            priority: 100,
            max_attempts: 5,
        }
    }
}

row! {
    /// One recorded domain event; `seq` doubles as the SSE event id.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    pub struct EventRecord {
        pub seq: i64 = "id",
        pub at: Timestamp = "at" viai parse_ts_i,
        pub kind: EventKind = "kind" via parse_event_kind,
        pub work_id: Option<WorkId> = "work_id" viai_opt parse_id_opt_i,
        pub source_id: Option<SourceId> = "source_id" viai_opt parse_id_opt_i,
        pub chapter_id: Option<ChapterId> = "chapter_id" viai_opt parse_id_opt_i,
        pub data: Value = "data" via parse_json,
    }
}

// ---------------------------------------------------------------------------
// library and inbox
// ---------------------------------------------------------------------------

row! {
    /// The user's tracking state for one work.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    pub struct LibraryRow {
        pub work_id: WorkId = "work_id" viai parse_id_i,
        pub status: LibraryStatus = "status" via parse_status,
        pub rating: f64 = "rating",
        pub notes: String = "notes",
        pub archive_policy: ArchivePolicy = "archive_policy" via parse_archive,
        pub pinned: bool = "pinned",
        pub added_at: Timestamp = "added_at" viai parse_ts_i,
        pub last_read_at: Option<Timestamp> = "last_read_at" viai_opt parse_ts_opt_i,
        pub current_chapter_id: Option<ChapterId> = "current_chapter_id" viai_opt parse_id_opt_i,
        pub current_progress: f64 = "current_progress",
        pub chapter_count: i64 = "chapter_count",
        pub unread_count: i64 = "unread_count",
        pub new_unread_count: i64 = "new_unread_count",
        pub read_count: i64 = "read_count",
        pub last_update_at: Option<Timestamp> = "last_update_at" viai_opt parse_ts_opt_i,
        pub updated_at: Timestamp = "updated_at" viai parse_ts_i,
        /// When the work was dropped from the shelves; `None` while it is
        /// on them. A dropped work keeps everything — status, place,
        /// downloads — and is neither polled for updates nor shown, until
        /// it is restored.
        pub dropped_at: Option<Timestamp> = "dropped_at" viai_opt parse_ts_opt_i,
    }
}

row! {
    /// A library list item: the work joined with its library state.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    pub struct LibraryItem {
        pub work_id: WorkId = "work_id" viai parse_id_i,
        pub kind: Kind = "kind" via parse_kind,
        pub title: String = "title",
        pub title_sort: String = "title_sort",
        pub author: String = "author",
        pub description: String = "description",
        pub cover_key: Option<String> = "cover_key",
        pub publish_status: PublishStatus = "publish_status" via parse_publish,
        pub started_at: Option<Timestamp> = "started_at" viai_opt parse_ts_opt_i,
        pub aliases: Vec<String> = "aliases" via parse_json,
        pub tags: Vec<String> = "tags" via parse_json,
        pub ext_ids: BTreeMap<String, String> = "ext_ids" via parse_json,
        pub created_at: Timestamp = "created_at" viai parse_ts_i,
        pub work_updated_at: Timestamp = "work_updated_at" viai parse_ts_i,
        pub status: LibraryStatus = "status" via parse_status,
        pub rating: f64 = "rating",
        pub notes: String = "notes",
        pub archive_policy: ArchivePolicy = "archive_policy" via parse_archive,
        pub pinned: bool = "pinned",
        pub added_at: Timestamp = "added_at" viai parse_ts_i,
        pub last_read_at: Option<Timestamp> = "last_read_at" viai_opt parse_ts_opt_i,
        pub current_chapter_id: Option<ChapterId> = "current_chapter_id" viai_opt parse_id_opt_i,
        pub current_progress: f64 = "current_progress",
        pub chapter_count: i64 = "chapter_count",
        pub unread_count: i64 = "unread_count",
        pub new_unread_count: i64 = "new_unread_count",
        pub read_count: i64 = "read_count",
        pub last_update_at: Option<Timestamp> = "last_update_at" viai_opt parse_ts_opt_i,
        pub library_updated_at: Timestamp = "library_updated_at" viai parse_ts_i,
        /// See [`LibraryRow::dropped_at`].
        pub dropped_at: Option<Timestamp> = "dropped_at" viai_opt parse_ts_opt_i,
    }
}

impl LibraryItem {
    /// The library half of the item, as the store keeps it on its own.
    #[must_use]
    pub fn library_row(&self) -> LibraryRow {
        LibraryRow {
            work_id: self.work_id,
            status: self.status,
            rating: self.rating,
            notes: self.notes.clone(),
            archive_policy: self.archive_policy,
            pinned: self.pinned,
            added_at: self.added_at,
            last_read_at: self.last_read_at,
            current_chapter_id: self.current_chapter_id,
            current_progress: self.current_progress,
            chapter_count: self.chapter_count,
            unread_count: self.unread_count,
            new_unread_count: self.new_unread_count,
            read_count: self.read_count,
            last_update_at: self.last_update_at,
            updated_at: self.library_updated_at,
            dropped_at: self.dropped_at,
        }
    }
}

/// Library-wide counters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct LibraryTotals {
    /// Number of tracked works.
    pub works: i64,
    /// Unread chapters across the library.
    pub unread: i64,
    /// Unread chapters published after the work was added.
    pub new_unread: i64,
    /// Read chapters across the library.
    pub read: i64,
    /// Works per reading status.
    pub by_status: Vec<(LibraryStatus, i64)>,
}

/// Filters, sort and cursor for the library list.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryQuery {
    /// Only works in this reading status.
    pub status: Option<LibraryStatus>,
    /// Only prose or only comics.
    pub kind: Option<Kind>,
    /// Only works with a source at this provider.
    pub provider: Option<String>,
    /// Only pinned / only unpinned works.
    pub pinned: Option<bool>,
    /// Only works whose title or author match these words (the shelf's own
    /// search). With it the other filters, the sort and the cursor apply as
    /// to any other listing, so a search pages like the shelf does.
    pub search: Option<String>,
    /// `Some(true)`: only the works dropped from the shelves. Anything
    /// else, including `None`: only the ones on them — a dropped work is
    /// not shown by any listing that does not ask for it.
    pub dropped: Option<bool>,
    /// Sort order; determines the keyset cursor meaning.
    pub sort: LibrarySort,
    /// Cursor of the previous page's last row.
    pub cursor: Option<KeysetCursor>,
    /// Page size.
    pub limit: i64,
}

impl Default for LibraryQuery {
    fn default() -> Self {
        Self {
            status: None,
            kind: None,
            provider: None,
            pinned: None,
            search: None,
            dropped: None,
            sort: LibrarySort::RecentlyUpdated,
            cursor: None,
            limit: 50,
        }
    }
}

/// Filters and cursor for the inbox page.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InboxQuery {
    /// Only unread chapters.
    pub unread_only: bool,
    /// Only prose or only comics.
    pub kind: Option<Kind>,
    /// Cursor of the previous page's last row.
    pub cursor: Option<KeysetCursor>,
    /// Page size.
    pub limit: i64,
}

impl Default for InboxQuery {
    fn default() -> Self {
        Self {
            unread_only: false,
            kind: None,
            cursor: None,
            limit: 50,
        }
    }
}

row! {
    /// A waiting arrival as a page that folds them by work needs it: the
    /// chapter, and the work it belongs to.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    pub struct InboxArrival {
        pub chapter_id: ChapterId = "chapter_id" viai parse_id_i,
        pub source_id: SourceId = "source_id" viai parse_id_i,
        pub work_id: WorkId = "work_id" viai parse_id_i,
        pub ch_number: Option<f64> = "ch_number",
        pub published_at: Option<Timestamp> = "published_at" viai_opt parse_ts_opt_i,
        pub first_seen_at: Timestamp = "first_seen_at" viai parse_ts_i,
    }
}

row! {
    /// One inbox entry: a discovered chapter with its work and source context.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    pub struct InboxItem {
        pub chapter_id: ChapterId = "chapter_id" viai parse_id_i,
        pub source_id: SourceId = "source_id" viai parse_id_i,
        pub ch_key: String = "ch_key",
        pub url: Option<String> = "url",
        pub title: Option<String> = "title",
        pub ch_number: Option<f64> = "ch_number",
        pub volume: Option<String> = "volume",
        pub published_at: Option<Timestamp> = "published_at" viai_opt parse_ts_opt_i,
        pub ord: i64 = "ord",
        pub progress: f64 = "progress",
        pub read_at: Option<Timestamp> = "read_at" viai_opt parse_ts_opt_i,
        pub word_count: Option<i64> = "word_count",
        pub page_count: Option<i64> = "page_count",
        pub first_seen_at: Timestamp = "first_seen_at" viai parse_ts_i,
        pub provider: String = "provider",
        pub source_title: Option<String> = "source_title",
        pub work_id: WorkId = "work_id" viai parse_id_i,
        pub work_title: String = "work_title",
        pub kind: Kind = "kind" via parse_kind,
    }
}

// ---------------------------------------------------------------------------
// users, sessions, tokens, provider configs, sync
// ---------------------------------------------------------------------------

/// A user to create.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewUser {
    pub username: String,
    /// Opaque hash (argon2id or legacy bcrypt); the store never interprets it.
    pub password_hash: String,
}

row! {
    /// An account that can log in.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    pub struct User {
        pub id: UserId = "id" viai parse_id_i,
        pub username: String = "username",
        pub password_hash: String = "password_hash",
        pub created_at: Timestamp = "created_at" viai parse_ts_i,
        pub last_login_at: Option<Timestamp> = "last_login_at" viai_opt parse_ts_opt_i,
    }
}

/// A session to upsert, identified by its hashed token.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewSession {
    /// SHA-256 hex of the session token.
    pub token_hash: String,
    pub user_id: UserId,
    pub csrf_token: String,
    /// Session payload as JSON.
    pub data: Value,
    pub created_at: Timestamp,
    pub expires_at: Timestamp,
    pub last_seen_at: Timestamp,
}

row! {
    /// A browser session.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    pub struct Session {
        pub token_hash: String = "token_hash",
        pub user_id: UserId = "user_id" viai parse_id_i,
        pub csrf_token: String = "csrf_token",
        pub data: Value = "data" via parse_json,
        pub created_at: Timestamp = "created_at" viai parse_ts_i,
        pub expires_at: Timestamp = "expires_at" viai parse_ts_i,
        pub last_seen_at: Timestamp = "last_seen_at" viai parse_ts_i,
    }
}

/// A bearer token to issue; `token_hash` is a SHA-256 hex (or a copied legacy
/// bcrypt hash).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewApiToken {
    pub user_id: UserId,
    pub token_hash: String,
    /// Plaintext prefix for display, e.g. `wfp_`.
    pub prefix: String,
    pub label: String,
    pub device_id: String,
    /// Legacy bcrypt hash carried over from the import, if any.
    pub legacy_bcrypt: Option<String>,
    pub expires_at: Option<Timestamp>,
}

row! {
    /// An API bearer token.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    pub struct ApiToken {
        pub id: i64 = "id",
        pub user_id: UserId = "user_id" viai parse_id_i,
        pub token_hash: String = "token_hash",
        pub prefix: String = "prefix",
        pub label: String = "label",
        pub device_id: String = "device_id",
        pub legacy_bcrypt: Option<String> = "legacy_bcrypt",
        pub created_at: Timestamp = "created_at" viai parse_ts_i,
        pub last_used_at: Option<Timestamp> = "last_used_at" viai_opt parse_ts_opt_i,
        pub expires_at: Option<Timestamp> = "expires_at" viai_opt parse_ts_opt_i,
        pub revoked_at: Option<Timestamp> = "revoked_at" viai_opt parse_ts_opt_i,
    }
}

/// A provider credential set; secrets are opaque encrypted strings.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewProviderConfig {
    pub provider: String,
    pub cookies: String,
    pub username: String,
    pub secret: String,
    pub options: Value,
    pub updated_at: Timestamp,
}

row! {
    /// Per-provider credentials and options.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    pub struct ProviderConfig {
        pub provider: String = "provider",
        pub cookies: String = "cookies",
        pub username: String = "username",
        pub secret: String = "secret",
        pub options: Value = "options" via parse_json,
        pub updated_at: Timestamp = "updated_at" viai parse_ts_i,
    }
}

/// An external account to connect.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewSyncAccount {
    pub provider: String,
    /// Sync mode (e.g. `official`, `rich`, `anonymous`).
    pub mode: String,
    pub label: String,
    /// Encrypted JSON; opaque to the store.
    pub secret: String,
    pub status: String,
    pub options: Value,
}

row! {
    /// A connected external account.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    pub struct SyncAccount {
        pub id: i64 = "id",
        pub provider: String = "provider",
        pub mode: String = "mode",
        pub label: String = "label",
        pub secret: String = "secret",
        pub status: String = "status",
        pub last_sync_at: Option<Timestamp> = "last_sync_at" viai_opt parse_ts_opt_i,
        pub last_error: String = "last_error",
        pub options: Value = "options" via parse_json,
        pub created_at: Timestamp = "created_at" viai parse_ts_i,
        pub updated_at: Timestamp = "updated_at" viai parse_ts_i,
    }
}

/// A link between a sync account and a local work.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewSyncLink {
    pub account_id: i64,
    pub work_id: WorkId,
    /// The remote id of the work at the account's provider.
    pub ext_id: String,
    pub remote_status: Option<String>,
    pub remote_updated_at: Option<Timestamp>,
    pub last_seen_at: Option<Timestamp>,
    /// Whether the local side has changes to push.
    pub dirty: bool,
}

row! {
    /// One work linked to one sync account.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    pub struct SyncLink {
        pub id: i64 = "id",
        pub account_id: i64 = "account_id",
        pub work_id: WorkId = "work_id" viai parse_id_i,
        pub ext_id: String = "ext_id",
        pub remote_status: Option<String> = "remote_status",
        pub remote_updated_at: Option<Timestamp> = "remote_updated_at" viai_opt parse_ts_opt_i,
        pub last_seen_at: Option<Timestamp> = "last_seen_at" viai_opt parse_ts_opt_i,
        pub dirty: bool = "dirty",
    }
}
