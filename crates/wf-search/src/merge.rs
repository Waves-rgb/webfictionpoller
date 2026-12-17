//! Grouping hits from many providers into cards (ARCHITECTURE.md §9).
//!
//! Merge keys, tried in order for every hit against every card so far:
//!
//! 1. shared external id (`anilist`, then `mal`, then `manga_updates`);
//! 2. equal normalised title ([`normalise_title`]);
//! 3. fuzzy title (nucleo-matcher similarity at or above [`FUZZY_GATE`]),
//!    gated on an author-surname match, and blocked when one normalised
//!    title strictly contains the other — "Witch Hat Atelier" must not
//!    swallow the spin-off "Witch Hat Atelier Kitchen" even though both
//!    list the same author.
//!
//! Hits are merged greedily in deterministic order (sorted by provider,
//! ext id, title), so the same hit set always produces the same cards
//! regardless of the order providers answered.

use std::collections::{BTreeMap, BTreeSet};

use nucleo_matcher::{Config, Matcher, Utf32Str};
use wf_core::kinds::Kind;
use wf_core::time::Timestamp;
use wf_engine::types::SearchHit;

use crate::cards::{SearchCard, SourceBadge};
use crate::normalise::{author_surname, normalise_title};

/// External ids that merge cards across sources, strongest first.
pub(crate) const MERGE_KEYS: [&str; 3] = ["anilist", "mal", "manga_updates"];

/// Nucleo similarity at or above which two titles are considered the same
/// work — 1.0 is an exact match. The author gate applies on top.
pub(crate) const FUZZY_GATE: f64 = 0.8;

/// Nucleo's `SCORE_MATCH`: the score grows by at least this much per needle
/// character, so it is the denominator for turning raw scores into 0..1.
const SCORE_MATCH: f64 = 16.0;

/// The fuzzy matcher with its scratch buffers.
pub(crate) struct TitleMatcher {
    matcher: Matcher,
}

impl TitleMatcher {
    pub(crate) fn new() -> Self {
        Self {
            matcher: Matcher::new(Config::DEFAULT),
        }
    }

    /// Normalised fuzzy similarity of two normalised titles in `0.0..=1.0`;
    /// `None` when either is empty or no fuzzy match exists. Symmetric.
    pub(crate) fn similarity(&mut self, a: &str, b: &str) -> Option<f64> {
        if a.is_empty() || b.is_empty() {
            return None;
        }
        // The shorter string drives the needle, so the ratio is stable no
        // matter which side is the query.
        let (needle_str, haystack_str) = if a.chars().count() <= b.chars().count() {
            (a, b)
        } else {
            (b, a)
        };
        let mut needle_buf = Vec::new();
        let mut haystack_buf = Vec::new();
        let needle = Utf32Str::new(needle_str, &mut needle_buf);
        let haystack = Utf32Str::new(haystack_str, &mut haystack_buf);
        let score = f64::from(self.matcher.fuzzy_match(haystack, needle)?);
        let len = f64::from(u32::try_from(needle.len()).unwrap_or(u32::MAX));
        Some((score / (SCORE_MATCH * len)).clamp(0.0, 1.0))
    }
}

/// One work-level merge draft: a card under construction.
struct Draft {
    title: String,
    authors: Vec<String>,
    kind: Kind,
    badges: Vec<SourceBadge>,
    ext_ids: BTreeMap<String, String>,
    summary: Option<String>,
    chapter_count: Option<u32>,
    updated_at: Option<Timestamp>,
    norm_title: String,
    surnames: BTreeSet<String>,
}

impl Draft {
    fn new(hit: &SearchHit) -> Self {
        Self {
            title: hit.info.title.clone(),
            authors: Vec::new(),
            kind: hit.info.kind,
            badges: Vec::new(),
            ext_ids: BTreeMap::new(),
            summary: None,
            chapter_count: None,
            updated_at: None,
            norm_title: normalise_title(&hit.info.title),
            surnames: surnames_of(&hit.info.author),
        }
    }

    /// Absorbs another hit into this card.
    fn absorb(&mut self, hit: &SearchHit) {
        for author in [&hit.info.author] {
            if !author.trim().is_empty() && !self.authors.contains(author) {
                self.authors.push(author.clone());
                self.surnames.extend(surnames_of(author));
            }
        }
        if self
            .badges
            .iter()
            .all(|b| b.provider != hit.source.provider)
        {
            self.badges.push(SourceBadge {
                provider: hit.source.provider.clone(),
                ext_id: hit.source.ext_id.clone(),
                url: hit.source.url.clone(),
                cover_url: hit.info.cover_url.clone(),
            });
        }
        for (key, value) in &hit.info.ext_ids {
            if !value.trim().is_empty() {
                self.ext_ids
                    .entry(key.clone())
                    .or_insert_with(|| value.clone());
            }
        }
        // The best summary is the longest non-empty one.
        if !hit.info.description.trim().is_empty()
            && self
                .summary
                .as_deref()
                .is_none_or(|s| hit.info.description.len() > s.len())
        {
            self.summary = Some(hit.info.description.clone());
        }
        self.chapter_count = hit.chapter_count.map_or(self.chapter_count, |c| {
            Some(self.chapter_count.map_or(c, |old| old.max(c)))
        });
        self.updated_at = hit.updated_at.map_or(self.updated_at, |t| {
            Some(self.updated_at.map_or(t, |old| old.max(t)))
        });
    }
}

/// Surnames of every author in a provider's author string ("A, B").
pub(crate) fn surnames_of(authors: &str) -> BTreeSet<String> {
    authors
        .split([',', ';', '&'])
        .filter_map(author_surname)
        .collect()
}

/// `true` when the two author sets share at least one surname.
pub(crate) fn authors_agree(a: &BTreeSet<String>, b: &BTreeSet<String>) -> bool {
    !a.is_empty() && a.intersection(b).next().is_some()
}

/// `true` when one normalised title strictly contains the other: spin-offs,
/// sequels and numbered editions ("X", "X Kitchen", "X: Volume 2") must stay
/// apart even when the author agrees.
pub(crate) fn titles_nested(a: &str, b: &str) -> bool {
    if a == b {
        return false; // full equality is the exact-title merge, not nesting
    }
    a.contains(b) || b.contains(a)
}

/// Merges hits (already collected from every provider) into cards.
pub(crate) fn merge_hits(hits: Vec<SearchHit>) -> Vec<SearchCard> {
    let mut hits = hits;
    // Provider arrival order is nondeterministic; the cards must not be.
    hits.sort_by(|a, b| {
        (&a.source.provider, &a.source.ext_id, &a.info.title).cmp(&(
            &b.source.provider,
            &b.source.ext_id,
            &b.info.title,
        ))
    });

    let mut drafts: Vec<Draft> = Vec::new();
    let mut matcher = TitleMatcher::new();
    for hit in &hits {
        let norm = normalise_title(&hit.info.title);
        let surnames = surnames_of(&hit.info.author);

        let target = shared_ext_id(&drafts, hit)
            .or_else(|| drafts.iter().position(|d| d.norm_title == norm))
            .or_else(|| {
                drafts.iter().position(|d| {
                    !titles_nested(&d.norm_title, &norm)
                        && matcher
                            .similarity(&d.norm_title, &norm)
                            .is_some_and(|s| s >= FUZZY_GATE)
                        && authors_agree(&d.surnames, &surnames)
                })
            });

        if let Some(i) = target {
            drafts[i].absorb(hit);
        } else {
            let mut draft = Draft::new(hit);
            draft.absorb(hit);
            drafts.push(draft);
        }
    }

    drafts
        .into_iter()
        .map(|d| SearchCard {
            title: d.title,
            authors: d.authors,
            kind: d.kind,
            badges: d.badges,
            ext_ids: d.ext_ids,
            summary: d.summary,
            chapter_count: d.chapter_count,
            updated_at: d.updated_at,
            tracked: None,
        })
        .collect()
}

/// The first card that shares one of [`MERGE_KEYS`] with `hit`.
fn shared_ext_id(drafts: &[Draft], hit: &SearchHit) -> Option<usize> {
    for key in MERGE_KEYS {
        let Some(value) = hit.info.ext_ids.get(key).filter(|v| !v.trim().is_empty()) else {
            continue;
        };
        for (i, draft) in drafts.iter().enumerate() {
            if draft.ext_ids.get(key) == Some(value) {
                return Some(i);
            }
        }
    }
    None
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use url::Url;
    use wf_core::ids::ProviderId;
    use wf_core::ids::providers;
    use wf_engine::types::{SeriesInfo, SourceRef};

    fn hit(provider: ProviderId, ext_id: &str, title: &str, author: &str) -> SearchHit {
        let url = Url::parse(&format!("https://example.test/{ext_id}")).unwrap();
        SearchHit {
            source: SourceRef::new(provider, ext_id, url),
            info: SeriesInfo {
                title: title.to_string(),
                author: author.to_string(),
                ..SeriesInfo::default()
            },
            chapter_count: None,
            updated_at: None,
        }
    }

    fn with_ext_ids(mut hit: SearchHit, ids: &[(&str, &str)]) -> SearchHit {
        for (key, value) in ids {
            hit.info
                .ext_ids
                .insert((*key).to_string(), (*value).to_string());
        }
        hit
    }

    #[test]
    fn three_sources_merge_into_one_card_with_three_badges() {
        let hits = vec![
            hit(
                providers::ROYALROAD,
                "21220",
                "Mother of Learning",
                "nobody103",
            ),
            hit(
                providers::SPACEBATTLES,
                "56083",
                "Mother of Learning",
                "nobody103",
            ),
            hit(
                providers::NOVELDEX,
                "mother-of-learning",
                "Mother of Learning",
                "nobody103",
            ),
        ];
        let cards = merge_hits(hits);
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].title, "Mother of Learning");
        assert_eq!(cards[0].badges.len(), 3);
        let got: Vec<&ProviderId> = cards[0].badges.iter().map(|b| &b.provider).collect();
        assert!(got.contains(&&providers::ROYALROAD));
        assert!(got.contains(&&providers::SPACEBATTLES));
        assert!(got.contains(&&providers::NOVELDEX));
    }

    #[test]
    fn shared_ext_id_merges_despite_different_titles() {
        let a = with_ext_ids(
            hit(
                providers::MANGADEX,
                "67e7453b",
                "Tongari Boushi no Atelier",
                "Kamome Shirahama",
            ),
            &[("anilist", "98263")],
        );
        let b = with_ext_ids(
            hit(
                providers::ATSU,
                "2VgNt",
                "Witch Hat Atelier",
                "SHIRAHAMA Kamome",
            ),
            &[("anilist", "98263")],
        );
        let cards = merge_hits(vec![a, b]);
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].badges.len(), 2);
        assert_eq!(
            cards[0].ext_ids.get("anilist").map(String::as_str),
            Some("98263")
        );
    }

    #[test]
    fn similar_titles_stay_apart_without_an_author_match() {
        let a = hit(
            providers::ATSU,
            "2VgNt",
            "Witch Hat Atelier",
            "SHIRAHAMA Kamome",
        );
        // One typo away, but a different author: no merge.
        let b = hit(
            providers::MANGADEX,
            "other",
            "Witch Hatt Atelier",
            "Jane Cooper",
        );
        let cards = merge_hits(vec![a, b]);
        assert_eq!(cards.len(), 2);
    }

    #[test]
    fn fuzzy_merges_when_the_author_matches() {
        let a = hit(
            providers::ATSU,
            "2VgNt",
            "Witch Hat Atelier",
            "SHIRAHAMA Kamome",
        );
        let b = hit(
            providers::MANGADEX,
            "other",
            "Witch Hatt Atelier",
            "Kamome Shirahama",
        );
        let cards = merge_hits(vec![a, b]);
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].badges.len(), 2);
    }

    #[test]
    fn nested_titles_stay_apart_even_with_a_matching_author() {
        let a = hit(
            providers::MANGADEX,
            "main",
            "Witch Hat Atelier",
            "SHIRAHAMA Kamome",
        );
        // Same surname, spin-off title: the containment rule keeps them apart.
        let b = hit(
            providers::ATSU,
            "kitchen",
            "Witch Hat Atelier Kitchen",
            "SHIRAHAMA Kamome",
        );
        let cards = merge_hits(vec![a, b]);
        assert_eq!(cards.len(), 2);
    }

    #[test]
    fn normalised_title_merges_regardless_of_punctuation_or_case() {
        let a = hit(providers::ROYALROAD, "1", "The Wandering Inn!", "pirateaba");
        let b = hit(
            providers::NOVELDEX,
            "wandering-inn",
            "Ｗａｎｄｅｒｉｎｇ　Ｉｎｎ",
            "pirateaba",
        );
        let cards = merge_hits(vec![a, b]);
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].badges.len(), 2);
    }

    #[test]
    fn best_summary_and_ext_ids_are_kept() {
        let mut a = hit(
            providers::MANGADEX,
            "main",
            "Witch Hat Atelier",
            "SHIRAHAMA Kamome",
        );
        a.info.description = "short".to_string();
        a.info.ext_ids.insert("anilist".into(), "98263".into());
        a.chapter_count = Some(100);
        let mut b = hit(
            providers::ATSU,
            "2VgNt",
            "Witch Hat Atelier",
            "SHIRAHAMA Kamome",
        );
        b.info.description = "a much longer summary of the same work".to_string();
        b.chapter_count = Some(133);
        let cards = merge_hits(vec![a, b]);
        assert_eq!(cards.len(), 1);
        assert_eq!(
            cards[0].summary.as_deref(),
            Some("a much longer summary of the same work")
        );
        assert_eq!(cards[0].chapter_count, Some(133));
        assert_eq!(
            cards[0].ext_ids.get("anilist").map(String::as_str),
            Some("98263")
        );
    }

    #[test]
    fn unrelated_hits_stay_separate() {
        let hits = vec![
            hit(
                providers::ROYALROAD,
                "1",
                "Beware of Chicken",
                "Casualfarmer",
            ),
            hit(
                providers::ROYALROAD,
                "2",
                "He Who Fights With Monsters",
                "Shirtaloon",
            ),
            hit(providers::MANGADEX, "x", "Solo Leveling", "DUBU"),
        ];
        let cards = merge_hits(hits);
        assert_eq!(cards.len(), 3);
        assert!(cards.iter().all(|c| c.badges.len() == 1));
    }

    #[test]
    fn merging_is_order_independent() {
        let a = hit(
            providers::ROYALROAD,
            "21220",
            "Mother of Learning",
            "nobody103",
        );
        let b = hit(
            providers::NOVELDEX,
            "mol",
            "Mother of Learning",
            "nobody103",
        );
        let c = hit(
            providers::SPACEBATTLES,
            "56083",
            "Mother of Learning",
            "nobody103",
        );
        let forward = merge_hits(vec![a.clone(), b.clone(), c.clone()]);
        let reversed = merge_hits(vec![c, b, a]);
        assert_eq!(forward.len(), reversed.len());
        assert_eq!(forward[0].badges.len(), reversed[0].badges.len());
        assert_eq!(forward[0].title, reversed[0].title);
    }

    #[test]
    fn similarity_bounds() {
        let mut m = TitleMatcher::new();
        let norm = normalise_title("Witch Hat Atelier");
        assert_eq!(m.similarity(&norm, &norm), Some(1.0));
        assert!(m.similarity(&norm, "").is_none());
        assert!(m.similarity("", &norm).is_none());
        let typo = normalise_title("Witch Hatt Atelier");
        let s = m.similarity(&norm, &typo).unwrap();
        assert!(s >= FUZZY_GATE, "typo similarity {s} below gate");
        let unrelated = normalise_title("Solo Leveling");
        assert!(
            m.similarity(&norm, &unrelated)
                .is_none_or(|s| s < FUZZY_GATE)
        );
    }
}
