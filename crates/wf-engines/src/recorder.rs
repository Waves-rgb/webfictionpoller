//! Shared fixture recorder — a dev tool, never run in CI.
//!
//! Each engine module includes this file with
//! `#[cfg(test)] #[path = "recorder.rs"] mod record;` and exposes `#[ignore]`d
//! tests that require both `WFP_RECORD=1` and an explicit `--ignored` run.
//! It shells out to `curl` with exactly the headers the engine sends and
//! stores the response through [`wf_engine::testing::write_fixture`], so the
//! committed fixtures are byte-for-byte what a real poll would have seen.
//!
//! Etiquette baked in here: anonymous GET only, a configurable delay between
//! requests (callers pass ≥ 2 s; AO3 passes ≥ 5 s), and [`Recorder::record`]
//! reports 403/429 via [`Recorded::refused`] so the caller can stop at once.

// Each engine module compiles its own copy of this file and uses a different
// subset of it.
#![allow(dead_code)]

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use wf_core::{Error, Result};
use wf_engine::testing::write_fixture;

/// Desktop Chrome user-agent. The one constant the legacy Go engines shared
/// for Royal Road and FanFiction.net; both sites pass Cloudflare with it.
pub const CHROME_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

/// The AO3 courtesy identity (kept from the Go engine).
pub const AO3_UA: &str = "WebfictionPoller/1.0 (bots@archiveofourown.org)";

/// A recorded response, before it is handed to [`write_fixture`].
pub struct Recorded {
    /// HTTP status of the final response.
    pub status: u16,
    /// `Last-Modified` of the final response, if offered.
    pub last_modified: Option<String>,
    /// `ETag` of the final response, if offered.
    pub etag: Option<String>,
    /// Body size in bytes.
    pub body_len: usize,
    /// The raw body (useful for follow-up requests derived from the response,
    /// such as a chapter id taken from a recorded feed).
    pub body: Vec<u8>,
}

impl Recorded {
    /// `true` when the site refused us and the session must stop (etiquette).
    #[must_use]
    pub fn refused(&self) -> bool {
        self.status == 403 || self.status == 429
    }
}

/// Verifies that recording is explicitly enabled. Call first in every
/// recording test; return early (skip) when it is not.
///
/// # Errors
/// When `WFP_RECORD` is not set to `1`.
pub fn require_env() -> Result<()> {
    if std::env::var("WFP_RECORD").as_deref() == Ok("1") {
        return Ok(());
    }
    Err(Error::InvalidInput(
        "recording is opt-in: set WFP_RECORD=1 and run with --ignored".into(),
    ))
}

/// A curl-driven recorder for one site session.
pub struct Recorder {
    dir: PathBuf,
    user_agent: String,
    delay: Duration,
}

impl Recorder {
    /// Records into `dir` (usually `fixtures/<engine>`), identifying as
    /// `user_agent`, waiting `delay` between requests.
    #[must_use]
    pub fn new(dir: impl Into<PathBuf>, user_agent: &str, delay: Duration) -> Self {
        Self {
            dir: dir.into(),
            user_agent: user_agent.to_string(),
            delay,
        }
    }

    /// GETs `url` (following redirects) and saves it as `<name>.meta.json` +
    /// `<name>.body[.zst]`. Large bodies (> 64 KiB) are zstd-compressed.
    ///
    /// # Errors
    /// When curl fails, the response cannot be parsed, or the fixture cannot
    /// be written. A 403/429 is still written (it documents the refusal) and
    /// flagged through [`Recorded::refused`] so the caller stops.
    pub fn record(
        &self,
        name: &str,
        url: &str,
        extra_headers: &[(&str, &str)],
    ) -> Result<Recorded> {
        let body_path = temp_path(name, "body");
        let hdr_path = temp_path(name, "hdrs");

        let mut cmd = Command::new("curl");
        cmd.arg("-sS")
            .arg("-L")
            .arg("--compressed")
            .arg("-4") // some origins (AO3) black-hole IPv6; the engines prefer v4
            .arg("-m")
            .arg("60")
            .arg("-A")
            .arg(&self.user_agent)
            .arg("-o")
            .arg(&body_path)
            .arg("-D")
            .arg(&hdr_path)
            .arg("-w")
            .arg("%{http_code}")
            .arg(url);
        for (k, v) in extra_headers {
            cmd.arg("-H").arg(format!("{k}: {v}"));
        }
        let out = cmd.output().map_err(|e| Error::Io(format!("curl: {e}")))?;
        let status: u16 = String::from_utf8_lossy(&out.stdout)
            .trim()
            .parse()
            .map_err(|_| Error::Io(format!("curl did not report a status for {url}")))?;
        if !out.status.success() && status == 0 {
            return Err(Error::Io(format!(
                "curl failed for {url}: {}",
                String::from_utf8_lossy(&out.stderr)
            )));
        }

        let mut body = Vec::new();
        if body_path.exists() {
            std::fs::File::open(&body_path)
                .and_then(|mut f| f.read_to_end(&mut body))
                .map_err(|e| Error::Io(format!("{}: {e}", body_path.display())))?;
        } else if status != 304 {
            return Err(Error::Io(format!("curl wrote no body for {url}")));
        }
        let (last_modified, etag, headers) = parse_headers(&hdr_path, status)?;

        let header_pairs: Vec<(&str, &str)> = headers
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        write_fixture(
            &self.dir,
            name,
            url,
            status,
            &header_pairs,
            &body,
            body.len() > 64 * 1024,
        )?;
        let _ = std::fs::remove_file(&body_path);
        let _ = std::fs::remove_file(&hdr_path);

        // Politeness: space out every request, including the last one before
        // the next engine's session starts.
        std::thread::sleep(self.delay);
        Ok(Recorded {
            status,
            last_modified,
            etag,
            body_len: body.len(),
            body,
        })
    }
}

fn temp_path(name: &str, suffix: &str) -> PathBuf {
    std::env::temp_dir().join(format!("wfp-record-{}-{name}.{suffix}", std::process::id()))
}

/// Lowercased response headers, in file order.
type HeaderList = Vec<(String, String)>;

/// Extracts the final response's headers. With `-L`, curl concatenates every
/// hop's headers; the last block belongs to the final response.
fn parse_headers(
    hdr_path: &Path,
    status: u16,
) -> Result<(Option<String>, Option<String>, HeaderList)> {
    let text = std::fs::read_to_string(hdr_path)
        .map_err(|e| Error::Io(format!("{}: {e}", hdr_path.display())))?;
    let mut blocks: Vec<HeaderList> = vec![Vec::new()];
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        if line.starts_with("HTTP/") {
            blocks.push(Vec::new());
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            blocks
                .last_mut()
                .ok_or_else(|| Error::Parse("no header block".into()))?
                .push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
        }
    }
    let final_block: HeaderList = blocks
        .pop()
        .filter(|b| !b.is_empty())
        .or_else(|| blocks.pop())
        .unwrap_or_default();
    let lookup = |k: &str| {
        final_block
            .iter()
            .find(|(name, _)| name == k)
            .map(|(_, v)| v.clone())
    };
    let last_modified = lookup("last-modified");
    let etag = lookup("etag");
    let pairs: HeaderList = final_block
        .into_iter()
        .filter(|(k, _)| !matches!(k.as_str(), "set-cookie"))
        .collect();
    if status == 304 && pairs.is_empty() {
        return Ok((
            last_modified,
            etag,
            vec![("content-type".into(), String::new())],
        ));
    }
    Ok((last_modified, etag, pairs))
}
