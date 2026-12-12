//! Domain events.
//!
//! Events are produced by the sync engine, the web layer and account syncs.
//! They are appended to the `events` table (which gives Server-Sent Events a
//! replayable `id`) and broadcast on an in-process bus. The payload is a JSON
//! value so that adding a field never breaks older persisted rows.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ids::{ChapterId, SourceId, WorkId};
use crate::time::Timestamp;

/// What happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    /// New chapters were discovered for a work.
    ChaptersAdded,
    /// A chapter's content became available (or failed) for reading.
    ChapterContentReady,
    /// A comic chapter's page manifest became available.
    PagesReady,
    /// Library rows, counters, statuses or sources changed.
    LibraryChanged,
    /// Reading progress changed.
    ProgressChanged,
    /// A poll of one source finished (any outcome).
    SourcePolled,
    /// A job changed state.
    JobChanged,
    /// An external account sync changed state.
    SyncChanged,
    /// Coarse progress of a poll sweep.
    PollProgress,
}

impl EventKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ChaptersAdded => "chapters_added",
            Self::ChapterContentReady => "chapter_content_ready",
            Self::PagesReady => "pages_ready",
            Self::LibraryChanged => "library_changed",
            Self::ProgressChanged => "progress_changed",
            Self::SourcePolled => "source_polled",
            Self::JobChanged => "job_changed",
            Self::SyncChanged => "sync_changed",
            Self::PollProgress => "poll_progress",
        }
    }
}

/// One thing that happened.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    /// Sequence number assigned when the event is recorded; doubles as the SSE `id`.
    pub seq: i64,
    /// When it happened.
    pub at: Timestamp,
    /// What happened.
    pub kind: EventKind,
    /// The work it concerns, if any.
    pub work_id: Option<WorkId>,
    /// The source it concerns, if any.
    pub source_id: Option<SourceId>,
    /// The chapter it concerns, if any.
    pub chapter_id: Option<ChapterId>,
    /// Kind-specific payload.
    pub data: Value,
}

impl Event {
    /// Builds an event with the current time and sequence 0 (the bus assigns
    /// real sequence numbers when it records the event).
    #[must_use]
    pub fn new(kind: EventKind, data: Value) -> Self {
        Self {
            seq: 0,
            at: Timestamp::now(),
            kind,
            work_id: None,
            source_id: None,
            chapter_id: None,
            data,
        }
    }

    #[must_use]
    pub fn work(mut self, id: WorkId) -> Self {
        self.work_id = Some(id);
        self
    }

    #[must_use]
    pub fn source(mut self, id: SourceId) -> Self {
        self.source_id = Some(id);
        self
    }

    #[must_use]
    pub fn chapter(mut self, id: ChapterId) -> Self {
        self.chapter_id = Some(id);
        self
    }
}

/// Payload of [`EventKind::ChaptersAdded`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChaptersAddedData {
    /// How many chapters were added.
    pub count: u32,
    /// Up to a few of the new chapter titles, for toasts.
    pub titles: Vec<String>,
}

/// Payload of [`EventKind::ChapterContentReady`] and [`EventKind::PagesReady`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReadyData {
    /// Whether the content is available.
    pub ok: bool,
    /// Error message when `ok` is false.
    pub error: Option<String>,
}

/// Payload of [`EventKind::SourcePolled`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourcePolledData {
    /// Health after the poll.
    pub health: crate::kinds::SourceHealth,
    /// Whether new chapters were found.
    pub changed: bool,
    /// Milliseconds the poll took.
    pub duration_ms: u64,
    /// Error message when the poll failed.
    pub error: Option<String>,
}

/// Payload of [`EventKind::PollProgress`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PollProgressData {
    /// Sources done in this sweep.
    pub done: u32,
    /// Sources in this sweep.
    pub total: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_builder_and_roundtrip() {
        let e = Event::new(
            EventKind::ChaptersAdded,
            serde_json::to_value(ChaptersAddedData {
                count: 2,
                titles: vec!["One".into()],
            })
            .expect("serialisable"),
        )
        .work(WorkId(7))
        .source(SourceId(3));
        let json = serde_json::to_string(&e).expect("serialisable");
        let back: Event = serde_json::from_str(&json).expect("deserialisable");
        assert_eq!(back.kind, EventKind::ChaptersAdded);
        assert_eq!(back.work_id, Some(WorkId(7)));
        assert_eq!(back.data["count"], 2);
        assert_eq!(EventKind::SourcePolled.as_str(), "source_polled");
    }
}
