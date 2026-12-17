//! Site engines. One module per site; each module exports a constructor
//! returning `Arc<dyn Engine>`.

use std::path::Path;
use std::sync::Arc;

use wf_core::Result;
use wf_engine::{Engine, Registry};

pub mod ao3;
pub mod atsu;
pub mod declarative;
pub mod dreamy;
pub mod fanfictionnet;
pub mod mangadex;
pub mod noveldex;
pub mod royalroad;
pub mod xenforo;

/// Every compiled-in engine, in a stable order.
#[must_use]
pub fn builtin_engines() -> Vec<Arc<dyn Engine>> {
    vec![
        xenforo::spacebattles(),
        xenforo::sufficientvelocity(),
        xenforo::questionablequesting(),
        royalroad::engine(),
        fanfictionnet::engine(),
        ao3::engine(),
        mangadex::engine(),
        atsu::engine(),
        noveldex::engine(),
        dreamy::engine(),
    ]
}

/// A registry plus anything that went wrong while building it.
#[derive(Debug)]
pub struct RegistryBuild {
    /// The registry: every engine that loaded.
    pub registry: Registry,
    /// Providers that failed to load (one entry per bad file), so the admin UI
    /// can show them instead of the process refusing to start.
    pub warnings: Vec<String>,
}

impl RegistryBuild {
    /// A registry of the built-in engines only.
    #[must_use]
    pub fn builtin() -> Self {
        let mut registry = Registry::empty();
        for engine in builtin_engines() {
            registry.register(engine);
        }
        Self {
            registry,
            warnings: Vec::new(),
        }
    }
}

/// Builds the registry from the built-in engines plus every declarative
/// provider (`*.toml`) in `providers_dir`. A malformed file produces a
/// warning; the rest still load. A missing directory is not an error.
pub fn build_registry(providers_dir: Option<&Path>) -> Result<RegistryBuild> {
    let mut built = RegistryBuild::builtin();
    let Some(dir) = providers_dir else {
        return Ok(built);
    };
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(built),
        Err(e) => return Err(wf_core::Error::Io(format!("{}: {e}", dir.display()))),
    };
    let mut paths: Vec<_> = entries
        .filter_map(std::result::Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "toml"))
        .collect();
    paths.sort();
    for path in paths {
        let label = path.display().to_string();
        let loaded = std::fs::read_to_string(&path)
            .map_err(|e| wf_core::Error::Io(format!("{label}: {e}")))
            .and_then(|src| declarative::from_toml(&src));
        match loaded {
            Ok(engines) => {
                for engine in engines {
                    built.registry.register(engine);
                }
            }
            Err(e) => built.warnings.push(format!("{label}: {e}")),
        }
    }
    Ok(built)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use url::Url;
    use wf_core::ids::{ProviderId, providers};

    fn resolves(registry: &Registry, url: &str, provider: &ProviderId) {
        let (engine, _) = registry
            .by_url(&Url::parse(url).expect("valid url"))
            .unwrap_or_else(|| panic!("no engine for {url}"));
        assert_eq!(&engine.descriptor().provider, provider, "{url}");
    }

    #[test]
    fn builtin_registry_resolves_every_site() {
        let built = RegistryBuild::builtin();
        assert_eq!(built.registry.all().len(), builtin_engines().len());
        let r = &built.registry;
        resolves(
            r,
            "https://forums.spacebattles.com/threads/7s-and-2s.1238702/",
            &providers::SPACEBATTLES,
        );
        resolves(
            r,
            "https://forums.sufficientvelocity.com/threads/a-broken-god.118661/",
            &providers::SUFFICIENTVELOCITY,
        );
        resolves(
            r,
            "https://forum.questionablequesting.com/threads/you-get-robbed-to-the-far-past-will-you-survive.42299/",
            &providers::QUESTIONABLEQUESTING,
        );
        resolves(
            r,
            "https://www.royalroad.com/fiction/21220",
            &providers::ROYALROAD,
        );
        resolves(
            r,
            "https://www.fanfiction.net/s/5782108/1/",
            &providers::FANFICTIONNET,
        );
        resolves(
            r,
            "https://archiveofourown.org/works/537876",
            &providers::AO3,
        );
        resolves(
            r,
            "https://mangadex.org/title/67e7453b-9ee5-4ae5-9316-215b03e4a71d/some-title",
            &providers::MANGADEX,
        );
        resolves(r, "https://atsu.moe/manga/2VgNt", &providers::ATSU);
        resolves(
            r,
            "https://noveldex.io/series/novel/the-medieval-heretic-king-develops-way-too-well",
            &providers::NOVELDEX,
        );
        resolves(
            r,
            "https://dreamy-translations.com/novel/some-novel",
            &providers::DREAMY,
        );
    }

    #[test]
    fn providers_dir_is_optional_and_tolerant() {
        let none = build_registry(None).expect("no dir");
        assert!(none.warnings.is_empty());
        assert_eq!(none.registry.all().len(), builtin_engines().len());

        let missing =
            build_registry(Some(Path::new("/nonexistent-wfp-dir"))).expect("missing dir is fine");
        assert!(missing.warnings.is_empty());

        let dir = std::env::temp_dir().join(format!("wfp-providers-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(
            dir.join("a_good.toml"),
            include_str!("../../../docs/provider.example.toml"),
        )
        .expect("write good provider");
        std::fs::write(dir.join("b_bad.toml"), "name = ").expect("write bad provider");
        std::fs::write(dir.join("notes.txt"), "ignored").expect("write non-provider");

        let loaded = build_registry(Some(&dir)).expect("dir");
        assert_eq!(
            loaded.registry.all().len(),
            builtin_engines().len() + 1,
            "the good file loads"
        );
        assert_eq!(
            loaded.warnings.len(),
            1,
            "the bad file warns: {:?}",
            loaded.warnings
        );
        assert!(loaded.warnings[0].contains("b_bad.toml"));
        assert!(
            loaded
                .registry
                .get(&wf_core::ids::ProviderId::custom("example"))
                .is_some()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
