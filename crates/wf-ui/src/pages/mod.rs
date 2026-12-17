//! Ready-made pages: the Inbox (the surface that establishes the visual
//! world), the Library, the Work page, the two readers, Discover, Sync, the
//! Admin page and the styleguide, all on the same shell and components.

pub mod admin;
pub mod comic;
pub mod discover;
pub mod inbox;
pub mod library;
pub mod login;
pub mod reader;
pub mod styleguide;
pub mod sync;
pub mod work;

pub use admin::{
    AdminSection, AdminVms, SectionVm, admin_section_shell, admin_shell, demo_admin_router,
    redact_settings, section_json,
};
pub use comic::{ComicPageVm, ComicVm, comic_page};
pub use discover::{
    DiscoverEndpoints, DiscoverVm, EngineVm, LIBRARY_LIMIT, LibHit, UrlTarget, discover_layout,
    lead_of, shelf_search_href,
};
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
pub use reader::{Neighbour, ProseImage, ReaderContent, ReaderVm, fetching_block, reader_page};
pub use styleguide::{styleguide_shell, styleguide_shell_at};
pub use sync::{
    AtsuAccountVm, AtsuAppVm, LockedVm, SyncDemoState, SyncEndpoints, SyncFacts, SyncOutcome,
    SyncVm, demonstration_sync, direction_word, interval_label, status_word, sync_layout,
    sync_shell,
};
pub use work::{
    ChapterInput, ChapterRowVm, ChaptersVm, LibraryStateVm, ResumeVm, SourceVm, WorkHeadVm, WorkVm,
    work_content, work_shell,
};
