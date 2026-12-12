//! Site engines. One module per site; each module exports `pub fn engine() -> Arc<dyn Engine>`.

pub mod ao3;
pub mod atsu;
pub mod declarative;
pub mod dreamy;
pub mod fanfictionnet;
pub mod mangadex;
pub mod noveldex;
pub mod royalroad;
pub mod xenforo;
