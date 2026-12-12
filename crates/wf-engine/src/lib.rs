//! The engine contract.
//!
//! An *engine* knows one site: how to recognise its URLs, how to list a work's
//! chapters cheaply, how to fetch a chapter, and how to search. Engines never
//! touch the network or the database directly; they receive a [`Ctx`] with a
//! [`Fetcher`] port and return plain values.
//!
//! Modules:
//! - [`types`] — the values engines exchange with the sync layer.
//! - [`engine`] — the [`Engine`] trait and its [`Descriptor`].
//! - [`context`] — what an engine is given on each call.
//! - [`client`] — the typed request helper all engines use.
//! - [`registry`] — engine lookup by provider id or by URL.
//! - [`testing`] — a fixture-backed [`Fetcher`] and recorded-response loader.

pub mod client;
pub mod context;
pub mod engine;
pub mod registry;
pub mod testing;
pub mod types;

pub use context::{Credentials, Ctx, EngineOptions};
pub use engine::{Cadence, Capabilities, Descriptor, Engine, ListMode, RateSpec};
pub use registry::Registry;
pub use types::{
    ChapterBody, ChapterList, ChapterRef, ContentState, Fetched, HtmlFragment, ListState,
    PageManifest, PageRef, SearchHit, SearchQuery, SeriesInfo, SourceRef, Window,
};
