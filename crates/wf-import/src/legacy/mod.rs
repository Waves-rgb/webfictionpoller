//! Readers for the legacy webfictionpoller database (SQLite or Postgres).
//!
//! The legacy schema grew by additive migrations (docs/breakdown/02 §1), so
//! column lists differ between an old install and a current one. Both readers
//! detect the columns that exist and treat absent ones as their defaults;
//! [`LegacyLayout`] records what was found so the mapping can adapt (for
//! example, the pre-migration `0..10` rating scheme). Connections are opened
//! read-only. Legacy timestamps arrive in several shapes — SQLite text with
//! no zone (UTC assumed), SQLite text with an offset, Postgres timestamps —
//! and are converted deterministically by [`time::parse_sqlite_timestamp`]
//! and the readers' SQL.
//!
//! Rows are read in batches (keyset on the primary key) so a production-sized
//! database never materialises unbounded memory; only chapter content and
//! comic page bytes get a second pass, restricted to rows that have them.

pub mod pg;
pub mod sqlite;
pub mod time;

use std::collections::HashMap;

use wf_core::Result;
use wf_core::time::Timestamp;

/// The `legacy_kind` value recorded on works imported from `series`.
pub const LEGACY_KIND_SERIES: &str = "series";
/// The `legacy_kind` value recorded on works imported from `comic_series`.
pub const LEGACY_KIND_COMIC_SERIES: &str = "comic_series";

/// Where the legacy database lives.
#[derive(Debug, Clone, PartialEq)]
pub enum LegacyDb {
    /// Path to a legacy SQLite file.
    Sqlite(std::path::PathBuf),
    /// URL of a legacy Postgres database (`postgres://user:pass@host/db`).
    Postgres(String),
}

impl LegacyDb {
    /// A human-readable backend name for logs and reports.
    #[must_use]
    pub fn backend(&self) -> &'static str {
        match self {
            Self::Sqlite(_) => "sqlite",
            Self::Postgres(_) => "postgres",
        }
    }
}

/// Which legacy tables and columns a database exposes.
///
/// Migration-era columns are optional: a very old install predates
/// `series.summary`, `chapters.content_html`, `api_tokens`, the comic tables
/// and friends. Everything the mapping needs to adapt to is a flag here.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LegacyLayout {
    /// `series_sources` exists (multi-source failover; otherwise the primary
    /// source is synthesised from `series.provider_name`/`source_url`).
    pub has_series_sources: bool,
    /// `chapter_images` exists (inline image cache).
    pub has_chapter_images: bool,
    /// `settings` exists.
    pub has_settings: bool,
    /// `reading_progress` exists.
    pub has_reading_progress: bool,
    /// `api_tokens` exists.
    pub has_api_tokens: bool,
    /// All four comic tables exist (they were added together).
    pub has_comics: bool,
    /// `provider_configs.encrypted_password` exists (the AES-GCM vault era).
    pub has_provider_secret: bool,
    /// `provider_configs.username` exists.
    pub has_provider_username: bool,
    /// `provider_configs.login_tested` exists.
    pub has_provider_login_tested: bool,
    /// `series.summary` exists. Its absence also marks the pre-`unrated_rating`
    /// era, where `rating = 0` means unrated rather than a real zero rating.
    pub has_series_summary: bool,
    /// `series.image_url` exists.
    pub has_series_image_url: bool,
    /// `series.archive` exists (the offline-copy bookmark flag).
    pub has_series_archive: bool,
    /// `chapters.preview_html` exists.
    pub has_chapter_preview: bool,
    /// `chapters.content_html` exists (archived chapter bodies).
    pub has_chapter_content: bool,
    /// `chapters.content_compressed` exists (gzip flag for `content_html`).
    pub has_content_compressed: bool,
    /// `chapters.word_count` exists.
    pub has_word_count: bool,
    /// `chapters.premium` exists (paywall flag).
    pub has_premium: bool,
}

// ---------------------------------------------------------------------------
// legacy row shapes (one struct per legacy table; only carried fields)
// ---------------------------------------------------------------------------

/// A legacy `users` row.
#[derive(Debug, Clone, PartialEq)]
pub struct LegacyUser {
    pub id: i64,
    pub username: String,
    /// bcrypt hash, carried verbatim so login can verify and upgrade.
    pub password_hash: String,
}

/// A legacy `series` row (text fiction).
#[derive(Debug, Clone, PartialEq)]
pub struct LegacySeries {
    pub id: i64,
    pub title: String,
    pub author: String,
    pub source_url: String,
    pub provider_name: String,
    pub rating: f64,
    pub status: String,
    pub summary: String,
    pub image_url: String,
    pub archive: bool,
    pub created_at: Option<Timestamp>,
}

/// A legacy `chapters` row, without the content body.
#[derive(Debug, Clone, PartialEq)]
pub struct LegacyChapter {
    pub id: i64,
    pub series_id: i64,
    pub title: String,
    pub url: String,
    pub published_at: Option<Timestamp>,
    pub is_read: bool,
    pub created_at: Option<Timestamp>,
    pub preview_html: String,
    pub word_count: i64,
    pub premium: bool,
}

/// An archived chapter body (`content_html`), read in a second pass.
#[derive(Debug, Clone, PartialEq)]
pub struct LegacyChapterBody {
    pub chapter_id: i64,
    pub bytes: Vec<u8>,
    /// `chapters.content_compressed`: the bytes are gzip when true.
    pub compressed: bool,
}

/// A legacy `series_sources` row (one hosting location of a series, with
/// failover health).
#[derive(Debug, Clone, PartialEq)]
pub struct LegacySeriesSource {
    pub id: i64,
    pub series_id: i64,
    pub provider_name: String,
    pub source_url: String,
    pub priority: i64,
    pub is_primary: bool,
    pub last_ok: Option<Timestamp>,
    pub last_fail: Option<Timestamp>,
    pub last_error: String,
    pub consecutive_fails: i64,
    pub disabled: bool,
    pub created_at: Option<Timestamp>,
}

/// A legacy `chapter_images` row (an inline image of a text chapter).
#[derive(Debug, Clone, PartialEq)]
pub struct LegacyChapterImage {
    pub id: i64,
    pub chapter_id: i64,
    pub url: String,
    pub data: Vec<u8>,
    pub content_type: String,
}

/// A legacy `reading_progress` row (one per series: furthest chapter plus
/// fractional scroll into it).
#[derive(Debug, Clone, PartialEq)]
pub struct LegacyReadingProgress {
    pub series_id: i64,
    pub chapter_id: i64,
    pub scroll_position: f64,
    pub updated_at: Option<Timestamp>,
}

/// A legacy `provider_configs` row.
#[derive(Debug, Clone, PartialEq)]
pub struct LegacyProviderConfig {
    pub provider_name: String,
    pub cookie_data: String,
    pub username: String,
    /// Legacy AES-256-GCM hex (`nonce ‖ ciphertext`), carried verbatim; only
    /// the original `secret.key` can decrypt it.
    pub encrypted_password: String,
    pub login_tested: bool,
    pub last_polled: Option<Timestamp>,
}

/// A legacy `api_tokens` row. `token_hash` is a bcrypt hash; the plaintext is
/// unrecoverable, so the hash is copied verbatim.
#[derive(Debug, Clone, PartialEq)]
pub struct LegacyApiToken {
    pub id: i64,
    pub user_id: i64,
    pub token_hash: String,
    pub label: String,
    pub device_id: String,
    pub created_at: Option<Timestamp>,
    pub last_used_at: Option<Timestamp>,
    pub expires_at: Option<Timestamp>,
    pub revoked_at: Option<Timestamp>,
}

/// A legacy `comic_series` row.
#[derive(Debug, Clone, PartialEq)]
pub struct LegacyComicSeries {
    pub id: i64,
    pub source_id: String,
    pub title: String,
    pub author: String,
    pub artist: String,
    pub description: String,
    pub cover_url: String,
    pub source_url: String,
    pub provider_name: String,
    pub status: String,
    pub genres: String,
    pub rating: f64,
    pub created_at: Option<Timestamp>,
}

/// A legacy `comic_chapters` row.
#[derive(Debug, Clone, PartialEq)]
pub struct LegacyComicChapter {
    pub id: i64,
    pub series_id: i64,
    /// The site's own chapter id (the engine's key).
    pub source_id: String,
    pub title: String,
    pub chapter_num: String,
    pub volume_num: String,
    pub source_url: String,
    pub pages: i64,
    pub is_read: bool,
    pub downloaded: bool,
    /// A bare string on both dialects (`POSTGRES_AUDIT` "P2e"): parsed
    /// leniently by [`time::parse_comic_timestamp`], `None` when empty.
    pub published_at: Option<Timestamp>,
    pub created_at: Option<Timestamp>,
}

/// A legacy `comic_pages` row.
#[derive(Debug, Clone, PartialEq)]
pub struct LegacyComicPage {
    pub id: i64,
    pub chapter_id: i64,
    pub page_index: i64,
    pub image_url: String,
    /// Inline bytes; `None` when the image lives in the on-disk blob store
    /// (or was never downloaded).
    pub data: Option<Vec<u8>>,
    pub content_type: String,
    pub width: i64,
    pub height: i64,
}

/// A legacy `comic_reading_progress` row (one per comic series).
#[derive(Debug, Clone, PartialEq)]
pub struct LegacyComicProgress {
    pub series_id: i64,
    pub chapter_id: i64,
    pub page_index: i64,
    pub updated_at: Option<Timestamp>,
}

/// The complete legacy database, read into memory.
///
/// Content bodies (`content_html`, `comic_pages.data`) are loaded in the same
/// snapshot; production-sized bodies are bounded by a second keyset-batched
/// pass over only the rows that have them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LegacySnapshot {
    /// What the schema exposed.
    pub layout: LegacyLayout,
    pub users: Vec<LegacyUser>,
    pub series: Vec<LegacySeries>,
    pub series_sources: Vec<LegacySeriesSource>,
    pub chapters: Vec<LegacyChapter>,
    pub chapter_bodies: Vec<LegacyChapterBody>,
    pub chapter_images: Vec<LegacyChapterImage>,
    pub reading_progress: Vec<LegacyReadingProgress>,
    pub provider_configs: Vec<LegacyProviderConfig>,
    pub settings: Vec<(String, String)>,
    pub api_tokens: Vec<LegacyApiToken>,
    pub comic_series: Vec<LegacyComicSeries>,
    pub comic_chapters: Vec<LegacyComicChapter>,
    pub comic_pages: Vec<LegacyComicPage>,
    pub comic_progress: Vec<LegacyComicProgress>,
}

impl LegacySnapshot {
    /// The chapters of one series, ordered the way the legacy reader ordered
    /// them (`published_at ASC, id ASC`) — the source's reading order, which
    /// becomes the new store's `ord`.
    #[must_use]
    pub fn chapters_of(&self, series_id: i64) -> Vec<&LegacyChapter> {
        let mut rows: Vec<&LegacyChapter> = self
            .chapters
            .iter()
            .filter(|c| c.series_id == series_id)
            .collect();
        rows.sort_by_key(|c| (c.published_at, c.id));
        rows
    }

    /// The sources of one series, primary first, then by legacy priority and
    /// id (the legacy `ListSources` order).
    #[must_use]
    pub fn sources_of(&self, series_id: i64) -> Vec<&LegacySeriesSource> {
        let mut rows: Vec<&LegacySeriesSource> = self
            .series_sources
            .iter()
            .filter(|s| s.series_id == series_id)
            .collect();
        rows.sort_by_key(|s| (std::cmp::Reverse(s.is_primary), s.priority, s.id));
        rows
    }

    /// The comic chapters of one series ordered for reading: by parsed
    /// publication time, then numerically-aware `chapter_num`, then id —
    /// replacing the legacy string sort that ranked "10" before "2".
    #[must_use]
    pub fn comic_chapters_of(&self, series_id: i64) -> Vec<&LegacyComicChapter> {
        let mut rows: Vec<&LegacyComicChapter> = self
            .comic_chapters
            .iter()
            .filter(|c| c.series_id == series_id)
            .collect();
        rows.sort_by(|a, b| {
            a.published_at
                .cmp(&b.published_at)
                .then_with(|| cmp_comic_num(&a.chapter_num, &b.chapter_num))
                .then_with(|| a.id.cmp(&b.id))
        });
        rows
    }

    /// Legacy chapter id -> row, for progress remapping.
    #[must_use]
    pub fn chapter_by_id(&self) -> HashMap<i64, &LegacyChapter> {
        self.chapters.iter().map(|c| (c.id, c)).collect()
    }

    /// The unread chapter count of one text series (verification input).
    #[must_use]
    pub fn unread_count_of(&self, series_id: i64) -> i64 {
        let n = self
            .chapters
            .iter()
            .filter(|c| c.series_id == series_id && !c.is_read)
            .count();
        i64::try_from(n).unwrap_or(i64::MAX)
    }

    /// The read/unread comic chapter counts of one comic series.
    #[must_use]
    pub fn comic_counts_of(&self, series_id: i64) -> (i64, i64) {
        let mut read = 0;
        let mut unread = 0;
        for c in &self.comic_chapters {
            if c.series_id == series_id {
                if c.is_read {
                    read += 1;
                } else {
                    unread += 1;
                }
            }
        }
        (read, unread)
    }
}

/// Numeric-aware comparison of legacy `chapter_num` strings: numbers order
/// numerically, non-numeric strings after them, ties by string.
fn cmp_comic_num(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (a.trim().parse::<f64>(), b.trim().parse::<f64>()) {
        (Ok(x), Ok(y)) => x.partial_cmp(&y).unwrap_or(Ordering::Equal),
        (Ok(_), Err(_)) => Ordering::Less,
        (Err(_), Ok(_)) => Ordering::Greater,
        (Err(_), Err(_)) => a.cmp(b),
    }
}

/// Reads the whole legacy database into a [`LegacySnapshot`].
pub async fn read_snapshot(db: &LegacyDb) -> Result<LegacySnapshot> {
    match db {
        LegacyDb::Sqlite(path) => sqlite::read_snapshot(path).await,
        LegacyDb::Postgres(url) => pg::read_snapshot(url).await,
    }
}
