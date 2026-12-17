//! Engine lookup.

use std::collections::HashMap;
use std::sync::Arc;

use url::Url;
use wf_core::ids::ProviderId;

use crate::engine::Engine;
use crate::types::SourceRef;

/// The set of registered engines.
#[derive(Clone, Default)]
pub struct Registry {
    engines: Vec<Arc<dyn Engine>>,
    by_provider: HashMap<ProviderId, usize>,
}

impl std::fmt::Debug for Registry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Registry")
            .field(
                "engines",
                &self
                    .engines
                    .iter()
                    .map(|e| e.descriptor().provider.to_string())
                    .collect::<Vec<_>>(),
            )
            .finish_non_exhaustive()
    }
}

impl Registry {
    /// An empty registry.
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    /// Registers an engine. A later registration for the same provider id
    /// replaces the earlier one.
    pub fn register(&mut self, engine: Arc<dyn Engine>) {
        let id = engine.descriptor().provider.clone();
        if let Some(&i) = self.by_provider.get(&id) {
            self.engines[i] = engine;
            return;
        }
        self.by_provider.insert(id, self.engines.len());
        self.engines.push(engine);
    }

    /// The engine for a provider id.
    #[must_use]
    pub fn get(&self, id: &ProviderId) -> Option<&Arc<dyn Engine>> {
        self.by_provider.get(id).map(|&i| &self.engines[i])
    }

    /// All engines, in registration order.
    #[must_use]
    pub fn all(&self) -> &[Arc<dyn Engine>] {
        &self.engines
    }

    /// Provider ids, in registration order.
    pub fn ids(&self) -> impl Iterator<Item = &ProviderId> {
        self.engines.iter().map(|e| &e.descriptor().provider)
    }

    /// Finds the engine that owns `url` and parses it.
    #[must_use]
    pub fn by_url(&self, url: &Url) -> Option<(Arc<dyn Engine>, SourceRef)> {
        let parsed: Vec<(usize, SourceRef)> = self
            .engines
            .iter()
            .enumerate()
            .filter_map(|(i, e)| e.parse_url(url).map(|r| (i, r)))
            .collect();
        // When several engines match (a generic TOML rule and a compiled-in
        // engine), the compiled-in engine wins; then the earliest registered.
        parsed
            .into_iter()
            .min_by_key(|(i, _)| (!self.engines[*i].descriptor().provider.is_builtin(), *i))
            .map(|(i, r)| (Arc::clone(&self.engines[i]), r))
    }

    /// Finds the engine for a chapter URL and returns its stable chapter key.
    #[must_use]
    pub fn chapter_key(&self, url: &Url) -> Option<(Arc<dyn Engine>, String)> {
        self.engines
            .iter()
            .find_map(|e| e.chapter_key(url).map(|k| (Arc::clone(e), k)))
    }
}
