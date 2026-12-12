//! URL identity for interchange formats (OPML import/export, source
//! management): turns a work URL into `(provider, ext_id)` and back.
//!
//! This is legacy-compatibility knowledge: OPML and the `/api/v1` shim speak
//! the legacy `provider_name`s, and the legacy importer normalised feed URLs
//! the same way (strip `/threadmarks.rss`/`/unread.rss`; Royal Road
//! syndication links map to fiction pages). Compiled-in engine ids equal the
//! legacy names (see `wf_core::ids::providers`), so this module stays in
//! sync with `wf-engines` by construction for the known set. An explicit
//! `provider` argument bypasses the table and enables a generic fallback
//! (last path segment as `ext_id`).

use url::Url;
use wf_core::{Error, Result};

/// The identity of a work URL at a hosting site.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceIdentity {
    /// Engine id (legacy provider name).
    pub provider: String,
    /// The site's own id for the work.
    pub ext_id: String,
    /// The canonical work URL (feed suffixes stripped).
    pub url: String,
}

/// Xenforo-family hosts and their legacy provider names.
const XENFORO_HOSTS: [(&str, &str); 3] = [
    ("spacebattles.com", "spacebattles"),
    ("sufficientvelocity.com", "sufficientvelocity"),
    ("questionablequesting.com", "questionablequesting"),
];

/// Normalises a work or feed URL into a [`SourceIdentity`].
///
/// `provider` may be `None` (derive from the host) or an explicit engine id
/// (overrides the host table and enables the generic fallback).
pub fn normalize(url: &str, provider: Option<&str>) -> Result<SourceIdentity> {
    let trimmed = url.trim();
    let parsed =
        Url::parse(trimmed).map_err(|_| Error::InvalidInput(format!("not a URL: {url}")))?;
    if parsed.scheme() != "https" && parsed.scheme() != "http" {
        return Err(Error::InvalidInput(format!(
            "only http(s) sources are supported: {url}"
        )));
    }
    let mut cleaned = parsed.clone();
    cleaned.set_fragment(None);
    let path = cleaned.path().trim_end_matches('/').to_owned();

    // Strip legacy feed suffixes (a feed URL and its thread URL are the same
    // work).
    for suffix in ["/threadmarks.rss", "/threadmarks", "/unread.rss", "/unread"] {
        if let Some(stripped) = path.strip_suffix(suffix) {
            cleaned.set_path(stripped);
            break;
        }
    }
    let path = cleaned.path().trim_end_matches('/').to_owned();
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let host = cleaned.host_str().unwrap_or_default().to_lowercase();

    // Royal Road: fiction pages and syndication feeds share the fiction id.
    if host.ends_with("royalroad.com") {
        if let Some(ext_id) = segment_after(&segments, &["fiction", "syndication"]) {
            let url = format!("https://www.royalroad.com/fiction/{ext_id}");
            return Ok(SourceIdentity {
                provider: "royalroad".to_owned(),
                ext_id,
                url,
            });
        }
        return Err(Error::InvalidInput(
            "royalroad URLs must contain /fiction/{id} or /syndication/{id}".to_owned(),
        ));
    }

    // Xenforo family: /threads/{slug}.{id}[/...] with an optional page/query.
    for (host_suffix, provider_name) in XENFORO_HOSTS {
        if host.ends_with(host_suffix) {
            if let Some(ext_id) = thread_id(&segments) {
                return Ok(SourceIdentity {
                    provider: provider_name.to_owned(),
                    ext_id,
                    url: cleaned.as_str().trim_end_matches('/').to_owned(),
                });
            }
            return Err(Error::InvalidInput(
                "xenforo URLs must contain /threads/{slug}.{id}".to_owned(),
            ));
        }
    }

    // Other known engines by path shape.
    let known = known_engine(&host, &segments, &cleaned);
    if let Some(identity) = known {
        return Ok(identity);
    }

    // Explicit provider with an unknown host: use the last path segment as
    // the ext id (the engine knows its own URL shapes; this is the generic
    // import path for declarative engines).
    if let Some(provider) = provider {
        let ext_id = segments
            .last()
            .copied()
            .filter(|last| looks_like_id(last))
            .ok_or_else(|| Error::InvalidInput(format!("cannot derive an id from {url}")))?
            .to_owned();
        return Ok(SourceIdentity {
            provider: provider.to_owned(),
            ext_id,
            url: cleaned.as_str().trim_end_matches('/').to_owned(),
        });
    }

    Err(Error::InvalidInput(format!(
        "unknown provider for {url}; pass the provider explicitly"
    )))
}

/// Recognises the remaining built-in engines by host + path shape.
fn known_engine(host: &str, segments: &[&str], _cleaned: &Url) -> Option<SourceIdentity> {
    if host.ends_with("fanfiction.net") {
        segment_after(segments, &["s"]).map(|id| {
            let url = format!("https://www.fanfiction.net/s/{id}/1/");
            SourceIdentity {
                provider: "fanfictionnet".to_owned(),
                url,
                ext_id: id,
            }
        })
    } else if host.ends_with("archiveofourown.org") {
        segment_after(segments, &["works"]).map(|id| {
            let url = format!("https://archiveofourown.org/works/{id}");
            SourceIdentity {
                provider: "ao3".to_owned(),
                url,
                ext_id: id,
            }
        })
    } else if host.ends_with("mangadex.org") {
        segment_after(segments, &["title"]).map(|id| {
            let url = format!("https://mangadex.org/title/{id}");
            SourceIdentity {
                provider: "mangadex".to_owned(),
                url,
                ext_id: id,
            }
        })
    } else {
        None
    }
}

/// The feed URL the legacy OPML export synthesised for a source.
#[must_use]
pub fn feed_url(identity: &SourceIdentity) -> String {
    match identity.provider.as_str() {
        // Xenforo threadmarks feed.
        "spacebattles" | "sufficientvelocity" | "questionablequesting" => {
            format!("{}/threadmarks.rss", identity.url.trim_end_matches('/'))
        }
        // Royal Road syndication feed.
        "royalroad" => format!("https://www.royalroad.com/syndication/{}", identity.ext_id),
        _ => identity.url.clone(),
    }
}

/// `true` when a path segment could be an id (alphanumeric/dash, not empty,
/// not obviously a word like "page").
fn looks_like_id(segment: &str) -> bool {
    !segment.is_empty()
        && segment.len() <= 128
        && segment
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.' || c == '_')
}

/// The segment directly after any of `markers`; a trailing Xenforo-style
/// `slug.123` yields the `123` part.
fn segment_after(segments: &[&str], markers: &[&str]) -> Option<String> {
    for (i, segment) in segments.iter().enumerate() {
        if markers.contains(segment)
            && let Some(next) = segments.get(i + 1)
        {
            let cleaned = next.trim_end_matches(|c: char| c.is_ascii_punctuation());
            let id = cleaned.rsplit('.').next().unwrap_or(cleaned);
            if !id.is_empty() {
                return Some(id.to_owned());
            }
        }
    }
    None
}

/// Xenforo thread id: `/threads/{slug}.{id}` — the id is the last dot group
/// of the segment after `threads` (or the segment itself when purely
/// numeric).
fn thread_id(segments: &[&str]) -> Option<String> {
    let idx = segments.iter().position(|s| *s == "threads")?;
    let segment = segments.get(idx + 1)?;
    let id = segment.rsplit('.').next().unwrap_or(segment);
    (!id.is_empty()).then(|| id.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xenforo_thread() {
        let id = normalize(
            "https://forums.spacebattles.com/threads/a-certain-slugs-story.1234567/page-2",
            None,
        )
        .unwrap();
        assert_eq!(id.provider, "spacebattles");
        assert_eq!(id.ext_id, "1234567");
        assert!(id.url.contains("/threads/a-certain-slugs-story.1234567"));
    }

    #[test]
    fn feed_suffixes_stripped() {
        let a = normalize(
            "https://forums.sufficientvelocity.com/threads/foo.42/threadmarks.rss",
            None,
        )
        .unwrap();
        let b = normalize(
            "https://forums.sufficientvelocity.com/threads/foo.42/",
            None,
        )
        .unwrap();
        assert_eq!(a, b);
        assert_eq!(a.ext_id, "42");
    }

    #[test]
    fn royalroad_syndication_maps_to_fiction() {
        let id = normalize("https://www.royalroad.com/syndication/987", None).unwrap();
        assert_eq!(id.provider, "royalroad");
        assert_eq!(id.ext_id, "987");
        assert_eq!(id.url, "https://www.royalroad.com/fiction/987");
    }

    #[test]
    fn ffn_and_ao3_and_mangadex() {
        assert_eq!(
            normalize("https://www.fanfiction.net/s/12345/3/Title", None)
                .unwrap()
                .ext_id,
            "12345"
        );
        assert_eq!(
            normalize("https://archiveofourown.org/works/999", None)
                .unwrap()
                .provider,
            "ao3"
        );
        assert_eq!(
            normalize("https://mangadex.org/title/abc-def-uuid", None)
                .unwrap()
                .provider,
            "mangadex"
        );
    }

    #[test]
    fn explicit_provider_fallback() {
        let id = normalize("https://example.org/library/77", Some("noveldex")).unwrap();
        assert_eq!(id.provider, "noveldex");
        assert_eq!(id.ext_id, "77");
    }

    #[test]
    fn unknown_url_without_provider_fails() {
        assert!(normalize("https://example.org/x", None).is_err());
        assert!(normalize("not a url", None).is_err());
    }

    #[test]
    fn feed_url_synthesis_matches_legacy() {
        let xen = normalize("https://forums.spacebattles.com/threads/t.1/", None).unwrap();
        assert_eq!(
            feed_url(&xen),
            "https://forums.spacebattles.com/threads/t.1/threadmarks.rss"
        );
        let rr = normalize("https://www.royalroad.com/fiction/55", None).unwrap();
        assert_eq!(feed_url(&rr), "https://www.royalroad.com/syndication/55");
    }
}
