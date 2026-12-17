//! Time values.
//!
//! Every instant in the domain is an `i64` count of **microseconds since the
//! Unix epoch (UTC)** so it stores losslessly in a `BIGINT` column on either
//! database backend and never depends on a driver's time handling.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use jiff::Timestamp as JiffTimestamp;
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

/// An instant: microseconds since the Unix epoch, UTC.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, Default,
)]
#[serde(transparent)]
pub struct Timestamp(pub i64);

const MICROS_PER_SEC: i64 = 1_000_000;
const MICROS_PER_MILLI: i64 = 1_000;

impl Timestamp {
    /// The Unix epoch.
    pub const UNIX_EPOCH: Self = Self(0);

    /// The current time. If the system clock is before 1970 this is the epoch.
    #[must_use]
    pub fn now() -> Self {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(Self(0), |d| {
                Self(i64::try_from(d.as_micros()).unwrap_or(i64::MAX))
            })
    }

    #[must_use]
    pub const fn from_secs(secs: i64) -> Self {
        Self(secs * MICROS_PER_SEC)
    }

    #[must_use]
    pub const fn from_millis(millis: i64) -> Self {
        Self(millis * MICROS_PER_MILLI)
    }

    #[must_use]
    pub const fn from_micros(micros: i64) -> Self {
        Self(micros)
    }

    #[must_use]
    pub const fn as_micros(self) -> i64 {
        self.0
    }

    #[must_use]
    pub const fn as_millis(self) -> i64 {
        self.0.div_euclid(MICROS_PER_MILLI)
    }

    #[must_use]
    pub const fn as_secs(self) -> i64 {
        self.0.div_euclid(MICROS_PER_SEC)
    }

    #[must_use]
    pub const fn is_zero(self) -> bool {
        self.0 == 0
    }

    /// `true` when the instant carries a real value (the convention for "unset" is zero).
    #[must_use]
    pub const fn is_set(self) -> bool {
        self.0 != 0
    }

    /// Saturating addition.
    #[must_use]
    pub fn plus(self, d: Duration) -> Self {
        Self(
            self.0
                .saturating_add(i64::try_from(d.as_micros()).unwrap_or(i64::MAX)),
        )
    }

    /// Saturating subtraction.
    #[must_use]
    pub fn minus(self, d: Duration) -> Self {
        Self(
            self.0
                .saturating_sub(i64::try_from(d.as_micros()).unwrap_or(i64::MAX)),
        )
    }

    /// Signed difference `self - other` in microseconds (negative when `other` is later).
    #[must_use]
    pub const fn diff_micros(self, other: Timestamp) -> i64 {
        self.0.saturating_sub(other.0)
    }

    /// Time from `earlier` to `self`; zero when `earlier` is later than `self`.
    #[must_use]
    pub fn duration_since(self, earlier: Timestamp) -> Duration {
        let micros = self.diff_micros(earlier);
        if micros <= 0 {
            return Duration::ZERO;
        }
        Duration::from_micros(micros.unsigned_abs())
    }

    /// How long ago this instant was (zero for future instants).
    #[must_use]
    pub fn elapsed(self) -> Duration {
        Timestamp::now().duration_since(self)
    }

    /// RFC 3339 with microsecond precision and a `Z` offset, or an empty string
    /// when the value is outside the representable range.
    #[must_use]
    pub fn to_rfc3339(self) -> String {
        JiffTimestamp::from_microsecond(self.0)
            .map(|t| t.to_string())
            .unwrap_or_default()
    }

    /// Parses RFC 3339 / ISO 8601 date-times (with or without an offset; a
    /// missing offset is taken as UTC).
    pub fn parse_rfc3339(s: &str) -> Result<Self> {
        let s = s.trim();
        let parse = |text: &str| {
            text.parse::<JiffTimestamp>()
                .map_err(|e| Error::Parse(e.to_string()))
        };
        let ts = match parse(s) {
            Ok(ts) => ts,
            Err(e) => {
                // ISO date-times without an offset (e.g. FFN `2024-01-31T12:00:00`): assume UTC.
                if s.len() >= 19 && !s.contains('+') && !s.ends_with('Z') && !s.ends_with('z') {
                    parse(&format!("{s}Z")).map_err(|_| e)?
                } else {
                    return Err(e);
                }
            }
        };
        Ok(Self(ts.as_microsecond()))
    }

    /// Parses RFC 2822 dates as used in RSS `<pubDate>`
    /// (`Tue, 10 Dec 2026 21:54:06 GMT`), including obsolete zone names.
    pub fn parse_rfc2822(s: &str) -> Result<Self> {
        parse_rfc2822(s).ok_or_else(|| Error::Parse(format!("not an RFC 2822 date: {s:?}")))
    }

    /// Epoch milliseconds, as used by JSON APIs.
    pub fn from_epoch_millis_str(s: &str) -> Result<Self> {
        let ms: i64 = s
            .trim()
            .parse()
            .map_err(|_| Error::Parse(format!("not epoch milliseconds: {s:?}")))?;
        Ok(Self::from_millis(ms))
    }
}

impl From<std::time::SystemTime> for Timestamp {
    fn from(t: SystemTime) -> Self {
        t.duration_since(UNIX_EPOCH).map_or(Self(0), |d| {
            Self(i64::try_from(d.as_micros()).unwrap_or(i64::MAX))
        })
    }
}

impl From<Timestamp> for std::time::SystemTime {
    fn from(t: Timestamp) -> Self {
        if t.0 >= 0 {
            UNIX_EPOCH + Duration::from_micros(t.0.unsigned_abs())
        } else {
            UNIX_EPOCH - Duration::from_micros(t.0.unsigned_abs())
        }
    }
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Days from 1970-01-01 for a proleptic Gregorian civil date (Howard Hinnant's algorithm).
const fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400; // [0, 399]
    let mp = (m + 9) % 12; // [0, 11]
    let doy = (153 * mp + 2) / 5 + d - 1; // [0, 365]
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy; // [0, 146096]
    era * 146_097 + doe - 719_468
}

fn zone_offset_secs(zone: &str) -> Option<i64> {
    let named = match zone.to_ascii_uppercase().as_str() {
        "UT" | "GMT" | "UTC" | "Z" => Some(0),
        "EST" | "CDT" => Some(-5 * 3600),
        "EDT" => Some(-4 * 3600),
        "CST" | "MDT" => Some(-6 * 3600),
        "MST" | "PDT" => Some(-7 * 3600),
        "PST" => Some(-8 * 3600),
        _ => None,
    };
    if let Some(offset) = named {
        return Some(offset);
    }
    let bytes = zone.as_bytes();
    if bytes.len() == 5 && matches!(bytes[0], b'+' | b'-') {
        let hh = i64::from(zone[1..3].parse::<u8>().ok()?);
        let mm = i64::from(zone[3..5].parse::<u8>().ok()?);
        let sign = if bytes[0] == b'-' { -1 } else { 1 };
        return Some(sign * (hh * 3600 + mm * 60));
    }
    None
}

fn parse_rfc2822(s: &str) -> Option<Timestamp> {
    let mut parts = s
        .split(|c: char| c.is_whitespace())
        .filter(|p| !p.is_empty())
        .peekable();
    let first = parts.next()?;
    // Optional "Weekday," prefix.
    let day_str = if first.ends_with(',') {
        parts.next()?
    } else {
        first
    };
    let day = day_str.parse::<i64>().ok()?;
    let month = parts.next()?;
    let month_idx = MONTHS.iter().position(|m| m.eq_ignore_ascii_case(month))?;
    let year: i64 = parts.next()?.parse().ok()?;
    let mut clock = parts.next()?.split(':');
    let hour: i64 = clock.next()?.parse().ok()?;
    let minute: i64 = clock.next()?.parse().ok()?;
    let second: i64 = clock.next().and_then(|p| p.parse().ok()).unwrap_or(0);
    let offset = zone_offset_secs(parts.next().unwrap_or("+0000"))?;
    if !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let secs = days_from_civil(year, i64::try_from(month_idx).ok()? + 1, day) * 86_400
        + hour * 3600
        + minute * 60
        + second
        - offset;
    Some(Timestamp::from_secs(secs))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(s: &str) -> Timestamp {
        Timestamp::parse_rfc2822(s).expect("valid date")
    }

    // Anchors: 2025-01-01T00:00:00Z = 1_735_689_600; 2026-01-01T00:00:00Z = 1_767_225_600;
    // 2026-12-11T00:00:00Z = 1_796_947_200 (344th day, non-leap year).
    const DEC_11_2026_21_54_06: Timestamp = Timestamp::from_secs(1_797_026_046);

    #[test]
    fn parses_rss_dates() {
        assert_eq!(
            ts("Thu, 10 Dec 2026 21:54:06 GMT"),
            Timestamp::from_secs(DEC_11_2026_21_54_06.as_secs() - 86_400)
        );
        assert_eq!(
            ts("Fri, 11 Dec 2026 05:52:56 +0000"),
            ts("Fri, 11 Dec 2026 05:52:56 GMT")
        );
        assert_eq!(
            ts("Sun, 27 Sep 2026 05:52:56 GMT").to_rfc3339(),
            "2026-09-27T05:52:56Z"
        );
    }

    #[test]
    fn parses_single_digit_day_and_zone_names() {
        assert_eq!(
            ts("Wed, 1 Jan 2025 00:00:00 -0500"),
            Timestamp::from_secs(1_735_707_600)
        );
        assert_eq!(
            ts("1 Jan 2025 00:00:00 EST"),
            ts("Wed, 1 Jan 2025 00:00:00 -0500")
        );
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse_rfc2822("yesterday").is_none());
        assert!(parse_rfc2822("Tue, 32 Dec 2026 21:54:06 GMT").is_none());
        assert!(parse_rfc2822("Tue, 10 Foo 2026 21:54:06 GMT").is_none());
    }

    #[test]
    fn rfc3339_roundtrip_and_offsets() {
        let t = Timestamp::parse_rfc3339("2026-12-11T22:54:06+01:00").expect("valid");
        assert_eq!(t, DEC_11_2026_21_54_06);
        assert_eq!(t.to_rfc3339(), "2026-12-11T21:54:06Z");
        assert_eq!(
            Timestamp::parse_rfc3339("2024-01-31T12:00:00").expect("valid"),
            Timestamp::parse_rfc3339("2024-01-31T12:00:00Z").expect("valid")
        );
        assert_eq!(
            SystemTime::from(t)
                .duration_since(UNIX_EPOCH)
                .expect("positive"),
            Duration::from_secs(1_797_026_046)
        );
    }

    #[test]
    fn arithmetic_is_saturating() {
        let t = Timestamp::from_secs(100);
        assert_eq!(t.plus(Duration::from_secs(5)), Timestamp::from_secs(105));
        assert_eq!(t.minus(Duration::from_secs(5)), Timestamp::from_secs(95));
        assert_eq!(
            Timestamp::from_secs(100).plus(Duration::MAX),
            Timestamp(i64::MAX)
        );
        assert_eq!(
            Timestamp::from_secs(100).minus(Duration::MAX),
            Timestamp(100_000_000 - i64::MAX)
        );
        assert_eq!(
            t.duration_since(Timestamp::from_secs(90)),
            Duration::from_secs(10)
        );
        assert_eq!(t.duration_since(Timestamp::from_secs(110)), Duration::ZERO);
    }
}
