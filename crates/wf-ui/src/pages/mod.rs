//! Ready-made pages. This wave ships the Inbox (the surface that
//! establishes the visual world) and the styleguide; later waves add the
//! real Library, Work and Admin routes on top of the same shell and
//! components.

pub mod discover;
pub mod inbox;
pub mod login;
pub mod styleguide;
pub mod sync;

pub use discover::{
    DiscoverEndpoints, DiscoverVm, EngineVm, LIBRARY_LIMIT, LibHit, UrlTarget, discover_layout,
    lead_of,
};
pub use inbox::{
    DegradedVm, InboxQuery, InboxState, InboxVm, RowVm, Serial, assemble_inbox, inbox_layout,
    inbox_shell, inbox_shell_at, inbox_state_block,
};
pub use login::{Gate, gate_shell};
pub use styleguide::{styleguide_shell, styleguide_shell_at};
pub use sync::{
    AtsuAccountVm, AtsuAppVm, LockedVm, SyncDemoState, SyncEndpoints, SyncFacts, SyncOutcome,
    SyncVm, demonstration_sync, direction_word, interval_label, status_word, sync_layout,
    sync_shell,
};
