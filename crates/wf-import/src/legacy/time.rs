//! Legacy timestamp conversion.
//!
//! Legacy SQLite stores `DATETIME` values as text in several shapes:
//! `YYYY-MM-DD HH:MM:SS` written by `CURRENT_TIMESTAMP` defaults (no zone —
//! UTC by definition), `YYYY-MM-DDTHH:MM:SS[.fff]±HH:MM` written by the Go
//! driver, and RFC 3339. Postgres stores real `TIMESTAMPTZ`; the Postgres
//! reader converts those in SQL. Comic `published_at` is a bare string of
//! unknown provenance on both dialects, parsed leniently but deterministically.

use jiff::tz::TimeZone;
use jiff::{Timestamp as JiffTimestamp, civil::DateTime};
use wf_core::time::Timestamp;

/// Parses a legacy SQLite `DATETIME` text value.
///
/// Values with an offset are converted by that offset; values without one are
/// taken as UTC (the legacy program stored UTC). `Ok(None)` for empty/NULL
/// input, [`wf_core::Error::Parse`] for text in no recognised shape.
pub fn parse_sqlite_timestamp(raw: Option<&str>) -> wf_core::Result<Option<Timestamp>> {
    let Some(text) = raw.map(str::trim).filter(|t| !t.is_empty()) else {
        return Ok(None);
    };
    // With offset: jiff parses RFC 3339 directly; the legacy Go driver wrote
    // a space instead of `T` ("2006-01-02 15:04:05.999999999-07:00"), so
    // retry with the separator normalised.
    let with_offset = text
        .parse::<JiffTimestamp>()
        .or_else(|_| normalise_separator(text).parse::<JiffTimestamp>());
    if let Ok(ts) = with_offset {
        return Ok(Some(Timestamp::from_micros(ts.as_microsecond())));
    }
    // No offset: a naive civil date-time, meaning UTC.
    let naive = text
        .parse::<DateTime>()
        .or_else(|_| normalise_separator(text).parse::<DateTime>());
    match naive {
        Ok(dt) => dt
            .to_zoned_datetime(TimeZone::UTC)
            .map(|zoned| Some(Timestamp::from_micros(zoned.timestamp().as_microsecond())))
            .map_err(|e| wf_core::Error::Parse(format!("legacy timestamp {text:?}: {e}"))),
        Err(e) => Err(wf_core::Error::Parse(format!(
            "legacy timestamp {text:?} in no recognised shape: {e}"
        ))),
    }
}

/// Parses a comic chapter's `published_at` string.
///
/// The legacy comic schema stores this as plain text of unknown format
/// (`TEXT DEFAULT ''` on both dialects). Recognised, in order: anything
/// [`parse_sqlite_timestamp`] accepts, then integer epoch seconds, epoch
/// milliseconds or epoch microseconds (decided by magnitude).
pub fn parse_comic_timestamp(raw: Option<&str>) -> wf_core::Result<Option<Timestamp>> {
    let Some(text) = raw.map(str::trim).filter(|t| !t.is_empty()) else {
        return Ok(None);
    };
    // A date-time shape; a non-date text is not an error here, it just
    // falls through to the epoch-integer branch.
    if let Ok(Some(ts)) = parse_sqlite_timestamp(Some(text)) {
        return Ok(Some(ts));
    }
    let Ok(n) = text.parse::<i64>() else {
        return Err(wf_core::Error::Parse(format!(
            "comic timestamp {text:?} in no recognised shape"
        )));
    };
    // 1e14 microseconds is 1973 in micros and 5138 in millis, so the bands
    // never overlap for real data.
    let micros = if n.abs() >= 1_000_000_000_000_000 {
        n // already microseconds
    } else if n.abs() >= 1_000_000_000_000 {
        n * 1_000 // milliseconds
    } else {
        n * 1_000_000 // seconds
    };
    Ok(Some(Timestamp::from_micros(micros)))
}

/// Replaces the space between the date and the time with `T`.
fn normalise_separator(text: &str) -> String {
    let mut out = text.to_owned();
    if out.as_bytes().get(10) == Some(&b' ') {
        out.replace_range(10..11, "T");
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn parses_naive_text_as_utc() {
        let ts = parse_sqlite_timestamp(Some("2024-05-01 12:00:00"))
            .unwrap()
            .unwrap();
        assert_eq!(ts.to_rfc3339(), "2024-05-01T12:00:00Z");
    }

    #[test]
    fn parses_offset_text() {
        // The shape the Go driver writes: space separator, explicit offset.
        let ts = parse_sqlite_timestamp(Some("2024-05-01 14:30:00+02:00"))
            .unwrap()
            .unwrap();
        assert_eq!(ts.to_rfc3339(), "2024-05-01T12:30:00Z");
        let ts = parse_sqlite_timestamp(Some("2024-05-01 14:30:00.123456-07:00"))
            .unwrap()
            .unwrap();
        assert_eq!(ts.to_rfc3339(), "2024-05-01T21:30:00.123456Z");
        // RFC 3339 with T.
        let ts = parse_sqlite_timestamp(Some("2024-05-01T12:30:00Z"))
            .unwrap()
            .unwrap();
        assert_eq!(ts.to_rfc3339(), "2024-05-01T12:30:00Z");
    }

    #[test]
    fn empty_and_none_are_unset() {
        assert!(parse_sqlite_timestamp(None).unwrap().is_none());
        assert!(parse_sqlite_timestamp(Some("  ")).unwrap().is_none());
        assert!(parse_sqlite_timestamp(Some("")).unwrap().is_none());
    }

    #[test]
    fn garbage_is_an_error() {
        assert!(parse_sqlite_timestamp(Some("yesterday")).is_err());
        assert!(parse_sqlite_timestamp(Some("31/12/2024")).is_err());
    }

    #[test]
    fn parses_comic_shapes() {
        assert!(parse_comic_timestamp(Some("")).unwrap().is_none());
        let ts = parse_comic_timestamp(Some("2023-04-16T04:56:58+00:00"))
            .unwrap()
            .unwrap();
        assert_eq!(ts.to_rfc3339(), "2023-04-16T04:56:58Z");
        // Epoch seconds, millis and micros all resolve to the same instant.
        let s = parse_comic_timestamp(Some("1681618618")).unwrap().unwrap();
        let ms = parse_comic_timestamp(Some("1681618618123"))
            .unwrap()
            .unwrap();
        let us = parse_comic_timestamp(Some("1681618618123456"))
            .unwrap()
            .unwrap();
        assert_eq!(s.to_rfc3339(), "2023-04-16T04:16:58Z");
        assert_eq!(ms.to_rfc3339(), "2023-04-16T04:16:58.123Z");
        assert_eq!(us.to_rfc3339(), "2023-04-16T04:16:58.123456Z");
        assert!(parse_comic_timestamp(Some("chapter 12")).is_err());
    }
}
