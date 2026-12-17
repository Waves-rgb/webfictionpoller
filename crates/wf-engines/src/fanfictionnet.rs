//! The FanFiction.net engine (`fanfictionnet`).
//!
//! Protocol (verified live 2026-12-11, `docs/breakdown/05` §6): the story page
//! **is** the chapter list, and it is cheap.
//! - **Poll** (tail): `GET /s/{id}/1/` with a desktop Chrome user-agent and the
//!   stored `If-Modified-Since` — a 304 answers in ~25–70 ms with 0 bytes. No
//!   `FlareSolverr` anywhere; Cloudflare passes a normal browser UA.
//! - **Full list**: the same page fetched with `send_doc` (a body is
//!   mandatory).
//! - **Content**: `GET /s/{id}/{n}/` → `#storytext`; the chapter title comes
//!   from the selected `#chap_select` option.
//! - Chapter keys are the chapter numbers; metadata comes from `#profile_top`.
//! - No search capability (no stable anonymous endpoint).

use std::sync::Arc;
use std::sync::LazyLock;
use std::time::Duration;

use scraper::{ElementRef, Html, Selector};
use url::Url;
use wf_core::fetch::Accept;
use wf_core::ids::providers;
use wf_core::kinds::{Kind, PublishStatus};
use wf_core::time::Timestamp;
use wf_core::{Error, Result};
use wf_engine::{
    Cadence, Capabilities, ChapterBody, ChapterList, ChapterRef, ContentState, Ctx, Descriptor,
    Engine, Fetched, HtmlFragment, ListMode, ListState, RateSpec, SeriesInfo, SourceRef, Window,
};

/// Builds a lazily-parsed static selector.
macro_rules! selector {
    ($sel:literal) => {
        LazyLock::new(|| {
            #[allow(clippy::expect_used)] // static selector strings, validated in review
            Selector::parse($sel).expect("static selector is valid")
        })
    };
}

/// Desktop Chrome UA — Cloudflare passes it (legacy Go shared this constant).
const CHROME_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

/// Story title (`<b>` inside the profile block).
static SEL_TITLE: LazyLock<Selector> = selector!("#profile_top b");
/// Author link.
static SEL_AUTHOR: LazyLock<Selector> = selector!("#profile_top a[href^='/u/']");
/// Fandom / category links above the profile block.
static SEL_FANDOM: LazyLock<Selector> = selector!("#pre_story_links a");
/// The grey stats line.
static SEL_XGRAY: LazyLock<Selector> = selector!("#profile_top .xgray");
/// Cover image.
static SEL_COVER: LazyLock<Selector> = selector!("#profile_top img");
/// Chapter dropdown options.
static SEL_CHAPTER_OPTION: LazyLock<Selector> = selector!("#chap_select option");
/// Selected option (the current chapter).
static SEL_SELECTED_OPTION: LazyLock<Selector> = selector!("#chap_select option[selected]");
/// Publish/update timestamps.
static SEL_XUTIME: LazyLock<Selector> = selector!("#profile_top span[data-xutime]");
/// Chapter text.
static SEL_STORYTEXT: LazyLock<Selector> = selector!("#storytext");

/// The FanFiction.net engine. Cheap to clone; holds no per-call state.
pub struct FanfictionNetEngine {
    desc: Descriptor,
}

impl FanfictionNetEngine {
    /// Builds the engine with its descriptor.
    #[must_use]
    pub fn new() -> Self {
        Self {
            desc: Descriptor::new(
                providers::FANFICTIONNET,
                "FanFiction.net",
                "https://www.fanfiction.net",
                Kind::Text,
            )
            .capabilities(Capabilities {
                list: true,
                content: true,
                pages: false,
                search: false,
                browse: false,
            })
            .rate(RateSpec::per_second(1.0).concurrent(2).burst(2))
            .cadence(Cadence::around(Duration::from_mins(15))),
        }
    }
}

impl Default for FanfictionNetEngine {
    fn default() -> Self {
        Self::new()
    }
}

/// Constructs the engine as a trait object
/// (`wf_engines::fanfictionnet::engine()`).
#[must_use]
pub fn engine() -> Arc<dyn Engine> {
    Arc::new(FanfictionNetEngine::new())
}

/// The story page URL for chapter `n` (`pub` for tests and the importer).
///
/// # Errors
/// When the id contains characters that cannot form a URL path segment.
pub fn story_url(story_id: &str, chapter: u32) -> Result<Url> {
    Ok(Url::parse(&format!(
        "https://www.fanfiction.net/s/{story_id}/{chapter}/"
    ))?)
}

/// The chapter URL for a chapter number (the legacy Go format).
///
/// # Errors
/// When the ids contain characters that cannot form a URL path segment.
pub fn chapter_url(story_id: &str, chapter: &str) -> Result<Url> {
    Ok(Url::parse(&format!(
        "https://www.fanfiction.net/s/{story_id}/{chapter}"
    ))?)
}

fn is_ffn_host(host: &str) -> bool {
    host == "fanfiction.net" || host == "www.fanfiction.net" || host.ends_with(".fanfiction.net")
}

fn host_of(url: &Url) -> Option<&str> {
    url.host_str().filter(|h| is_ffn_host(h))
}

#[async_trait::async_trait]
impl Engine for FanfictionNetEngine {
    fn descriptor(&self) -> &Descriptor {
        &self.desc
    }

    /// Accepts `/s/{storyId}[/{chapter}[/{slug}]]`. The canonical source URL is
    /// the story page of chapter 1, which is also the poll endpoint.
    fn parse_url(&self, url: &Url) -> Option<SourceRef> {
        host_of(url)?;
        let mut segments = url.path_segments()?;
        if segments.next()? != "s" {
            return None;
        }
        let story = segments.next()?;
        if story.parse::<u64>().is_err() {
            return None;
        }
        let canonical = story_url(story, 1).ok()?;
        Some(SourceRef::new(providers::FANFICTIONNET, story, canonical))
    }

    /// The chapter number: `/s/{storyId}/{n}` (with or without trailing slug).
    fn chapter_key(&self, url: &Url) -> Option<String> {
        host_of(url)?;
        let mut segments = url.path_segments()?;
        if segments.next()? != "s" {
            return None;
        }
        let story = segments.next()?;
        if story.parse::<u64>().is_err() {
            return None;
        }
        let chapter = segments.next()?;
        if chapter.parse::<u64>().is_err() {
            return None;
        }
        Some(chapter.to_string())
    }

    async fn list(
        &self,
        cx: &mut Ctx<'_>,
        src: &SourceRef,
        mode: ListMode,
        prev: Option<&ListState>,
    ) -> Result<Fetched<ChapterList>> {
        let complete_already = prev.is_some_and(|p| p.complete);
        let url = story_url(&src.ext_id, 1)?;
        let request = cx.get(&url).listing().header("user-agent", CHROME_UA);
        let doc = match mode {
            // Full and first Auto runs must get a body.
            ListMode::Full | ListMode::Auto if !complete_already => {
                request.accept(Accept::Html).send_doc().await?
            }
            // Tail (and Auto with a complete stored list) may take the 304.
            _ => match request.accept(Accept::Html).list_state(prev).send().await? {
                Fetched::Modified(doc) => doc,
                Fetched::NotModified => return Ok(Fetched::NotModified),
            },
        };
        let (info, chapters) = parse_story_page(&doc.html(), &src.ext_id);
        let newest_key = chapters.last().map(|c| c.key.clone());
        Ok(Fetched::Modified(ChapterList {
            info,
            // The story page always carries the whole chapter list.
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
        _src: &SourceRef,
        chapter: &ChapterRef,
        prev: Option<&ContentState>,
    ) -> Result<Fetched<ChapterBody>> {
        let story = chapter
            .url
            .as_ref()
            .and_then(story_id_of)
            .unwrap_or_else(|| _src.ext_id.clone());
        let url = chapter_url(&story, &chapter.key)?;
        let doc = match cx
            .get(&url)
            .content_state(prev)
            .header("user-agent", CHROME_UA)
            .send()
            .await?
        {
            Fetched::Modified(doc) => doc,
            Fetched::NotModified => return Ok(Fetched::NotModified),
        };
        let html = doc.html();
        let content =
            html.select(&SEL_STORYTEXT)
                .next()
                .ok_or_else(|| Error::UnexpectedContent {
                    url: url.to_string(),
                    reason: "no #storytext element".into(),
                })?;
        let inner = content.inner_html();
        let title = html
            .select(&SEL_SELECTED_OPTION)
            .next()
            .map(|o| strip_number_prefix(&o.text().collect::<String>()))
            .filter(|t| !t.is_empty())
            .or_else(|| (!chapter.title.is_empty()).then(|| chapter.title.clone()));
        Ok(Fetched::Modified(ChapterBody::Text(HtmlFragment {
            html: inner,
            base_url: Some(doc.url.clone()),
            title,
        })))
    }
}

/// The story id out of an FFN URL, if any.
fn story_id_of(url: &Url) -> Option<String> {
    let mut segments = url.path_segments()?;
    if segments.next()? != "s" {
        return None;
    }
    let story = segments.next()?;
    story.parse::<u64>().is_ok().then(|| story.to_string())
}

/// Parses the story page into metadata plus the full chapter list.
fn parse_story_page(html: &Html, story_id: &str) -> (SeriesInfo, Vec<ChapterRef>) {
    let xgray = text_of_first(html, &SEL_XGRAY);
    let info = SeriesInfo {
        title: text_of_first(html, &SEL_TITLE),
        author: text_of_first(html, &SEL_AUTHOR),
        description: xgray.clone(),
        cover_url: html
            .select(&SEL_COVER)
            .next()
            .and_then(|img| img.attr("src"))
            .and_then(absolute_ffn_url),
        tags: html
            .select(&SEL_FANDOM)
            .map(|a| a.text().collect::<String>().trim().to_string())
            .filter(|t| !t.is_empty())
            .collect(),
        // "Complete" appears in the stats line only when the story is done.
        status: if xgray.to_ascii_lowercase().contains("complete") {
            PublishStatus::Completed
        } else {
            PublishStatus::Ongoing
        },
        ..SeriesInfo::default()
    };

    let mut chapters: Vec<ChapterRef> = html
        .select(&SEL_CHAPTER_OPTION)
        .filter_map(|option| chapter_from_option(option, story_id))
        .collect();
    // FFN renders the chapter dropdown twice (above and below the story), so
    // every chapter number appears twice: sort and dedupe before stamping.
    chapters.sort_by_key(|c| c.key.parse::<u64>().unwrap_or(u64::MAX));
    chapters.dedup_by(|a, b| a.key == b.key);
    if chapters.is_empty() {
        // Single-chapter stories render no `#chap_select`; the story itself is
        // chapter 1.
        let mut chapter = ChapterRef::new("1", info.title.clone());
        chapter.url = chapter_url(story_id, "1").ok();
        chapter.number = Some(1.0);
        chapters.push(chapter);
    }

    // The `data-xutime` spans give the publish and update instants: the oldest
    // stamps chapter 1, the newest stamps the last chapter (the legacy Go
    // mapping; the middle chapters carry no dates).
    let mut stamps: Vec<Timestamp> = html
        .select(&SEL_XUTIME)
        .filter_map(|span| span.attr("data-xutime"))
        .filter_map(|v| v.trim().parse::<i64>().ok())
        .map(Timestamp::from_secs)
        .collect();
    stamps.sort();
    if let (Some(published), Some(updated)) = (stamps.first(), stamps.last()) {
        if let Some(first) = chapters.first_mut() {
            first.published_at = Some(*published);
        }
        if chapters.len() > 1
            && let Some(last) = chapters.last_mut()
        {
            last.published_at = Some(*updated);
        }
    }
    (info, chapters)
}

fn chapter_from_option(option: ElementRef<'_>, story_id: &str) -> Option<ChapterRef> {
    let value = option.attr("value")?;
    if value.parse::<u64>().is_err() {
        return None;
    }
    let title = option.text().collect::<String>().trim().to_string();
    let mut chapter = ChapterRef::new(value, title);
    chapter.url = chapter_url(story_id, value).ok();
    chapter.number = chapter.key.parse::<f64>().ok();
    Some(chapter)
}

/// Strips a leading `"N. "` chapter-number prefix when the dot sits within the
/// first 6 characters (the legacy Go rule).
fn strip_number_prefix(title: &str) -> String {
    let title = title.trim();
    match title.find(". ") {
        Some(dot) if dot < 6 => title[dot + 2..].trim().to_string(),
        _ => title.to_string(),
    }
}

fn absolute_ffn_url(src: &str) -> Option<Url> {
    let src = src.trim();
    let full = if let Some(rest) = src.strip_prefix("//") {
        format!("https://{rest}")
    } else if src.starts_with('/') {
        format!("https://www.fanfiction.net{src}")
    } else {
        src.to_string()
    };
    Url::parse(&full).ok()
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

/// Recording session for the FanFiction.net fixtures. Run with
/// `WFP_RECORD=1 cargo test -p wf-engines -- --ignored --nocapture`.
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod record_tests {
    use super::record::{CHROME_UA, Recorder, require_env};
    use super::{chapter_url, story_url};
    use std::path::Path;
    use std::time::Duration;

    // Harry Potter and the Methods of Rationality — a well-known, stable,
    // 122-chapter story (the legacy snapshot database holds no FFN rows).
    const STORY: &str = "5782108";
    const LAST_CHAPTER: &str = "122";

    fn fixtures_dir() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/fanfictionnet")
    }

    #[test]
    #[ignore = "records live fixtures; run with WFP_RECORD=1 cargo test -- --ignored"]
    fn fanfictionnet_record_fixtures() {
        if require_env().is_err() {
            return;
        }
        let rec = Recorder::new(fixtures_dir(), CHROME_UA, Duration::from_secs(2));
        let url = story_url(STORY, 1).unwrap().to_string();

        // 1. The story page (poll + full list in one).
        let first = rec
            .record("story1", &url, &[])
            .unwrap_or_else(|e| panic!("story page: {e}"));
        assert!(!first.refused(), "ffn refused the story page");

        // 2. The real conditional request with the Last-Modified we just got:
        //    verified live to answer 304 in ~25–70 ms.
        let lm = first
            .last_modified
            .unwrap_or_else(|| panic!("ffn story page carried no Last-Modified"));
        let conditional = rec
            .record("story304", &url, &[("If-Modified-Since", &lm)])
            .unwrap_or_else(|e| panic!("conditional request: {e}"));
        assert_eq!(
            conditional.status, 304,
            "ffn did not answer If-Modified-Since with 304"
        );

        // 3. A later chapter page (content fetch).
        let later = rec
            .record(
                "story_last",
                chapter_url(STORY, LAST_CHAPTER).unwrap().as_ref(),
                &[],
            )
            .unwrap_or_else(|e| panic!("later chapter: {e}"));
        assert!(!later.refused(), "ffn refused the later chapter page");
    }
}
