//! Application shell: `layout` (full chrome) and `reader_layout`
//! (chrome-less reading view).

mod layout;
mod nav;
mod reader;

pub use layout::{Shell, layout, page_title};
pub use nav::{NavCounts, NavItem, bottombar, rail, theme_control, wordmark};
pub use reader::{ReaderShell, reader_layout};
