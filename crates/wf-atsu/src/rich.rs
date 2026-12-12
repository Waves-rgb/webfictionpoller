//! **Unofficial** rich path: the atsu.moe internal RPC with a browser session
//! cookie.
//!
//! The user pastes their session cookie (the raw `Cookie` header value; the
//! cookie name is not part of any public contract, report 04 §3.1). That
//! unlocks, over the *unversioned* internal RPC:
//!
//! - `GET /api/manga/allChapters?mangaId=` — every chapter row carries the
//!   user's stored progress object (`page`, `pages`, `frac`, `ts`, `strip`,
//!   `nextChapterId`), the full per-chapter read set the official API only
//!   summarises as "last chapter read" (report 04 §4);
//! - ratings via `GET /api/user/bookmarksPage` rows (`rating`,
//!   `bookmarkStatus`, `updatedAt`) — best-effort parse, the envelope is not
//!   a documented contract;
//! - optional write-back through `POST /api/read/syncProgress`, only when the
//!   user enabled it (batch upsert rows, report 04 §2.3/§4).
//!
//! Everything here is unofficial: the RPC can change at any deploy. The
//! [`crate::churn`] watch exists exactly for that.

use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use url::Url;
use wf_core::time::Timestamp;
use wf_core::{Error, Result};

use crate::client::{HttpCore, RemoteIdentity, WireTime};
use crate::config::AtsuConfig;

/// Marker carried on every rich-path type and report field.
pub const UNOFFICIAL: &str = "unofficial";

/// One chapter row of `GET /api/manga/allChapters?mangaId=`, including the
/// user's stored progress when the session cookie grants it (`null` for
/// anonymous sessions — see the recorded fixture).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RichChapterRow {
    /// Chapter id (the unique key; `index`/`number` repeat across sources).
    #[serde(default)]
    pub id: String,
    /// Scanlation-variant id (`scanlationMangaId`).
    #[serde(default, rename = "scanlationMangaId")]
    pub scanlation_manga_id: Option<String>,
    /// Chapter title.
    #[serde(default)]
    pub title: Option<String>,
    /// Chapter number.
    #[serde(default)]
    pub number: Option<f64>,
    /// Creation time (epoch ms).
    #[serde(default, rename = "createdAt")]
    pub created_at: Option<WireTime>,
    /// Position within the series, 0-based.
    #[serde(default)]
    pub index: Option<u32>,
    /// Page count of the chapter.
    #[serde(default, rename = "pageCount")]
    pub page_count: Option<u32>,
    /// The session user's stored progress row, when one exists.
    #[serde(default)]
    pub progress: Option<RichProgress>,
}

/// The per-chapter reading position (report 04 §4). Position is
/// `(page, frac)` only — there is no per-pixel position.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RichProgress {
    /// 0-based page index the reader is on (`0` for novels).
    #[serde(default)]
    pub page: i64,
    /// Total pages of the chapter (`1` for novels).
    #[serde(default)]
    pub pages: i64,
    /// Scroll fraction within the current page/strip (0..1).
    #[serde(default)]
    pub frac: f64,
    /// Epoch-ms last-read timestamp.
    #[serde(default)]
    pub ts: Option<WireTime>,
    /// Long-strip mode (novels and `forceStrip` series).
    #[serde(default)]
    pub strip: bool,
    /// Where the reader would go next, when recorded.
    #[serde(default, rename = "nextChapterId")]
    pub next_chapter_id: Option<String>,
}

impl RichProgress {
    /// The chapter progress as the local model stores it: 0..1 over the whole
    /// chapter, `(page + frac) / pages`.
    #[must_use]
    pub fn local_fraction(&self) -> f64 {
        if self.pages <= 0 {
            return self.frac.clamp(0.0, 1.0);
        }
        let pages = pages_f64(self.pages);
        let page = f64::from(u32::try_from(self.page.clamp(0, self.pages - 1)).unwrap_or(0));
        ((page + self.frac) / pages).clamp(0.0, 1.0)
    }

    /// `true` when this row marks the chapter as read (last page, full
    /// fraction — the site's own completion rule).
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.local_fraction() >= 0.999
            || (self.pages > 0 && self.page >= self.pages - 1 && self.frac >= 0.999)
    }
}

/// `pages` as f64, clamped into the representable range (page counts are
/// small; the clamp only guards corrupt rows).
pub(crate) fn pages_f64(pages: i64) -> f64 {
    let clamped = pages.clamp(1, 1_000_000);
    f64::from(u32::try_from(clamped).unwrap_or(1))
}

/// One row of `GET /api/user/bookmarksPage` (unofficial): the fields the
/// site's own library view reads from a row. There is no status-change time
/// on this path either; `updated_at` is when the series was bookmarked
/// (`bookmarkedAt`), falling back to the row's `updatedAt`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RichBookmark {
    /// Series id (the row id is the manga id).
    pub series_id: String,
    /// Series title, when the row carries it.
    pub title: Option<String>,
    /// Rating (the site's scale; absent means unrated).
    pub rating: Option<f64>,
    /// Remote bookmark status spelling.
    pub bookmark_status: Option<String>,
    /// When the series was bookmarked, when the row says.
    pub updated_at: Option<Timestamp>,
}

/// A progress row for the unofficial write-back
/// (`POST /api/read/syncProgress`, report 04 §2.3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProgressWriteRow {
    /// Scanlation-variant id (`mangaScanlationId`).
    pub manga_scanlation_id: String,
    /// Series id.
    pub manga_id: String,
    /// Chapter id.
    pub chapter_id: String,
    /// 0-based page index.
    pub page: i64,
    /// Total pages.
    pub pages: i64,
    /// Scroll fraction within the page.
    pub frac: f64,
    /// Epoch-ms timestamp of the read.
    pub ts: i64,
    /// Long-strip mode.
    pub strip: bool,
}

/// **Unofficial** client for the internal RPC, authenticated with the user's
/// pasted session cookie. Shares the HTTP core and rate budget with the
/// official client.
#[derive(Clone)]
pub struct RichClient {
    core: HttpCore,
    site_base: Url,
    cookie: SecretString,
}

impl std::fmt::Debug for RichClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RichClient")
            .field("site_base", &self.site_base.as_str())
            .field("cookie", &"[REDACTED]")
            .finish_non_exhaustive()
    }
}

impl RichClient {
    /// Builds the client. The cookie is sent verbatim as the `Cookie` header.
    ///
    /// # Errors
    /// [`Error::InvalidInput`] when the cookie is empty.
    pub fn new(core: HttpCore, config: &AtsuConfig, cookie: SecretString) -> Result<Self> {
        if cookie.expose_secret().trim().is_empty() {
            return Err(Error::invalid(
                "the atsu.moe session cookie is empty; paste the browser cookie header value",
            ));
        }
        Ok(Self {
            site_base: config.base_url.clone(),
            core,
            cookie,
        })
    }

    /// `GET /api/manga/allChapters?mangaId=` — every chapter row of every
    /// scanlation source, with the session user's progress.
    ///
    /// # Errors
    /// Rate limit / auth / status errors as documented on [`HttpCore::send`];
    /// 401/403 map to [`Error::Unauthenticated`] (an expired session cookie).
    pub async fn all_chapters(&self, manga_id: &str) -> Result<Vec<RichChapterRow>> {
        let url = join_with_query(
            &self.site_base,
            "api/manga/allChapters",
            &[("mangaId", manga_id.to_string())],
        )?;
        let value = self.get(&url).await?;
        let rows: AllChaptersResponse = serde_json::from_value(value)
            .map_err(|e| Error::parse(format!("atsu.moe /api/manga/allChapters: {e}")))?;
        Ok(rows.chapters)
    }

    /// The anonymous identity block (same payload as the official client
    /// uses); kept here so the rich path can link without a token.
    ///
    /// # Errors
    /// As [`RichClient::all_chapters`].
    pub async fn manga_identity(&self, manga_id: &str) -> Result<Option<RemoteIdentity>> {
        let url = join_with_query(
            &self.site_base,
            "api/manga/page",
            &[("id", manga_id.to_string())],
        )?;
        let value = match self.get(&url).await {
            Ok(value) => value,
            Err(Error::NotFound(_)) => return Ok(None),
            Err(e) => return Err(e),
        };
        let envelope: MangaPageEnvelope = serde_json::from_value(value)
            .map_err(|e| Error::parse(format!("atsu.moe /api/manga/page: {e}")))?;
        Ok(envelope.manga_page)
    }

    /// `GET /api/user/bookmarksPage` — the whole library with ratings
    /// (**unofficial**). The site's own library view calls it with no page
    /// parameter and reads `bookmarks`, passing `includeAdult=1` when the
    /// owner chose to see adult titles; this does the same, and the parse
    /// also accepts `items` and `data` envelopes in case the route moves.
    ///
    /// # Errors
    /// As [`RichClient::all_chapters`].
    pub async fn bookmarks(&self) -> Result<Vec<RichBookmark>> {
        let url = join_with_query(
            &self.site_base,
            "api/user/bookmarksPage",
            &[("includeAdult", "1".to_string())],
        )?;
        let value = self.get(&url).await?;
        Ok(parse_bookmarks(&value))
    }

    /// `POST /api/read/syncProgress` — the **unofficial** write-back. Only
    /// call this when the user enabled it (`AtsuConfig::write_back`).
    ///
    /// # Errors
    /// Rate limit / auth / status errors; a rejected batch maps to
    /// [`Error::Status`].
    pub async fn write_progress(&self, rows: &[ProgressWriteRow]) -> Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let url = crate::client::join(&self.site_base, "api/read/syncProgress")?;
        let progress: Vec<serde_json::Value> = rows
            .iter()
            .map(|row| {
                serde_json::json!({
                    "mangaScanlationId": row.manga_scanlation_id,
                    "mangaId": row.manga_id,
                    "chapterId": row.chapter_id,
                    "page": row.page,
                    "frac": row.frac,
                    "pages": row.pages,
                    "ts": row.ts,
                    "strip": row.strip,
                })
            })
            .collect();
        let body = serde_json::json!({ "progress": progress });
        let headers = [(reqwest::header::COOKIE, self.cookie_header())];
        let (status, _) = self.core.send_post_json(&url, &headers, &body).await?;
        if status.as_u16() == 401 || status.as_u16() == 403 {
            return Err(Error::Unauthenticated(
                "the atsu.moe session cookie was rejected for the progress write-back".to_string(),
            ));
        }
        if !status.is_success() {
            return Err(Error::Status {
                status: status.as_u16(),
                url: url.to_string(),
            });
        }
        tracing::debug!(count = rows.len(), "atsu progress write-back accepted");
        Ok(())
    }

    /// GET with the session cookie.
    async fn get(&self, url: &Url) -> Result<serde_json::Value> {
        let headers = [(reqwest::header::COOKIE, self.cookie_header())];
        let (status, body) = self
            .core
            .send(reqwest::Method::GET, url, &headers, None)
            .await?;
        match status.as_u16() {
            401 | 403 => Err(Error::Unauthenticated(format!(
                "the atsu.moe session cookie was rejected for {url}"
            ))),
            _ => finish(status, &body, url),
        }
    }

    fn cookie_header(&self) -> String {
        self.cookie.expose_secret().to_string()
    }
}

/// The `chapters` array of the internal `allChapters` payload.
#[derive(Deserialize, Default)]
struct AllChaptersResponse {
    #[serde(default)]
    chapters: Vec<RichChapterRow>,
}

/// The `mangaPage` object of the internal manga-page payload.
#[derive(Deserialize, Default)]
struct MangaPageEnvelope {
    #[serde(default, rename = "mangaPage")]
    manga_page: Option<RemoteIdentity>,
}

/// Shared status-to-JSON mapping for the rich path.
fn finish(status: reqwest::StatusCode, body: &str, url: &Url) -> Result<serde_json::Value> {
    if !status.is_success() {
        if status.as_u16() == 404 {
            return Err(Error::NotFound(url.to_string()));
        }
        return Err(Error::Status {
            status: status.as_u16(),
            url: url.to_string(),
        });
    }
    serde_json::from_str(body.trim())
        .map_err(|e| Error::parse(format!("atsu.moe response from {url} is not JSON: {e}")))
}

/// Best-effort bookmark row extraction from the undocumented envelope.
fn parse_bookmarks(value: &serde_json::Value) -> Vec<RichBookmark> {
    let rows = ["items", "data", "bookmarks"]
        .iter()
        .find_map(|key| value.get(*key).and_then(serde_json::Value::as_array))
        .cloned()
        .unwrap_or_default();
    rows.iter()
        .filter_map(|row| {
            let series_id = row
                .get("mangaId")
                .or_else(|| row.get("manga").and_then(|m| m.get("id")))
                .or_else(|| row.get("id"))
                .and_then(serde_json::Value::as_str)
                .map(ToString::to_string)?;
            let title = row
                .get("manga")
                .and_then(|m| m.get("title"))
                .and_then(serde_json::Value::as_str)
                .map(ToString::to_string);
            let rating = row
                .get("rating")
                .and_then(serde_json::Value::as_f64)
                .filter(|r| *r >= 0.0);
            let bookmark_status = row
                .get("bookmarkStatus")
                .or_else(|| row.get("status"))
                .and_then(serde_json::Value::as_str)
                .map(ToString::to_string);
            let updated_at = ["bookmarkedAt", "updatedAt"]
                .iter()
                .find_map(|key| row.get(key))
                .and_then(|value| serde_json::from_value::<WireTime>(value.clone()).ok())
                .map(|time| time.0);
            Some(RichBookmark {
                series_id,
                title,
                rating,
                bookmark_status,
                updated_at,
            })
        })
        .collect()
}

/// Joins a path under the site base and appends query pairs (keeping the
/// base's path prefix; `Url::join` with a relative path would replace the
/// last segment).
fn join_with_query(base: &Url, path: &str, params: &[(&str, String)]) -> Result<Url> {
    let trimmed = base.as_str().trim_end_matches('/');
    let mut url = Url::parse(&format!("{trimmed}/{path}"))
        .map_err(|e| Error::invalid(format!("bad atsu.moe URL: {e}")))?;
    {
        let mut q = url.query_pairs_mut();
        for (k, v) in params {
            q.append_pair(k, v);
        }
    }
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_fraction_maps_page_frac() {
        let p = RichProgress {
            page: 10,
            pages: 24,
            frac: 0.5,
            ts: None,
            strip: false,
            next_chapter_id: None,
        };
        let frac = p.local_fraction();
        assert!((frac - (10.5 / 24.0)).abs() < 1e-9, "{frac}");
        assert!(!p.is_complete());
        let done = RichProgress {
            page: 23,
            pages: 24,
            frac: 1.0,
            ts: None,
            strip: false,
            next_chapter_id: None,
        };
        assert!(done.is_complete());
        let novel = RichProgress {
            page: 0,
            pages: 1,
            frac: 0.42,
            ts: None,
            strip: true,
            next_chapter_id: None,
        };
        assert!((novel.local_fraction() - 0.42).abs() < 1e-9);
    }

    #[test]
    fn chapter_rows_parse_recorded_shape() {
        // Shape taken from crates/wf-engines/fixtures/atsu/all_chapters.body.
        let body = serde_json::json!({
            "chapters": [
                {
                    "id": "06pJXe",
                    "scanlationMangaId": "cmrsjj6s100002eqvm319u8nr",
                    "title": "Chapter 100",
                    "number": 100,
                    "createdAt": 1_794_666_326_770_u64,
                    "index": 132,
                    "pageCount": 24,
                    "progress": null
                }
            ]
        });
        let rows: Vec<RichChapterRow> = serde_json::from_value(body["chapters"].clone()).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "06pJXe");
        assert!(rows[0].progress.is_none());
    }

    #[test]
    fn chapter_rows_parse_progress_objects() {
        let body = serde_json::json!({
            "chapters": [
                {
                    "id": "06pJXe",
                    "scanlationMangaId": "scan-1",
                    "title": "Chapter 100",
                    "number": 100,
                    "createdAt": 1_794_666_326_770_u64,
                    "index": 132,
                    "pageCount": 24,
                    "progress": {
                        "page": 23, "pages": 24, "frac": 1.0, "ts": 1_794_666_326_000_i64,
                        "strip": false, "nextChapterId": "prIIkU"
                    }
                }
            ]
        });
        let rows: Vec<RichChapterRow> = serde_json::from_value(body["chapters"].clone()).unwrap();
        let p = rows[0].progress.clone().unwrap();
        assert_eq!(p.page, 23);
        assert_eq!(p.pages, 24);
        assert!(p.is_complete());
        assert_eq!(
            p.ts.map(|t| t.0),
            Some(Timestamp::from_millis(1_794_666_326_000))
        );
        assert_eq!(p.next_chapter_id.as_deref(), Some("prIIkU"));
    }

    #[test]
    fn bookmarks_parse_best_effort_envelopes() {
        let items = serde_json::json!({
            "items": [
                {"mangaId": "2VgNt", "rating": 9, "bookmarkStatus": "Reading",
                 "bookmarkedAt": "2026-12-01T10:00:00Z", "manga": {"title": "Witch Hat Atelier"}},
                {"id": "abc", "rating": -1, "updatedAt": "2026-12-02T10:00:00Z"}
            ]
        });
        let rows = parse_bookmarks(&items);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].series_id, "2VgNt");
        assert_eq!(rows[0].rating, Some(9.0));
        assert_eq!(rows[0].title.as_deref(), Some("Witch Hat Atelier"));
        assert_eq!(
            rows[0].updated_at,
            Timestamp::parse_rfc3339("2026-12-01T10:00:00Z").ok()
        );
        assert!(rows[1].rating.is_none());
        assert_eq!(rows[1].series_id, "abc");
        assert!(rows[1].updated_at.is_some(), "updatedAt is the fallback");
    }
}
