//! Server-rendered UI: the maud application shell, the component library and
//! the embedded asset store produced by `ui/` (`pnpm build`).
//!
//! Everything the browser loads is committed under `assets/` and embedded at
//! compile time with [`include_dir`], so a Rust-only build never needs Node.
//! Pages are strict-CSP clean: no inline scripts, no inline style attributes;
//! island data travels in inert `<script type="application/json" data-island>`
//! slots.

// Tests may assert with `unwrap`/`expect`; library code may not.
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod assets;
pub mod components;
pub mod glyphs;
pub mod http;
pub mod pages;
pub mod preview;
pub mod shell;
pub mod theme;

/// The site name used in `<title>` and Open Graph tags.
pub const SITE_NAME: &str = "webfictionpoller";

/// Content-Security-Policy served with every page (mirrored by the preview).
///
/// No `'unsafe-inline'` anywhere: styles come from the one bundled
/// stylesheet, scripts from hashed external bundles with integrity
/// attributes, and island data from inert JSON slots.
pub const CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' https: data:; connect-src 'self'; font-src 'self'";

/// Prefix under which [`assets`] exposes everything to the browser.
pub const ASSETS_PREFIX: &str = "/assets/";
