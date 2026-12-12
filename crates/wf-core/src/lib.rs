//! Shared domain types for webfictionpoller.
//!
//! This crate is the bottom of the dependency graph: it must stay free of any
//! I/O, database or web-framework dependency. Everything here is either a plain
//! value type or a port (trait) that a higher-level crate implements.

// Tests may assert with `unwrap`/`expect`; library code may not.
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod error;
pub mod events;
pub mod fetch;
pub mod ids;
pub mod kinds;
pub mod time;

pub use error::{Error, ErrorClass, Result};
