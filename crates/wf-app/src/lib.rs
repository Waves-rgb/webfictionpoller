//! The webfictionpoller binary: configuration, the pieces it wires
//! together, and its commands.
//!
//! This is where the crates meet. It reads the configuration
//! ([`config`]), opens the vault over the secret key ([`secrets`]), the
//! store, the blob store and the fetch pipeline, loads the engines, builds
//! the sync engine and the HTTP layer, and supplies what the HTTP layer
//! needs from the rest ([`ports`], [`credentials`]).
//!
//! Tests never touch the network.

// Tests may assert freely; library code returns `wf_core::Error`.
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod app;
pub mod atsu;
pub mod cli;
pub mod commands;
pub mod config;
pub mod credentials;
pub mod inbox;
pub mod logging;
pub mod pages;
pub mod ports;
pub mod secrets;

/// The commit the binary was built from, when the build recorded it.
pub const BUILD_COMMIT: Option<&str> = option_env!("WFP_BUILD_COMMIT");
