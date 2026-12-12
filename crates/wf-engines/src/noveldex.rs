//! `NovelDex` (noveldex.io) — a Next.js reading platform for translated
//! web novels and comics.
//!
//! The site moved to the App Router: the legacy `#__NEXT_DATA__` parsing is
//! dead and chapter text is client-rendered. The engine therefore uses the
//! site's keyless JSON API (explicitly permitted by its `llms.txt`):
//!
//! - **Poll** (`ListMode::Tail`): `GET /api/ai/series/{slug}?chapters=none` —
//!   ~1.1 KB of metadata including `last_chapter_at` and `latest_chapter`,
//!   with a first chapters page for the actual list. The API is `no-store`
//!   (no validators), so change detection is the body-hash path built into
//!   `.listing().list_state(prev)`.
//! - **Full list**: `GET /api/ai/series/{slug}/chapters?limit=100`, paginated
//!   by `number` (the last chapter seen) until exhausted.
//! - **Content**: chapter text is not server-rendered and the keyless API
//!   does not carry it. With a v1 API key (`cx.secret("api_key")`) the engine
//!   fetches `/api/v1/series/{slug}/chapters/{number}`, whose `content` field
//!   is sanitised HTML; without a key it returns
//!   [`ChapterBody::Unavailable`].
//! - **Search**: `GET /api/ai/search?q={q}[&type=NOVEL|COMIC]`.
//!
//! Chapter key: the chapter number. Rate ≤ 2 rps; cadence target 30 min.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;
use url::Url;
use wf_core::ids::providers;
use wf_core::kinds::{Kind, PublishStatus};
use wf_core::time::Timestamp;
use wf_core::{Error, Result};
use wf_engine::types::{
    ChapterBody, ChapterList, ChapterRef, ContentState, Fetched, HtmlFragment, ListState,
    SearchHit, SearchQuery, SeriesInfo, SourceRef, Window,
};
use wf_engine::{Cadence, Capabilities, Ctx, Descriptor, Engine, ListMode, RateSpec};

const HOST: &str = "noveldex.io";
const ORIGIN: &str = "https://noveldex.io";

/// The `NovelDex` engine.
pub struct NoveldexEngine {
    desc: Descriptor,
    origin: Url,
}

/// The `NovelDex` engine.
#[must_use]
pub fn engine() -> Arc<dyn Engine> {
    let desc = Descriptor::new(providers::NOVELDEX, "NovelDex", ORIGIN, Kind::Text)
        .capabilities(Capabilities {
            list: true,
            content: true,
            pages: false,
            search: true,
            browse: false,
        })
        .rate(RateSpec::per_second(2.0).concurrent(2).burst(2))
        .cadence(Cadence::around(Duration::from_mins(30)));
    Arc::new(NoveldexEngine {
        desc,
        origin: wf_core::fetch::parse_url_or_blank(ORIGIN),
    })
}

/// `true` for `noveldex.io` and its subdomains.
fn host_matches(url: &Url) -> bool {
    url.host_str()
        .is_some_and(|h| h == HOST || h.ends_with(&format!(".{HOST}")))
}

/// Splits a `/series/{kind}/{slug}[/chapter/{n}]` path.
fn parse_series_path(path: &str) -> Option<(Kind, String)> {
    let segments: Vec<&str> = path.trim_end_matches('/').split('/').collect();
    if segments.len() < 3 || !segments[0].is_empty() || segments[1] != "series" {
        return None;
    }
    let kind = match segments[2] {
        "novel" => Kind::Text,
        "comic" => Kind::Comic,
        _ => return None,
    };
    let slug = segments[3];
    if slug.is_empty() {
        return None;
    }
    Some((kind, slug.to_string()))
}

/// Chapter number from a `/series/{kind}/{slug}/chapter/{n}` path.
fn chapter_number_from_path(path: &str) -> Option<String> {
    let segments: Vec<&str> = path.trim_end_matches('/').split('/').collect();
    if segments.len() == 6
        && segments[4] == "chapter"
        && segments[5].bytes().all(|b| b.is_ascii_digit())
    {
        Some(segments[5].to_string())
    } else {
        None
    }
}

/// Publication status from the API's free-form status strings.
fn publish_status(status: &str) -> PublishStatus {
    let lower = status.to_ascii_lowercase();
    if lower.contains("complete") {
        PublishStatus::Completed
    } else if lower.contains("hiatus") || lower.contains("paused") {
        PublishStatus::Hiatus
    } else if lower.contains("ongoing") || lower.contains("active") {
        PublishStatus::Ongoing
    } else {
        PublishStatus::Unknown
    }
}

/// Defensive JSON helpers (the API evolves; missing fields must degrade).
fn str_field<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|k| value.get(*k).and_then(Value::as_str))
}

/// JSON numbers render as strings (chapter numbers arrive as `340`).
fn scalar_field(value: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| {
        let field = value.get(*k)?;
        field.as_str().map(ToOwned::to_owned).or_else(|| {
            field
                .as_i64()
                .map(|n| n.to_string())
                .or_else(|| field.as_u64().map(|n| n.to_string()))
        })
    })
}

fn first_json_array<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a Vec<Value>> {
    for key in keys {
        if let Some(arr) = value.get(*key).and_then(Value::as_array) {
            return Some(arr);
        }
    }
    None
}

/// Kind from the API's `type` value (`WEB_NOVEL`, `COMIC`).
fn kind_from_type(kind: &str) -> Option<Kind> {
    let lower = kind.to_ascii_lowercase();
    if lower.contains("comic") {
        Some(Kind::Comic)
    } else if lower.contains("novel") {
        Some(Kind::Text)
    } else {
        None
    }
}

/// Metadata of one series as returned by `/api/ai/series/{slug}`.
#[derive(Debug, Default)]
struct SeriesMeta {
    title: String,
    author: String,
    description: String,
    cover: String,
    kind: Option<Kind>,
    status: PublishStatus,
    tags: Vec<String>,
    latest_number: Option<String>,
    latest_published_at: Option<Timestamp>,
}

fn parse_series_meta(json: &Value) -> SeriesMeta {
    let mut meta = SeriesMeta {
        kind: str_field(json, &["type", "series_type"]).and_then(kind_from_type),
        status: str_field(json, &["status"]).map_or(PublishStatus::Unknown, publish_status),
        ..SeriesMeta::default()
    };
    meta.title = str_field(json, &["title", "name"])
        .unwrap_or_default()
        .to_string();
    meta.author = str_field(json, &["author", "author_name"])
        .unwrap_or_default()
        .to_string();
    meta.description = str_field(json, &["description", "synopsis", "summary"])
        .unwrap_or_default()
        .to_string();
    meta.cover = str_field(json, &["cover", "cover_image", "cover_image_url"])
        .unwrap_or_default()
        .to_string();
    for key in ["genres", "tags"] {
        if let Some(list) = json.get(key).and_then(Value::as_array) {
            meta.tags.extend(
                list.iter()
                    .filter_map(|t| t.as_str())
                    .map(ToOwned::to_owned),
            );
        }
    }
    if let Some(latest) = json.get("latest_chapter") {
        meta.latest_number = scalar_field(latest, &["number"]);
        meta.latest_published_at =
            str_field(latest, &["published_at"]).and_then(|ts| Timestamp::parse_rfc3339(ts).ok());
    }
    meta
}

/// One chapter as returned by the chapters list / v1 chapter endpoints.
struct ApiChapter {
    number: String,
    title: String,
    published_at: Option<Timestamp>,
}

fn parse_chapter_item(item: &Value) -> Option<ApiChapter> {
    let number = scalar_field(item, &["number", "chapter_number", "chapter"])?;
    if number.is_empty() {
        return None;
    }
    Some(ApiChapter {
        number,
        title: str_field(item, &["title", "name"])
            .unwrap_or_default()
            .to_string(),
        published_at: str_field(item, &["published_at", "release_at"])
            .and_then(|ts| Timestamp::parse_rfc3339(ts).ok()),
    })
}

impl NoveldexEngine {
    /// The site origin without the trailing slash, for path joining.
    fn base(&self) -> &str {
        self.origin.as_str().trim_end_matches('/')
    }

    fn series_url(&self, slug: &str, kind: Kind) -> Url {
        wf_core::fetch::parse_url_or_blank(&format!(
            "{}/series/{}/{slug}/",
            self.base(),
            match kind {
                Kind::Comic => "comic",
                Kind::Text => "novel",
            }
        ))
    }

    fn chapters_url(&self, slug: &str, after: Option<&str>) -> Url {
        let mut url = wf_core::fetch::parse_url_or_blank(&format!(
            "{}/api/ai/series/{slug}/chapters",
            self.base()
        ));
        {
            let mut pairs = url.query_pairs_mut();
            pairs.append_pair("limit", "100");
            if let Some(number) = after {
                pairs.append_pair("number", number);
            }
        }
        url
    }

    /// Fetches one page of the chapter list.
    async fn fetch_chapter_page(
        &self,
        cx: &mut Ctx<'_>,
        slug: &str,
        at_or_below: Option<&str>,
    ) -> Result<Vec<ApiChapter>> {
        let url = self.chapters_url(slug, at_or_below);
        let doc = cx
            .get(&url)
            .route(wf_core::fetch::RouteClass::Api)
            .accept(wf_core::fetch::Accept::Json)
            .send_doc()
            .await?;
        let json: Value = doc.json()?;
        let items = first_json_array(&json, &["chapters", "results", "data"])
            .ok_or_else(|| Error::UnexpectedContent {
                url: url.to_string(),
                reason: "no chapter array in the response".into(),
            })?
            .clone();
        Ok(items.iter().filter_map(parse_chapter_item).collect())
    }

    /// The metadata + chapter pages, shared by Tail (one page) and Full (all
    /// pages). The list is keyed by chapter number, which also sorts it.
    async fn list_chapters(
        &self,
        cx: &mut Ctx<'_>,
        src: &SourceRef,
        kind: Kind,
        full: bool,
        prev: Option<&ListState>,
    ) -> Result<Fetched<ChapterList>> {
        let slug = &src.ext_id;
        let kind_word = match kind {
            Kind::Comic => "comic",
            Kind::Text => "novel",
        };

        // Metadata request doubles as the change-detection endpoint.
        let meta_url = wf_core::fetch::parse_url_or_blank(&format!(
            "{}/api/ai/series/{slug}?chapters=none",
            self.base()
        ));
        let meta_doc = cx
            .get(&meta_url)
            .listing()
            .list_state(prev)
            .route(wf_core::fetch::RouteClass::Api)
            .accept(wf_core::fetch::Accept::Json)
            .send()
            .await?;
        let (meta_json, meta_state) = match meta_doc {
            Fetched::Modified(doc) => {
                let json: Value = doc.json()?;
                (
                    json,
                    ListState {
                        validators: doc.validators.clone(),
                        body_hash: Some(doc.body_hash.clone()),
                        complete: false,
                        ..ListState::default()
                    },
                )
            }
            Fetched::NotModified => return Ok(Fetched::NotModified),
        };
        let meta = parse_series_meta(&meta_json);

        // Chapter pages. The API lists newest first; `number=N` walks to the
        // next older page. A cursor is the lowest number seen; a page that
        // yields nothing new ends the walk regardless of inclusive/exclusive
        // cursor semantics.
        let mut by_number: std::collections::BTreeMap<String, ChapterRef> =
            std::collections::BTreeMap::new();
        let mut cursor: Option<String> = None;
        let mut pages = 0;
        loop {
            let page = self.fetch_chapter_page(cx, slug, cursor.as_deref()).await?;
            let mut fresh = 0;
            let mut lowest: Option<String> = None;
            for ch in page {
                if by_number.contains_key(&ch.number) {
                    continue;
                }
                let number = ch.number.clone();
                let mut chapter = ChapterRef::new(number.clone(), ch.title);
                chapter.url = Some(wf_core::fetch::parse_url_or_blank(&format!(
                    "{}/series/{kind_word}/{slug}/chapter/{number}",
                    self.base()
                )));
                chapter.number = number.parse::<f64>().ok();
                chapter.published_at = ch.published_at;
                let is_new_lowest = lowest
                    .as_ref()
                    .is_none_or(|low| number.as_str() < low.as_str());
                if is_new_lowest {
                    lowest = Some(number.clone());
                }
                by_number.insert(number, chapter);
                fresh += 1;
            }
            pages += 1;
            if !full || fresh == 0 || lowest.is_none() || pages >= 50 {
                break;
            }
            cx.check_deadline()?;
            cursor = lowest;
        }
        // BTreeMap iteration is ascending by chapter number (oldest first).
        let chapters: Vec<ChapterRef> = by_number.values().cloned().collect();
        let newest_key = chapters.last().map(|c| c.key.clone());
        let window = if full { Window::Full } else { Window::Tail };

        let mut state = meta_state;
        state.newest_key = newest_key;
        state.complete = full;

        let info = SeriesInfo {
            title: if meta.title.is_empty() {
                slug.clone()
            } else {
                meta.title
            },
            author: meta.author,
            description: meta.description,
            cover_url: Url::parse(&meta.cover).ok(),
            // The API's own type value wins when it carries one.
            kind: meta.kind.unwrap_or(kind),
            status: meta.status,
            tags: meta.tags,
            ..SeriesInfo::default()
        };
        Ok(Fetched::Modified(ChapterList {
            info,
            chapters,
            state,
            window,
        }))
    }

    /// The v1 chapter endpoint (needs an API key).
    async fn fetch_v1_chapter(
        &self,
        cx: &mut Ctx<'_>,
        slug: &str,
        number: &str,
        key: &str,
        prev: Option<&ContentState>,
    ) -> Result<Fetched<ChapterBody>> {
        let url = wf_core::fetch::parse_url_or_blank(&format!(
            "{}/api/v1/series/{slug}/chapters/{number}",
            self.base()
        ));
        let doc = match cx
            .get(&url)
            .route(wf_core::fetch::RouteClass::Api)
            .accept(wf_core::fetch::Accept::Json)
            .header("authorization", format!("Bearer {key}"))
            .content_state(prev)
            .send()
            .await
        {
            Ok(Fetched::Modified(doc)) => doc,
            Ok(Fetched::NotModified) => return Ok(Fetched::NotModified),
            Err(Error::Status { status: 401, url }) => {
                return Err(Error::Unauthenticated(url));
            }
            Err(err) => return Err(err),
        };
        let json: Value = doc.json()?;
        let content = str_field(&json, &["content", "content_html", "body"])
            .unwrap_or_default()
            .to_string();
        if content.is_empty() {
            return Err(Error::UnexpectedContent {
                url: url.to_string(),
                reason: "v1 chapter carries no content field".into(),
            });
        }
        Ok(Fetched::Modified(ChapterBody::Text(HtmlFragment {
            html: content,
            base_url: Some(doc.url.clone()),
            title: str_field(&json, &["title"]).map(ToOwned::to_owned),
        })))
    }
}

#[async_trait]
impl Engine for NoveldexEngine {
    fn descriptor(&self) -> &Descriptor {
        &self.desc
    }

    fn parse_url(&self, url: &Url) -> Option<SourceRef> {
        if !host_matches(url) {
            return None;
        }
        let (kind, slug) = parse_series_path(url.path())?;
        Some(SourceRef::new(
            providers::NOVELDEX,
            slug.clone(),
            self.series_url(&slug, kind),
        ))
    }

    fn chapter_key(&self, url: &Url) -> Option<String> {
        if !host_matches(url) {
            return None;
        }
        chapter_number_from_path(url.path())
    }

    async fn list(
        &self,
        cx: &mut Ctx<'_>,
        src: &SourceRef,
        mode: ListMode,
        prev: Option<&ListState>,
    ) -> Result<Fetched<ChapterList>> {
        cx.check_deadline()?;
        let full = match mode {
            ListMode::Full => true,
            ListMode::Tail => false,
            ListMode::Auto => !prev.is_some_and(|p| p.newest_key.is_some() || p.complete),
        };
        // The kind is encoded in the source URL; fall back to the slug's
        // stored shape when only the canonical form survives.
        let kind = parse_series_path(src.url.path()).map_or(Kind::Text, |(k, _)| k);
        self.list_chapters(cx, src, kind, full, prev).await
    }

    async fn content(
        &self,
        cx: &mut Ctx<'_>,
        src: &SourceRef,
        chapter: &ChapterRef,
        prev: Option<&ContentState>,
    ) -> Result<Fetched<ChapterBody>> {
        cx.check_deadline()?;
        let key = cx.secret("api_key").map(ToOwned::to_owned);
        match key.as_deref() {
            Some(key) => {
                self.fetch_v1_chapter(cx, &src.ext_id, &chapter.key, key, prev)
                    .await
            }
            // Chapter text is client-rendered and the keyless API does not
            // carry it; report honestly instead of erroring.
            None => Ok(Fetched::Modified(ChapterBody::Unavailable {
                reason: "NovelDex chapter text needs a v1 API key (set api_key)".into(),
            })),
        }
    }

    async fn search(&self, cx: &mut Ctx<'_>, query: &SearchQuery) -> Result<Vec<SearchHit>> {
        let mut url = wf_core::fetch::parse_url_or_blank(&format!("{}/api/ai/search", self.base()));
        {
            let mut pairs = url.query_pairs_mut();
            pairs.append_pair("q", &query.text);
            if let Some(kind) = query.kind {
                pairs.append_pair(
                    "type",
                    match kind {
                        Kind::Comic => "COMIC",
                        Kind::Text => "NOVEL",
                    },
                );
            }
        }
        let doc = cx
            .get(&url)
            .route(wf_core::fetch::RouteClass::Search)
            .accept(wf_core::fetch::Accept::Json)
            .send_doc()
            .await?;
        let json: Value = doc.json()?;
        let results = first_json_array(&json, &["results", "data"])
            .cloned()
            .unwrap_or_default();
        let mut hits = Vec::new();
        for item in &results {
            let Some(slug) = str_field(item, &["slug"]) else {
                continue;
            };
            let kind = str_field(item, &["type"])
                .and_then(kind_from_type)
                .unwrap_or(Kind::Text);
            hits.push(SearchHit {
                source: SourceRef::new(
                    providers::NOVELDEX,
                    slug.to_string(),
                    self.series_url(slug, kind),
                ),
                info: SeriesInfo {
                    title: str_field(item, &["title", "name"])
                        .unwrap_or_default()
                        .to_string(),
                    author: str_field(item, &["author"]).unwrap_or_default().to_string(),
                    description: str_field(item, &["description", "summary"])
                        .unwrap_or_default()
                        .to_string(),
                    kind,
                    status: str_field(item, &["status"])
                        .map_or(PublishStatus::Unknown, publish_status),
                    ..SeriesInfo::default()
                },
                chapter_count: item
                    .get("chapter_count")
                    .and_then(Value::as_u64)
                    .and_then(|n| u32::try_from(n).ok()),
                updated_at: str_field(item, &["last_chapter_at", "updated_at"])
                    .and_then(|ts| Timestamp::parse_rfc3339(ts).ok()),
            });
        }
        Ok(hits)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn series_paths_parse() {
        assert_eq!(
            parse_series_path("/series/novel/omniscient-reader"),
            Some((Kind::Text, "omniscient-reader".into()))
        );
        assert_eq!(
            parse_series_path("/series/comic/solo-leveling/"),
            Some((Kind::Comic, "solo-leveling".into()))
        );
        assert_eq!(parse_series_path("/series/other/x"), None);
        assert_eq!(parse_series_path("/community/x"), None);
    }

    #[test]
    fn chapter_numbers_parse() {
        assert_eq!(
            chapter_number_from_path("/series/novel/x/chapter/42"),
            Some("42".into())
        );
        assert_eq!(chapter_number_from_path("/series/novel/x"), None);
        assert_eq!(chapter_number_from_path("/series/novel/x/chapter/x"), None);
    }

    #[test]
    fn statuses_map() {
        assert_eq!(publish_status("Ongoing"), PublishStatus::Ongoing);
        assert_eq!(publish_status("Completed"), PublishStatus::Completed);
        assert_eq!(publish_status("On Hiatus"), PublishStatus::Hiatus);
        assert_eq!(publish_status("weird"), PublishStatus::Unknown);
    }
}
