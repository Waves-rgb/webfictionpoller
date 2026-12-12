//! The Archive of Our Own engine (`ao3`).
//!
//! Protocol (verified live 2026-12-11, `docs/breakdown/05` §5): AO3 is
//! Cloudflare-fronted, slow (5–8 s), 429-prone and its IPv6 black-holes, so the
//! engine identifies itself with the courtesy bot UA, forces IPv4, and lets the
//! pipeline keep ≥ 5 s spacing with one request in flight (~0.2 rps). A 429
//! maps to [`wf_core::Error::RateLimited`] and is never retried in here.
//!
//! - **Poll / full list**: `GET /works/{id}?view_adult=true` — the chapter
//!   count stat (`dd.chapters`) plus the chapter index (`#chapter_index`,
//!   `div#chapter-index`, falling back to `/works/{id}/navigate`) is the change
//!   signal, exactly as the legacy Go engine did. Series pages
//!   (`/series/{id}`) list `li.work.blurb` entries with an
//!   `<!-- updated_at=… -->` comment as the change signal.
//! - **Content**: `GET /works/{id}/chapters/{cid}?view_adult=true` →
//!   `#chapters div.userstuff`.
//! - **Search**: `/works/search?work_search[query]=…` (429-prone; treat as a
//!   slow path).
//! - Chapter keys are the chapter ids (single-chapter works: the work id).

use std::sync::Arc;
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use scraper::{ElementRef, Html, Selector};
use url::Url;
use wf_core::fetch::{Accept, IpPreference, RouteClass};
use wf_core::ids::{ProviderId, providers};
use wf_core::kinds::{Kind, PublishStatus};
use wf_core::time::Timestamp;
use wf_core::{Error, Result};
use wf_engine::{
    Cadence, Capabilities, ChapterBody, ChapterList, ChapterRef, ContentState, Ctx, Descriptor,
    Engine, Fetched, HtmlFragment, ListMode, ListState, RateSpec, SearchHit, SearchQuery,
    SeriesInfo, SourceRef, Window,
};

/// The courtesy identity kept from the Go engine — a policy promise to AO3.
const BOT_UA: &str = "WebfictionPoller/1.0 (bots@archiveofourown.org)";

/// Builds a lazily-parsed static selector.
macro_rules! selector {
    ($sel:literal) => {
        LazyLock::new(|| {
            #[allow(clippy::expect_used)] // static selector strings, validated in review
            Selector::parse($sel).expect("static selector is valid")
        })
    };
}

/// Hosts this engine answers for.
const HOSTS: [&str; 2] = ["archiveofourown.org", "www.archiveofourown.org"];

/// `<!-- updated_at=UNIX -->` inside a series blurb header.
static UPDATED_AT: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // static pattern, validated in review
    Regex::new(r"<!--\s*updated_at=(\d+)\s*-->").expect("static regex is valid")
});

/// Work title on the work page.
static SEL_WORK_TITLE: LazyLock<Selector> = selector!("h2.title.heading");
/// Author link.
static SEL_AUTHOR: LazyLock<Selector> = selector!("a[rel='author']");
/// Summary blockquote.
static SEL_SUMMARY: LazyLock<Selector> = selector!("div.summary.module blockquote.userstuff");
/// Cover image.
static SEL_OG_IMAGE: LazyLock<Selector> = selector!("meta[property='og:image']");
/// Chapter-count stat.
static SEL_CHAPTERS_STAT: LazyLock<Selector> = selector!("dd.chapters");
/// Completion status stat.
static SEL_STATUS_STAT: LazyLock<Selector> = selector!("dd.status");
/// Chapter dropdown (multi-chapter works).
static SEL_SELECTED_ID: LazyLock<Selector> = selector!("select#selected_id option");
/// Chapter index anchors (both spellings the Go engine knew).
static SEL_CHAPTER_INDEX_LINK: LazyLock<Selector> =
    selector!("ol#chapter_index li a, div#chapter-index li a");
/// Navigate page chapter list.
static SEL_NAVIGATE_LINK: LazyLock<Selector> = selector!("ol.chapter.index a, ol.index a");
/// Series / search result blurbs.
static SEL_BLURB: LazyLock<Selector> = selector!("li.work.blurb, .search-blurb-result");
/// Blurb header links (first one is the work link).
static SEL_BLURB_TITLE: LazyLock<Selector> = selector!("h4.heading a");
/// Blurb date line.
static SEL_BLURB_DATE: LazyLock<Selector> = selector!("p.datetime");
/// Blurb header module (holds the `updated_at` comment).
static SEL_BLURB_HEADER: LazyLock<Selector> = selector!("div.header.module");
/// Chapter body container.
static SEL_BODY: LazyLock<Selector> = selector!("#chapters div.userstuff");
/// Chapter body fallback.
static SEL_BODY_ANY: LazyLock<Selector> = selector!("div.userstuff");
/// Chapter title, preferred.
static SEL_CHAPTER_TITLE: LazyLock<Selector> = selector!(".chapter-title a");
/// Chapter title fallback.
static SEL_CHAPTER_TITLE_2: LazyLock<Selector> = selector!(".chapter-title");
/// Chapter title in the current markup (`div.chapter.preface h3.title`).
static SEL_CHAPTER_TITLE_3: LazyLock<Selector> = selector!(".chapter.preface .title");
/// Work title in the preface (last resort).
static SEL_PREFACE_TITLE: LazyLock<Selector> = selector!(".preface .title");
/// Search blurb tags.
static SEL_BLURB_TAG: LazyLock<Selector> = selector!(".tags .tag, .freeforms .tag, .warnings .tag");

/// The Archive of Our Own engine. Cheap to clone; holds no per-call state.
pub struct Ao3Engine {
    desc: Descriptor,
}

impl Ao3Engine {
    /// Builds the engine with its descriptor: IPv4 only, one request in
    /// flight, ≥ 5 s spacing, ~0.2 rps, polled every 6 hours.
    #[must_use]
    pub fn new() -> Self {
        Self {
            desc: Descriptor::new(
                providers::AO3,
                "Archive of Our Own",
                "https://archiveofourown.org",
                Kind::Text,
            )
            .capabilities(Capabilities {
                list: true,
                content: true,
                pages: false,
                search: true,
                browse: false,
            })
            .rate(
                RateSpec::per_second(0.2)
                    .concurrent(1)
                    .burst(1)
                    .spacing(Duration::from_secs(5))
                    .ipv4_only(),
            )
            .cadence(Cadence::around(Duration::from_hours(6))),
        }
    }
}

impl Default for Ao3Engine {
    fn default() -> Self {
        Self::new()
    }
}

/// Constructs the engine as a trait object (`wf_engines::ao3::engine()`).
#[must_use]
pub fn engine() -> Arc<dyn Engine> {
    Arc::new(Ao3Engine::new())
}

/// The canonical work URL (`pub` for tests and the importer).
///
/// # Errors
/// When the id contains characters that cannot form a URL path segment.
pub fn work_url(work_id: &str) -> Result<Url> {
    Ok(Url::parse(&format!(
        "https://archiveofourown.org/works/{work_id}"
    ))?)
}

/// The canonical series URL.
///
/// # Errors
/// When the id contains characters that cannot form a URL path segment.
pub fn series_url(series_id: &str) -> Result<Url> {
    Ok(Url::parse(&format!(
        "https://archiveofourown.org/series/{series_id}"
    ))?)
}

/// Appends `view_adult=true` (a fresh query, since [`Engine::parse_url`]
/// canonicalises the stored URL to be query-free).
fn with_view_adult(url: &Url) -> Url {
    let mut url = url.clone();
    url.set_query(Some("view_adult=true"));
    url
}

/// Builds a listing/content/search GET with the AO3 identity and IPv4
/// preference.
fn ao3_request<'a>(cx: &'a Ctx<'a>, url: &Url) -> wf_engine::client::RequestBuilder<'a, 'a> {
    cx.get(url)
        .header("user-agent", BOT_UA)
        .ip(IpPreference::V4Only)
}

fn is_ao3_host(host: &str) -> bool {
    HOSTS.contains(&host)
}

fn host_of(url: &Url) -> Option<&str> {
    url.host_str().filter(|h| is_ao3_host(h))
}

/// The numeric id after a segment such as `works` or `series`.
fn numeric_segment<'a>(segments: &mut impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let id = segments.next()?;
    id.parse::<u64>().is_ok().then_some(id)
}

#[async_trait::async_trait]
impl Engine for Ao3Engine {
    fn descriptor(&self) -> &Descriptor {
        &self.desc
    }

    /// Accepts `/works/{id}` (including `/works/{id}/chapters/{cid}`,
    /// `/navigate`, …) and `/series/{id}`. Query junk (`view_adult`,
    /// `view_full_work`, `show_comments`) is dropped in the canonical URL.
    fn parse_url(&self, url: &Url) -> Option<SourceRef> {
        host_of(url)?;
        let mut segments = url.path_segments()?;
        match segments.next()? {
            "works" => {
                let id = numeric_segment(&mut segments)?.to_string();
                let canonical = work_url(&id).ok()?;
                Some(SourceRef::new(providers::AO3, id, canonical))
            }
            "series" => {
                let id = numeric_segment(&mut segments)?.to_string();
                let canonical = series_url(&id).ok()?;
                Some(SourceRef::new(providers::AO3, id, canonical))
            }
            _ => None,
        }
    }

    /// The chapter id: `/works/{id}/chapters/{cid}` → `{cid}`; the bare
    /// `/works/{id}` (a single-chapter work entry) → `{id}`.
    fn chapter_key(&self, url: &Url) -> Option<String> {
        host_of(url)?;
        let segments: Vec<&str> = url.path_segments()?.collect();
        if segments.first() != Some(&"works") {
            return None;
        }
        match segments.as_slice() {
            [_, _, "chapters", cid] if cid.parse::<u64>().is_ok() => Some((*cid).to_string()),
            [_, work] if work.parse::<u64>().is_ok() => Some((*work).to_string()),
            _ => None,
        }
    }

    async fn list(
        &self,
        cx: &mut Ctx<'_>,
        src: &SourceRef,
        mode: ListMode,
        prev: Option<&ListState>,
    ) -> Result<Fetched<ChapterList>> {
        let complete_already = prev.is_some_and(|p| p.complete);
        let url = with_view_adult(&src.url);
        let request = ao3_request(cx, &url).listing().accept(Accept::Html);
        let doc = match mode {
            // Full and first Auto runs must get a body.
            ListMode::Full | ListMode::Auto if !complete_already => request.send_doc().await?,
            // Tail (and Auto with a complete stored list) may take the 304.
            _ => match request.list_state(prev).send().await? {
                Fetched::Modified(doc) => doc,
                Fetched::NotModified => return Ok(Fetched::NotModified),
            },
        };

        let is_series = src
            .url
            .path_segments()
            .is_some_and(|mut s| s.next() == Some("series"));
        // `scraper::Html` is not `Sync`, so it must not live across an await:
        // everything that needs the DOM happens inside this block, before the
        // (conditional) navigate fetch.
        let (info, mut chapters, needs_navigate) = {
            let html = doc.html();
            if is_series {
                let (info, chapters) = parse_series_page(&html)?;
                (info, chapters, false)
            } else {
                let info = work_metadata(&html);
                let chapters = index_chapters(&html, src, &info.title);
                let navigate = chapters.is_empty()
                    && stat_chapter_count(&html) > 1
                    && html.select(&SEL_SELECTED_ID).next().is_some();
                (info, chapters, navigate)
            }
        };
        if needs_navigate {
            chapters = navigate_chapters(cx, src).await?;
        }
        sort_oldest_first(&mut chapters);
        let newest_key = chapters.last().map(|c| c.key.clone());
        Ok(Fetched::Modified(ChapterList {
            info,
            state: ListState {
                validators: doc.validators.clone(),
                body_hash: Some(doc.body_hash.clone()),
                newest_key,
                complete: true,
                ..ListState::default()
            },
            chapters,
            window: Window::Full,
        }))
    }

    async fn content(
        &self,
        cx: &mut Ctx<'_>,
        src: &SourceRef,
        chapter: &ChapterRef,
        prev: Option<&ContentState>,
    ) -> Result<Fetched<ChapterBody>> {
        let url = with_view_adult(chapter.url.as_ref().unwrap_or(&src.url));
        let doc = match ao3_request(cx, &url)
            .content_state(prev)
            .accept(Accept::Html)
            .send()
            .await?
        {
            Fetched::Modified(doc) => doc,
            Fetched::NotModified => return Ok(Fetched::NotModified),
        };
        let html = doc.html();
        let body = html
            .select(&SEL_BODY)
            .next()
            .or_else(|| html.select(&SEL_BODY_ANY).next())
            .ok_or_else(|| Error::UnexpectedContent {
                url: url.to_string(),
                reason: "no div.userstuff element".into(),
            })?;
        let title = html
            .select(&SEL_CHAPTER_TITLE)
            .next()
            .map(|t| t.text().collect::<String>().trim().to_string())
            .filter(|t| !t.is_empty())
            .or_else(|| {
                html.select(&SEL_CHAPTER_TITLE_2)
                    .next()
                    .map(|t| t.text().collect::<String>().trim().to_string())
            })
            .filter(|t| !t.is_empty())
            .or_else(|| {
                html.select(&SEL_CHAPTER_TITLE_3)
                    .next()
                    .map(|t| t.text().collect::<String>().trim().to_string())
            })
            .filter(|t| !t.is_empty())
            .or_else(|| {
                html.select(&SEL_PREFACE_TITLE)
                    .next()
                    .map(|t| t.text().collect::<String>().trim().to_string())
            })
            .filter(|t| !t.is_empty())
            .or_else(|| (!chapter.title.is_empty()).then(|| chapter.title.clone()));
        Ok(Fetched::Modified(ChapterBody::Text(HtmlFragment {
            html: body.inner_html(),
            base_url: Some(doc.url.clone()),
            title,
        })))
    }

    async fn search(&self, cx: &mut Ctx<'_>, query: &SearchQuery) -> Result<Vec<SearchHit>> {
        let url = Url::parse_with_params(
            "https://archiveofourown.org/works/search",
            &[
                ("commit", "Search"),
                ("page", "1"),
                ("work_search[query]", query.text.as_str()),
            ],
        )?;
        let doc = ao3_request(cx, &url)
            .route(RouteClass::Search)
            .accept(Accept::Html)
            .send_doc()
            .await?;
        Ok(parse_blurbs(&doc.html()))
    }
}

/// The leading number of the `dd.chapters` stat (`"n"` out of `"n/m"`).
fn stat_chapter_count(html: &Html) -> u32 {
    html.select(&SEL_CHAPTERS_STAT)
        .next()
        .map(|dd| dd.text().collect::<String>())
        .and_then(|t| t.split('/').next().unwrap_or("").trim().parse::<u32>().ok())
        .unwrap_or(0)
}

/// Chapters from the work page's chapter index; a work with at most one
/// chapter (or without a chapter dropdown) is a single entry pointing at the
/// work URL, mirroring the legacy Go logic.
fn index_chapters(html: &Html, src: &SourceRef, title: &str) -> Vec<ChapterRef> {
    let stat = stat_chapter_count(html);
    if stat <= 1 || html.select(&SEL_SELECTED_ID).next().is_none() {
        let mut chapter = ChapterRef::new(src.ext_id.clone(), title);
        chapter.url = Some(src.url.clone());
        return vec![chapter];
    }
    // Current markup: the chapter dropdown's options carry the chapter ids
    // (`<option value="955188">1. Chapter 1</option>`).
    let chapters: Vec<ChapterRef> = html
        .select(&SEL_SELECTED_ID)
        .filter_map(|option| chapter_from_option(option, src))
        .collect();
    if !chapters.is_empty() {
        return chapters;
    }
    // Older markup: anchors inside the chapter index lists.
    html.select(&SEL_CHAPTER_INDEX_LINK)
        .filter_map(|a| chapter_from_anchor(a, "chapters"))
        .collect()
}

/// A chapter from a `select#selected_id` option (value = chapter id).
fn chapter_from_option(option: ElementRef<'_>, src: &SourceRef) -> Option<ChapterRef> {
    let value = option.attr("value")?;
    if value.parse::<u64>().is_err() {
        return None;
    }
    let url = parse_chapter_url(&src.ext_id, value)?;
    let title = option.text().collect::<String>().trim().to_string();
    let mut chapter = ChapterRef::new(value, title);
    chapter.url = Some(url);
    chapter.number = leading_number(&chapter.title).or_else(|| chapter.key.parse::<f64>().ok());
    Some(chapter)
}

/// `/works/{workId}/chapters/{chapterId}` (`pub` for tests).
///
/// # Errors
/// When an id contains characters that cannot form a URL path segment.
pub fn chapter_url(work_id: &str, chapter_id: &str) -> Result<Url> {
    Ok(Url::parse(&format!(
        "https://archiveofourown.org/works/{work_id}/chapters/{chapter_id}"
    ))?)
}

fn parse_chapter_url(work_id: &str, chapter_id: &str) -> Option<Url> {
    chapter_url(work_id, chapter_id).ok()
}

/// `/works/{workId}/navigate`, built explicitly (a relative `join` would
/// replace the work id).
fn navigate_url(src: &SourceRef) -> Result<Url> {
    Ok(Url::parse(&format!(
        "https://archiveofourown.org{}/navigate",
        src.url.path()
    ))?)
}

/// The fallback chapter list from the `/works/{id}/navigate` index page.
async fn navigate_chapters(cx: &mut Ctx<'_>, src: &SourceRef) -> Result<Vec<ChapterRef>> {
    let nav = navigate_url(src)?;
    let nav_url = with_view_adult(&nav);
    let nav_doc = ao3_request(cx, &nav_url)
        .accept(Accept::Html)
        .send_doc()
        .await?;
    let nav_html = nav_doc.html();
    let chapters: Vec<ChapterRef> = nav_html
        .select(&SEL_NAVIGATE_LINK)
        .filter_map(|a| chapter_from_anchor(a, "chapters"))
        .collect();
    Ok(chapters)
}

fn chapter_from_anchor(anchor: ElementRef<'_>, needle: &str) -> Option<ChapterRef> {
    let href = anchor.attr("href")?;
    if !href.contains(needle) {
        return None;
    }
    let url = if href.starts_with("http") {
        Url::parse(href).ok()?
    } else {
        Url::parse("https://archiveofourown.org")
            .ok()?
            .join(href)
            .ok()?
    };
    let key = ao3_chapter_key_of(&url)?.to_string();
    let title = anchor.text().collect::<String>().trim().to_string();
    let mut chapter = if title.is_empty() {
        ChapterRef::new(key.clone(), String::new())
    } else {
        ChapterRef::new(key, title)
    };
    chapter.url = Some(url);
    chapter.number = leading_number(&chapter.title).or_else(|| chapter.key.parse::<f64>().ok());
    Some(chapter)
}

/// The chapter id out of an AO3 URL (`/works/{w}/chapters/{cid}` or the bare
/// `/works/{w}` of a single-chapter work).
fn ao3_chapter_key_of(url: &Url) -> Option<&str> {
    let segments: Vec<&str> = url.path_segments()?.collect();
    match segments.as_slice() {
        [_, _, "chapters", cid] if cid.parse::<u64>().is_ok() => Some(*cid),
        [_, work] if work.parse::<u64>().is_ok() => Some(*work),
        _ => None,
    }
}

/// Metadata from the work page.
fn work_metadata(html: &Html) -> SeriesInfo {
    SeriesInfo {
        title: text_of_first(html, &SEL_WORK_TITLE),
        author: text_of_first(html, &SEL_AUTHOR),
        description: html
            .select(&SEL_SUMMARY)
            .next()
            .map(|el| el.inner_html().trim().to_string())
            .unwrap_or_default(),
        cover_url: html
            .select(&SEL_OG_IMAGE)
            .next()
            .and_then(|meta| meta.attr("content"))
            .and_then(|c| Url::parse(c.trim()).ok()),
        // `dd.status` exists only on completed works.
        status: if html.select(&SEL_STATUS_STAT).next().is_some() {
            PublishStatus::Completed
        } else {
            PublishStatus::Ongoing
        },
        tags: fandom_tags(html),
        ..SeriesInfo::default()
    }
}

/// Freeform tags from a work or search page.
fn fandom_tags(html: &Html) -> Vec<String> {
    html.select(&SEL_BLURB_TAG)
        .map(|t| t.text().collect::<String>().trim().to_string())
        .filter(|t| !t.is_empty())
        .take(20)
        .collect()
}

/// Series page: every `li.work.blurb` is one entry (a work), newest first on
/// the page, with its update instant in the `updated_at` HTML comment.
fn parse_series_page(html: &Html) -> Result<(SeriesInfo, Vec<ChapterRef>)> {
    let mut chapters = Vec::new();
    for blurb in html.select(&SEL_BLURB) {
        let Some(link) = blurb.select(&SEL_BLURB_TITLE).next() else {
            continue;
        };
        let Some(href) = link.attr("href") else {
            continue;
        };
        let url = if href.starts_with("http") {
            Url::parse(href).ok()
        } else {
            Url::parse("https://archiveofourown.org")
                .ok()
                .and_then(|base| base.join(href).ok())
        };
        let Some(url) = url else { continue };
        let Some(key) = ao3_chapter_key_of(&url) else {
            continue;
        };
        let mut chapter = ChapterRef::new(key.to_string(), text_trim(&link));
        chapter.url = Some(url);
        chapter.published_at = blurb_updated_at(blurb);
        chapters.push(chapter);
    }
    if chapters.is_empty() {
        return Err(Error::UnexpectedContent {
            url: "series page".into(),
            reason: "no li.work.blurb entries".into(),
        });
    }
    let info = SeriesInfo {
        title: text_of_first(html, &SEL_WORK_TITLE),
        author: text_of_first(html, &SEL_AUTHOR),
        description: html
            .select(&SEL_SUMMARY)
            .next()
            .map(|el| el.inner_html().trim().to_string())
            .unwrap_or_default(),
        cover_url: html
            .select(&SEL_OG_IMAGE)
            .next()
            .and_then(|meta| meta.attr("content"))
            .and_then(|c| Url::parse(c.trim()).ok()),
        ..SeriesInfo::default()
    };
    Ok((info, chapters))
}

/// The `<!-- updated_at=UNIX -->` comment in a blurb header, else the printed
/// date (`p.datetime`, `DD Mon YYYY`), else `None` (the Go engine used
/// `time.Now()` here; inventing dates is worse than leaving them unset).
fn blurb_updated_at(blurb: ElementRef<'_>) -> Option<Timestamp> {
    let header = blurb.select(&SEL_BLURB_HEADER).next()?;
    let header_html = header.inner_html();
    if let Some(caps) = UPDATED_AT.captures(&header_html)
        && let Some(secs) = caps.get(1).and_then(|m| m.as_str().parse::<i64>().ok())
    {
        return Some(Timestamp::from_secs(secs));
    }
    blurb
        .select(&SEL_BLURB_DATE)
        .next()
        .map(|p| p.text().collect::<String>())
        .and_then(|t| parse_dd_mon_yyyy(t.trim()))
}

/// Parses `02 Jan 2006` (AO3's printed blurb date), as UTC midnight.
fn parse_dd_mon_yyyy(s: &str) -> Option<Timestamp> {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let mut parts = s.split_whitespace();
    let day = parts.next()?.parse::<i64>().ok()?;
    let month_name = parts.next()?;
    let month = i64::try_from(
        MONTHS
            .iter()
            .position(|m| m.eq_ignore_ascii_case(month_name))?,
    )
    .ok()?
        + 1;
    let year = parts.next()?.parse::<i64>().ok()?;
    // Days from civil (Howard Hinnant), inline to keep this module standalone.
    let (y, m) = if month <= 2 {
        (year - 1, month + 12)
    } else {
        (year, month)
    };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = m - 3;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let secs = (era * 146_097 + doe - 719_468) * 86_400;
    Some(Timestamp::from_secs(secs))
}

/// Search / browse pages list the same `li.work.blurb` rows.
fn parse_blurbs(html: &Html) -> Vec<SearchHit> {
    html.select(&SEL_BLURB)
        .filter_map(|blurb| {
            let mut title_link = blurb.select(&SEL_BLURB_TITLE).next();
            if let Some(href) = title_link.as_ref().and_then(|a| a.attr("href"))
                && !href.contains("/works/")
            {
                title_link = None;
            }
            let title_link = title_link?;
            let href = title_link.attr("href")?;
            if !href.contains("/works/") {
                return None;
            }
            let url = if href.starts_with("http") {
                Url::parse(href).ok()?
            } else {
                Url::parse("https://archiveofourown.org")
                    .ok()?
                    .join(href)
                    .ok()?
            };
            // Canonical: strip any query string.
            let mut url = url;
            url.set_query(None);
            url.set_fragment(None);
            let id = url.path_segments()?.nth(1)?.to_string();
            let title = text_trim(&title_link);
            if title.is_empty() {
                return None;
            }
            let mut info = SeriesInfo {
                title,
                author: blurb
                    .select(&SEL_AUTHOR)
                    .next()
                    .map(|a| text_trim(&a))
                    .unwrap_or_default(),
                description: blurb
                    .select(&SEL_SUMMARY)
                    .next()
                    .map(|s| text_trim(&s))
                    .unwrap_or_default(),
                ..SeriesInfo::default()
            };
            info.tags = blurb
                .select(&SEL_BLURB_TAG)
                .map(|t| text_trim(&t))
                .filter(|t| !t.is_empty())
                .collect();
            let chapter_count = blurb
                .select(&SEL_CHAPTERS_STAT)
                .next()
                .map(|dd| text_trim(&dd))
                .and_then(|t| t.split('/').next().unwrap_or("").trim().parse::<u32>().ok());
            let updated_at = blurb
                .select(&SEL_BLURB_DATE)
                .next()
                .map(|p| text_trim(&p))
                .and_then(|t| parse_dd_mon_yyyy(&t));
            Some(SearchHit {
                source: SourceRef::new(ProviderId::builtin("ao3"), id, url),
                info,
                chapter_count,
                updated_at,
            })
        })
        .collect()
}

fn text_trim(el: &ElementRef<'_>) -> String {
    el.text().collect::<String>().trim().to_string()
}

/// Sorts ascending publication order. Chapter ids on AO3 are *not*
/// monotonic in publication order, so the site's own `"N. Title"` number
/// (when present) is the primary tie-breaker, then the numeric id.
fn sort_oldest_first(chapters: &mut [ChapterRef]) {
    chapters.sort_by(|a, b| {
        a.published_at
            .cmp(&b.published_at)
            .then_with(|| {
                ordinal(a)
                    .total_cmp(&ordinal(b))
                    .then_with(|| num_key(&a.key).cmp(&num_key(&b.key)))
            })
            .then_with(|| a.key.cmp(&b.key))
    });
}

fn ordinal(chapter: &ChapterRef) -> f64 {
    chapter.number.unwrap_or(f64::MAX)
}

fn num_key(key: &str) -> u64 {
    key.parse::<u64>().unwrap_or(u64::MAX)
}

fn leading_number(title: &str) -> Option<f64> {
    let prefix: String = title
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let prefix = prefix.trim_end_matches('.');
    if prefix.is_empty() {
        None
    } else {
        prefix.parse().ok()
    }
}

fn text_of_first(html: &Html, selector: &Selector) -> String {
    html.select(selector)
        .next()
        .map(|el| el.text().collect::<String>().trim().to_string())
        .unwrap_or_default()
}

// Included once per engine module; the integrator hoists it to a single
// `pub mod record;` at the crate root when merging.
#[cfg(test)]
#[allow(clippy::duplicate_mod)]
#[path = "recorder.rs"]
mod record;

/// Recording session for the AO3 fixtures. Run with
/// `WFP_RECORD=1 cargo test -p wf-engines -- --ignored --nocapture`.
///
/// AO3 rate-limits aggressively (a 429 came after two requests in the probe),
/// so this session makes exactly two requests, ≥ 5 s apart, with the bot UA.
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod record_tests {
    use super::chapter_url;
    use super::record::{AO3_UA, Recorder, require_env};
    use super::{with_view_adult, work_url};
    use std::path::Path;
    use std::time::Duration;

    // Twist and Shout (Supernatural, 12 listed chapters) — one of the
    // most-linked works on the archive, so the edge cache is warm.
    const WORK: &str = "537876";
    /// Chapter 2's id (chapter 1 answers 404 today, verified live).
    const CHAPTER: &str = "955176";

    fn fixtures_dir() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/ao3")
    }

    /// The session is resumable: a fixture already recorded with a 200 is not
    /// re-requested (AO3 stalls and 429s often; every saved request counts).
    fn already_recorded(name: &str) -> bool {
        let meta = fixtures_dir().join(format!("{name}.meta.json"));
        std::fs::read_to_string(meta)
            .ok()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
            .and_then(|v| v.get("status").and_then(serde_json::Value::as_u64))
            == Some(200)
    }

    #[test]
    #[ignore = "records live fixtures; run with WFP_RECORD=1 cargo test -- --ignored"]
    fn ao3_record_fixtures() {
        if require_env().is_err() {
            return;
        }
        let rec = Recorder::new(fixtures_dir(), AO3_UA, Duration::from_secs(6));

        // 1. The work page (poll + chapter index).
        let work_page_url = with_view_adult(&work_url(WORK).unwrap());
        if already_recorded("work") {
            println!("work fixture already recorded; skipping");
        } else {
            let work = rec
                .record("work", work_page_url.as_str(), &[])
                .unwrap_or_else(|e| panic!("work page: {e}"));
            assert!(
                !work.refused(),
                "AO3 refused the work page ({}) — stop and hand-build fixtures",
                work.status
            );
        }

        // 2. One chapter page (chapter 2's id, from the recorded work page's
        //    dropdown; chapter 1 of this work answers 404 today).
        if already_recorded("chapter") {
            println!("chapter fixture already recorded; skipping");
        } else {
            let chapter_url = with_view_adult(&chapter_url(WORK, CHAPTER).unwrap());
            let chapter = rec
                .record("chapter", chapter_url.as_str(), &[])
                .unwrap_or_else(|e| panic!("chapter page: {e}"));
            assert!(
                !chapter.refused(),
                "AO3 refused the chapter page ({}) — stop",
                chapter.status
            );
            assert_eq!(chapter.status, 200, "chapter page did not load");
        }
    }
}
