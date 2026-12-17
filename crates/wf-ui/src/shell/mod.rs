//! Application shell: `layout` (full chrome), `reader_layout` (chrome-less
//! reading view) and `comic_layout` (chrome-less comic view).

mod comic;
mod layout;
mod nav;
mod reader;

pub use comic::{ComicPageView, ComicShell, comic_layout};
pub(crate) use layout::pwa_head;
pub use layout::{Shell, layout, page_title};
pub use nav::{NavCounts, NavItem, bottombar, rail, theme_control, wordmark};
pub use reader::{ReaderShell, reader_layout};
