//! Component library (maud renderers).
//!
//! Each component is a small struct with builder-style methods implementing
//! [`maud::Render`], emitting accessible markup wired to the CSS component
//! classes in `ui/src/app.css`. The styleguide page renders every state.

pub mod button;
pub mod field;
pub mod inbox;
pub mod island;
pub mod link;
pub mod notice;
pub mod overlay;
pub mod rows;
pub mod table;
pub mod tabs;

pub use button::{Button, ButtonSize, ButtonVariant, IconButton};
pub use field::{Checkbox, Select, SelectOption, TextInput, Toggle};
pub use inbox::{
    DegradedLine, EmptyState, FactLine, FactSeg, Masthead, MastheadTotals, Plate, RowView,
    SourceLead, SourceSquare, group_heading, skeleton_rows,
};
pub use island::{island_data, island_mount};
pub use link::{link, link_ink, link_quiet, link_quiet_external};
pub use notice::{Notice, NoticeTone};
pub use overlay::{Dialog, Menu, MenuAlign, MenuItem, dialog, toast_region};
pub use rows::{ChapterRow, ShelfRow, fact_segments, source_actions};
pub use table::{DataTable, TableCell};
pub use tabs::{TabItem, Tabs};
