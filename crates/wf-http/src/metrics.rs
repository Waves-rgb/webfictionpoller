//! Metrics: the global [`FetchStats`] counters plus per-`(host, tag)` tallies.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;
use wf_core::fetch::FetchStats;

/// Per-tag counters for one host (exposed through
/// [`HostState`](crate::HostState)).
#[derive(Debug, Default, Clone, Serialize)]
pub struct TagState {
    /// Requests with this tag.
    pub requests: u64,
    /// Requests that failed.
    pub errors: u64,
    /// 304 revalidations.
    pub not_modified: u64,
    /// Ladder escalations.
    pub escalations: u64,
    /// Body bytes downloaded.
    pub bytes_downloaded: u64,
}

#[derive(Debug, Default)]
struct TagCounters {
    requests: AtomicU64,
    errors: AtomicU64,
    not_modified: AtomicU64,
    escalations: AtomicU64,
    bytes: AtomicU64,
}

impl TagCounters {
    fn snapshot(&self) -> TagState {
        TagState {
            requests: self.requests.load(Ordering::Relaxed),
            errors: self.errors.load(Ordering::Relaxed),
            not_modified: self.not_modified.load(Ordering::Relaxed),
            escalations: self.escalations.load(Ordering::Relaxed),
            bytes_downloaded: self.bytes.load(Ordering::Relaxed),
        }
    }
}

fn add(counter: &AtomicU64, by: u64) {
    counter.fetch_add(by, Ordering::Relaxed);
}

/// Global counters, all lock-free.
#[derive(Debug, Default)]
pub struct Metrics {
    requests: AtomicU64,
    cache_hits: AtomicU64,
    not_modified: AtomicU64,
    stale_served: AtomicU64,
    coalesced: AtomicU64,
    escalations: AtomicU64,
    rate_limited: AtomicU64,
    errors: AtomicU64,
    bytes_downloaded: AtomicU64,
    bytes_from_cache: AtomicU64,
    tags: Mutex<BTreeMap<(String, String), TagCounters>>,
}

impl Metrics {
    /// New zeroed metrics.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Records one request entering the pipeline.
    pub fn record_request(&self, host: &str, tag: &str) {
        add(&self.requests, 1);
        let mut tags = self
            .tags
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = tags.entry((host.to_string(), tag.to_string())).or_default();
        add(&entry.requests, 1);
    }

    /// Records a fresh cache hit.
    pub fn record_cache_hit(&self, host: &str, tag: &str, bytes: usize) {
        add(&self.cache_hits, 1);
        add(
            &self.bytes_from_cache,
            u64::try_from(bytes).unwrap_or(u64::MAX),
        );
        let tags = self
            .tags
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = tags.get(&(host.to_string(), tag.to_string())) {
            add(&entry.bytes, u64::try_from(bytes).unwrap_or(u64::MAX));
        }
    }

    /// Records a 304 revalidation.
    pub fn record_not_modified(&self, host: &str, tag: &str) {
        add(&self.not_modified, 1);
        let tags = self
            .tags
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = tags.get(&(host.to_string(), tag.to_string())) {
            add(&entry.not_modified, 1);
        }
    }

    /// Records a stale copy served after an origin failure.
    pub fn record_stale_served(&self) {
        add(&self.stale_served, 1);
    }

    /// Records a request answered by an already in-flight identical request.
    pub fn record_coalesced(&self) {
        add(&self.coalesced, 1);
    }

    /// Records one ladder escalation.
    pub fn record_escalation(&self, host: &str, tag: &str) {
        add(&self.escalations, 1);
        let tags = self
            .tags
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = tags.get(&(host.to_string(), tag.to_string())) {
            add(&entry.escalations, 1);
        }
    }

    /// Records a request rejected by rate governance.
    pub fn record_rate_limited(&self) {
        add(&self.rate_limited, 1);
    }

    /// Records a downloaded body size and a successful request.
    pub fn record_downloaded(&self, host: &str, tag: &str, bytes: usize) {
        add(
            &self.bytes_downloaded,
            u64::try_from(bytes).unwrap_or(u64::MAX),
        );
        let tags = self
            .tags
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = tags.get(&(host.to_string(), tag.to_string())) {
            add(&entry.bytes, u64::try_from(bytes).unwrap_or(u64::MAX));
        }
    }

    /// Records a failure.
    pub fn record_error(&self, host: &str, tag: &str) {
        add(&self.errors, 1);
        let tags = self
            .tags
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = tags.get(&(host.to_string(), tag.to_string())) {
            add(&entry.errors, 1);
        }
    }

    /// A snapshot of the global counters.
    #[must_use]
    pub fn fetch_stats(&self) -> FetchStats {
        FetchStats {
            requests: self.requests.load(Ordering::Relaxed),
            cache_hits: self.cache_hits.load(Ordering::Relaxed),
            not_modified: self.not_modified.load(Ordering::Relaxed),
            stale_served: self.stale_served.load(Ordering::Relaxed),
            coalesced: self.coalesced.load(Ordering::Relaxed),
            escalations: self.escalations.load(Ordering::Relaxed),
            rate_limited: self.rate_limited.load(Ordering::Relaxed),
            errors: self.errors.load(Ordering::Relaxed),
            bytes_downloaded: self.bytes_downloaded.load(Ordering::Relaxed),
            bytes_from_cache: self.bytes_from_cache.load(Ordering::Relaxed),
        }
    }

    /// Per-`(host, tag)` tallies, ordered by host then tag.
    #[must_use]
    pub fn tag_states(&self, host: &str) -> BTreeMap<String, TagState> {
        let tags = self
            .tags
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        tags.iter()
            .filter(|((h, _), _)| h == host)
            .map(|((_, t), c)| (t.clone(), c.snapshot()))
            .collect()
    }
}
