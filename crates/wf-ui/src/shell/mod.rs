//! Application shell: `layout` (full chrome) and `reader_layout`
//! (chrome-less reading view).

mod layout;
mod nav;
mod reader;

pub use layout::{PageWidth, Shell, User, layout, page_title};
pub use nav::{NavCounts, NavItem};
pub use reader::{ReaderShell, reader_layout};
