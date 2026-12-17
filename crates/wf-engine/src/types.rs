//! Values exchanged between engines and the sync layer.
//!
//! Conventions that every engine honours:
//! - `ChapterList::chapters` is ordered **oldest first** (ascending publication
//!   order), whatever order the site uses.
//! - A chapter's [`ChapterRef::key`] is a stable, deterministic string owned by
//!   the engine. It is the identity used for de-duplication, and the legacy
//!   importer derives the same key from stored URLs, so a re-poll or an import
//!   never creates a duplicate chapter.
//! - Time values are epoch microseconds.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::Url;
use wf_core::fetch::Validators;
use wf_core::ids::ProviderId;
use wf_core::kinds::{Kind, PublishStatus};
use wf_core::time::Timestamp;

/// Keys accepted in [`SeriesInfo::ext_ids`] for cross-source linking.
pub mod ext_ids {
    /// `AniList` media id (the primary join key for manga).
    pub const ANILIST: &str = "anilist";
    /// `MyAnimeList` id.
    pub const MAL: &str = "mal";
    /// Kitsu id.
    pub const KITSU: &str = "kitsu";
    /// `MangaUpdates` base36 id.
    pub const MANGAUPDATES: &str = "manga_updates";
    /// `MangaDex` UUID.
    pub const MANGADEX: &str = "mangadex";
    /// Comick hid.
    pub const COMICK: &str = "comick";
    /// `MangaBaka` id.
    pub const MANGABAKA: &str = "mangabaka";
    /// `NovelDex` slug.
    pub const NOVELDEX: &str = "noveldex";
    /// Royal Road fiction id.
    pub const ROYALROAD: &str = "royalroad";
}

/// One hosting location of a work.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceRef {
    /// Which engine handles this location.
    pub provider: ProviderId,
    /// The site's own identifier (fiction id, thread id, slug, UUID...).
    pub ext_id: String,
    /// Canonical URL of the work on that site.
    pub url: Url,
}

impl SourceRef {
    /// Builds a reference.
    #[must_use]
    pub fn new(provider: ProviderId, ext_id: impl Into<String>, url: Url) -> Self {
        Self {
            provider,
            ext_id: ext_id.into(),
            url,
        }
    }
}

/// Metadata of a work as reported by one source.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct SeriesInfo {
    /// Display title.
    pub title: String,
    /// Author name(s), as the site displays them.
    pub author: String,
    /// Synopsis / description. Plain text or lightly formatted HTML, never trusted.
    pub description: String,
    /// Cover image.
    pub cover_url: Option<Url>,
    /// Prose or illustrated.
    pub kind: Kind,
    /// Publication status.
    pub status: PublishStatus,
    /// When the work started.
    pub started_at: Option<Timestamp>,
    /// Tags / genres / fandoms.
    pub tags: Vec<String>,
    /// Alternative titles.
    pub aliases: Vec<String>,
    /// Identifiers on other sites (see [`ext_ids`]).
    pub ext_ids: BTreeMap<String, String>,
    /// Engine-specific extras, kept for the UI or linking.
    pub extras: BTreeMap<String, Value>,
}

impl SeriesInfo {
    /// Looks up an external identifier.
    #[must_use]
    pub fn ext(&self, key: &str) -> Option<&str> {
        self.ext_ids.get(key).map(String::as_str)
    }
}

/// A chapter as listed by an engine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChapterRef {
    /// Stable identity (see the module documentation).
    pub key: String,
    /// Where the chapter lives on the site, if known.
    pub url: Option<Url>,
    /// Chapter title (may be empty).
    pub title: String,
    /// Chapter number, when the site provides one.
    pub number: Option<f64>,
    /// Volume / arc label, when the site provides one.
    pub volume: Option<String>,
    /// When it was published.
    pub published_at: Option<Timestamp>,
    /// Word count, for prose.
    pub word_count: Option<u32>,
    /// Page count, for comics.
    pub pages: Option<u32>,
    /// Content that arrived with the listing at no extra cost (for example a
    /// chapter embedded in an RSS item). Raw, unsanitised.
    pub body: Option<ChapterBody>,
    /// Engine-specific extras.
    pub extras: BTreeMap<String, Value>,
}

impl ChapterRef {
    /// A minimal chapter.
    #[must_use]
    pub fn new(key: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            url: None,
            title: title.into(),
            number: None,
            volume: None,
            published_at: None,
            word_count: None,
            pages: None,
            body: None,
            extras: BTreeMap::new(),
        }
    }
}

/// How much of the chapter list a [`ChapterList`] carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Window {
    /// Every chapter the source exposes.
    Full,
    /// Only the most recent chapters (what a feed offers).
    Tail,
}

/// State the engine asks the sync layer to persist between listings.
///
/// It is opaque to storage (stored as JSON on the source row) and handed back
/// verbatim as `prev` on the next call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ListState {
    /// Validators to send next time.
    pub validators: Option<Validators>,
    /// Hash of the last parsed body; lets an engine skip parsing when unchanged.
    pub body_hash: Option<String>,
    /// Key of the newest chapter seen.
    pub newest_key: Option<String>,
    /// Whether the last listing was complete.
    pub complete: bool,
    /// Engine-private data.
    pub engine: Option<Value>,
}

impl ListState {
    /// State after a complete listing.
    #[must_use]
    pub fn complete() -> Self {
        Self {
            complete: true,
            ..Self::default()
        }
    }
}

/// The result of listing a source.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChapterList {
    /// Work metadata.
    pub info: SeriesInfo,
    /// Chapters, oldest first.
    pub chapters: Vec<ChapterRef>,
    /// State to persist for the next call.
    pub state: ListState,
    /// How complete the list is.
    pub window: Window,
}

/// State persisted for a chapter's content.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ContentState {
    /// Validators to send next time.
    pub validators: Option<Validators>,
    /// Hash of the last stored body.
    pub body_hash: Option<String>,
}

/// A chapter's content.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ChapterBody {
    /// Prose: an HTML fragment, raw and unsanitised. Sanitising happens once,
    /// centrally, before storage or display.
    Text(HtmlFragment),
    /// Illustrated: a page manifest.
    Pages(PageManifest),
    /// The engine cannot provide content (paywalled, client-rendered, ...).
    Unavailable {
        /// Why, for the UI.
        reason: String,
    },
}

/// A raw HTML fragment of a chapter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HtmlFragment {
    /// The fragment's HTML.
    pub html: String,
    /// Base URL for resolving relative links and images.
    pub base_url: Option<Url>,
    /// Chapter title as found in the page, if any.
    pub title: Option<String>,
}

/// A comic chapter's pages.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct PageManifest {
    /// Pages in reading order.
    pub pages: Vec<PageRef>,
    /// Engine-private data needed to resolve page URLs lazily (for example a
    /// page-server token that expires after 15 minutes).
    pub hint: Option<Value>,
}

/// One page of a comic chapter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PageRef {
    /// Zero-based position.
    pub index: u32,
    /// Direct URL, when the engine can give one now.
    pub url: Option<Url>,
    /// Width in pixels, when known.
    pub width: Option<u32>,
    /// Height in pixels, when known.
    pub height: Option<u32>,
}

/// One search result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchHit {
    /// Where the work lives.
    pub source: SourceRef,
    /// Its metadata.
    pub info: SeriesInfo,
    /// Number of chapters, when known.
    pub chapter_count: Option<u32>,
    /// Last update, when known.
    pub updated_at: Option<Timestamp>,
}

/// A search request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SearchQuery {
    /// Free text.
    pub text: String,
    /// Restrict to a kind.
    pub kind: Option<Kind>,
    /// Maximum results requested.
    pub limit: u32,
}

impl SearchQuery {
    /// A query for `text` with a default limit of 25.
    #[must_use]
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            kind: None,
            limit: 25,
        }
    }
}

/// Either fresh data, or "nothing changed since the state you gave me".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fetched<T> {
    /// New data.
    Modified(T),
    /// The origin answered 304 or the body is byte-identical to the last one.
    NotModified,
}

impl<T> Fetched<T> {
    /// Returns the data only when modified.
    #[must_use]
    pub fn modified(self) -> Option<T> {
        match self {
            Self::Modified(v) => Some(v),
            Self::NotModified => None,
        }
    }

    /// `true` when nothing changed.
    #[must_use]
    pub fn is_not_modified(&self) -> bool {
        matches!(self, Self::NotModified)
    }
}
