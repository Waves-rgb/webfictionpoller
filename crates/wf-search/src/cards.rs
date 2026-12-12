//! The merged result card and the values the UI renders.

use std::collections::BTreeMap;

use serde::Serialize;
use url::Url;
use wf_core::ids::{ProviderId, WorkId};
use wf_core::kinds::Kind;
use wf_core::time::Timestamp;

/// One provider hosting a card's work (the "badge" on the search card).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SourceBadge {
    /// Which engine serves this location.
    pub provider: ProviderId,
    /// The site's own identifier.
    pub ext_id: String,
    /// Canonical URL of the work on that site.
    pub url: Url,
    /// Cover image, when the provider reported one.
    pub cover_url: Option<Url>,
}

/// How the library match was established, shown as "already in your library".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackBy {
    /// A tracked source row matched a badge by `(provider, ext_id)`.
    SourceId,
    /// A tracked work matched the card's title (normalised).
    Title,
}

/// A card is already in the local library.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TrackedInfo {
    /// The tracked work.
    pub work_id: WorkId,
    /// How the match was established.
    pub by: TrackBy,
}

/// One merged search result: a work as one card, with one badge per provider.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SearchCard {
    /// Canonical title (the deterministically-chosen first hit's title).
    pub title: String,
    /// Author names across providers, deduplicated, in encounter order.
    pub authors: Vec<String>,
    /// Prose or comic.
    pub kind: Kind,
    /// One badge per provider that surfaced this card.
    pub badges: Vec<SourceBadge>,
    /// Union of the providers' external ids (`anilist`, `mal`, …).
    pub ext_ids: BTreeMap<String, String>,
    /// The longest summary seen across providers, when any provider had one.
    pub summary: Option<String>,
    /// Chapter count, when a provider reported one.
    pub chapter_count: Option<u32>,
    /// Most recent update timestamp seen across providers.
    pub updated_at: Option<Timestamp>,
    /// "Already in your library", when a tracked work matched.
    pub tracked: Option<TrackedInfo>,
}
