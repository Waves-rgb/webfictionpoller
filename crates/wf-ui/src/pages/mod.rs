//! Ready-made pages: the Inbox (the surface that establishes the visual
//! world), the Library and the Work page, and the styleguide; later waves
//! add Discover, Sync and Admin routes on top of the same shell and
//! components.

pub mod inbox;
pub mod library;
pub mod login;
pub mod styleguide;
pub mod work;

pub use inbox::{
    DegradedVm, InboxQuery, InboxState, InboxVm, RowVm, Serial, assemble_inbox, inbox_layout,
    inbox_shell, inbox_shell_at, inbox_state_block,
};
pub use library::{
    LibraryFilters, LibrarySerial, LibraryVm, PAGE as LIBRARY_PAGE, ProviderOption,
    RowVm as LibraryRowVm, StatusFilter, TotalsVm, library_shell, library_shell_at, shelf,
    shelf_loading,
};
pub use login::{Gate, gate_shell};
pub use styleguide::{styleguide_shell, styleguide_shell_at};
pub use work::{
    ChapterInput, ChapterRowVm, ChaptersVm, LibraryStateVm, ResumeVm, SourceVm, WorkHeadVm, WorkVm,
    work_content, work_shell,
};
