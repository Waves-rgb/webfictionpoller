//! JSON DTOs for `/api/v2` and the mapping functions from store rows.
//!
//! Timestamps are RFC 3339 strings; ids are decimal numbers (matching the
//! store's `i64` keys). The v1 shim maps onto the same row types but emits
//! the legacy field names (see [`crate::api::v1`]).

use serde::Serialize;
use serde_json::Value;
use wf_core::ids::{ChapterId, SourceId, UserId, WorkId};
use wf_core::kinds::{ArchivePolicy, Kind, LibraryStatus, PublishStatus, SourceHealth};
use wf_core::time::Timestamp;
use wf_store::{
    ApiToken, Chapter, InboxItem, LibraryItem, LibraryRow, LibraryTotals, Page, Source,
    SyncAccount, User, Work,
};

/// RFC 3339 rendering used by every DTO.
#[must_use]
pub fn ts(t: Option<Timestamp>) -> Option<String> {
    t.filter(|value| value.is_set()).map(Timestamp::to_rfc3339)
}

/// RFC 3339 rendering for a non-optional instant.
#[must_use]
pub fn ts_set(t: Timestamp) -> String {
    t.to_rfc3339()
}

/// Paginated envelope shared by every listing endpoint (named
/// `PageEnvelope` to stay clear of the store's `Page` row).
#[derive(Debug, Clone, Serialize)]
pub struct PageEnvelope<T> {
    /// The page items.
    pub items: Vec<T>,
    /// Opaque cursor to pass as `cursor` for the next page, when more may
    /// exist.
    pub next_cursor: Option<String>,
    /// Whether a next page exists (one extra row is fetched to know).
    pub has_more: bool,
}

/// Work metadata.
#[derive(Debug, Clone, Serialize)]
pub struct WorkDto {
    /// Work id (new model).
    pub id: WorkId,
    /// `text` or `comic`.
    pub kind: Kind,
    /// Display title.
    pub title: String,
    /// Sort title.
    pub title_sort: String,
    /// Author.
    pub author: String,
    /// Description.
    pub description: String,
    /// Blob-store key of the cover, when downloaded.
    pub cover_key: Option<String>,
    /// Publication status as reported by the source.
    pub publish_status: PublishStatus,
    /// When the work started publishing.
    pub started_at: Option<String>,
    /// Alternative titles.
    pub aliases: Vec<String>,
    /// Free-form tags.
    pub tags: Vec<String>,
    /// External ids for cross-source linking.
    pub ext_ids: Value,
    /// Legacy import mapping (`series`/`comic_series` + legacy id), when
    /// this row came from the legacy database.
    pub legacy: Option<LegacyRef>,
    /// Created at.
    pub created_at: String,
    /// Last metadata update.
    pub updated_at: String,
}

/// Legacy id mapping (`works.legacy_kind` / `legacy_id`).
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct LegacyRef {
    /// `series` or `comic_series`.
    pub kind: String,
    /// The legacy table's id.
    pub id: i64,
}

impl WorkDto {
    /// Maps a store row.
    #[must_use]
    pub fn from_row(work: &Work) -> Self {
        Self {
            id: work.id,
            kind: work.kind,
            title: work.title.clone(),
            title_sort: work.title_sort.clone(),
            author: work.author.clone(),
            description: work.description.clone(),
            cover_key: work.cover_key.clone(),
            publish_status: work.publish_status,
            started_at: ts(work.started_at),
            aliases: work.aliases.clone(),
            tags: work.tags.clone(),
            ext_ids: Value::Object(
                work.ext_ids
                    .iter()
                    .map(|(k, v)| (k.clone(), Value::from(v.as_str())))
                    .collect(),
            ),
            legacy: match (work.legacy_kind.clone(), work.legacy_id) {
                (Some(kind), Some(id)) => Some(LegacyRef { kind, id }),
                _ => None,
            },
            created_at: ts_set(work.created_at),
            updated_at: ts_set(work.updated_at),
        }
    }
}

/// One hosting location of a work.
#[derive(Debug, Clone, Serialize)]
pub struct SourceDto {
    /// Source id.
    pub id: SourceId,
    /// Owning work.
    pub work_id: WorkId,
    /// Engine id.
    pub provider: String,
    /// Site id.
    pub ext_id: String,
    /// Work URL.
    pub url: String,
    /// Source-reported title.
    pub title: Option<String>,
    /// Source-reported author.
    pub author: Option<String>,
    /// Source-reported cover URL.
    pub cover_url: String,
    /// Kind at this location.
    pub kind: Kind,
    /// Publication status at this location.
    pub publish_status: PublishStatus,
    /// Primary source of the work.
    pub is_primary: bool,
    /// Poll order weight.
    pub priority: i64,
    /// Whether polling is enabled.
    pub enabled: bool,
    /// Last poll health.
    pub health: SourceHealth,
    /// Last poll error.
    pub last_error: String,
    /// Last poll attempt.
    pub last_polled_at: Option<String>,
    /// Last successful poll.
    pub last_ok_at: Option<String>,
    /// Last change detected.
    pub last_change_at: Option<String>,
    /// Consecutive failure streak.
    pub consecutive_failures: i64,
    /// Consecutive empty-poll streak.
    pub consecutive_empty: i64,
    /// Configured poll interval override (ms; 0 = scheduler default).
    pub poll_interval_ms: i64,
    /// When the scheduler will poll next.
    pub next_poll_at: String,
    /// Created at.
    pub created_at: String,
    /// Updated at.
    pub updated_at: String,
}

impl SourceDto {
    /// Maps a store row.
    #[must_use]
    pub fn from_row(source: &Source) -> Self {
        Self {
            id: source.id,
            work_id: source.work_id,
            provider: source.provider.clone(),
            ext_id: source.ext_id.clone(),
            url: source.url.clone(),
            title: source.title.clone(),
            author: source.author.clone(),
            cover_url: source.cover_url.clone(),
            kind: source.kind,
            publish_status: source.publish_status,
            is_primary: source.is_primary,
            priority: source.priority,
            enabled: source.enabled,
            health: source.health,
            last_error: source.last_error.clone(),
            last_polled_at: ts(source.last_polled_at),
            last_ok_at: ts(source.last_ok_at),
            last_change_at: ts(source.last_change_at),
            consecutive_failures: source.consecutive_failures,
            consecutive_empty: source.consecutive_empty,
            poll_interval_ms: source.poll_interval_ms,
            next_poll_at: ts_set(source.next_poll_at),
            created_at: ts_set(source.created_at),
            updated_at: ts_set(source.updated_at),
        }
    }
}

/// One chapter.
#[derive(Debug, Clone, Serialize)]
pub struct ChapterDto {
    /// Chapter id.
    pub id: ChapterId,
    /// Owning source.
    pub source_id: SourceId,
    /// Engine-derived chapter key.
    pub ch_key: String,
    /// Chapter URL at the source.
    pub url: Option<String>,
    /// Title.
    pub title: Option<String>,
    /// Numeric chapter number, when known.
    pub ch_number: Option<f64>,
    /// Volume label.
    pub volume: Option<String>,
    /// Publication instant.
    pub published_at: Option<String>,
    /// Word count (text).
    pub word_count: Option<i64>,
    /// Page count (comics).
    pub page_count: Option<i64>,
    /// Position within the source (0-based, oldest first).
    pub ord: i64,
    /// Progress through the chapter (0..1).
    pub progress: f64,
    /// When progress last moved.
    pub progress_at: Option<String>,
    /// Whether the chapter has been read.
    pub read: bool,
    /// When it was marked read.
    pub read_at: Option<String>,
    /// Where the progress came from (`local`, `atsu`, `legacy`).
    pub progress_origin: Option<String>,
    /// The first words of the passage the reader was in, kept beside the
    /// progress so that the place survives a change of type size; `null`
    /// once anything else moved the progress.
    pub progress_anchor: Option<String>,
    /// Whether an offline copy exists.
    pub has_content: bool,
    /// Whether this chapter existed when the work was added (never in the
    /// inbox).
    pub is_backlog: bool,
    /// When the tracker discovered the chapter.
    pub first_seen_at: String,
    /// Engine extras (premium flags and friends).
    pub extras: Value,
}

impl ChapterDto {
    /// Maps a store row.
    #[must_use]
    pub fn from_row(chapter: &Chapter) -> Self {
        Self {
            id: chapter.id,
            source_id: chapter.source_id,
            ch_key: chapter.ch_key.clone(),
            url: chapter.url.clone(),
            title: chapter.title.clone(),
            ch_number: chapter.ch_number,
            volume: chapter.volume.clone(),
            published_at: ts(chapter.published_at),
            word_count: chapter.word_count,
            page_count: chapter.page_count,
            ord: chapter.ord,
            progress: chapter.progress,
            progress_at: ts(chapter.progress_at),
            read: chapter.read_at.is_some(),
            read_at: ts(chapter.read_at),
            progress_origin: chapter
                .progress_origin
                .map(wf_store::ProgressOrigin::as_str)
                .map(str::to_owned),
            progress_anchor: chapter.progress_anchor.clone(),
            has_content: chapter.content_key.is_some(),
            is_backlog: chapter.is_backlog,
            first_seen_at: ts_set(chapter.first_seen_at),
            extras: chapter.extras.clone(),
        }
    }

    /// Legacy premium flag (the archiver stored it in chapter extras).
    #[must_use]
    pub fn premium(&self) -> bool {
        self.extras
            .get("premium")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }
}

/// The user's tracking state for one work.
#[derive(Debug, Clone, Serialize)]
pub struct LibraryDto {
    /// Work this state belongs to.
    pub work_id: WorkId,
    /// Reading status.
    pub status: LibraryStatus,
    /// Rating (-1 unrated).
    pub rating: f64,
    /// Free-form notes.
    pub notes: String,
    /// Offline archive policy.
    pub archive_policy: ArchivePolicy,
    /// Pinned on the shelf.
    pub pinned: bool,
    /// When tracking started.
    pub added_at: String,
    /// Last read instant.
    pub last_read_at: Option<String>,
    /// Chapter currently open.
    pub current_chapter_id: Option<ChapterId>,
    /// Progress inside the current chapter.
    pub current_progress: f64,
    /// Maintained counters.
    pub counters: CountersDto,
    /// When a new chapter last arrived.
    pub last_update_at: Option<String>,
    /// When the row last changed.
    pub updated_at: String,
}

/// The maintained counter block.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct CountersDto {
    /// Chapters known.
    pub chapter_count: i64,
    /// Unread chapters (including backlog).
    pub unread_count: i64,
    /// Unread chapters published after tracking started.
    pub new_unread_count: i64,
    /// Read chapters.
    pub read_count: i64,
}

impl LibraryDto {
    /// Maps a store row.
    #[must_use]
    pub fn from_row(row: &LibraryRow) -> Self {
        Self {
            work_id: row.work_id,
            status: row.status,
            rating: row.rating,
            notes: row.notes.clone(),
            archive_policy: row.archive_policy,
            pinned: row.pinned,
            added_at: ts_set(row.added_at),
            last_read_at: ts(row.last_read_at),
            current_chapter_id: row.current_chapter_id,
            current_progress: row.current_progress,
            counters: CountersDto {
                chapter_count: row.chapter_count,
                unread_count: row.unread_count,
                new_unread_count: row.new_unread_count,
                read_count: row.read_count,
            },
            last_update_at: ts(row.last_update_at),
            updated_at: ts_set(row.updated_at),
        }
    }
}

/// A library list item: work metadata + tracking state (nested, so the
/// overlapping timestamp fields of both halves stay distinct).
#[derive(Debug, Clone, Serialize)]
pub struct LibraryItemDto {
    /// Work.
    pub work: WorkDto,
    /// Tracking state.
    pub library: LibraryDto,
    /// The work's primary source: where it is read and polled. A shelf
    /// card's lead square and source name come from it.
    pub source: Option<SourceDto>,
}

impl LibraryItemDto {
    /// Maps a store row (the flat `LibraryItem` carries both halves) and
    /// its primary source, when one is given.
    #[must_use]
    pub fn from_row(item: &LibraryItem, source: Option<&wf_store::Source>) -> Self {
        let library = LibraryRow {
            work_id: item.work_id,
            status: item.status,
            rating: item.rating,
            notes: item.notes.clone(),
            archive_policy: item.archive_policy,
            pinned: item.pinned,
            added_at: item.added_at,
            last_read_at: item.last_read_at,
            current_chapter_id: item.current_chapter_id,
            current_progress: item.current_progress,
            chapter_count: item.chapter_count,
            unread_count: item.unread_count,
            new_unread_count: item.new_unread_count,
            read_count: item.read_count,
            last_update_at: item.last_update_at,
            updated_at: item.library_updated_at,
        };
        let work = Work {
            id: item.work_id,
            kind: item.kind,
            title: item.title.clone(),
            title_sort: item.title_sort.clone(),
            author: item.author.clone(),
            description: item.description.clone(),
            cover_key: item.cover_key.clone(),
            publish_status: item.publish_status,
            started_at: item.started_at,
            aliases: item.aliases.clone(),
            tags: item.tags.clone(),
            ext_ids: item.ext_ids.clone(),
            legacy_kind: None,
            legacy_id: None,
            created_at: item.created_at,
            updated_at: item.work_updated_at,
        };
        Self {
            work: WorkDto::from_row(&work),
            library: LibraryDto::from_row(&library),
            source: source.map(SourceDto::from_row),
        }
    }
}

/// One inbox entry.
#[derive(Debug, Clone, Serialize)]
pub struct InboxItemDto {
    /// Chapter id.
    pub chapter_id: ChapterId,
    /// Source of the chapter.
    pub source_id: SourceId,
    /// Owning work.
    pub work_id: WorkId,
    /// Work title.
    pub work_title: String,
    /// Kind.
    pub kind: Kind,
    /// Engine id.
    pub provider: String,
    /// Chapter title.
    pub title: Option<String>,
    /// Chapter URL.
    pub url: Option<String>,
    /// Numeric chapter number.
    pub ch_number: Option<f64>,
    /// Volume label.
    pub volume: Option<String>,
    /// Publication instant.
    pub published_at: Option<String>,
    /// Position within the source.
    pub ord: i64,
    /// Whether it has been read.
    pub read: bool,
    /// Word count (text).
    pub word_count: Option<i64>,
    /// Page count (comics).
    pub page_count: Option<i64>,
    /// When the tracker discovered the chapter.
    pub first_seen_at: String,
}

impl InboxItemDto {
    /// Maps a store row.
    #[must_use]
    pub fn from_row(item: &InboxItem) -> Self {
        Self {
            chapter_id: item.chapter_id,
            source_id: item.source_id,
            work_id: item.work_id,
            work_title: item.work_title.clone(),
            kind: item.kind,
            provider: item.provider.clone(),
            title: item.title.clone(),
            url: item.url.clone(),
            ch_number: item.ch_number,
            volume: item.volume.clone(),
            published_at: ts(item.published_at),
            ord: item.ord,
            read: item.read_at.is_some(),
            word_count: item.word_count,
            page_count: item.page_count,
            first_seen_at: ts_set(item.first_seen_at),
        }
    }
}

/// One comic page.
#[derive(Debug, Clone, Serialize)]
pub struct PageDto {
    /// Owning chapter.
    pub chapter_id: ChapterId,
    /// Zero-based position.
    pub page_index: i64,
    /// Original image URL.
    pub url: String,
    /// Blob key, when downloaded.
    pub blob_key: Option<String>,
    /// Pixel width.
    pub width: Option<i64>,
    /// Pixel height.
    pub height: Option<i64>,
    /// Media type.
    pub content_type: String,
    /// Download state.
    pub state: wf_store::PageState,
}

impl PageDto {
    /// Maps a store row.
    #[must_use]
    pub fn from_row(page: &Page) -> Self {
        Self {
            chapter_id: page.chapter_id,
            page_index: page.page_index,
            url: page.url.clone(),
            blob_key: page.blob_key.clone(),
            width: page.width,
            height: page.height,
            content_type: page.content_type.clone(),
            state: page.state,
        }
    }
}

/// Library-wide totals.
#[derive(Debug, Clone, Serialize)]
pub struct TotalsDto {
    /// Tracked works.
    pub works: i64,
    /// Unread chapters.
    pub unread: i64,
    /// Unread chapters published after tracking started.
    pub new_unread: i64,
    /// Read chapters.
    pub read: i64,
    /// Works per reading status.
    pub by_status: Vec<(LibraryStatus, i64)>,
}

impl TotalsDto {
    /// Maps the store aggregate.
    #[must_use]
    pub fn from_row(totals: &LibraryTotals) -> Self {
        Self {
            works: totals.works,
            unread: totals.unread,
            new_unread: totals.new_unread,
            read: totals.read,
            by_status: totals.by_status.clone(),
        }
    }
}

/// A connected external account (status view — secrets never leave the
/// server).
#[derive(Debug, Clone, Serialize)]
pub struct SyncAccountDto {
    /// Account id.
    pub id: i64,
    /// Provider (e.g. `atsu`).
    pub provider: String,
    /// Sync mode (`official`, `rich`, `anonymous`).
    pub mode: String,
    /// Display label.
    pub label: String,
    /// Connection status.
    pub status: String,
    /// Last completed sync.
    pub last_sync_at: Option<String>,
    /// Last error.
    pub last_error: String,
}

impl SyncAccountDto {
    /// Maps a store row.
    #[must_use]
    pub fn from_row(account: &SyncAccount) -> Self {
        Self {
            id: account.id,
            provider: account.provider.clone(),
            mode: account.mode.clone(),
            label: account.label.clone(),
            status: account.status.clone(),
            last_sync_at: ts(account.last_sync_at),
            last_error: account.last_error.clone(),
        }
    }
}

/// An API token as listed for the owner (never the hash).
#[derive(Debug, Clone, Serialize)]
pub struct TokenDto {
    /// Token row id.
    pub id: i64,
    /// Display prefix (`wfp_`).
    pub prefix: String,
    /// Label.
    pub label: String,
    /// Device id.
    pub device_id: String,
    /// Created at.
    pub created_at: String,
    /// Last used.
    pub last_used_at: Option<String>,
    /// Expiry.
    pub expires_at: Option<String>,
}

impl TokenDto {
    /// Maps a store row.
    #[must_use]
    pub fn from_row(token: &ApiToken) -> Self {
        Self {
            id: token.id,
            prefix: token.prefix.clone(),
            label: token.label.clone(),
            device_id: token.device_id.clone(),
            created_at: ts_set(token.created_at),
            last_used_at: ts(token.last_used_at),
            expires_at: ts(token.expires_at),
        }
    }
}

/// A user as visible to the owner.
#[derive(Debug, Clone, Serialize)]
pub struct UserDto {
    /// User id.
    pub id: UserId,
    /// Username.
    pub username: String,
    /// Created at.
    pub created_at: String,
    /// Last login.
    pub last_login_at: Option<String>,
}

impl UserDto {
    /// Maps a store row.
    #[must_use]
    pub fn from_row(user: &User) -> Self {
        Self {
            id: user.id,
            username: user.username.clone(),
            created_at: ts_set(user.created_at),
            last_login_at: ts(user.last_login_at),
        }
    }
}
