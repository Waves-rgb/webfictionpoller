//! Ready-made pages. This wave ships the Inbox (the surface that
//! establishes the visual world), the styleguide, and the two readers; the
//! Library, Discover, Work, Sync and Admin routes follow on the same shell
//! and components.

pub mod comic;
pub mod inbox;
pub mod login;
pub mod reader;
pub mod styleguide;

pub use comic::{ComicPageVm, ComicVm, comic_page};
pub use inbox::{
    DegradedVm, InboxQuery, InboxState, InboxVm, RowVm, Serial, assemble_inbox, inbox_layout,
    inbox_shell, inbox_shell_at, inbox_state_block,
};
pub use login::{Gate, gate_shell};
pub use reader::{Neighbour, ProseImage, ReaderContent, ReaderVm, fetching_block, reader_page};
pub use styleguide::{styleguide_shell, styleguide_shell_at};
