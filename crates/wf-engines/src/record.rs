//! Shared fixture-recording helper (dev tool, never runs in CI).
//!
//! Recording is opt-in: the `#[ignore]`d `record_fixtures` tests call into this
//! module only when `WFP_RECORD=1`. Each capture shells out to `curl` — the one
//! place a test may touch the network — with the exact headers the engine
//! sends, and saves through [`wf_engine::testing::write_fixture`] as a
//! `(meta.json, body[.zst])` pair.
//!
//! Online etiquette is enforced by [`Recorder`]: anonymous GET only, at most
//! eight requests per host, at least two seconds apart, hard stop on 403/429.
//!
//! Included by the engine test crates with `#[path = "../src/record.rs"]`, so
//! it needs no `lib.rs` declaration.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use wf_core::{Error, Result};
use wf_engine::testing::write_fixture;

/// A directory of recorded fixtures grows under `crates/wf-engines/fixtures/`.
const RECORD_DIR: &str = "fixtures";
/// Bodies larger than this are stored zstd-compressed.
const COMPRESS_OVER: usize = 64 * 1024;
/// Minimum spacing between two requests to the same etiquette budget.
const MIN_GAP: Duration = Duration::from_secs(2);
/// Maximum requests per host per recording session.
const MAX_REQUESTS: usize = 8;

/// `true` when recording was requested (`WFP_RECORD=1`).
#[must_use]
pub fn enabled() -> bool {
    std::env::var("WFP_RECORD").is_ok_and(|v| v == "1")
}

/// The fixtures directory for one engine (e.g. `<crate>/fixtures/mangadex`).
#[must_use]
pub fn dir(engine: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(RECORD_DIR)
        .join(engine)
}

/// One captured HTTP response, ready to be saved as a fixture.
pub struct Capture {
    /// The recorded URL.
    pub url: String,
    /// HTTP status.
    pub status: u16,
    /// Response headers (hop-by-hop and content-encoding headers removed,
    /// since the stored body is already decompressed).
    pub headers: Vec<(String, String)>,
    /// Response body, decompressed.
    pub body: Vec<u8>,
}

impl Capture {
    /// Saves the capture as `<dir>/<name>.meta.json` plus its body,
    /// compressing bodies over 64 KiB.
    pub fn save(&self, dir: &Path, name: &str) -> Result<PathBuf> {
        let headers: Vec<(&str, &str)> = self
            .headers
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        write_fixture(
            dir,
            name,
            &self.url,
            self.status,
            &headers,
            &self.body,
            self.body.len() > COMPRESS_OVER,
        )
    }
}

/// GETs `url` with `curl`, sending the given headers (User-Agent included).
pub fn get(url: &str, headers: &[(&str, &str)]) -> Result<Capture> {
    let tmp = std::env::temp_dir().join(format!(
        "wfp-record-{}-{}",
        std::process::id(),
        wf_engine::client::body_hash(url.as_bytes())
            .get(..12)
            .unwrap_or("0")
    ));
    let hdr_path = tmp.with_extension("hdr");
    let body_path = tmp.with_extension("body");
    let _ = std::fs::create_dir_all(tmp.parent().unwrap_or(Path::new(".")));

    let mut cmd = Command::new("curl");
    cmd.args([
        "--silent",
        "--show-error",
        "--compressed",
        "--location",
        "--max-time",
        "60",
    ])
    .arg("--dump-header")
    .arg(&hdr_path)
    .arg("--output")
    .arg(&body_path)
    .args(["--write-out", "%{http_code}"])
    .arg(url);
    for (k, v) in headers {
        cmd.arg("-H").arg(format!("{k}: {v}"));
    }

    let out = cmd
        .output()
        .map_err(|e| Error::Network(format!("curl: {e}")))?;
    if !out.status.success() {
        let _ = std::fs::remove_file(&hdr_path);
        let _ = std::fs::remove_file(&body_path);
        return Err(Error::Network(format!(
            "curl failed for {url}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    let body = std::fs::read(&body_path)
        .map_err(|e| Error::Io(format!("{}: {e}", body_path.display())))?;
    let hdr_text = std::fs::read_to_string(&hdr_path)
        .map_err(|e| Error::Io(format!("{}: {e}", hdr_path.display())))?;
    let _ = std::fs::remove_file(&hdr_path);
    let _ = std::fs::remove_file(&body_path);

    let status = String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse::<u16>()
        .ok()
        .or_else(|| status_from_headers(&hdr_text))
        .ok_or_else(|| Error::Parse(format!("no status line for {url}")))?;

    Ok(Capture {
        url: url.to_string(),
        status,
        headers: parse_headers(&hdr_text),
        body,
    })
}

/// The status from the last `HTTP/...` line of a curl header dump (curl writes
/// one block per redirect hop; the last one is the final response).
fn status_from_headers(text: &str) -> Option<u16> {
    text.lines().rev().find_map(|l| {
        let l = l.trim();
        let rest = l.strip_prefix("HTTP/")?;
        rest.split_once(' ')?.1.trim().parse::<u16>().ok()
    })
}

/// Parses a curl header dump into `(name, value)` pairs, unfolding
/// continuations and dropping hop-by-hop headers (the stored body is
/// decompressed, so a stored `content-encoding` would lie to the loader).
fn parse_headers(text: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for line in text.lines() {
        let line = line.trim_end();
        if line.is_empty() {
            continue;
        }
        if line.starts_with("HTTP/") {
            out.clear(); // only keep the final response's headers
            continue;
        }
        if line.starts_with([' ', '\t']) {
            if let Some((_, v)) = out.last_mut() {
                v.push(' ');
                v.push_str(line.trim());
            }
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            let k = k.trim();
            let lower = k.to_ascii_lowercase();
            if matches!(
                lower.as_str(),
                "content-encoding"
                    | "content-length"
                    | "transfer-encoding"
                    | "connection"
                    | "keep-alive"
            ) {
                continue;
            }
            out.push((k.to_string(), v.trim().to_string()));
        }
    }
    out
}

/// Enforces the recording etiquette: bounded request count, spacing, and a
/// hard stop when a host answers 403 or 429.
#[derive(Default)]
pub struct Recorder {
    last_request: Option<Instant>,
    requests: usize,
    stopped: Option<String>,
}

impl Recorder {
    /// A fresh recorder.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Why recording stopped early, when it did.
    #[must_use]
    pub fn stopped(&self) -> Option<&str> {
        self.stopped.as_deref()
    }

    /// GETs `url` politely, aborting the session on 403/429 or once the
    /// per-host budget is spent.
    pub fn fetch(&mut self, url: &str, headers: &[(&str, &str)]) -> Result<Capture> {
        if self.stopped.is_some() {
            return Err(Error::Cancelled);
        }
        if self.requests >= MAX_REQUESTS {
            self.stopped = Some("request budget spent".to_string());
            return Err(Error::Cancelled);
        }
        if let Some(last) = self.last_request {
            let gap = last.elapsed();
            if gap < MIN_GAP {
                std::thread::sleep(MIN_GAP.checked_sub(gap).unwrap());
            }
        }
        self.requests += 1;
        self.last_request = Some(Instant::now());
        let capture = get(url, headers)?;
        if capture.status == 403 || capture.status == 429 {
            self.stopped = Some(format!("{} answered {}", host_of(url), capture.status));
            return Err(Error::RateLimited { retry_after: None });
        }
        Ok(capture)
    }
}

fn host_of(url: &str) -> &str {
    url.strip_prefix("https://")
        .unwrap_or(url)
        .split('/')
        .next()
        .unwrap_or(url)
}
