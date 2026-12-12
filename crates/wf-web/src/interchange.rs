//! URL identity for interchange formats (OPML import/export, source
//! management): which engine owns a work URL, and the canonical location it
//! resolves to.
//!
//! The engines decide. Each one knows its own site's URL shapes — feed and
//! page forms alike — so there is one place where a Royal Road syndication
//! link and a fiction page are said to name the same work, and no table
//! here that can drift from it. Compiled-in engine ids equal the legacy
//! provider names (see `wf_core::ids::providers`), which is what OPML and
//! the `/api/v1` shim speak.

use url::Url;
use wf_core::ids::ProviderId;
use wf_core::{Error, Result};
use wf_engine::Registry;

/// The identity of a work URL at a hosting site.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceIdentity {
    /// Engine id (legacy provider name).
    pub provider: String,
    /// The site's own id for the work.
    pub ext_id: String,
    /// The canonical work URL (feed forms resolve to the work's page).
    pub url: String,
}

/// Resolves a work or feed URL into a [`SourceIdentity`] through the
/// engines.
///
/// With `provider` absent, the engine that owns the URL is found by its
/// address. With `provider` given, that engine alone decides whether the
/// location is one of its own (for a host no built-in rule covers); an
/// engine that does not recognise the URL is an error, never a guess.
pub fn normalize(registry: &Registry, url: &str, provider: Option<&str>) -> Result<SourceIdentity> {
    let trimmed = url.trim();
    let parsed =
        Url::parse(trimmed).map_err(|_| Error::InvalidInput(format!("not a URL: {url}")))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(Error::InvalidInput(format!(
            "only http(s) sources are supported: {url}"
        )));
    }
    let mut cleaned = parsed.clone();
    cleaned.set_fragment(None);
    let reference = match provider {
        Some(id) => {
            let id = ProviderId::custom(id);
            let engine = registry
                .get(&id)
                .ok_or_else(|| Error::InvalidInput(format!("unknown provider {}", id.as_str())))?;
            engine.parse_url(&cleaned).ok_or_else(|| {
                Error::InvalidInput(format!(
                    "{} does not recognise this location: {cleaned}",
                    id.as_str()
                ))
            })?
        }
        None => registry
            .by_url(&cleaned)
            .map(|(_, reference)| reference)
            .ok_or_else(|| {
                Error::InvalidInput(format!("no engine handles this location: {cleaned}"))
            })?,
    };
    Ok(SourceIdentity {
        provider: reference.provider.as_str().to_owned(),
        ext_id: reference.ext_id,
        url: reference.url.to_string(),
    })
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

#[cfg(test)]
mod tests {
    use super::*;

    fn registry() -> Registry {
        wf_engines::RegistryBuild::builtin().registry
    }

    #[test]
    fn xenforo_thread() {
        let id = normalize(
            &registry(),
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
        let registry = registry();
        let a = normalize(
            &registry,
            "https://forums.sufficientvelocity.com/threads/foo.42/threadmarks.rss",
            None,
        )
        .unwrap();
        let b = normalize(
            &registry,
            "https://forums.sufficientvelocity.com/threads/foo.42/",
            None,
        )
        .unwrap();
        assert_eq!(a, b);
        assert_eq!(a.ext_id, "42");
    }

    #[test]
    fn royalroad_syndication_maps_to_fiction() {
        let id = normalize(
            &registry(),
            "https://www.royalroad.com/syndication/987",
            None,
        )
        .unwrap();
        assert_eq!(id.provider, "royalroad");
        assert_eq!(id.ext_id, "987");
        assert_eq!(id.url, "https://www.royalroad.com/fiction/987");
    }

    #[test]
    fn every_compiled_in_engine_resolves_its_own_urls() {
        let registry = registry();
        let cases = [
            (
                "https://www.fanfiction.net/s/12345/3/Title",
                "fanfictionnet",
                "12345",
            ),
            ("https://archiveofourown.org/works/999", "ao3", "999"),
        ];
        for (url, provider, ext_id) in cases {
            let id = normalize(&registry, url, None).unwrap_or_else(|e| panic!("{url}: {e}"));
            assert_eq!(
                (id.provider.as_str(), id.ext_id.as_str()),
                (provider, ext_id)
            );
        }
        // Whatever an engine's own parse accepts, by address or by name.
        for engine in wf_engines::builtin_engines() {
            let descriptor = engine.descriptor().clone();
            assert!(
                registry.get(&descriptor.provider).is_some(),
                "{} is registered",
                descriptor.provider.as_str()
            );
        }
    }

    #[test]
    fn an_explicit_engine_decides_about_its_own_locations() {
        let registry = registry();
        // The Royal Road engine accepts its feed form when asked by name…
        let id = normalize(
            &registry,
            "https://www.royalroad.com/syndication/55",
            Some("royalroad"),
        )
        .unwrap();
        assert_eq!(id.ext_id, "55");
        // …and refuses what is not its own, instead of guessing an id from
        // the path.
        assert!(
            normalize(
                &registry,
                "https://example.org/library/77",
                Some("royalroad")
            )
            .is_err()
        );
        assert!(normalize(&registry, "https://example.org/library/77", Some("nope")).is_err());
    }

    #[test]
    fn unknown_url_without_provider_fails() {
        assert!(normalize(&registry(), "https://example.org/x", None).is_err());
        assert!(normalize(&registry(), "not a url", None).is_err());
        assert!(normalize(&registry(), "ftp://www.royalroad.com/fiction/1", None).is_err());
    }

    #[test]
    fn an_empty_registry_knows_no_location() {
        // The HTTP layer is constructed with whatever engines the app
        // loaded; nothing is recognised by a table of its own.
        assert!(
            normalize(
                &Registry::empty(),
                "https://www.royalroad.com/fiction/1",
                None
            )
            .is_err()
        );
    }

    #[test]
    fn feed_url_synthesis_matches_legacy() {
        let registry = registry();
        let xen = normalize(
            &registry,
            "https://forums.spacebattles.com/threads/t.1/",
            None,
        )
        .unwrap();
        assert_eq!(
            feed_url(&xen),
            "https://forums.spacebattles.com/threads/t.1/threadmarks.rss"
        );
        let rr = normalize(&registry, "https://www.royalroad.com/fiction/55", None).unwrap();
        assert_eq!(feed_url(&rr), "https://www.royalroad.com/syndication/55");
    }
}
