//! Ready-made pages. This wave ships the Inbox (the surface that
//! establishes the visual world) and the styleguide; later waves add the
//! real Library, Discover, Work, Sync and Admin routes on top of the same
//! shell and components.

pub mod inbox;
pub mod styleguide;

pub use inbox::{
    InboxQuery, InboxState, InboxVm, inbox_layout, inbox_shell, inbox_shell_at, inbox_state_block,
};
pub use styleguide::{styleguide_shell, styleguide_shell_at};
