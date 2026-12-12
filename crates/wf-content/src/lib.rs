//! The content pipeline: HTML sanitising, the content-addressed blob store,
//! image handling, and EPUB/CBZ generation.
//!
//! One sanitisation policy for every path (the legacy app had three: the
//! archiver kept images, the reader stripped them, and the v1 API never
//! sanitised at all). No unsanitised HTML ever leaves this crate: the only
//! way to produce storable chapter content is [`sanitize::clean_chapter_html`],
//! and every exporter ([`epub::build_epub`], [`cbz::build_cbz`]) embeds
//! already-cleaned HTML.
//!
//! Modules:
//! - [`sanitize`] — the single HTML policy; also rewrites every image `src`
//!   to a stable local `/img/{key}` URL and collects the originals.
//! - [`text`] — plain text to HTML, text extraction, previews, word counts,
//!   and the legacy Go storage decoder (gzip + `content_compressed`).
//! - [`blob`] — content-addressed blob store (`blake3` of the stored bytes,
//!   text zstd-compressed, atomic writes, lock-free reads).
//! - [`image`] — image sniffing, header-only dimensions and the
//!   [`image::ImageFetcher`] (fetches through the `wf_core::Fetcher` port,
//!   bounded concurrency, per-request deadline, single-flight).
//! - [`pages`] — comic page materialisation from a
//!   `wf_engine::types::PageManifest`.
//! - [`cover`] — cover storing helpers (sniff type, read dimensions,
//!   stable content-derived key).
//! - [`epub`] — EPUB 3 builder with locally-embedded images.
//! - [`cbz`] — CBZ builder plus the `AnansiProject` `ComicInfo.xml` schema.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod blob;
pub mod cbz;
pub mod cover;
pub mod epub;
pub mod image;
pub mod pages;
pub mod sanitize;
pub mod text;

pub use blob::{BlobInfo, BlobKind, BlobRef, BlobStats, BlobStore};
pub use image::{
    ImageFetcher, StoredImage, image_dimensions, image_extension, image_key, sniff_content_type,
};
pub use pages::{PageStore, StoredPage};
pub use sanitize::{CleanedHtml, ImageRef};
