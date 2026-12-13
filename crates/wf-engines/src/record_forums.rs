//! Shared fixture-recording helper for the engine test suites.
//!
//! This module is not declared in `lib.rs` (which is outside this crate's
//! per-engine ownership); the integration tests pull it in with
//! `#[path = "../src/record.rs"] mod record;` so it compiles only into the
//! test executables.
//!
//! Recording is a *development* activity, never run in CI: the `#[ignore]`d
//! recording tests call [`get`] + [`save`] only when `WFP_RECORD=1` is set.
//! The helper shells out to `curl` with exactly the headers the engines send
//! (the fetch pipeline supplies a desktop Chrome User-Agent, which is what a
//! recorded response must reflect) and stores the response through
//! [`wf_engine::testing::write_fixture`].
//!
//! Online etiquette (docs/ARCHITECTURE.md §13): anonymous GET only, at most 8
//! requests per host per session, at least 2 s apart, stop immediately on
//! 403/429 — except that an *expected* 403 (a restricted thread, a guest wall,
//! a Cloudflare challenge) is itself the fixture being collected.

use std::path::{Path, PathBuf};
use std::process::Command;

use wf_core::{Error, Result};

/// Desktop Chrome User-Agent the fetch pipeline sends (Chrome 131, as the
/// legacy Go client used; verified to pass every engine's Cloudflare tier).
pub const CHROME_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

/// `true` when fixture recording is requested (`WFP_RECORD=1`).
#[must_use]
pub fn enabled() -> bool {
    std::env::var_os("WFP_RECORD").is_some_and(|v| v == "1")
}

/// A recorded HTTP response.
#[derive(Debug, Clone)]
pub struct Recorded {
    /// HTTP status code.
    pub status: u16,
    /// Interesting response headers, lowercased names.
    pub headers: Vec<(String, String)>,
    /// Body bytes (already decompressed by curl `--compressed`).
    pub body: Vec<u8>,
}

/// Response headers worth persisting in a fixture. Everything else
/// (connection management, CDN routing, set-cookie) is noise for offline
/// tests, and multi-value headers would not survive the JSON meta format.
const KEEP_HEADERS: [&str; 9] = [
    "content-type",
    "etag",
    "last-modified",
    "cache-control",
    "cf-mitigated",
    "retry-after",
    "server",
    "x-ratelimit-limit",
    "location",
];

/// Anonymous GET via `curl`. Fails when `curl` is missing or the transfer
/// fails; HTTP error statuses are returned as-is (they are valid fixtures).
pub fn get(url: &str) -> Result<Recorded> {
    let scratch = scratch_dir()?;
    let body_path = scratch.join("body.bin");
    let header_path = scratch.join("headers.txt");

    let output = Command::new("curl")
        .args([
            "-sS",
            "-L",
            "--compressed",
            "-m",
            "30",
            "-A",
            CHROME_UA,
            "-o",
        ])
        .arg(&body_path)
        .arg("-D")
        .arg(&header_path)
        .arg("-w")
        .arg("%{http_code}")
        .arg("-X")
        .arg("GET")
        .arg(url)
        .output()
        .map_err(|e| Error::Io(format!("running curl: {e}")))?;

    if !output.status.success() && output.stdout.is_empty() {
        return Err(Error::Network(format!(
            "curl failed for {url}: {}",
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    let status: u16 = String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .map_err(|_| Error::Parse(format!("curl printed no status for {url}")))?;

    let body = std::fs::read(&body_path).map_err(|e| Error::Io(e.to_string()))?;
    let headers = parse_headers(&std::fs::read_to_string(&header_path).unwrap_or_default());
    let _ = std::fs::remove_dir_all(&scratch);
    Ok(Recorded {
        status,
        headers,
        body,
    })
}

/// Saves a recording as `<dir>/<name>.meta.json` + body, compressing bodies
/// larger than 64 KiB (the threshold `wf_engine::testing` loaders accept).
/// A stale body in the *other* encoding is removed: the loader prefers the
/// plain `.body` file and must not shadow a fresh `.body.zst` (or vice versa).
pub fn save(dir: &Path, name: &str, url: &str, rec: &Recorded) -> Result<PathBuf> {
    let headers: Vec<(&str, &str)> = rec
        .headers
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let compress = rec.body.len() > 64 * 1024;
    let path = wf_engine::testing::write_fixture(
        dir, name, url, rec.status, &headers, &rec.body, compress,
    )?;
    let stale = if compress {
        dir.join(format!("{name}.body"))
    } else {
        dir.join(format!("{name}.body.zst"))
    };
    if stale.is_file() {
        std::fs::remove_file(&stale).map_err(|e| Error::Io(e.to_string()))?;
    }
    Ok(path)
}

/// Politeness gap between same-host recordings.
pub fn pause() {
    std::thread::sleep(std::time::Duration::from_secs(2));
}

fn scratch_dir() -> Result<PathBuf> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(u64::MIN, |d| {
            u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)
        });
    let dir = std::env::temp_dir().join(format!("wfp-record-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| Error::Io(e.to_string()))?;
    Ok(dir)
}

fn parse_headers(raw: &str) -> Vec<(String, String)> {
    // With `-L`, curl dumps one header block per hop; the engine sees the
    // final response, so keep the last block.
    let blocks: Vec<&str> = raw.split("\r\n\r\n").collect();
    let last_block = blocks
        .iter()
        .rev()
        .find(|b| b.to_ascii_lowercase().starts_with("http/"))
        .copied()
        .unwrap_or(raw);
    let mut out: Vec<(String, String)> = Vec::new();
    for line in last_block.lines().skip(1) {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim().to_ascii_lowercase();
        if !KEEP_HEADERS.contains(&name.as_str()) {
            continue;
        }
        let value = value.trim().to_string();
        if out.iter().all(|(k, _)| *k != name) {
            out.push((name, value));
        }
    }
    out
}

/// Convenience for recording tests: fetches one URL and writes its fixture.
pub fn record(dir: &Path, name: &str, url: &str) -> Result<Recorded> {
    let rec = get(url)?;
    save(dir, name, url, &rec)?;
    Ok(rec)
}
