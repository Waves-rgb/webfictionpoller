//! Ready-made pages. This wave ships the Inbox (the surface that
//! establishes the visual world) and the styleguide; later waves add the
//! real Library, Discover, Work, Sync and Admin routes on top of the same
//! shell and components.

pub mod admin;
pub mod inbox;
pub mod login;
pub mod styleguide;

pub use admin::{
    AdminSection, AdminVms, SectionVm, admin_section_shell, admin_shell, demo_admin_router,
    redact_settings, section_json,
};
pub use inbox::{
    DegradedVm, InboxQuery, InboxState, InboxVm, RowVm, Serial, assemble_inbox, inbox_layout,
    inbox_shell, inbox_shell_at, inbox_state_block,
};
pub use login::{Gate, gate_shell};
pub use styleguide::{styleguide_shell, styleguide_shell_at};
