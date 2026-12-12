//! Component library (maud renderers).
//!
//! Each component is a small struct with builder-style methods implementing
//! [`maud::Render`], emitting accessible markup wired to the CSS component
//! classes in `ui/src/app.css`. The styleguide page renders every state.

pub mod badge;
pub mod button;
pub mod card;
pub mod controls;
pub mod island;
pub mod overlay;
pub mod rows;

pub use badge::{
    Badge, BadgeTone, Chip, SourceBadge, SyncState, SyncStatus, health_badge, library_status_badge,
    publish_badge, unread_badge,
};
pub use button::{Button, ButtonSize, ButtonVariant, icon_button};
pub use card::{Card, Cover, CoverImage, CoverSize, EmptyState, SkeletonRow, Stat};
pub use controls::{Field, Rating, Select, StatusSelect, TextInput, kbd};
pub use island::{island_data, island_mount};
pub use overlay::{Dialog, Menu, MenuItem, Tabs, dialog, toast_region, tooltip};
pub use rows::{ChapterRow, ChapterState, DataTable, Progress, ProgressTone, WorkCard};
