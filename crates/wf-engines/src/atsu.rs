//! The atsu.moe engine.
//!
//! atsu.moe is an anonymous same-origin JSON API at `https://atsu.moe/api`
//! (Hono RPC, Cloudflare-fronted). The dynamic API is never edge-cached and
//! never answers conditional requests, so change detection is the body-hash
//! path: `GET /api/manga/chapters?id={id}&page=1` (~1.2 KB, newest first,
//! appears scanlation-source-scoped) is hashed against the previous listing.
//! `GET /api/manga/allChapters?mangaId={id}` is the authoritative all-sources
//! list used for full listings.
//!
//! Chapter identity: only the chapter `id` (short base62) is unique — `index`
//! and `number` repeat across scanlation sources — so lists are ordered by
//! (`index`, source, `createdAt`, `id`), oldest first.
//!
//! Chapter pages are eager: `GET /api/read/chapter?mangaId=&chapterId=` gives
//! the page list with dimensions, and the images live on `cdn.atsu.moe`
//! (immutable, no hotlink protection, 304s work). Unlike `MangaDex`, these URLs
//! can be persisted.
//!
//! The internal RPC is unversioned; keep request rates far below the
//! documented 30 req/min developer-API ceiling.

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
use wf_engine::types::{
    ChapterBody, ChapterList, ChapterRef, PageManifest, PageRef, SearchHit, SeriesInfo, SourceRef,
    Window,
};
use wf_engine::{
    Cadence, Capabilities, ContentState, Ctx, Descriptor, Engine, Fetched, ListMode, ListState,
    RateSpec, SearchQuery,
};

/// Site and API base.
const BASE: &str = "https://atsu.moe";
/// Image CDN base (same zone, alias hostname).
const CDN: &str = "https://cdn.atsu.moe";
/// A descriptive User-Agent.
const USER_AGENT: &str = "webfictionpoller/0.1 (manga chapter tracker; +https://github.com/linuxnoodle/webfictionpoller)";
/// The `home2/recentlyUpdated` page size (what the site itself requests).
const RECENT_LIMIT: u32 = 12;

/// Creates the atsu.moe engine.
#[must_use]
pub fn engine() -> Arc<dyn Engine> {
    Arc::new(Atsu::new())
}

struct Atsu {
    desc: Descriptor,
}

impl Atsu {
    fn new() -> Self {
        Self {
            desc: Descriptor::new(providers::ATSU, "atsu.moe", BASE, Kind::Comic)
                .capabilities(Capabilities {
                    list: true,
                    content: true,
                    pages: true,
                    search: true,
                    browse: true,
                })
                // ≤ 0.33 rps: far below the documented 30 req/min ceiling.
                .rate(RateSpec::per_second(0.33).burst(2).concurrent(2))
                .cadence(Cadence::around(Duration::from_mins(60))),
        }
    }

    fn hit_from_doc(&self, doc: &TsDoc) -> Result<SearchHit> {
        let status = doc.status.as_deref().map(status_of);
        let aliases = doc
            .other_names
            .iter()
            .filter(|n| !n.trim().is_empty())
            .cloned()
            .collect();
        Ok(SearchHit {
            source: SourceRef::new(
                self.desc.provider.clone(),
                doc.id.clone(),
                manga_site_url(&doc.id)?,
            ),
            info: SeriesInfo {
                title: doc.title.clone().unwrap_or_default(),
                author: doc.authors.join(", "),
                description: doc.synopsis.clone().unwrap_or_default(),
                cover_url: doc.poster.as_deref().and_then(cdn_url),
                kind: Kind::Comic,
                status: status.unwrap_or(PublishStatus::Unknown),
                started_at: epoch_ms(doc.release_date.as_ref()),
                tags: doc.tags.clone(),
                aliases,
                ext_ids: BTreeMap::new(),
                extras: BTreeMap::new(),
            },
            chapter_count: doc.chapter_count,
            updated_at: None,
        })
    }

    fn hit_from_card(&self, card: &Card) -> Result<SearchHit> {
        Ok(SearchHit {
            source: SourceRef::new(
                self.desc.provider.clone(),
                card.id.clone(),
                manga_site_url(&card.id)?,
            ),
            info: SeriesInfo {
                title: card.title.clone().unwrap_or_default(),
                cover_url: card
                    .small_image
                    .as_deref()
                    .or(card.medium_image.as_deref())
                    .or(card.image.as_deref())
                    .and_then(cdn_url),
                kind: Kind::Comic,
                status: PublishStatus::Unknown,
                tags: Vec::new(),
                ..SeriesInfo::default()
            },
            chapter_count: None,
            updated_at: epoch_ms(card.updated_at.as_ref()),
        })
    }

    /// Work metadata from `/api/manga/page` (the one payload that carries the
    /// cross-source identity block).
    async fn metadata(&self, cx: &mut Ctx<'_>, id: &str) -> Result<SeriesInfo> {
        let url = manga_page_url(id)?;
        let doc = get_json(cx, &url).send_doc().await?;
        let page: MangaPageResponse = doc.json()?;
        Ok(page
            .manga_page
            .map_or_else(SeriesInfo::default, |p| p.info()))
    }

    /// The cheap poll: newest-first page 1 of the chapter feed, hashed.
    async fn list_tail(
        &self,
        cx: &mut Ctx<'_>,
        src: &SourceRef,
        prev: Option<&ListState>,
    ) -> Result<Fetched<ChapterList>> {
        let url = chapters_page_url(&src.ext_id)?;
        let doc = match get_json(cx, &url).listing().list_state(prev).send().await? {
            Fetched::Modified(doc) => doc,
            Fetched::NotModified => return Ok(Fetched::NotModified),
        };
        let parsed: ChaptersResponse = doc.json()?;
        let mut chapters = parsed
            .chapters
            .iter()
            .map(|c| c.to_chapter(&src.ext_id))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        // Newest first on the wire; oldest first for the contract, tie-broken
        // by creation time then id (there is no source column here — the page
        // is scanlation-source-scoped, so the sort key is fully
        // deterministic).
        chapters.sort_by(|a, b| {
            a.published_at
                .cmp(&b.published_at)
                .then_with(|| a.key.cmp(&b.key))
        });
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

    /// The authoritative all-sources list: every scanlation source's rows,
    /// ordered by (`index`, source, `createdAt`, `id`), oldest first.
    async fn list_full(&self, cx: &mut Ctx<'_>, src: &SourceRef) -> Result<Fetched<ChapterList>> {
        let url = all_chapters_url(&src.ext_id)?;
        let doc = get_json(cx, &url).listing().send_doc().await?;
        let parsed: AllChaptersResponse = doc.json()?;
        let mut chapters = parsed
            .chapters
            .iter()
            .map(|c| c.to_chapter(&src.ext_id))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        chapters.sort_by(|a, b| {
            let ai = a.extras.get("index").and_then(serde_json::Value::as_u64);
            let bi = b.extras.get("index").and_then(serde_json::Value::as_u64);
            ai.cmp(&bi)
                .then_with(|| {
                    let asrc = a.extras.get("source").and_then(serde_json::Value::as_str);
                    let bsrc = b.extras.get("source").and_then(serde_json::Value::as_str);
                    asrc.cmp(&bsrc)
                })
                .then_with(|| a.published_at.cmp(&b.published_at))
                .then_with(|| a.key.cmp(&b.key))
        });
        let newest_key = chapters.last().map(|c| c.key.clone());
        let info = self.metadata(cx, &src.ext_id).await?;

        Ok(Fetched::Modified(ChapterList {
            info,
            chapters,
            state: ListState {
                validators: doc.validators.clone(),
                body_hash: Some(doc.body_hash.clone()),
                newest_key,
                complete: true,
                engine: None,
            },
            window: Window::Full,
        }))
    }
}

#[async_trait]
impl Engine for Atsu {
    fn descriptor(&self) -> &Descriptor {
        &self.desc
    }

    /// The site and the image host: [`CDN`].
    fn hosts(&self) -> Vec<String> {
        ["atsu.moe", "cdn.atsu.moe"]
            .iter()
            .map(|host| (*host).to_owned())
            .collect()
    }

    /// Recognises `/manga/{id}` and `/read/{mangaId}/{chapterId}` on
    /// `atsu.moe` (a read URL names its parent work, unlike `MangaDex`).
    fn parse_url(&self, url: &Url) -> Option<SourceRef> {
        let host = url.host_str()?;
        if host != "atsu.moe" && host != "www.atsu.moe" {
            return None;
        }
        let mut segments = url.path_segments()?;
        match segments.next()? {
            "manga" => {
                let id = segments.next().filter(|id| !id.is_empty())?;
                Some(SourceRef::new(
                    self.desc.provider.clone(),
                    id,
                    manga_site_url(id).ok()?,
                ))
            }
            "read" => {
                let manga_id = segments.next().filter(|id| !id.is_empty())?;
                Some(SourceRef::new(
                    self.desc.provider.clone(),
                    manga_id,
                    manga_site_url(manga_id).ok()?,
                ))
            }
            _ => None,
        }
    }

    /// The chapter id from `/read/{mangaId}/{chapterId}`.
    fn chapter_key(&self, url: &Url) -> Option<String> {
        let host = url.host_str()?;
        if host != "atsu.moe" && host != "www.atsu.moe" {
            return None;
        }
        let mut segments = url.path_segments()?;
        if segments.next()? != "read" {
            return None;
        }
        let manga = segments.next()?;
        let chapter = segments.next()?;
        if manga.is_empty() || chapter.is_empty() {
            None
        } else {
            Some(chapter.to_string())
        }
    }

    async fn list(
        &self,
        cx: &mut Ctx<'_>,
        src: &SourceRef,
        mode: ListMode,
        prev: Option<&ListState>,
    ) -> Result<Fetched<ChapterList>> {
        match mode {
            ListMode::Tail => self.list_tail(cx, src, prev).await,
            ListMode::Full => self.list_full(cx, src).await,
            ListMode::Auto => {
                if prev.is_some_and(|p| p.complete) {
                    self.list_tail(cx, src, prev).await
                } else {
                    self.list_full(cx, src).await
                }
            }
        }
    }

    /// Eager page manifest with dimensions; images live on `cdn.atsu.moe`
    /// (immutable, hotlinkable, so the URLs can be persisted).
    async fn content(
        &self,
        cx: &mut Ctx<'_>,
        src: &SourceRef,
        chapter: &ChapterRef,
        prev: Option<&ContentState>,
    ) -> Result<Fetched<ChapterBody>> {
        let url = read_chapter_url(&src.ext_id, &chapter.key)?;
        let doc = match get_json(cx, &url).content_state(prev).send().await? {
            Fetched::Modified(doc) => doc,
            Fetched::NotModified => return Ok(Fetched::NotModified),
        };
        let parsed: ReadChapterResponse = doc.json()?;
        let read = parsed
            .read_chapter
            .ok_or_else(|| Error::UnexpectedContent {
                url: url.to_string(),
                reason: "no readChapter object in the manifest".to_string(),
            })?;
        let pages = read
            .pages
            .iter()
            .enumerate()
            .filter_map(|(i, p)| {
                let url = p.image.as_deref().and_then(cdn_url)?;
                let index = p.number.or_else(|| u32::try_from(i).ok())?;
                Some(PageRef {
                    index,
                    url: Some(url),
                    width: p.width,
                    height: p.height,
                })
            })
            .collect();
        Ok(Fetched::Modified(ChapterBody::Pages(PageManifest {
            pages,
            hint: None,
        })))
    }

    /// Typesense search: `GET /collections/manga/documents/search?q={q}&
    /// query_by=title&per_page=N` — a raw Typesense envelope whose hits carry
    /// `.document`.
    async fn search(&self, cx: &mut Ctx<'_>, query: &SearchQuery) -> Result<Vec<SearchHit>> {
        if query.text.trim().is_empty() {
            return Ok(Vec::new());
        }
        let url = search_url(query)?;
        let doc = get_json(cx, &url)
            .route(RouteClass::Search)
            .send_doc()
            .await?;
        let parsed: TypesenseResponse = doc.json()?;
        let mut hits = Vec::new();
        for hit in &parsed.hits {
            if let Some(doc) = &hit.document {
                hits.push(self.hit_from_doc(doc)?);
            }
        }
        Ok(hits)
    }

    /// Browse: `popular` (`/api/search/popular`, single page) and `latest`
    /// (`/api/home2/recentlyUpdated`, offset-paged).
    async fn browse(&self, cx: &mut Ctx<'_>, list: &str, page: u32) -> Result<Vec<SearchHit>> {
        let page = page.max(1);
        let url = match list {
            "popular" => {
                if page > 1 {
                    return Ok(Vec::new());
                }
                popular_url()?
            }
            "latest" => recently_updated_url(page)?,
            other => {
                return Err(Error::invalid(format!(
                    "atsu.moe has no \"{other}\" browse list (popular, latest)"
                )));
            }
        };
        let doc = get_json(cx, &url)
            .route(RouteClass::Search)
            .send_doc()
            .await?;
        let parsed: CardsResponse = doc.json()?;
        let mut hits = Vec::new();
        for card in &parsed.items {
            hits.push(self.hit_from_card(card)?);
        }
        Ok(hits)
    }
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

fn manga_site_url(id: &str) -> Result<Url> {
    Ok(Url::parse(&format!("{BASE}/manga/{id}"))?)
}

/// `GET /api/manga/chapters?id={id}&page=1` — newest first, one page of 50,
/// appears scanlation-source-scoped.
fn chapters_page_url(id: &str) -> Result<Url> {
    build_url(
        &format!("{BASE}/api/manga/chapters"),
        &[("id", id.to_string()), ("page", "1".to_string())],
    )
}

/// `GET /api/manga/allChapters?mangaId={id}` — all sources, epoch-ms dates.
fn all_chapters_url(id: &str) -> Result<Url> {
    build_url(
        &format!("{BASE}/api/manga/allChapters"),
        &[("mangaId", id.to_string())],
    )
}

/// `GET /api/manga/page?id={id}` — full aggregate incl. the identity block.
fn manga_page_url(id: &str) -> Result<Url> {
    build_url(&format!("{BASE}/api/manga/page"), &[("id", id.to_string())])
}

/// The site's own chapter link: `https://atsu.moe/read/{mangaId}/{chapterId}`.
fn read_url(manga_id: &str, chapter_id: &str) -> Result<Url> {
    Ok(Url::parse(&format!("{BASE}/read/{manga_id}/{chapter_id}"))?)
}

/// `GET /api/read/chapter?mangaId={id}&chapterId={cid}` — page manifest.
fn read_chapter_url(manga_id: &str, chapter_id: &str) -> Result<Url> {
    build_url(
        &format!("{BASE}/api/read/chapter"),
        &[
            ("mangaId", manga_id.to_string()),
            ("chapterId", chapter_id.to_string()),
        ],
    )
}

fn search_url(query: &SearchQuery) -> Result<Url> {
    build_url(
        &format!("{BASE}/collections/manga/documents/search"),
        &[
            ("q", query.text.clone()),
            ("query_by", "title".to_string()),
            ("per_page", query.limit.clamp(1, 50).to_string()),
        ],
    )
}

fn popular_url() -> Result<Url> {
    Url::parse(&format!("{BASE}/api/search/popular")).map_err(Error::from)
}

fn recently_updated_url(page: u32) -> Result<Url> {
    let offset = u64::from(page.saturating_sub(1)) * u64::from(RECENT_LIMIT);
    build_url(
        &format!("{BASE}/api/home2/recentlyUpdated"),
        &[
            ("offset", offset.to_string()),
            ("limit", RECENT_LIMIT.to_string()),
        ],
    )
}

/// Builds a `cdn.atsu.moe` URL from a payload path. Payloads use two shapes:
/// `/static/…` (leading slash, already absolute on the CDN) and bare
/// `posters/…`-style paths (which live under `/static/`).
fn cdn_url(path: &str) -> Option<Url> {
    let path = path.trim();
    if path.is_empty() {
        return None;
    }
    if path.starts_with("https://") || path.starts_with("http://") {
        return Url::parse(path).ok();
    }
    let full = if path.starts_with('/') {
        format!("{CDN}{path}")
    } else {
        format!("{CDN}/static/{path}")
    };
    Url::parse(&full).ok()
}

/// atsu spells statuses capitalized ("Ongoing"); the domain enum is
/// lowercase, so normalize before parsing.
fn status_of(status: &str) -> PublishStatus {
    PublishStatus::parse(&status.trim().to_ascii_lowercase())
}

/// A GET with the headers every atsu request shares.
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

/// A creation timestamp that arrives either as epoch milliseconds
/// (`allChapters`) or as an ISO 8601 string (`chapters?page=1`).
fn epoch_ms(value: Option<&serde_json::Value>) -> Option<Timestamp> {
    let value = value?;
    if let Some(ms) = value.as_i64() {
        return Some(Timestamp::from_millis(ms));
    }
    if let Some(ms) = value.as_str().and_then(|s| s.trim().parse::<i64>().ok()) {
        return Some(Timestamp::from_millis(ms));
    }
    if let Some(text) = value.as_str() {
        return Timestamp::parse_rfc3339(text).ok();
    }
    None
}

/// A row of `/api/manga/chapters?page=1` (no source column).
#[derive(Deserialize)]
struct TailChapter {
    #[serde(default)]
    id: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    number: Option<f64>,
    #[serde(default)]
    index: Option<u32>,
    #[serde(rename = "pageCount", default)]
    page_count: Option<u32>,
    #[serde(rename = "createdAt", default)]
    created_at: Option<serde_json::Value>,
}

impl TailChapter {
    /// Converts a row; `manga_id` builds the site's own chapter link.
    fn to_chapter(&self, manga_id: &str) -> Result<ChapterRef> {
        let mut chapter = ChapterRef::new(self.id.clone(), self.title.clone().unwrap_or_default());
        chapter.url = Some(read_url(manga_id, &self.id)?);
        chapter.number = self.number;
        chapter.published_at = epoch_ms(self.created_at.as_ref());
        chapter.pages = self.page_count;
        if let Some(index) = self.index {
            chapter.extras.insert("index".to_string(), index.into());
        }
        Ok(chapter)
    }
}

#[derive(Deserialize, Default)]
struct ChaptersResponse {
    #[serde(default)]
    chapters: Vec<TailChapter>,
}

/// A row of `/api/manga/allChapters` (all sources; `index` and `number`
/// repeat across sources, only `id` is unique).
#[derive(Deserialize)]
struct AllChapter {
    #[serde(default)]
    id: String,
    #[serde(rename = "scanlationMangaId", default)]
    scanlation_manga_id: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    number: Option<f64>,
    #[serde(rename = "createdAt", default)]
    created_at: Option<serde_json::Value>,
    #[serde(default)]
    index: Option<u32>,
    #[serde(rename = "pageCount", default)]
    page_count: Option<u32>,
}

impl AllChapter {
    /// Converts a row; `manga_id` builds the site's own chapter link.
    fn to_chapter(&self, manga_id: &str) -> Result<ChapterRef> {
        let mut chapter = ChapterRef::new(self.id.clone(), self.title.clone().unwrap_or_default());
        chapter.url = Some(read_url(manga_id, &self.id)?);
        chapter.number = self.number;
        chapter.published_at = epoch_ms(self.created_at.as_ref());
        chapter.pages = self.page_count;
        if let Some(index) = self.index {
            chapter.extras.insert("index".to_string(), index.into());
        }
        if let Some(source) = self
            .scanlation_manga_id
            .clone()
            .filter(|s| !s.trim().is_empty())
        {
            chapter.extras.insert("source".to_string(), source.into());
        }
        Ok(chapter)
    }
}

#[derive(Deserialize, Default)]
struct AllChaptersResponse {
    #[serde(default)]
    chapters: Vec<AllChapter>,
}

#[derive(Deserialize, Default)]
struct Author {
    #[serde(default)]
    name: Option<String>,
}

#[derive(Deserialize, Default)]
struct Named {
    #[serde(default)]
    name: Option<String>,
}

#[derive(Deserialize, Default)]
struct Poster {
    #[serde(default)]
    image: Option<String>,
}

/// `mangaPage` from `/api/manga/page`: title, synopsis, tags and the flat
/// cross-source identity block.
#[derive(Deserialize, Default)]
struct MangaPage {
    #[serde(default)]
    title: Option<String>,
    #[serde(rename = "englishTitle", default)]
    english_title: Option<String>,
    #[serde(default)]
    synopsis: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    authors: Vec<Author>,
    #[serde(default)]
    genres: Vec<Named>,
    #[serde(default)]
    tags: Vec<Named>,
    #[serde(rename = "otherNames", default)]
    other_names: Vec<String>,
    #[serde(default)]
    poster: Option<Poster>,
    #[serde(default)]
    released: Option<serde_json::Value>,
    #[serde(rename = "anilistId", default)]
    anilist_id: Option<String>,
    #[serde(rename = "malId", default)]
    mal_id: Option<String>,
    #[serde(rename = "kitsuId", default)]
    kitsu_id: Option<String>,
    #[serde(rename = "mangaUpdatesId", default)]
    manga_updates_id: Option<String>,
    #[serde(rename = "comickHid", default)]
    comick_hid: Option<String>,
    #[serde(rename = "mangaBakaId", default)]
    manga_baka_id: Option<String>,
}

impl MangaPage {
    fn info(&self) -> SeriesInfo {
        use wf_engine::types::ext_ids;

        let mut aliases = self
            .other_names
            .iter()
            .filter(|n| !n.trim().is_empty())
            .cloned()
            .collect::<Vec<_>>();
        if let Some(en) = self.english_title.clone().filter(|t| !t.trim().is_empty())
            && !aliases.contains(&en)
        {
            aliases.push(en);
        }
        let mut tags = self
            .genres
            .iter()
            .filter_map(|g| g.name.clone())
            .collect::<Vec<_>>();
        for tag in &self.tags {
            if let Some(name) = tag.name.clone().filter(|n| !n.trim().is_empty())
                && !tags.contains(&name)
            {
                tags.push(name);
            }
        }

        let mut ext_ids_map = BTreeMap::new();
        for (value, key) in [
            (self.anilist_id.clone(), ext_ids::ANILIST),
            (self.mal_id.clone(), ext_ids::MAL),
            (self.kitsu_id.clone(), ext_ids::KITSU),
            (self.manga_updates_id.clone(), ext_ids::MANGAUPDATES),
            (self.comick_hid.clone(), ext_ids::COMICK),
            (self.manga_baka_id.clone(), ext_ids::MANGABAKA),
        ] {
            if let Some(v) = value.filter(|v| !v.trim().is_empty()) {
                ext_ids_map.insert(key.to_string(), v);
            }
        }

        let status = self
            .status
            .as_deref()
            .map_or(PublishStatus::Unknown, status_of);
        let mut author_names: Vec<String> = Vec::new();
        for author in &self.authors {
            if let Some(name) = author.name.clone().filter(|n| !n.trim().is_empty())
                && !author_names.contains(&name)
            {
                author_names.push(name);
            }
        }
        let author = author_names.join(", ");

        SeriesInfo {
            title: self.title.clone().unwrap_or_default(),
            author,
            description: self.synopsis.clone().unwrap_or_default(),
            cover_url: self
                .poster
                .as_ref()
                .and_then(|p| p.image.as_deref())
                .and_then(cdn_url),
            kind: Kind::Comic,
            status,
            started_at: epoch_ms(self.released.as_ref()),
            tags,
            aliases,
            ext_ids: ext_ids_map,
            extras: BTreeMap::new(),
        }
    }
}

#[derive(Deserialize, Default)]
struct MangaPageResponse {
    #[serde(rename = "mangaPage", default)]
    manga_page: Option<MangaPage>,
}

#[derive(Deserialize, Default)]
struct ReaderPage {
    #[serde(default)]
    image: Option<String>,
    #[serde(default)]
    number: Option<u32>,
    #[serde(default)]
    width: Option<u32>,
    #[serde(default)]
    height: Option<u32>,
}

#[derive(Deserialize, Default)]
struct ReadChapter {
    #[serde(default)]
    pages: Vec<ReaderPage>,
}

#[derive(Deserialize, Default)]
struct ReadChapterResponse {
    #[serde(rename = "readChapter", default)]
    read_chapter: Option<ReadChapter>,
}

/// A document inside the Typesense search envelope.
#[derive(Deserialize, Default)]
struct TsDoc {
    #[serde(default)]
    id: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    synopsis: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    authors: Vec<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(rename = "otherNames", default)]
    other_names: Vec<String>,
    #[serde(default)]
    poster: Option<String>,
    #[serde(rename = "chapterCount", default)]
    chapter_count: Option<u32>,
    #[serde(rename = "releaseDate", default)]
    release_date: Option<serde_json::Value>,
}

#[derive(Deserialize, Default)]
struct TypesenseHit {
    #[serde(default)]
    document: Option<TsDoc>,
}

#[derive(Deserialize, Default)]
struct TypesenseResponse {
    #[serde(default)]
    hits: Vec<TypesenseHit>,
}

/// A poster card from `search/popular` / `home2/recentlyUpdated`.
#[derive(Deserialize, Default)]
struct Card {
    #[serde(default)]
    id: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    image: Option<String>,
    #[serde(rename = "smallImage", default)]
    small_image: Option<String>,
    #[serde(rename = "mediumImage", default)]
    medium_image: Option<String>,
    #[serde(default, rename = "updatedAt")]
    updated_at: Option<serde_json::Value>,
}

#[derive(Deserialize, Default)]
struct CardsResponse {
    #[serde(default)]
    items: Vec<Card>,
}
