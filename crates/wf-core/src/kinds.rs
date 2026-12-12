//! Enumerations shared across the domain.

use serde::{Deserialize, Serialize};

/// Whether a work is prose or illustrated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// Prose: a novel, a forum thread, a fan fiction.
    #[default]
    Text,
    /// Illustrated: manga, manhwa, webtoon, comics.
    Comic,
}

impl Kind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Comic => "comic",
        }
    }

    /// Parses the wire representation; unknown values fall back to [`Kind::Text`].
    #[must_use]
    pub fn parse(s: &str) -> Self {
        match s {
            "comic" | "manga" => Self::Comic,
            _ => Self::Text,
        }
    }
}

/// The user's reading status for a work in their library.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LibraryStatus {
    /// Actively being read.
    #[default]
    Reading,
    /// Everything published has been read; waiting for more.
    CaughtUp,
    /// Saved for later.
    PlanToRead,
    /// Temporarily set aside.
    OnHold,
    /// Stopped reading.
    Dropped,
    /// Finished.
    Completed,
}

impl LibraryStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Reading => "reading",
            Self::CaughtUp => "caught_up",
            Self::PlanToRead => "plan_to_read",
            Self::OnHold => "on_hold",
            Self::Dropped => "dropped",
            Self::Completed => "completed",
        }
    }

    /// Parses the stored representation; unknown values fall back to [`LibraryStatus::Reading`].
    #[must_use]
    pub fn parse(s: &str) -> Self {
        match s {
            "caught_up" => Self::CaughtUp,
            "plan_to_read" | "plan" => Self::PlanToRead,
            "on_hold" => Self::OnHold,
            "dropped" => Self::Dropped,
            "completed" => Self::Completed,
            _ => Self::Reading,
        }
    }

    /// Legacy Go statuses (`active`, `binge`, `hiatus`, `dropped`).
    #[must_use]
    pub fn parse_legacy(s: &str) -> Self {
        match s {
            "hiatus" => Self::OnHold,
            "dropped" => Self::Dropped,
            "completed" => Self::Completed,
            // "active", "binge" and anything unknown mean "reading".
            _ => Self::Reading,
        }
    }
}

/// The publication status reported by the hosting site.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PublishStatus {
    /// The source says more is coming.
    Ongoing,
    /// The source says it is paused.
    Hiatus,
    /// The source says it is finished.
    Completed,
    /// The source does not say.
    #[default]
    Unknown,
}

impl PublishStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ongoing => "ongoing",
            Self::Hiatus => "hiatus",
            Self::Completed => "completed",
            Self::Unknown => "unknown",
        }
    }

    /// Parses the stored representation; unknown values map to [`PublishStatus::Unknown`].
    #[must_use]
    pub fn parse(s: &str) -> Self {
        match s {
            "ongoing" => Self::Ongoing,
            "hiatus" => Self::Hiatus,
            "completed" => Self::Completed,
            _ => Self::Unknown,
        }
    }
}

/// Which chapters of a work are kept available offline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ArchivePolicy {
    /// Fetch nothing ahead of time.
    #[default]
    None,
    /// Fetch each chapter as it is discovered.
    New,
    /// Fetch every chapter.
    All,
}

impl ArchivePolicy {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::New => "new",
            Self::All => "all",
        }
    }

    /// Parses the stored representation; unknown values map to [`ArchivePolicy::None`].
    #[must_use]
    pub fn parse(s: &str) -> Self {
        match s {
            "new" => Self::New,
            "all" => Self::All,
            _ => Self::None,
        }
    }
}

/// Last known health of a source, as classified after its most recent poll.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SourceHealth {
    /// The last poll succeeded.
    #[default]
    Ok,
    /// The site refused: a login or cookies are required.
    Restricted,
    /// An anti-bot challenge blocked the request.
    Blocked,
    /// The site asked us to slow down.
    RateLimited,
    /// The work no longer exists at this location.
    NotFound,
    /// Removed permanently.
    Gone,
    /// Any other failure.
    Error,
}

impl SourceHealth {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Restricted => "restricted",
            Self::Blocked => "blocked",
            Self::RateLimited => "rate_limited",
            Self::NotFound => "not_found",
            Self::Gone => "gone",
            Self::Error => "error",
        }
    }
}
