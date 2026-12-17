//! The Royal Road engine (`royalroad`).
//!
//! Protocol (verified live 2026-12-11, `docs/breakdown/05` §1):
//! - **Poll** (tail): `GET /syndication/{id}` — exactly 10 items, each carrying
//!   the full chapter HTML in `<description>`, so a new chapter's text arrives
//!   with the poll at no extra request. The origin serves no validators, so
//!   change detection is the body-hash path of `.listing().list_state(prev)`.
//! - **Full list**: the fiction page's chapter table (`#chapters .chapter-row`).
//! - **Content**: `GET /fiction/chapter/{id}` → `.chapter-content` (fallback
//!   `.portlet-body`).
//! - **Search / browse**: `/fictions/search?search=…` and
//!   `/fictions/{trending|best-rated|popular|latest-updates}?page=N`, both
//!   parsed from `.fiction-list-item` blurbs.
//!
//! Raw HTML is never sanitised here; chapter keys are the chapter ids.

use std::sync::Arc;
use std::sync::LazyLock;
use std::time::Duration;

use quick_xml::escape::{resolve_predefined_entity, unescape};
use quick_xml::events::Event;
use quick_xml::reader::Reader;
use scraper::{ElementRef, Html, Selector};
use url::Url;
use wf_core::fetch::{Accept, RouteClass};
use wf_core::ids::{ProviderId, providers};
use wf_core::kinds::{Kind, PublishStatus};
use wf_core::time::Timestamp;
use wf_core::{Error, Result};
use wf_engine::{
    Cadence, Capabilities, ChapterBody, ChapterList, ChapterRef, ContentState, Ctx, Descriptor,
    Engine, Fetched, HtmlFragment, ListMode, ListState, RateSpec, SearchHit, SearchQuery,
    SeriesInfo, SourceRef, Window,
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

/// Hosts this engine answers for.
const HOSTS: [&str; 2] = ["royalroad.com", "www.royalroad.com"];

/// The fiction-page `<script type="application/ld+json">` selector.
static SEL_LDJSON: LazyLock<Selector> = selector!("script[type=\"application/ld+json\"]");
/// Full chapter table rows.
static SEL_CHAPTER_ROW: LazyLock<Selector> = selector!("#chapters .chapter-row");
/// Row link (title + href).
static SEL_ROW_LINK: LazyLock<Selector> = selector!("a");
/// Row timestamp.
static SEL_ROW_TIME: LazyLock<Selector> = selector!("time[datetime]");
/// Chapter body container.
static SEL_CHAPTER_CONTENT: LazyLock<Selector> = selector!(".chapter-content");
/// Fallback chapter body container (the whole portlet).
static SEL_PORTLET: LazyLock<Selector> = selector!(".portlet-body");
/// Chapter title, preferred.
static SEL_CHAPTER_TITLE: LazyLock<Selector> = selector!("h1.font-white");
/// Chapter title, generic fallback.
static SEL_H1: LazyLock<Selector> = selector!("h1");
/// Search / browse result blurbs.
static SEL_LIST_ITEM: LazyLock<Selector> = selector!(".fiction-list-item, .fiction-list .fiction");
/// Blurb title link.
static SEL_LIST_TITLE: LazyLock<Selector> = selector!("h2 a, .fiction-title a");
/// Blurb author.
static SEL_LIST_AUTHOR: LazyLock<Selector> = selector!(".author a");
/// Blurb summary.
static SEL_LIST_SUMMARY: LazyLock<Selector> = selector!(".fiction-description, .text");
/// Blurb cover image.
static SEL_LIST_COVER: LazyLock<Selector> = selector!("img");
/// Blurb tags.
static SEL_LIST_TAG: LazyLock<Selector> = selector!(".tags .tag, .fiction-tags .tag");
/// Blurb status.
static SEL_LIST_STATUS: LazyLock<Selector> = selector!(".fiction-meta .status");
/// Blurb rating star.
static SEL_LIST_STAR: LazyLock<Selector> = selector!(".star[data-rating]");
/// Fiction page title (fallback when ld+json is absent).
static SEL_FIC_TITLE: LazyLock<Selector> = selector!(".fic-title h1");
/// Fiction page author (fallback).
static SEL_FIC_AUTHOR: LazyLock<Selector> = selector!(".fic-header .author a");
/// Fiction page description (fallback).
static SEL_FIC_DESC: LazyLock<Selector> = selector!(".description");
/// Fiction page cover (fallback).
static SEL_FIC_COVER: LazyLock<Selector> = selector!(".fic-header img");

/// The Royal Road engine. Cheap to clone; holds no per-call state.
pub struct RoyalRoadEngine {
    desc: Descriptor,
}

impl RoyalRoadEngine {
    /// Builds the engine with its descriptor.
    #[must_use]
    pub fn new() -> Self {
        Self {
            desc: Descriptor::new(
                providers::ROYALROAD,
                "Royal Road",
                "https://www.royalroad.com",
                Kind::Text,
            )
            .capabilities(Capabilities {
                list: true,
                content: true,
                pages: false,
                search: true,
                browse: true,
            })
            .rate(RateSpec::per_second(1.0).concurrent(2).burst(2))
            .cadence(Cadence::around(Duration::from_mins(15))),
        }
    }
}

impl Default for RoyalRoadEngine {
    fn default() -> Self {
        Self::new()
    }
}

/// Constructs the engine as a trait object (`wf_engines::royalroad::engine()`).
#[must_use]
pub fn engine() -> Arc<dyn Engine> {
    Arc::new(RoyalRoadEngine::new())
}

/// The syndication feed URL for a fiction id (`pub` for tests).
///
/// # Errors
/// When the id contains characters that cannot form a URL path segment.
pub fn feed_url(fiction_id: &str) -> Result<Url> {
    Ok(Url::parse(&format!(
        "https://www.royalroad.com/syndication/{fiction_id}"
    ))?)
}

/// The canonical fiction URL (no slug; the origin redirects to the slug form).
///
/// # Errors
/// When the id contains characters that cannot form a URL path segment.
pub fn fiction_url(fiction_id: &str) -> Result<Url> {
    Ok(Url::parse(&format!(
        "https://www.royalroad.com/fiction/{fiction_id}"
    ))?)
}

/// The chapter page URL for a chapter id.
///
/// # Errors
/// When the id contains characters that cannot form a URL path segment.
pub fn chapter_url(chapter_id: &str) -> Result<Url> {
    Ok(Url::parse(&format!(
        "https://www.royalroad.com/fiction/chapter/{chapter_id}"
    ))?)
}

fn is_royalroad_host(host: &str) -> bool {
    HOSTS.contains(&host) || host.ends_with(".royalroad.com")
}

fn host_of(url: &Url) -> Option<&str> {
    url.host_str().filter(|h| is_royalroad_host(h))
}

#[async_trait::async_trait]
impl Engine for RoyalRoadEngine {
    fn descriptor(&self) -> &Descriptor {
        &self.desc
    }

    /// Accepts `/fiction/{id}` with or without slug, and the syndication
    /// feed URL `/syndication/{id}` that names the same fiction (OPML
    /// files and the legacy app carry that form). Chapter URLs
    /// (`/fiction/chapter/{id}` or `/fiction/{id}/{slug}/chapter/{cid}`) name a
    /// chapter, not a work, and a chapter URL does not reveal which fiction it
    /// belongs to, so they parse to nothing here (see [`Engine::chapter_key`]).
    fn parse_url(&self, url: &Url) -> Option<SourceRef> {
        host_of(url)?;
        let segments: Vec<&str> = url.path_segments()?.collect();
        if segments.first() != Some(&"fiction") && segments.first() != Some(&"syndication") {
            return None;
        }
        let id = segments.get(1)?;
        if id.parse::<u64>().is_err() {
            return None;
        }
        // `/fiction/chapter/{id}` and `/fiction/{id}/{slug}/chapter/{cid}` are
        // chapter pages; a chapter URL never reveals its fiction.
        if segments
            .windows(2)
            .any(|pair| pair[0] == "chapter" && pair[1].parse::<u64>().is_ok())
        {
            return None;
        }
        let canonical = fiction_url(id).ok()?;
        Some(SourceRef::new(providers::ROYALROAD, *id, canonical))
    }

    /// The chapter id. Matches the RSS link form `/fiction/chapter/{id}` and
    /// the site form `/fiction/{fic}/{slug}/chapter/{id}/{slug}`.
    fn chapter_key(&self, url: &Url) -> Option<String> {
        host_of(url)?;
        let segments: Vec<&str> = url.path_segments()?.collect();
        for pair in segments.windows(2) {
            if pair[0] == "chapter" && pair[1].parse::<u64>().is_ok() {
                return Some(pair[1].to_string());
            }
        }
        None
    }

    async fn list(
        &self,
        cx: &mut Ctx<'_>,
        src: &SourceRef,
        mode: ListMode,
        prev: Option<&ListState>,
    ) -> Result<Fetched<ChapterList>> {
        let mode = resolve_mode(mode, prev);
        match mode {
            ListMode::Full => self.full_list(cx, src).await,
            // Tail and Auto poll the syndication feed.
            _ => self.poll(cx, src, prev).await,
        }
    }

    async fn content(
        &self,
        cx: &mut Ctx<'_>,
        _src: &SourceRef,
        chapter: &ChapterRef,
        prev: Option<&ContentState>,
    ) -> Result<Fetched<ChapterBody>> {
        let url = chapter_url(&chapter.key)?;
        let doc = match cx.get(&url).content_state(prev).send().await? {
            Fetched::Modified(doc) => doc,
            Fetched::NotModified => return Ok(Fetched::NotModified),
        };
        extract_chapter_body(&doc.html(), doc.url.clone())
            .map(Fetched::Modified)
            .ok_or_else(|| Error::UnexpectedContent {
                url: url.to_string(),
                reason: "no .chapter-content or .portlet-body element".into(),
            })
    }

    async fn search(&self, cx: &mut Ctx<'_>, query: &SearchQuery) -> Result<Vec<SearchHit>> {
        let url = Url::parse_with_params(
            "https://www.royalroad.com/fictions/search",
            &[("page", "1"), ("search", query.text.as_str())],
        )?;
        let doc = cx
            .get(&url)
            .route(RouteClass::Search)
            .accept(Accept::Html)
            .send_doc()
            .await?;
        Ok(parse_fiction_list(&doc.html()))
    }

    async fn browse(&self, cx: &mut Ctx<'_>, list: &str, page: u32) -> Result<Vec<SearchHit>> {
        if !matches!(
            list,
            "trending" | "best-rated" | "popular" | "latest-updates"
        ) {
            return Err(Error::InvalidInput(format!(
                "unknown Royal Road list: {list}"
            )));
        }
        let url = Url::parse_with_params(
            &format!("https://www.royalroad.com/fictions/{list}"),
            &[("page", page.to_string().as_str())],
        )?;
        let doc = cx
            .get(&url)
            .route(RouteClass::Search)
            .accept(Accept::Html)
            .send_doc()
            .await?;
        Ok(parse_fiction_list(&doc.html()))
    }
}

/// `Auto` behaves like `Full` until a complete list exists, then like `Tail`.
fn resolve_mode(mode: ListMode, prev: Option<&ListState>) -> ListMode {
    match mode {
        ListMode::Auto if prev.is_none_or(|p| !p.complete) => ListMode::Full,
        _ => mode,
    }
}

/// The steady-state poll and the full list.
impl RoyalRoadEngine {
    async fn poll(
        &self,
        cx: &mut Ctx<'_>,
        src: &SourceRef,
        prev: Option<&ListState>,
    ) -> Result<Fetched<ChapterList>> {
        let url = feed_url(&src.ext_id)?;
        // Royal Road serves no validators on the feed; `list_state` carries the
        // stored body hash so an identical body is skipped without parsing.
        let doc = match cx
            .get(&url)
            .listing()
            .list_state(prev)
            .accept(Accept::Xml)
            .send()
            .await?
        {
            Fetched::Modified(doc) => doc,
            Fetched::NotModified => return Ok(Fetched::NotModified),
        };
        let (channel, items) = parse_feed(&doc.text())?;
        let mut chapters: Vec<ChapterRef> = items
            .into_iter()
            .filter_map(FeedItem::into_chapter)
            .collect();
        sort_oldest_first(&mut chapters);
        let info = SeriesInfo {
            title: channel.title,
            description: channel.description,
            ..SeriesInfo::default()
        };
        Ok(Fetched::Modified(ChapterList {
            info,
            state: ListState {
                validators: doc.validators.clone(),
                body_hash: Some(doc.body_hash.clone()),
                newest_key: chapters.last().map(|c| c.key.clone()),
                ..ListState::default()
            },
            chapters,
            window: Window::Tail,
        }))
    }

    /// The full list: the fiction page's chapter table, plus metadata from the
    /// page's `application/ld+json` (with the classic selectors as fallback).
    async fn full_list(&self, cx: &mut Ctx<'_>, src: &SourceRef) -> Result<Fetched<ChapterList>> {
        let url = fiction_url(&src.ext_id)?;
        // A body is mandatory in Full mode: strip validators and insist.
        let doc = cx
            .get(&url)
            .listing()
            .accept(Accept::Html)
            .send_doc()
            .await?;
        let html = doc.html();
        let mut chapters = Vec::new();
        for row in html.select(&SEL_CHAPTER_ROW) {
            if let Some(chapter) = chapter_from_row(row) {
                chapters.push(chapter);
            }
        }
        sort_oldest_first(&mut chapters);
        let info = fiction_metadata(&html);
        Ok(Fetched::Modified(ChapterList {
            info,
            state: ListState {
                validators: doc.validators.clone(),
                body_hash: Some(doc.body_hash.clone()),
                newest_key: chapters.last().map(|c| c.key.clone()),
                complete: true,
                ..ListState::default()
            },
            chapters,
            window: Window::Full,
        }))
    }
}

/// One parsed RSS `<item>`.
struct FeedItem {
    title: String,
    link: String,
    guid: String,
    pub_date: String,
    description: String,
}

impl FeedItem {
    fn into_chapter(self) -> Option<ChapterRef> {
        let mut chapter = ChapterRef::new(chapter_id_from(&self.guid, &self.link)?, self.title);
        chapter.url = Url::parse(&self.link).ok();
        chapter.published_at = Timestamp::parse_rfc2822(self.pub_date.trim()).ok();
        chapter.body = Some(ChapterBody::Text(HtmlFragment {
            html: self.description,
            base_url: chapter.url.clone(),
            title: Some(chapter.title.clone()),
        }));
        Some(chapter)
    }
}

/// The chapter id from the `<guid>` (a bare id) or, failing that, the link.
fn chapter_id_from(guid: &str, link: &str) -> Option<String> {
    let guid = guid.trim();
    if guid.parse::<u64>().is_ok() {
        return Some(guid.to_string());
    }
    link.split('/')
        .next_back()
        .filter(|s| s.parse::<u64>().is_ok())
        .map(ToOwned::to_owned)
        .or_else(|| (!guid.is_empty()).then(|| guid.to_string()))
}

struct FeedChannel {
    title: String,
    description: String,
}

/// Parses the syndication RSS with quick-xml. The feed carries a BOM (removed
/// by the reader); `<description>` holds the full escaped chapter HTML, which
/// is unescaped here exactly once — into raw HTML.
fn parse_feed(text: &str) -> Result<(FeedChannel, Vec<FeedItem>)> {
    let text = text.trim_start_matches('\u{feff}');
    let mut reader = Reader::from_str(text);
    reader.config_mut().trim_text(true);

    let mut channel = FeedChannel {
        title: String::new(),
        description: String::new(),
    };
    let mut items: Vec<FeedItem> = Vec::new();
    let mut in_item = false;
    // Which element's text we are inside, if any.
    let mut current: Option<&'static str> = None;
    let mut buf = String::new();

    loop {
        let event = reader
            .read_event()
            .map_err(|e| Error::Parse(format!("royalroad feed: {e}")))?;
        match event {
            Event::Start(ref start) => match local_name(start.name().as_ref()) {
                "item" => {
                    in_item = true;
                    items.push(FeedItem {
                        title: String::new(),
                        link: String::new(),
                        guid: String::new(),
                        pub_date: String::new(),
                        description: String::new(),
                    });
                }
                name @ ("title" | "link" | "guid" | "pubDate" | "description") => {
                    current = Some(name);
                    buf.clear();
                }
                _ => {}
            },
            // Plain text stays escaped and is unescaped exactly once here.
            Event::Text(ref t) if current.is_some() => {
                let chunk = unescape(t.as_ref())
                    .map_err(|e| Error::Parse(format!("royalroad feed text: {e:?}")))?;
                buf.push_str(&chunk);
            }
            // CDATA content is already unescaped.
            Event::CData(ref c) if current.is_some() => {
                buf.push_str(c.as_ref());
            }
            // quick-xml 0.42 splits entity references out of text.
            Event::GeneralRef(ref r) if current.is_some() => {
                buf.push_str(&resolve_ref(r.as_ref()));
            }
            Event::End(ref end) => match local_name(end.name().as_ref()) {
                "item" => in_item = false,
                "title" => {
                    if in_item {
                        if let Some(item) = items.last_mut() {
                            item.title = std::mem::take(&mut buf);
                        }
                    } else {
                        channel.title = std::mem::take(&mut buf);
                    }
                    current = None;
                }
                "link" => {
                    if let Some(item) = items.last_mut().filter(|_| in_item) {
                        item.link = std::mem::take(&mut buf);
                    }
                    current = None;
                }
                "guid" => {
                    if let Some(item) = items.last_mut().filter(|_| in_item) {
                        item.guid = std::mem::take(&mut buf);
                    }
                    current = None;
                }
                "pubDate" => {
                    if let Some(item) = items.last_mut().filter(|_| in_item) {
                        item.pub_date = std::mem::take(&mut buf);
                    }
                    current = None;
                }
                "description" => {
                    if in_item {
                        if let Some(item) = items.last_mut() {
                            item.description = std::mem::take(&mut buf);
                        }
                    } else {
                        channel.description = std::mem::take(&mut buf);
                    }
                    current = None;
                }
                _ => {}
            },
            Event::Eof => break,
            _ => {}
        }
    }
    if channel.title.is_empty() && items.is_empty() {
        return Err(Error::Parse("royalroad feed has no channel title".into()));
    }
    Ok((channel, items))
}

/// Compares a possibly prefixed XML element name by its local part.
fn local_name(name: &str) -> &'static str {
    let local = match name.rfind(':') {
        Some(i) => &name[i + 1..],
        None => name,
    };
    match local {
        "title" => "title",
        "link" => "link",
        "guid" => "guid",
        "pubDate" => "pubDate",
        "description" => "description",
        "item" => "item",
        _ => "",
    }
}

/// Resolves an XML entity reference (name between `&` and `;`), including
/// decimal and hex character references.
fn resolve_ref(name: &str) -> std::borrow::Cow<'_, str> {
    use std::borrow::Cow;
    if let Some(entity) = resolve_predefined_entity(name) {
        return Cow::Borrowed(entity);
    }
    if let Some(digits) = name.strip_prefix('#') {
        let code = if let Some(hex) = digits
            .strip_prefix('x')
            .or_else(|| digits.strip_prefix('X'))
        {
            u32::from_str_radix(hex, 16).ok()
        } else {
            digits.parse::<u32>().ok()
        };
        if let Some(ch) = code.and_then(char::from_u32) {
            return Cow::Owned(ch.to_string());
        }
    }
    Cow::Owned(format!("&{name};"))
}

/// A chapter from one `#chapters .chapter-row`.
fn chapter_from_row(row: ElementRef<'_>) -> Option<ChapterRef> {
    let link = row.select(&SEL_ROW_LINK).next()?;
    let href = link.attr("href")?;
    let url = if href.starts_with("http") {
        Url::parse(href).ok()?
    } else {
        Url::parse("https://www.royalroad.com")
            .ok()?
            .join(href)
            .ok()?
    };
    let key = chapter_key_of(&url)?.to_string();
    let title = link.text().collect::<String>().trim().to_string();
    let mut chapter = ChapterRef::new(key, title);
    chapter.url = Some(url);
    let datetime = row
        .select(&SEL_ROW_TIME)
        .next()
        .and_then(|t| t.attr("datetime"))
        .unwrap_or_default();
    chapter.published_at = Timestamp::parse_rfc3339(datetime).ok();
    chapter.number = chapter.key.parse::<f64>().ok();
    Some(chapter)
}

/// The chapter id out of a Royal Road chapter URL path
/// (`…/chapter/{id}[/slug]`).
fn chapter_key_of(url: &Url) -> Option<&str> {
    let segments: Vec<&str> = url.path_segments()?.collect();
    for pair in segments.windows(2) {
        if pair[0] == "chapter" && pair[1].parse::<u64>().is_ok() {
            return Some(pair[1]);
        }
    }
    None
}

/// Sorts ascending publication order; numeric keys compare numerically.
fn sort_oldest_first(chapters: &mut [ChapterRef]) {
    chapters.sort_by(|a, b| {
        a.published_at.cmp(&b.published_at).then_with(|| {
            num_key(&a.key)
                .cmp(&num_key(&b.key))
                .then_with(|| a.key.cmp(&b.key))
        })
    });
}

fn num_key(key: &str) -> u64 {
    key.parse::<u64>().unwrap_or(u64::MAX)
}

/// Extracts the chapter body (and title) from a chapter page.
fn extract_chapter_body(html: &Html, base_url: Url) -> Option<ChapterBody> {
    let content = html
        .select(&SEL_CHAPTER_CONTENT)
        .next()
        .or_else(|| html.select(&SEL_PORTLET).next())?;
    let inner = content.inner_html();
    let title = html
        .select(&SEL_CHAPTER_TITLE)
        .next()
        .or_else(|| html.select(&SEL_H1).next())
        .map(|t| t.text().collect::<String>().trim().to_string())
        .filter(|t| !t.is_empty());
    Some(ChapterBody::Text(HtmlFragment {
        html: inner,
        base_url: Some(base_url),
        title,
    }))
}

/// Metadata from the fiction page: `application/ld+json` where available, the
/// classic selectors as fallback.
fn fiction_metadata(html: &Html) -> SeriesInfo {
    for script in html.select(&SEL_LDJSON) {
        let raw = script.text().collect::<String>();
        let Ok(value) = serde_json::from_str::<serde_json::Value>(raw.trim()) else {
            continue;
        };
        if value.get("@type").and_then(|t| t.as_str()) != Some("Book") {
            continue;
        }
        let mut info = SeriesInfo::default();
        if let Some(name) = value.get("name").and_then(|v| v.as_str()) {
            info.title = name.to_string();
        }
        info.author = ldjson_person(&value, "author").unwrap_or_default();
        if let Some(desc) = value.get("description").and_then(|v| v.as_str()) {
            info.description = desc.to_string();
        }
        info.cover_url = value
            .get("image")
            .and_then(|v| v.as_str())
            .and_then(absolute_royalroad_url);
        info.tags = ldjson_strings(&value, "genre");
        info.status = fiction_status(html);
        return info;
    }
    // Fallbacks, mirroring the legacy Go selectors.
    let mut info = SeriesInfo {
        title: text_of_first(html, &SEL_FIC_TITLE),
        author: text_of_first(html, &SEL_FIC_AUTHOR),
        description: text_of_first(html, &SEL_FIC_DESC),
        ..SeriesInfo::default()
    };
    info.cover_url = html
        .select(&SEL_FIC_COVER)
        .next()
        .and_then(|img| img.attr("src"))
        .and_then(absolute_royalroad_url);
    info.status = fiction_status(html);
    info
}

fn fiction_status(html: &Html) -> PublishStatus {
    // The fiction page and the list blurbs both expose a status badge.
    html.select(&SEL_LIST_STATUS)
        .next()
        .map_or(PublishStatus::Unknown, |s| {
            parse_status(&s.text().collect::<String>())
        })
}

fn text_of_first(html: &Html, selector: &Selector) -> String {
    html.select(selector)
        .next()
        .map(|el| el.text().collect::<String>().trim().to_string())
        .unwrap_or_default()
}

fn ldjson_person(value: &serde_json::Value, field: &str) -> Option<String> {
    match value.get(field) {
        Some(serde_json::Value::String(s)) => Some(s.clone()),
        Some(serde_json::Value::Array(items)) => items.iter().find_map(|v| match v {
            serde_json::Value::String(s) => Some(s.clone()),
            other => other.get("name").and_then(|n| n.as_str()).map(String::from),
        }),
        Some(other) => other.get("name").and_then(|n| n.as_str()).map(String::from),
        None => None,
    }
}

fn ldjson_strings(value: &serde_json::Value, field: &str) -> Vec<String> {
    match value.get(field) {
        Some(serde_json::Value::String(s)) => vec![s.clone()],
        Some(serde_json::Value::Array(items)) => items
            .iter()
            .filter_map(|v| v.as_str().map(ToOwned::to_owned))
            .collect(),
        _ => Vec::new(),
    }
}

fn absolute_royalroad_url(src: &str) -> Option<Url> {
    let src = src.trim();
    let full = if let Some(rest) = src.strip_prefix("//") {
        format!("https://{rest}")
    } else if src.starts_with('/') {
        format!("https://www.royalroad.com{src}")
    } else {
        src.to_string()
    };
    Url::parse(&full).ok()
}

fn parse_status(text: &str) -> PublishStatus {
    let text = text.trim().to_ascii_lowercase();
    if text.contains("complete") {
        PublishStatus::Completed
    } else if text.contains("hiatus") {
        PublishStatus::Hiatus
    } else if text.contains("ongoing") || text.contains("active") {
        PublishStatus::Ongoing
    } else {
        PublishStatus::Unknown
    }
}

/// Parses one search/browse page into hits (`.fiction-list-item` blurbs).
fn parse_fiction_list(html: &Html) -> Vec<SearchHit> {
    html.select(&SEL_LIST_ITEM)
        .filter_map(|item| fiction_list_hit(item))
        .collect()
}

fn fiction_list_hit(item: ElementRef<'_>) -> Option<SearchHit> {
    let title_link = item.select(&SEL_LIST_TITLE).next()?;
    let href = title_link.attr("href")?;
    let linked = absolute_royalroad_url(href)?;
    let id = linked
        .path_segments()?
        .nth(1)
        .filter(|id| id.parse::<u64>().is_ok())?
        .to_string();
    // Canonical form: bare /fiction/{id}, no slug.
    let url = fiction_url(&id).ok()?;
    let title = title_link.text().collect::<String>().trim().to_string();
    if title.is_empty() {
        return None;
    }
    let mut info = SeriesInfo {
        title,
        author: text_of_first_ref(item, &SEL_LIST_AUTHOR),
        description: text_of_first_ref(item, &SEL_LIST_SUMMARY),
        status: item
            .select(&SEL_LIST_STATUS)
            .next()
            .map_or(PublishStatus::Unknown, |s| {
                parse_status(&s.text().collect::<String>())
            }),
        ..SeriesInfo::default()
    };
    info.cover_url = item
        .select(&SEL_LIST_COVER)
        .next()
        .and_then(|img| img.attr("src"))
        .and_then(absolute_royalroad_url);
    info.tags = item
        .select(&SEL_LIST_TAG)
        .map(|t| t.text().collect::<String>().trim().to_string())
        .filter(|t| !t.is_empty())
        .collect();
    if let Some(rating) = item
        .select(&SEL_LIST_STAR)
        .next()
        .and_then(|s| s.attr("data-rating"))
        .and_then(|r| r.trim().parse::<f64>().ok())
    {
        info.extras.insert(
            "rating".into(),
            serde_json::Value::from((rating * 100.0).round() / 100.0),
        );
    }
    Some(SearchHit {
        source: SourceRef::new(ProviderId::builtin("royalroad"), id, url),
        info,
        chapter_count: None,
        updated_at: None,
    })
}

fn text_of_first_ref(scope: ElementRef<'_>, selector: &Selector) -> String {
    scope
        .select(selector)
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

/// Recording session for the Royal Road fixtures. Run with
/// `WFP_RECORD=1 cargo test -p wf-engines -- --ignored --nocapture`.
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod record_tests {
    use super::record::{CHROME_UA, Recorder, require_env};
    use super::{chapter_url, feed_url, fiction_url};
    use std::path::Path;
    use std::time::Duration;
    use url::Url;

    fn fixtures_dir() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/royalroad")
    }

    #[test]
    #[ignore = "records live fixtures; run with WFP_RECORD=1 cargo test -- --ignored"]
    fn royalroad_record_fixtures() {
        if require_env().is_err() {
            return;
        }
        let rec = Recorder::new(fixtures_dir(), CHROME_UA, Duration::from_secs(2));

        // 1. The syndication feed (the steady-state poll).
        let feed = rec
            .record("feed", feed_url("21220").unwrap().as_ref(), &[])
            .unwrap_or_else(|e| panic!("feed: {e}"));
        assert!(!feed.refused(), "royalroad refused the feed request");

        // 2. The fiction page (full list + metadata). The bare id URL; curl
        //    follows the 302 to the slug form and the body is stored under the
        //    URL the engine actually requests.
        let fiction = rec
            .record("fiction", fiction_url("21220").unwrap().as_ref(), &[])
            .unwrap_or_else(|e| panic!("fiction page: {e}"));
        assert!(!fiction.refused(), "royalroad refused the fiction page");

        // 3. Search and browse pages.
        let search_url = Url::parse_with_params(
            "https://www.royalroad.com/fictions/search",
            &[("page", "1"), ("search", "mother of learning")],
        )
        .unwrap();
        let search = rec
            .record("search", search_url.as_str(), &[])
            .unwrap_or_else(|e| panic!("search: {e}"));
        assert!(!search.refused(), "royalroad refused the search page");

        let browse_url = Url::parse_with_params(
            "https://www.royalroad.com/fictions/trending",
            &[("page", "1")],
        )
        .unwrap();
        let browse = rec
            .record("browse", browse_url.as_str(), &[])
            .unwrap_or_else(|e| panic!("browse: {e}"));
        assert!(!browse.refused(), "royalroad refused the browse page");

        // 4. The chapter page of the newest chapter in the recorded feed.
        let chapter_id = newest_guid(&String::from_utf8_lossy(&feed.body))
            .unwrap_or_else(|| panic!("no guid in recorded feed"));
        let chapter = rec
            .record("chapter", chapter_url(&chapter_id).unwrap().as_ref(), &[])
            .unwrap_or_else(|e| panic!("chapter: {e}"));
        assert!(!chapter.refused(), "royalroad refused the chapter page");
    }

    fn newest_guid(feed_xml: &str) -> Option<String> {
        feed_xml
            .split("<guid isPermaLink=\"false\">")
            .nth(1)?
            .split('<')
            .next()
            .map(ToOwned::to_owned)
    }
}
