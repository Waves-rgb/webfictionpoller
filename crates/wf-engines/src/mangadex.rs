//! The `MangaDex` engine.
//!
//! `MangaDex` is a keyless JSON:API at `https://api.mangadex.org`. It never
//! returns validators (no `ETag`/`Last-Modified` anywhere — verified live), so
//! change detection is the body-hash path: a `limit=5` newest-first feed poll
//! (~0.5 KB gzipped) is hashed against the previous listing's hash, and an
//! identical body short-circuits into `NotModified` without being parsed.
//!
//! Page URLs are resolved lazily through `GET /at-home/server/{chapterId}`:
//! the at-home `baseUrl` expires after ~15 minutes and is per-request, so
//! [`Engine::content`] only emits a hint (the chapter UUID) and
//! [`Engine::resolve_pages`] derives fresh page URLs when the reader opens the
//! chapter. Never persist a `baseUrl`-qualified page URL.
//!
//! Licensed ("link-out") chapters carry an `externalUrl` and no pages. They
//! are kept as chapters with `extras.external_url = true`, the publisher link
//! as their URL and a page count of 0, instead of being dropped — the legacy
//! engine dropped them and lost "new chapter" events for licensed titles.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde::Deserialize;
use url::Url;
use wf_core::fetch::{Accept, RouteClass};
use wf_core::ids::providers;
use wf_core::kinds::{Kind, PublishStatus};
use wf_core::time::Timestamp;
use wf_core::{Error, Result};
use wf_engine::client::Doc;
use wf_engine::types::{
    ChapterBody, ChapterList, ChapterRef, PageManifest, PageRef, SearchHit, SeriesInfo, SourceRef,
    Window,
};
use wf_engine::{
    Cadence, Capabilities, ContentState, Ctx, Descriptor, Engine, EngineOptions, Fetched, ListMode,
    ListState, RateSpec, SearchQuery,
};

/// API base.
const API: &str = "https://api.mangadex.org";
/// Uploads base for cover thumbnails.
const UPLOADS: &str = "https://uploads.mangadex.org/covers";
/// A descriptive User-Agent (the API forbids spoofed or absent ones).
const USER_AGENT: &str = "webfictionpoller/0.1 (manga chapter tracker; +https://github.com/linuxnoodle/webfictionpoller)";
/// Tail-poll feed size.
const TAIL_LIMIT: usize = 5;
/// Feed endpoints are the one place the API allows `limit=500`.
const FULL_PAGE_LIMIT: usize = 500;
/// Collection queries reject `offset + size > 10000`.
const MAX_OFFSET: usize = 10_000;
/// Search/browse page size.
const SEARCH_LIMIT: u32 = 25;

/// Creates the `MangaDex` engine.
#[must_use]
pub fn engine() -> Arc<dyn Engine> {
    Arc::new(MangaDex::new())
}

struct MangaDex {
    desc: Descriptor,
}

impl MangaDex {
    fn new() -> Self {
        Self {
            desc: Descriptor::new(
                providers::MANGADEX,
                "MangaDex",
                "https://mangadex.org",
                Kind::Comic,
            )
            .capabilities(Capabilities {
                list: true,
                content: true,
                pages: true,
                search: true,
                browse: true,
            })
            .rate(RateSpec::per_second(2.0).burst(4).concurrent(4))
            .cadence(Cadence::around(Duration::from_mins(60))),
        }
    }

    fn hit_from_manga(&self, manga: &MangaData) -> Result<SearchHit> {
        let cover = cover_file_of(manga).and_then(|file| cover_thumb_url(&manga.id, file));
        Ok(SearchHit {
            source: SourceRef::new(
                self.desc.provider.clone(),
                manga.id.clone(),
                title_site_url(&manga.id)?,
            ),
            info: build_info(manga, cover),
            chapter_count: None,
            updated_at: None,
        })
    }

    /// The cheap tail poll: a `limit=5` newest-first feed whose body is
    /// hashed. When the body is identical to the previous poll nothing is
    /// parsed and no metadata is fetched (~0.5 KB unchanged cost; the API
    /// never answers 304).
    async fn list_tail(
        &self,
        cx: &mut Ctx<'_>,
        src: &SourceRef,
        prev: Option<&ListState>,
        langs: &[String],
        ratings: &[String],
    ) -> Result<Fetched<ChapterList>> {
        let url = tail_feed_url(&src.ext_id, langs, ratings)?;
        let doc = match get_json(cx, &url).listing().list_state(prev).send().await? {
            Fetched::Modified(doc) => doc,
            Fetched::NotModified => return Ok(Fetched::NotModified),
        };

        let parsed: Collection<ChapterData> = doc.json()?;
        let mut chapters = parse_chapters(&parsed.data)?;
        sort_oldest_first(&mut chapters);
        let newest_key = chapters.last().map(|c| c.key.clone());
        let info = self.metadata(cx, &src.ext_id).await?;

        Ok(Fetched::Modified(ChapterList {
            info,
            chapters,
            state: ListState {
                validators: doc.validators.clone(),
                body_hash: Some(doc.body_hash.clone()),
                newest_key,
                complete: false,
                engine: None,
            },
            window: Window::Tail,
        }))
    }

    /// The full list: the same feed paginated ascending (`limit=500` per
    /// page), keeping licensed link-out chapters and excluding
    /// future-scheduled ones. Always body-backed (never `NotModified`).
    async fn list_full(
        &self,
        cx: &mut Ctx<'_>,
        src: &SourceRef,
        langs: &[String],
        ratings: &[String],
    ) -> Result<Fetched<ChapterList>> {
        let mut chapters: Vec<ChapterRef> = Vec::new();
        let mut total: Option<usize> = None;
        let mut offset = 0;
        // Assigned on every loop pass before the break, so read-after-loop is
        // definite-initialisation-safe.
        let mut last_hash;
        loop {
            let url = full_feed_url(&src.ext_id, offset, langs, ratings)?;
            let doc = get_json(cx, &url).listing().send_doc().await?;
            last_hash = Some(doc.body_hash.clone());
            let parsed: Collection<ChapterData> = doc.json()?;
            total = total.or(Some(parsed.total));
            let page_len = parsed.data.len();
            chapters.append(&mut parse_chapters(&parsed.data)?);
            offset += page_len;
            if page_len == 0 || offset >= total.unwrap_or(0) || offset >= MAX_OFFSET {
                break;
            }
        }
        sort_oldest_first(&mut chapters);
        let newest_key = chapters.last().map(|c| c.key.clone());
        let info = self.metadata(cx, &src.ext_id).await?;

        Ok(Fetched::Modified(ChapterList {
            info,
            chapters,
            state: ListState {
                validators: None,
                body_hash: last_hash,
                newest_key,
                complete: true,
                engine: None,
            },
            window: Window::Full,
        }))
    }

    /// Work metadata: `GET /manga/{id}` (edge-cached ~30 days) plus the cover
    /// listing. These two requests are only paid on polls that saw a change.
    async fn metadata(&self, cx: &mut Ctx<'_>, id: &str) -> Result<SeriesInfo> {
        let url = manga_url(id)?;
        let doc = get_json(cx, &url).send_doc().await?;
        let manga: Single<MangaData> = doc.json()?;

        let cover = match get_json(cx, &cover_list_url(id)?).send_doc().await {
            Ok(cover_doc) => {
                cover_from_response(&cover_doc)?.and_then(|file| cover_thumb_url(id, &file))
            }
            // A cover failure must not lose the chapter list.
            Err(_) => None,
        };
        Ok(build_info(&manga.data, cover))
    }
}

#[async_trait]
impl Engine for MangaDex {
    fn descriptor(&self) -> &Descriptor {
        &self.desc
    }

    /// The site, the JSON:API and the cover host: [`API`] and [`UPLOADS`].
    fn hosts(&self) -> Vec<String> {
        [
            "mangadex.org",
            "api.mangadex.org",
            "uploads.mangadex.org",
        ]
        .iter()
        .map(|host| (*host).to_owned())
        .collect()
    }

    /// Recognises `/title/{uuid}[/{slug}]` and `/manga/{uuid}[/{slug}]` on
    /// `mangadex.org` (canonicalised to `/title/{uuid}`). A `/chapter/{uuid}`
    /// URL identifies no work by itself, so it is rejected here and handled
    /// by [`Engine::chapter_key`] instead.
    fn parse_url(&self, url: &Url) -> Option<SourceRef> {
        let host = url.host_str()?;
        if !is_site_host(host) {
            return None;
        }
        let mut segments = url.path_segments()?;
        let kind = segments.next()?;
        if kind != "title" && kind != "manga" {
            return None;
        }
        let id = segments.next().filter(|id| !id.is_empty())?;
        let canonical = title_site_url(id).ok()?;
        Some(SourceRef::new(self.desc.provider.clone(), id, canonical))
    }

    /// The chapter UUID is the stable key.
    fn chapter_key(&self, url: &Url) -> Option<String> {
        let host = url.host_str()?;
        if !is_site_host(host) {
            return None;
        }
        let mut segments = url.path_segments()?;
        if segments.next()? != "chapter" {
            return None;
        }
        segments
            .next()
            .filter(|id| !id.is_empty())
            .map(String::from)
    }

    async fn list(
        &self,
        cx: &mut Ctx<'_>,
        src: &SourceRef,
        mode: ListMode,
        prev: Option<&ListState>,
    ) -> Result<Fetched<ChapterList>> {
        let langs = languages(&cx.options);
        let ratings = content_ratings(&cx.options);
        match mode {
            ListMode::Tail => self.list_tail(cx, src, prev, &langs, &ratings).await,
            ListMode::Full => self.list_full(cx, src, &langs, &ratings).await,
            ListMode::Auto => {
                if prev.is_some_and(|p| p.complete) {
                    self.list_tail(cx, src, prev, &langs, &ratings).await
                } else {
                    self.list_full(cx, src, &langs, &ratings).await
                }
            }
        }
    }

    /// `MangaDex` pages are never emitted eagerly: the at-home base URL expires
    /// after ~15 minutes. Hosted chapters get a `Pages` manifest whose hint is
    /// the chapter UUID; licensed link-out chapters are `Unavailable`.
    async fn content(
        &self,
        _cx: &mut Ctx<'_>,
        _src: &SourceRef,
        chapter: &ChapterRef,
        _prev: Option<&ContentState>,
    ) -> Result<Fetched<ChapterBody>> {
        if chapter.extras.contains_key("external_url") {
            return Ok(Fetched::Modified(ChapterBody::Unavailable {
                reason: "licensed chapter, hosted on the publisher's reader".to_string(),
            }));
        }
        Ok(Fetched::Modified(ChapterBody::Pages(PageManifest {
            pages: Vec::new(),
            hint: Some(serde_json::json!({ "chapter_id": chapter.key })),
        })))
    }

    /// Resolves the page manifest through `GET /at-home/server/{chapterId}`
    /// (≤ 40 requests/min documented): `baseUrl` + `chapter.hash` +
    /// `chapter.data[]` → `{baseUrl}/data/{hash}/{file}`.
    async fn resolve_pages(
        &self,
        cx: &mut Ctx<'_>,
        _src: &SourceRef,
        chapter: &ChapterRef,
        hint: &serde_json::Value,
    ) -> Result<PageManifest> {
        let chapter_id = hint
            .get("chapter_id")
            .and_then(serde_json::Value::as_str)
            .unwrap_or(chapter.key.as_str());
        let url = Url::parse(&format!("{API}/at-home/server/{chapter_id}"))?;
        let doc = get_json(cx, &url).send_doc().await?;
        let at_home: AtHome = doc.json()?;
        if at_home.base_url.is_empty() || at_home.chapter.hash.is_empty() {
            return Err(Error::UnexpectedContent {
                url: url.to_string(),
                reason: "at-home response carries no baseUrl or chapter hash".to_string(),
            });
        }
        let base = at_home.base_url.trim_end_matches('/');
        let pages = at_home
            .chapter
            .data
            .iter()
            .enumerate()
            .filter_map(|(i, file)| {
                let url =
                    Url::parse(&format!("{base}/data/{}/{}", at_home.chapter.hash, file)).ok()?;
                let index = u32::try_from(i).ok()?;
                Some(PageRef {
                    index,
                    url: Some(url),
                    width: None,
                    height: None,
                })
            })
            .collect();
        Ok(PageManifest { pages, hint: None })
    }

    /// `GET /manga?title={q}&limit=…&hasAvailableChapters=true&
    /// contentRating[]=…&includes[]=cover_art`.
    async fn search(&self, cx: &mut Ctx<'_>, query: &SearchQuery) -> Result<Vec<SearchHit>> {
        if query.text.trim().is_empty() {
            return Ok(Vec::new());
        }
        let url = search_url(query, &content_ratings(&cx.options))?;
        let doc = get_json(cx, &url)
            .route(RouteClass::Search)
            .send_doc()
            .await?;
        let parsed: Collection<MangaData> = doc.json()?;
        let mut hits = Vec::new();
        for manga in &parsed.data {
            hits.push(self.hit_from_manga(manga)?);
        }
        Ok(hits)
    }

    /// Browse: `popular` (`order[followedCount]=desc`), `latest`
    /// (`order[updatedAt]=desc`), `rating` (`order[rating]=desc`).
    async fn browse(&self, cx: &mut Ctx<'_>, list: &str, page: u32) -> Result<Vec<SearchHit>> {
        let url = browse_url(list, page.max(1), &content_ratings(&cx.options))?;
        let doc = get_json(cx, &url)
            .route(RouteClass::Search)
            .send_doc()
            .await?;
        let parsed: Collection<MangaData> = doc.json()?;
        let mut hits = Vec::new();
        for manga in &parsed.data {
            hits.push(self.hit_from_manga(manga)?);
        }
        Ok(hits)
    }
}

// ---------------------------------------------------------------------------
// Options
// ---------------------------------------------------------------------------

/// `translated_languages` from the provider options, default `["en"]`.
fn languages(options: &EngineOptions) -> Vec<String> {
    options
        .str_list("translated_languages")
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| vec!["en".to_string()])
}

/// `content_ratings` from the provider options. The default never includes
/// `pornographic`: that rating is only sent when the user opted in.
fn content_ratings(options: &EngineOptions) -> Vec<String> {
    options
        .str_list("content_ratings")
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| {
            vec![
                "safe".to_string(),
                "suggestive".to_string(),
                "erotica".to_string(),
            ]
        })
}

// ---------------------------------------------------------------------------
// URLs
// ---------------------------------------------------------------------------

fn build_url(base: &str, params: &[(&str, String)]) -> Result<Url> {
    let mut url = Url::parse(base)?;
    for (k, v) in params {
        url.query_pairs_mut().append_pair(k, v);
    }
    Ok(url)
}

/// The tail poll feed, newest first:
/// `feed?limit=5&order[readableAt]=desc&translatedLanguage[]=…&
/// includeExternalUrl=0&includeFutureUpdates=0&contentRating[]=…`.
fn tail_feed_url(id: &str, langs: &[String], ratings: &[String]) -> Result<Url> {
    let mut params: Vec<(&str, String)> = vec![
        ("limit", TAIL_LIMIT.to_string()),
        ("order[readableAt]", "desc".to_string()),
    ];
    params.extend(langs.iter().map(|l| ("translatedLanguage[]", l.clone())));
    params.push(("includeExternalUrl", "0".to_string()));
    params.push(("includeFutureUpdates", "0".to_string()));
    params.extend(ratings.iter().map(|r| ("contentRating[]", r.clone())));
    build_url(&format!("{API}/manga/{id}/feed"), &params)
}

/// The full feed, oldest first, keeping external chapters:
/// `feed?limit=500&offset=…&order[readableAt]=asc&…&includeExternalUrl=1&
/// includeFutureUpdates=0&…&includes[]=scanlation_group`.
fn full_feed_url(id: &str, offset: usize, langs: &[String], ratings: &[String]) -> Result<Url> {
    let mut params: Vec<(&str, String)> = vec![
        ("limit", FULL_PAGE_LIMIT.to_string()),
        ("offset", offset.to_string()),
        ("order[readableAt]", "asc".to_string()),
    ];
    params.extend(langs.iter().map(|l| ("translatedLanguage[]", l.clone())));
    params.push(("includeExternalUrl", "1".to_string()));
    params.push(("includeFutureUpdates", "0".to_string()));
    params.extend(ratings.iter().map(|r| ("contentRating[]", r.clone())));
    params.push(("includes[]", "scanlation_group".to_string()));
    build_url(&format!("{API}/manga/{id}/feed"), &params)
}

/// Work detail (edge-cached ~30 days); author and artist ride along as
/// relationships.
fn manga_url(id: &str) -> Result<Url> {
    build_url(
        &format!("{API}/manga/{id}"),
        &[
            ("includes[]", "author".to_string()),
            ("includes[]", "artist".to_string()),
        ],
    )
}

/// Cover listing; `order[volume]=asc` puts the earliest (main) cover first.
fn cover_list_url(id: &str) -> Result<Url> {
    build_url(
        &format!("{API}/cover"),
        &[
            ("manga[]", id.to_string()),
            ("order[volume]", "asc".to_string()),
        ],
    )
}

/// `https://uploads.mangadex.org/covers/{mangaId}/{fileName}.512.jpg` — the
/// suffix is appended to the full file name, original extension included.
fn cover_thumb_url(manga_id: &str, file_name: &str) -> Option<Url> {
    Url::parse(&format!("{UPLOADS}/{manga_id}/{file_name}.512.jpg")).ok()
}

fn search_url(query: &SearchQuery, ratings: &[String]) -> Result<Url> {
    let mut params: Vec<(&str, String)> = vec![
        ("title", query.text.clone()),
        ("limit", query.limit.min(100).to_string()),
        ("hasAvailableChapters", "true".to_string()),
    ];
    params.extend(ratings.iter().map(|r| ("contentRating[]", r.clone())));
    params.push(("includes[]", "cover_art".to_string()));
    build_url(&format!("{API}/manga"), &params)
}

fn browse_url(list: &str, page: u32, ratings: &[String]) -> Result<Url> {
    let order = match list {
        "popular" => "order[followedCount]",
        "latest" => "order[updatedAt]",
        "rating" => "order[rating]",
        other => {
            return Err(Error::invalid(format!(
                "mangadex has no \"{other}\" browse list (popular, latest, rating)"
            )));
        }
    };
    let offset = u64::from(page.saturating_sub(1)) * u64::from(SEARCH_LIMIT);
    let mut params: Vec<(&str, String)> = vec![
        ("limit", SEARCH_LIMIT.to_string()),
        ("offset", offset.to_string()),
        (order, "desc".to_string()),
        ("hasAvailableChapters", "true".to_string()),
    ];
    params.extend(ratings.iter().map(|r| ("contentRating[]", r.clone())));
    params.push(("includes[]", "cover_art".to_string()));
    build_url(&format!("{API}/manga"), &params)
}

fn title_site_url(id: &str) -> Result<Url> {
    Ok(Url::parse(&format!("https://mangadex.org/title/{id}"))?)
}

fn chapter_site_url(id: &str) -> Result<Url> {
    Ok(Url::parse(&format!("https://mangadex.org/chapter/{id}"))?)
}

fn is_site_host(host: &str) -> bool {
    host == "mangadex.org" || host == "www.mangadex.org" || host.ends_with(".mangadex.org")
}

/// A GET with the headers every `MangaDex` request shares.
fn get_json<'c, 'a>(cx: &'c Ctx<'a>, url: &Url) -> wf_engine::client::RequestBuilder<'c, 'a>
where
    'c: 'a,
{
    cx.get(url)
        .header("user-agent", USER_AGENT)
        .accept(Accept::Json)
}

// ---------------------------------------------------------------------------
// Payload shapes
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct Collection<T> {
    #[serde(default)]
    data: Vec<T>,
    #[serde(default)]
    total: usize,
}

#[derive(Deserialize)]
struct Single<T> {
    data: T,
}

#[derive(Deserialize, Default)]
struct Relationship {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    attributes: Option<RelationshipAttrs>,
}

#[derive(Deserialize, Default)]
struct RelationshipAttrs {
    #[serde(default, rename = "fileName")]
    file_name: Option<String>,
    #[serde(default)]
    name: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ChapterAttrs {
    volume: Option<String>,
    chapter: Option<String>,
    title: Option<String>,
    #[serde(rename = "translatedLanguage")]
    translated_language: Option<String>,
    #[serde(rename = "externalUrl")]
    external_url: Option<String>,
    #[serde(rename = "readableAt")]
    readable_at: Option<String>,
    pages: u32,
}

#[derive(Deserialize, Default)]
struct ChapterData {
    #[serde(default)]
    id: String,
    #[serde(default)]
    attributes: ChapterAttrs,
    #[serde(default)]
    relationships: Vec<Relationship>,
}

#[derive(Deserialize, Default)]
struct TagData {
    #[serde(default)]
    attributes: TagAttrs,
}

#[derive(Deserialize, Default)]
struct TagAttrs {
    #[serde(default)]
    name: BTreeMap<String, String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct MangaAttrs {
    title: BTreeMap<String, String>,
    #[serde(rename = "altTitles")]
    alt_titles: Vec<BTreeMap<String, String>>,
    description: BTreeMap<String, String>,
    status: Option<String>,
    year: Option<i64>,
    tags: Vec<TagData>,
    links: BTreeMap<String, String>,
}

#[derive(Deserialize, Default)]
struct MangaData {
    #[serde(default)]
    id: String,
    #[serde(default)]
    attributes: MangaAttrs,
    #[serde(default)]
    relationships: Vec<Relationship>,
}

#[derive(Deserialize, Default)]
struct AtHome {
    #[serde(default, rename = "baseUrl")]
    base_url: String,
    #[serde(default)]
    chapter: AtHomeChapter,
}

#[derive(Deserialize, Default)]
struct AtHomeChapter {
    #[serde(default)]
    hash: String,
    #[serde(default)]
    data: Vec<String>,
}

#[derive(Deserialize, Default)]
struct CoverAttrs {
    #[serde(default, rename = "fileName")]
    file_name: Option<String>,
}

#[derive(Deserialize, Default)]
struct CoverData {
    #[serde(default)]
    attributes: CoverAttrs,
}

// ---------------------------------------------------------------------------
// Parsing
// ---------------------------------------------------------------------------

/// Picks a locale value: `en` when present, else the lexicographically first
/// key (`BTreeMap` iteration is sorted, so the choice is deterministic).
fn localized(map: &BTreeMap<String, String>) -> String {
    map.get("en")
        .cloned()
        .or_else(|| map.values().next().cloned())
        .unwrap_or_default()
}

/// The display title: `title.en` when present, else the first English alt
/// title (the API often leaves `title` as the original-language name only and
/// puts the official English name among the alt titles), else the same
/// fallback [`localized`] uses.
fn display_title(attributes: &MangaAttrs) -> String {
    if let Some(en) = attributes.title.get("en").filter(|t| !t.trim().is_empty()) {
        return en.clone();
    }
    for alt in &attributes.alt_titles {
        if let Some(en) = alt.get("en").filter(|t| !t.trim().is_empty()) {
            return en.clone();
        }
    }
    localized(&attributes.title)
}

/// Converts one feed row. Future-scheduled chapters (readableAt in the
/// future, belt and braces next to the `includeFutureUpdates=0` server
/// filter) are skipped; licensed link-out chapters are kept and flagged.
fn parse_chapter(item: &ChapterData, now: Timestamp) -> Result<Option<ChapterRef>> {
    if item.id.is_empty() {
        return Ok(None);
    }
    let published_at = item
        .attributes
        .readable_at
        .as_deref()
        .map(Timestamp::parse_rfc3339)
        .transpose()?;
    if published_at.is_some_and(|at| at > now) {
        return Ok(None);
    }

    let external = item
        .attributes
        .external_url
        .clone()
        .filter(|u| !u.trim().is_empty());
    let url = if let Some(link) = &external {
        Some(Url::parse(link)?)
    } else {
        Some(chapter_site_url(&item.id)?)
    };
    let number = item
        .attributes
        .chapter
        .as_deref()
        .and_then(|c| c.trim().parse::<f64>().ok());
    let title = item
        .attributes
        .title
        .clone()
        .filter(|t| !t.trim().is_empty())
        .or_else(|| item.attributes.chapter.as_ref().map(|c| format!("Ch. {c}")))
        .unwrap_or_default();

    let mut chapter = ChapterRef::new(item.id.clone(), title);
    chapter.url = url;
    chapter.number = number;
    chapter.volume.clone_from(&item.attributes.volume);
    chapter.published_at = published_at;
    chapter.pages = Some(if external.is_some() {
        0
    } else {
        item.attributes.pages
    });
    if external.is_some() {
        chapter
            .extras
            .insert("external_url".to_string(), serde_json::Value::Bool(true));
    }
    if let Some(group) = group_name(item) {
        chapter
            .extras
            .insert("group".to_string(), serde_json::Value::String(group));
    }
    if let Some(lang) = item
        .attributes
        .translated_language
        .clone()
        .filter(|l| !l.is_empty())
    {
        chapter
            .extras
            .insert("language".to_string(), serde_json::Value::String(lang));
    }
    Ok(Some(chapter))
}

fn parse_chapters(items: &[ChapterData]) -> Result<Vec<ChapterRef>> {
    let now = Timestamp::now();
    let mut chapters = Vec::new();
    for item in items {
        if let Some(c) = parse_chapter(item, now)? {
            chapters.push(c);
        }
    }
    Ok(chapters)
}

fn group_name(item: &ChapterData) -> Option<String> {
    item.relationships
        .iter()
        .find(|r| r.kind == "scanlation_group")
        .and_then(|r| r.attributes.as_ref())
        .and_then(|a| a.name.clone())
        .filter(|n| !n.trim().is_empty())
}

/// Sorts chapters oldest first, deterministically.
fn sort_oldest_first(chapters: &mut [ChapterRef]) {
    chapters.sort_by(|a, b| {
        a.published_at
            .cmp(&b.published_at)
            .then_with(|| a.key.cmp(&b.key))
    });
}

/// Builds `SeriesInfo` from a `/manga/{id}` payload plus a cover URL.
fn build_info(data: &MangaData, cover: Option<Url>) -> SeriesInfo {
    let aliases = data
        .attributes
        .alt_titles
        .iter()
        .map(localized)
        .filter(|t| !t.is_empty())
        .collect();
    let mut author_names: Vec<String> = Vec::new();
    for rel in &data.relationships {
        if (rel.kind == "author" || rel.kind == "artist")
            && let Some(name) = rel.attributes.as_ref().and_then(|a| a.name.clone())
            && !name.trim().is_empty()
            && !author_names.contains(&name)
        {
            author_names.push(name);
        }
    }
    let tags = data
        .attributes
        .tags
        .iter()
        .map(|t| localized(&t.attributes.name))
        .filter(|t| !t.is_empty())
        .collect();

    // The `links` object is a ready-made cross-source join table.
    let mut ext_ids = BTreeMap::new();
    for (key, target) in [
        ("al", "anilist"),
        ("mal", "mal"),
        ("kt", "kitsu"),
        ("mu", "manga_updates"),
    ] {
        if let Some(v) = data
            .attributes
            .links
            .get(key)
            .filter(|v| !v.trim().is_empty())
        {
            ext_ids.insert(target.to_string(), v.clone());
        }
    }

    let status = data
        .attributes
        .status
        .as_deref()
        .map_or(PublishStatus::Unknown, PublishStatus::parse);
    let started_at = data
        .attributes
        .year
        .and_then(|y| Timestamp::parse_rfc3339(&format!("{y}-01-01T00:00:00Z")).ok());
    let mut extras = BTreeMap::new();
    if let Some(year) = data.attributes.year {
        extras.insert("year".to_string(), serde_json::Value::from(year));
    }

    SeriesInfo {
        title: display_title(&data.attributes),
        author: author_names.join(", "),
        description: localized(&data.attributes.description),
        cover_url: cover,
        kind: Kind::Comic,
        status,
        started_at,
        tags,
        aliases,
        ext_ids,
        extras,
    }
}

/// The cover file name from a `/cover` listing (first row with one).
fn cover_from_response(doc: &Doc) -> Result<Option<String>> {
    let parsed: Collection<CoverData> = doc.json()?;
    Ok(parsed.data.iter().find_map(|c| {
        c.attributes
            .file_name
            .clone()
            .filter(|f| !f.trim().is_empty())
    }))
}

/// The `cover_art` relationship file name of a manga payload (search and
/// browse responses carry the cover inline).
fn cover_file_of(manga: &MangaData) -> Option<&str> {
    manga
        .relationships
        .iter()
        .find(|r| r.kind == "cover_art")
        .and_then(|r| r.attributes.as_ref())
        .and_then(|a| a.file_name.as_deref())
        .filter(|f| !f.is_empty())
}
