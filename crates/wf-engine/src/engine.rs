//! The [`Engine`] trait.

use std::time::Duration;

use async_trait::async_trait;
use url::Url;
use wf_core::Result;
use wf_core::fetch::IpPreference;
use wf_core::ids::ProviderId;
use wf_core::kinds::Kind;

use crate::context::Ctx;
use crate::types::{
    ChapterBody, ChapterList, ChapterRef, ContentState, Fetched, ListState, PageManifest,
    SearchHit, SearchQuery, SourceRef,
};

/// What an engine can do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Capabilities {
    /// List a work's chapters.
    pub list: bool,
    /// Fetch a chapter's text.
    pub content: bool,
    /// Produce a comic page manifest.
    pub pages: bool,
    /// Search by title.
    pub search: bool,
    /// Browse curated lists (popular, latest...).
    pub browse: bool,
}

/// How fast an engine may talk to its site.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RateSpec {
    /// Sustained requests per second.
    pub requests_per_second: f64,
    /// Burst size of the token bucket.
    pub burst: u32,
    /// Requests in flight at once, per host.
    pub max_concurrent: u32,
    /// Minimum gap between requests (on top of the rate), when politeness demands it.
    pub min_spacing: Option<Duration>,
    /// Address-family preference.
    pub ip: IpPreference,
}

impl RateSpec {
    /// `capacity` requests per second, one at a time.
    #[must_use]
    pub const fn per_second(rps: f64) -> Self {
        Self {
            requests_per_second: rps,
            burst: 1,
            max_concurrent: 1,
            min_spacing: None,
            ip: IpPreference::Any,
        }
    }

    #[must_use]
    pub const fn concurrent(mut self, n: u32) -> Self {
        self.max_concurrent = n;
        self
    }

    #[must_use]
    pub const fn burst(mut self, n: u32) -> Self {
        self.burst = n;
        self
    }

    #[must_use]
    pub const fn spacing(mut self, d: Duration) -> Self {
        self.min_spacing = Some(d);
        self
    }

    #[must_use]
    pub const fn ipv4_only(mut self) -> Self {
        self.ip = IpPreference::V4Only;
        self
    }
}

/// How often a source is polled in the absence of other signals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cadence {
    /// The default interval.
    pub target: Duration,
    /// Never poll faster than this (even right after a change).
    pub min: Duration,
    /// Never poll slower than this (even for dormant or failing sources).
    pub max: Duration,
}

impl Cadence {
    /// A cadence with `min = target / 4` and `max = target * 16`.
    #[must_use]
    pub const fn around(target: Duration) -> Self {
        Self {
            target,
            min: Duration::from_secs(target.as_secs() / 4),
            max: Duration::from_secs(target.as_secs() * 16),
        }
    }
}

/// Static description of an engine, shown in the admin UI and used by the
/// scheduler and the fetch pipeline.
#[derive(Debug, Clone, PartialEq)]
pub struct Descriptor {
    /// Engine identifier (equals the legacy provider name).
    pub provider: ProviderId,
    /// Human-readable name.
    pub display_name: String,
    /// Site root.
    pub homepage: Url,
    /// The kind of work this engine mostly serves.
    pub kind: Kind,
    /// What it can do.
    pub capabilities: Capabilities,
    /// Politeness limits.
    pub rate: RateSpec,
    /// Polling cadence.
    pub cadence: Cadence,
}

impl Descriptor {
    /// A descriptor for `provider` with conservative defaults: one request per
    /// second, polled every 15 minutes. Adjust with the `with_*` methods.
    #[must_use]
    pub fn new(
        provider: ProviderId,
        display_name: impl Into<String>,
        homepage: &str,
        kind: Kind,
    ) -> Self {
        Self {
            provider,
            display_name: display_name.into(),
            homepage: wf_core::fetch::parse_url_or_blank(homepage),
            kind,
            capabilities: Capabilities {
                list: true,
                content: true,
                pages: false,
                search: false,
                browse: false,
            },
            rate: RateSpec::per_second(1.0),
            cadence: Cadence::around(Duration::from_mins(15)),
        }
    }

    #[must_use]
    pub fn capabilities(mut self, c: Capabilities) -> Self {
        self.capabilities = c;
        self
    }

    #[must_use]
    pub fn rate(mut self, r: RateSpec) -> Self {
        self.rate = r;
        self
    }

    #[must_use]
    pub fn cadence(mut self, c: Cadence) -> Self {
        self.cadence = c;
        self
    }
}

/// How complete a listing must be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListMode {
    /// Tail when the source already has a complete list, otherwise full.
    Auto,
    /// Every chapter.
    Full,
    /// Only the newest (what a cheap poll returns).
    Tail,
}

/// A site engine. Implementations must be cheap to clone behind an `Arc` and
/// must hold no mutable global state; all per-call state lives in [`Ctx`].
#[async_trait]
pub trait Engine: Send + Sync {
    /// The engine's static description.
    fn descriptor(&self) -> &Descriptor;

    /// The hosts this engine sends requests to. The fetch pipeline governs
    /// each by the descriptor's [`RateSpec`], so an engine names every host
    /// it talks to: the site, an API on its own subdomain, a CDN. The default
    /// is the homepage's host.
    fn hosts(&self) -> Vec<String> {
        self.descriptor()
            .homepage
            .host_str()
            .map(|host| vec![host.to_owned()])
            .unwrap_or_default()
    }

    /// Recognises a URL of this site and returns the canonical [`SourceRef`]
    /// for the work it belongs to. Must be pure (no network).
    fn parse_url(&self, url: &Url) -> Option<SourceRef>;

    /// Derives a chapter's stable key from a chapter URL. Used by polling and
    /// by the legacy importer so both agree on identity. Returns `None` when
    /// the URL is not a chapter of this site.
    fn chapter_key(&self, url: &Url) -> Option<String>;

    /// Lists the chapters of `src`.
    ///
    /// In [`ListMode::Tail`] an engine may use its cheapest signal. When `prev`
    /// carries validators the engine must send them; on a 304 it returns
    /// [`Fetched::NotModified`] without parsing. In [`ListMode::Full`] the
    /// engine must return a body-backed list (never `NotModified`).
    async fn list(
        &self,
        cx: &mut Ctx<'_>,
        src: &SourceRef,
        mode: ListMode,
        prev: Option<&ListState>,
    ) -> Result<Fetched<ChapterList>>;

    /// Fetches a chapter's content.
    async fn content(
        &self,
        cx: &mut Ctx<'_>,
        src: &SourceRef,
        chapter: &ChapterRef,
        prev: Option<&ContentState>,
    ) -> Result<Fetched<ChapterBody>>;

    /// Resolves page URLs for a comic chapter whose manifest carried a hint.
    /// Only engines with [`Capabilities::pages`] implement it.
    async fn resolve_pages(
        &self,
        _cx: &mut Ctx<'_>,
        _src: &SourceRef,
        _chapter: &ChapterRef,
        hint: &serde_json::Value,
    ) -> Result<PageManifest> {
        let _ = hint;
        Err(wf_core::Error::invalid(
            "this engine has no page resolution",
        ))
    }

    /// Searches the site. Only engines with [`Capabilities::search`] implement it.
    async fn search(&self, _cx: &mut Ctx<'_>, _query: &SearchQuery) -> Result<Vec<SearchHit>> {
        Ok(Vec::new())
    }

    /// Browse a curated list (`"popular"`, `"latest"`, ...). Only engines with
    /// [`Capabilities::browse`] implement it.
    async fn browse(&self, _cx: &mut Ctx<'_>, _list: &str, _page: u32) -> Result<Vec<SearchHit>> {
        Ok(Vec::new())
    }
}
