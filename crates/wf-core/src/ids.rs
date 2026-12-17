//! Identifiers.
//!
//! Row keys are plain newtypes over `i64` so they map 1:1 onto `BIGINT` /
//! `INTEGER PRIMARY KEY` columns in either database backend and onto the legacy
//! Go schema during import.

use std::borrow::Cow;
use std::fmt;

use serde::{Deserialize, Serialize};

macro_rules! int_id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(
            Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, Default,
        )]
        #[serde(transparent)]
        pub struct $name(pub i64);

        impl From<i64> for $name {
            fn from(value: i64) -> Self {
                Self(value)
            }
        }

        impl From<$name> for i64 {
            fn from(value: $name) -> i64 {
                value.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}", self.0)
            }
        }
    };
}

int_id!(
    /// Database key of a work: one tracked title, possibly hosted on several sources.
    WorkId
);
int_id!(
    /// Database key of a source: one hosting location of a work.
    SourceId
);
int_id!(
    /// Database key of a chapter row (belongs to exactly one source).
    ChapterId
);
int_id!(
    /// Database key of an account that can log in.
    UserId
);
int_id!(
    /// Database key of a queued job.
    JobId
);

/// Stable identifier of a fetching engine ("royalroad", "spacebattles", ...).
///
/// Compiled-in engines use a borrowed `'static` string; declarative (TOML)
/// engines own theirs. The string equals the legacy Go `provider_name` so that
/// imported rows keep working.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, Default)]
#[serde(transparent)]
pub struct ProviderId(Cow<'static, str>);

impl ProviderId {
    /// Identifier of a compiled-in engine.
    #[must_use]
    pub const fn builtin(name: &'static str) -> Self {
        Self(Cow::Borrowed(name))
    }

    /// Identifier of a user-defined (declarative) engine.
    #[must_use]
    pub fn custom(name: impl Into<String>) -> Self {
        Self(Cow::Owned(name.into()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// `true` when the id names a compiled-in engine.
    #[must_use]
    pub const fn is_builtin(&self) -> bool {
        matches!(self.0, Cow::Borrowed(_))
    }
}

impl fmt::Display for ProviderId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for ProviderId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl PartialEq<str> for ProviderId {
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

impl PartialEq<&str> for ProviderId {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

/// The compiled-in engine identifiers (equal to the legacy Go provider names).
pub mod providers {
    use super::ProviderId;

    pub const AO3: ProviderId = ProviderId::builtin("ao3");
    pub const ATSU: ProviderId = ProviderId::builtin("atsu");
    pub const DREAMY: ProviderId = ProviderId::builtin("dreamytranslations");
    pub const FANFICTIONNET: ProviderId = ProviderId::builtin("fanfictionnet");
    pub const MANGADEX: ProviderId = ProviderId::builtin("mangadex");
    pub const NOVELDEX: ProviderId = ProviderId::builtin("noveldex");
    pub const QUESTIONABLEQUESTING: ProviderId = ProviderId::builtin("questionablequesting");
    pub const ROYALROAD: ProviderId = ProviderId::builtin("royalroad");
    pub const SPACEBATTLES: ProviderId = ProviderId::builtin("spacebattles");
    pub const SUFFICIENTVELOCITY: ProviderId = ProviderId::builtin("sufficientvelocity");
}
