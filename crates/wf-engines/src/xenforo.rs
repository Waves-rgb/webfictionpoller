//! `XenForo` forum engines: `SpaceBattles`, Sufficient Velocity, Questionable
//! Questing, and any other `XenForo` board via [`ForumConfig`].
//!
//! Protocol (verified live 2026-12-11/12, docs/breakdown/05 §2-4 + addendum):
//!
//! - **Poll** (`ListMode::Tail`): `GET https://{host}/threads/{slug}.{id}/threadmarks.rss`
//!   (the dot form; the slash form is a different, challenge-gated route) with
//!   `.listing().list_state(prev)` — the origin answers `If-None-Match` with a
//!   304 and 0 bytes when unchanged (`cf-cache-status: DYNAMIC`, so the 304 is
//!   true freshness, not an edge-cache artefact). The feed carries exactly 10
//!   items, newest first: threadmark label, `pubDate`, `link`
//!   (`…/page-N#post-{id}`), `guid` = canonical `https://{host}/posts/{id}`,
//!   `dc:creator`, `threadmarks:words` word count and a ~500-char
//!   `content:encoded` preview. Chapter key = post id.
//! - **Full list**: the threadmarks HTML page, trying
//!   `/threadmarks-load-range?category_id=1&min=-1&max=5000`, then
//!   `/threadmarks?…`, then `/threadmarks` (the legacy `pollThreadmarksFull`
//!   ladder). The fetch pipeline supplies the browser session `SpaceBattles`
//!   needs; a challenge that still fails surfaces here as [`Error::Blocked`]
//!   and is returned unchanged — engines never solve challenges themselves.
//! - **Restricted**: guests on Questionable Questing and on restricted threads
//!   anywhere get 403 with an `application/rss+xml` `<errors>` body. That is
//!   [`Error::Restricted`] (login cookies help), not a challenge and not
//!   transient.
//! - **Content**: `GET https://{host}/posts/{id}/` (redirects to the right
//!   page even when a stored page number went stale) →
//!   `article[data-content="post-{id}"] div.bbWrapper`, falling back to the
//!   post element by id and to XF1 `div.messageContent`.
//! - **Search**: `/search/search?keywords={q}&type=thread` (challenged for
//!   anonymous clients on `SpaceBattles` → [`Error::Blocked`]).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use quick_xml::events::Event;
use quick_xml::reader::NsReader;
use scraper::{ElementRef, Html, Selector};
use url::Url;
use wf_core::ids::{ProviderId, providers};
use wf_core::kinds::{Kind, PublishStatus};
use wf_core::time::Timestamp;
use wf_core::{Error, Result};
use wf_engine::client::Doc;
use wf_engine::types::{
    ChapterBody, ChapterList, ChapterRef, ContentState, Fetched, HtmlFragment, ListState,
    SearchHit, SearchQuery, SeriesInfo, SourceRef, Window,
};
use wf_engine::{Cadence, Capabilities, Ctx, Descriptor, Engine, ListMode, RateSpec};

/// Configuration of one `XenForo` board.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForumConfig {
    /// Engine id (`spacebattles`, `sufficientvelocity`, … or a board's own id).
    pub provider: ProviderId,
    /// Board host (`forums.spacebattles.com`).
    pub host: String,
    /// Display name.
    pub display_name: String,
}

impl ForumConfig {
    /// Configuration for one of the compiled-in boards.
    #[must_use]
    pub fn builtin(provider: ProviderId) -> Option<Self> {
        let (host, display_name) = match provider.as_str() {
            "spacebattles" => ("forums.spacebattles.com", "SpaceBattles"),
            "sufficientvelocity" => ("forums.sufficientvelocity.com", "Sufficient Velocity"),
            "questionablequesting" => ("forum.questionablequesting.com", "Questionable Questing"),
            _ => return None,
        };
        Some(Self {
            provider,
            host: host.into(),
            display_name: display_name.into(),
        })
    }
}

/// One `XenForo` board.
pub struct XenForoEngine {
    cfg: ForumConfig,
    desc: Descriptor,
    origin: Url,
}

/// `SpaceBattles`.
#[must_use]
pub fn spacebattles() -> Arc<dyn Engine> {
    forum(ForumConfig::builtin(providers::SPACEBATTLES).unwrap_or_else(fallback_config))
}

/// Sufficient Velocity.
#[must_use]
pub fn sufficientvelocity() -> Arc<dyn Engine> {
    forum(ForumConfig::builtin(providers::SUFFICIENTVELOCITY).unwrap_or_else(fallback_config))
}

/// Questionable Questing (guests are restricted; login cookies unlock it).
#[must_use]
pub fn questionablequesting() -> Arc<dyn Engine> {
    forum(ForumConfig::builtin(providers::QUESTIONABLEQUESTING).unwrap_or_else(fallback_config))
}

fn fallback_config() -> ForumConfig {
    ForumConfig {
        provider: ProviderId::custom("xenforo"),
        host: String::new(),
        display_name: "XenForo".into(),
    }
}

/// An engine for any `XenForo` board described by `cfg`.
#[must_use]
pub fn forum(cfg: ForumConfig) -> Arc<dyn Engine> {
    let homepage = format!("https://{}", cfg.host);
    let rate = if cfg.provider == providers::QUESTIONABLEQUESTING {
        RateSpec::per_second(0.5).concurrent(2).burst(2)
    } else {
        RateSpec::per_second(1.0).concurrent(4).burst(4)
    };
    let desc = Descriptor::new(
        cfg.provider.clone(),
        cfg.display_name.clone(),
        &homepage,
        Kind::Text,
    )
    .capabilities(Capabilities {
        list: true,
        content: true,
        pages: false,
        search: true,
        browse: false,
    })
    .rate(rate)
    .cadence(Cadence::around(Duration::from_mins(15)));
    let origin = wf_core::fetch::parse_url_or_blank(&homepage);
    Arc::new(XenForoEngine { cfg, desc, origin })
}

/// Maps an application-level 403 to `Restricted`: `XenForo` answers guests on
/// restricted threads (and on QQ without login cookies) with a 403 `<errors>`
/// body, which `classify` reports as a plain status error. Cloudflare
/// challenges are classified as [`Error::Blocked`] before this runs, and a
/// challenge is never Restricted.
fn restrict_403(err: Error) -> Error {
    match err {
        Error::Status { status: 403, url } => Error::Restricted(url),
        other => other,
    }
}

/// `true` when `url` lives on `host` or a subdomain of it.
fn host_matches(host: &str, url: &Url) -> bool {
    let Some(actual) = url.host_str() else {
        return false;
    };
    actual == host || actual.ends_with(&format!(".{host}"))
}

/// A `XenForo` thread, split into its URL slug (optional) and numeric id.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ThreadRef {
    slug: Option<String>,
    id: String,
}

impl ThreadRef {
    /// The canonical work path: `/threads/{slug}.{id}` or `/threads/{id}`.
    fn path(&self) -> String {
        match &self.slug {
            Some(slug) => format!("/threads/{slug}.{}", self.id),
            None => format!("/threads/{}", self.id),
        }
    }
}

fn is_xenforo_id(segment: &str) -> bool {
    !segment.is_empty() && segment.bytes().all(|b| b.is_ascii_digit())
}

/// Splits a `threads/` path segment into slug and id.
fn parse_thread_segment(segment: &str) -> Option<ThreadRef> {
    match segment.rsplit_once('.') {
        Some((slug, id)) if is_xenforo_id(id) && !slug.is_empty() => Some(ThreadRef {
            slug: Some(slug.to_string()),
            id: id.to_string(),
        }),
        _ if is_xenforo_id(segment) => Some(ThreadRef {
            slug: None,
            id: segment.to_string(),
        }),
        _ => None,
    }
}

/// Post id hidden in a URL: `#post-{id}` fragment, `/posts/{id}/` path or a
/// `post-{id}` path segment — the three shapes the legacy engine normalised.
fn post_id_from_url(url: &Url) -> Option<String> {
    if let Some(fragment) = url.fragment()
        && let Some(id) = fragment.strip_prefix("post-")
        && is_xenforo_id(id)
    {
        return Some(id.to_string());
    }
    post_id_from_path(url.path())
}

fn post_id_from_path(path: &str) -> Option<String> {
    let mut prev_was_posts = false;
    for part in path.trim_end_matches('/').split('/') {
        if prev_was_posts && is_xenforo_id(part) {
            return Some(part.to_string());
        }
        if let Some(id) = part.strip_prefix("post-")
            && is_xenforo_id(id)
        {
            return Some(id.to_string());
        }
        prev_was_posts = part == "posts";
    }
    None
}

impl XenForoEngine {
    /// The board origin without the trailing slash, for path joining.
    fn base(&self) -> &str {
        self.origin.as_str().trim_end_matches('/')
    }

    /// Parses any thread URL on this board (page numbers, `unread`/`latest`/
    /// `reader` segments, threadmarks suffixes, query parameters and post
    /// anchors are all tolerated) into its thread.
    fn thread_of(&self, url: &Url) -> Option<ThreadRef> {
        if !host_matches(&self.cfg.host, url) {
            return None;
        }
        let mut segments = url.path().trim_end_matches('/').split('/');
        while let Some(part) = segments.next() {
            if part == "threads"
                && let Some(next) = segments.next()
            {
                return parse_thread_segment(next);
            }
        }
        None
    }

    /// The threadmarks feed URL (dot form — the slash form is a different,
    /// challenge-gated route).
    fn feed_url(&self, thread: &ThreadRef) -> Url {
        wf_core::fetch::parse_url_or_blank(&format!(
            "{}{}/threadmarks.rss",
            self.base(),
            thread.path()
        ))
    }

    /// Canonical post URL; its redirect self-heals stale page numbers.
    fn post_url(&self, post_id: &str) -> Url {
        wf_core::fetch::parse_url_or_blank(&format!("{}/posts/{post_id}/", self.base()))
    }

    async fn poll_feed(
        &self,
        cx: &mut Ctx<'_>,
        thread: &ThreadRef,
        prev: Option<&ListState>,
    ) -> Result<Fetched<ChapterList>> {
        let url = self.feed_url(thread);
        let doc = match cx
            .get(&url)
            .listing()
            .list_state(prev)
            .accept(wf_core::fetch::Accept::Xml)
            .send()
            .await
        {
            Ok(Fetched::Modified(doc)) => doc,
            Ok(Fetched::NotModified) => return Ok(Fetched::NotModified),
            Err(err) => return Err(restrict_403(err)),
        };
        let (mut chapters, meta) = parse_threadmarks_feed(self.base(), doc.text().as_ref())?;
        // The feed is newest first; the contract is oldest first.
        chapters.reverse();
        chapters.sort_by_key(|a| a.published_at);

        let info = SeriesInfo {
            title: if meta.title.is_empty() {
                title_from_slug(thread)
            } else {
                meta.title.clone()
            },
            description: meta.description,
            cover_url: Url::parse(&meta.image).ok(),
            kind: Kind::Text,
            status: PublishStatus::Unknown,
            ..SeriesInfo::default()
        };
        let newest_key = chapters.last().map(|c| c.key.clone());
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

    async fn list_full(
        &self,
        cx: &mut Ctx<'_>,
        thread: &ThreadRef,
    ) -> Result<Fetched<ChapterList>> {
        let base = format!("{}{}", self.base(), thread.path());
        let attempts = [
            format!("{base}/threadmarks-load-range?category_id=1&min=-1&max=5000"),
            format!("{base}/threadmarks?category_id=1&min=-1&max=5000"),
            format!("{base}/threadmarks"),
        ];
        let mut last_err: Option<Error> = None;
        for url in attempts {
            let parsed = wf_core::fetch::parse_url_or_blank(&url);
            match cx.get(&parsed).required().send_doc().await {
                // Unknown route (older XF) — try the next rung of the ladder.
                Err(Error::NotFound(_)) => {
                    last_err = Some(Error::NotFound(url.clone()));
                }
                // Everything else (challenge, guest wall, rate limit,
                // deadline) ends the attempt: the pipeline owns escalation,
                // and retrying another URL will not help.
                Err(err) => return Err(restrict_403(err)),
                Ok(doc) => {
                    return parse_threadmarks_page(self, &doc, thread).map(Fetched::Modified);
                }
            }
        }
        Err(last_err.unwrap_or_else(|| Error::NotFound(base.clone())))
    }
}

/// Raw fields of one threadmarks RSS item.
#[derive(Default)]
struct FeedItem {
    title: String,
    link: String,
    guid: String,
    creator: String,
    words: String,
    content: String,
    pub_date: String,
}

impl FeedItem {
    fn set(&mut self, field: &str, value: String) {
        match field {
            "title" => self.title = value,
            "link" => self.link = value,
            "guid" => self.guid = value,
            "creator" => self.creator = value,
            "words" => self.words = value,
            "encoded" => self.content = value,
            "pubdate" => self.pub_date = value,
            _ => {}
        }
    }
}

/// Feed-level fields.
#[derive(Default)]
struct FeedMeta {
    title: String,
    description: String,
    image: String,
}

impl FeedMeta {
    fn set(&mut self, field: &str, value: String) {
        match field {
            "title" => self.title = value,
            "description" => self.description = value,
            "url" => self.image = value,
            _ => {}
        }
    }
}

/// The RSS field a local element name feeds (`content:encoded` → `encoded`,
/// `dc:creator` → `creator`, `threadmarks:words` → `words`, …). Case
/// insensitive: local names arrive as written (`pubDate`).
fn field_name(local: &str) -> &'static str {
    for (raw, field) in [
        ("title", "title"),
        ("description", "description"),
        ("pubdate", "pubdate"),
        ("link", "link"),
        ("guid", "guid"),
        ("creator", "creator"),
        ("words", "words"),
        ("encoded", "encoded"),
    ] {
        if local.eq_ignore_ascii_case(raw) {
            return field;
        }
    }
    "url"
}

/// `true` when the local name is one of the feed fields the engine reads.
fn is_rss_field(local: &str) -> bool {
    local.eq_ignore_ascii_case(field_name(local)) || local.eq_ignore_ascii_case("url")
}

/// A streaming RSS field collector: accumulates escaped text, entity
/// references and CDATA sections, then unescapes on completion.
#[derive(Default)]
struct TextField {
    escaped: String,
    cdata: String,
    active: Option<&'static str>,
}

impl TextField {
    fn begin(&mut self, field: &'static str) {
        self.escaped.clear();
        self.cdata.clear();
        self.active = Some(field);
    }

    fn push_text(&mut self, escaped: &str) {
        self.escaped.push_str(escaped);
    }

    fn push_ref(&mut self, r#ref: &str) {
        self.escaped.push('&');
        self.escaped.push_str(r#ref);
        self.escaped.push(';');
    }

    fn push_cdata(&mut self, raw: &str) {
        self.cdata.push_str(raw);
    }

    /// Finishes the field, returning its decoded text (empty when idle).
    fn finish(&mut self) -> Option<(&'static str, String)> {
        let field = self.active.take()?;
        let mut text = std::mem::take(&mut self.escaped);
        if !text.is_empty()
            && let Ok(unescaped) = quick_xml::escape::unescape(&text)
        {
            text = unescaped.into_owned();
        }
        text.push_str(&self.cdata);
        Some((field, text.trim().to_string()))
    }
}

/// Parses a threadmarks RSS document. `<threadmarks:words>` and the other
/// extensions are not exposed by `feed-rs`, so the feed is parsed with
/// `quick-xml` directly, matching on local names.
fn dispatch(meta: &mut FeedMeta, item: &mut Option<FeedItem>, field: &mut TextField) {
    if let Some((name, value)) = field.finish() {
        if let Some(it) = item {
            it.set(name, value);
        } else {
            meta.set(name, value);
        }
    }
}

fn parse_threadmarks_feed(base: &str, text: &str) -> Result<(Vec<ChapterRef>, FeedMeta)> {
    let mut reader = NsReader::from_str(text);
    reader.config_mut().trim_text(true);

    let mut meta = FeedMeta::default();
    let mut items: Vec<FeedItem> = Vec::new();
    let mut item: Option<FeedItem> = None;
    let mut field = TextField::default();
    let mut in_feed_image = false;

    loop {
        let event = reader
            .read_event()
            .map_err(|e| Error::Parse(format!("feed: {e}")))?;
        match event {
            Event::Start(ref e) => {
                let name: &str = e.local_name().into_inner();
                match name {
                    "item" => {
                        dispatch(&mut meta, &mut item, &mut field);
                        item = Some(FeedItem::default());
                    }
                    "image" => in_feed_image = true,
                    local if is_rss_field(local) => {
                        dispatch(&mut meta, &mut item, &mut field);
                        // A channel-level <url> only means the feed image when
                        // it sits inside <image>; otherwise ignore the field.
                        if !(local.eq_ignore_ascii_case("url") && item.is_none() && !in_feed_image)
                        {
                            field.begin(field_name(local));
                        }
                    }
                    _ => {}
                }
            }
            Event::Text(ref t) if field.active.is_some() => field.push_text(&t.xml10_content()),
            Event::GeneralRef(ref r) if field.active.is_some() => {
                field.push_ref(&r.xml10_content());
            }
            Event::CData(ref t) if field.active.is_some() => field.push_cdata(&t.xml10_content()),
            Event::End(ref e) => {
                let name: &str = e.local_name().into_inner();
                match name {
                    "item" => {
                        dispatch(&mut meta, &mut item, &mut field);
                        if let Some(it) = item.take() {
                            items.push(it);
                        }
                    }
                    "image" => in_feed_image = false,
                    local if is_rss_field(local) => dispatch(&mut meta, &mut item, &mut field),
                    _ => {}
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }

    let mut chapters = Vec::with_capacity(items.len());
    for feed_item in items {
        // `<guid>` is already the canonical `/posts/{id}` URL; fall back to
        // the link's anchor / path forms.
        let post_id = Url::parse(&feed_item.guid)
            .ok()
            .and_then(|u| post_id_from_url(&u))
            .or_else(|| {
                Url::parse(&feed_item.link)
                    .ok()
                    .and_then(|u| post_id_from_url(&u))
            });
        let Some(post_id) = post_id else {
            continue;
        };
        let mut chapter = ChapterRef::new(post_id.clone(), feed_item.title);
        chapter.url = Some(wf_core::fetch::parse_url_or_blank(&format!(
            "{base}/posts/{post_id}/"
        )));
        chapter.published_at = Timestamp::parse_rfc2822(&feed_item.pub_date).ok();
        chapter.word_count = feed_item.words.trim().parse::<u32>().ok();
        if !feed_item.creator.is_empty() {
            chapter
                .extras
                .insert("creator".into(), feed_item.creator.into());
        }
        if !feed_item.content.is_empty() {
            chapter
                .extras
                .insert("preview".into(), feed_item.content.into());
        }
        chapters.push(chapter);
    }
    Ok((chapters, meta))
}

/// Reports a login wall (`input[name='login']` on a page the engine expected
/// content from).
fn login_wall(html: &Html) -> Option<Error> {
    let sel = Selector::parse("input[name='login']").ok()?;
    html.select(&sel)
        .next()
        .map(|_| Error::Restricted("board asks for login".into()))
}

fn selector(pattern: &str) -> Option<Selector> {
    Selector::parse(pattern).ok()
}

fn text_of(el: ElementRef<'_>) -> String {
    el.text().collect::<String>().trim().to_string()
}

/// Fallback title derived from the thread slug.
fn title_from_slug(thread: &ThreadRef) -> String {
    thread.slug.as_deref().map_or_else(
        || format!("thread {}", thread.id),
        |slug| slug.replace('-', " "),
    )
}

/// Reports whether a title already carries a chapter number, so the full-list
/// parser does not prepend a redundant one (`46. Chapter 46: …`).
fn has_chapter_number(title: &str) -> bool {
    let lower = title.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    if lower.as_bytes()[0].is_ascii_digit() {
        return true;
    }
    for word in [
        "chapter ",
        "ch. ",
        "ch ",
        "part ",
        "epilogue",
        "prologue",
        "interlude",
    ] {
        if lower.contains(word) {
            return true;
        }
    }
    // A number directly followed by ':' or '.'.
    lower.bytes().enumerate().any(|(i, b)| {
        b.is_ascii_digit()
            && lower[i + 1..]
                .bytes()
                .next()
                .is_some_and(|n| n == b':' || n == b'.')
    })
}

fn display_title(position: usize, title: &str) -> String {
    if has_chapter_number(title) {
        title.to_string()
    } else {
        format!("{position}. {title}")
    }
}

fn parse_time_attr(time: ElementRef<'_>) -> Option<Timestamp> {
    if let Some(dt) = time.attr("datetime")
        && let Ok(ts) = Timestamp::parse_rfc3339(dt)
    {
        return Some(ts);
    }
    time.attr("data-time")
        .and_then(|s| s.trim().parse::<i64>().ok())
        .map(Timestamp::from_secs)
}

/// Parses the threadmarks HTML page (XF2 rows, XF1 fallback), preserving page
/// order (oldest first) and prepending `N. ` to titles without a chapter
/// number, exactly like the legacy full sync.
fn parse_threadmarks_page(
    engine: &XenForoEngine,
    doc: &Doc,
    thread: &ThreadRef,
) -> Result<ChapterList> {
    let html = doc.html();
    if let Some(err) = login_wall(&html) {
        return Err(err);
    }
    let mut chapters = xf2_threadmarks(engine, &html);
    if chapters.is_empty() {
        chapters = xf1_threadmarks(engine, &html);
    }
    if chapters.is_empty() {
        return Err(Error::UnexpectedContent {
            url: doc.url.to_string(),
            reason: "no threadmarks found on the page".into(),
        });
    }
    let newest_key = chapters.last().map(|c| c.key.clone());
    Ok(ChapterList {
        info: SeriesInfo {
            title: html_title(&html).unwrap_or_else(|| title_from_slug(thread)),
            kind: Kind::Text,
            status: PublishStatus::Unknown,
            ..SeriesInfo::default()
        },
        chapters,
        state: ListState {
            validators: doc.validators.clone(),
            body_hash: Some(doc.body_hash.clone()),
            newest_key,
            complete: true,
            engine: None,
        },
        window: Window::Full,
    })
}

fn html_title(html: &Html) -> Option<String> {
    let sel = selector("title")?;
    let t = html.select(&sel).next().map(text_of)?;
    Some(t).filter(|t| !t.is_empty())
}

fn xf2_threadmarks(engine: &XenForoEngine, html: &Html) -> Vec<ChapterRef> {
    let (Some(row), Some(title_link), Some(time_el)) = (
        selector(".structItem--threadmark"),
        selector(".structItem-title a"),
        selector("time"),
    ) else {
        return Vec::new();
    };
    let mut chapters = Vec::new();
    for (i, row) in html.select(&row).enumerate() {
        let Some(a) = row.select(&title_link).next() else {
            continue;
        };
        let title = text_of(a);
        let Some(href) = a.attr("href") else {
            continue;
        };
        let Ok(link) = engine.origin.join(href.trim()) else {
            continue;
        };
        let Some(post_id) = post_id_from_url(&link) else {
            continue;
        };
        let mut chapter = ChapterRef::new(post_id.clone(), display_title(i + 1, &title));
        chapter.url = Some(engine.post_url(&post_id));
        chapter.published_at = row.select(&time_el).next().and_then(parse_time_attr);
        chapters.push(chapter);
    }
    chapters
}

fn xf1_threadmarks(engine: &XenForoEngine, html: &Html) -> Vec<ChapterRef> {
    let Some(link) = selector(".threadmarkList li a, .threadmarkListing li a") else {
        return Vec::new();
    };
    let mut chapters = Vec::new();
    for (i, a) in html.select(&link).enumerate() {
        let title = text_of(a);
        let Some(href) = a.attr("href") else {
            continue;
        };
        let Ok(link) = engine.origin.join(href.trim()) else {
            continue;
        };
        let Some(post_id) = post_id_from_url(&link) else {
            continue;
        };
        let mut chapter = ChapterRef::new(post_id.clone(), display_title(i + 1, &title));
        chapter.url = Some(engine.post_url(&post_id));
        chapters.push(chapter);
    }
    chapters
}

/// Extracts one post's bbWrapper HTML from a thread page.
fn extract_post(doc: &Doc, post_id: &str) -> Result<ChapterBody> {
    let html = doc.html();
    let probes = [
        format!(r#"article[data-content="post-{post_id}"] div.bbWrapper"#),
        format!(r#"article[data-content="post-{post_id}"] div.messageContent"#),
        format!(r"#post-{post_id} div.bbWrapper"),
        format!(r"#js-post-{post_id} div.bbWrapper"),
    ];
    for probe in &probes {
        let Some(sel) = selector(probe) else {
            continue;
        };
        if let Some(body) = html.select(&sel).next() {
            let inner = body.inner_html();
            if !inner.trim().is_empty() {
                return Ok(ChapterBody::Text(HtmlFragment {
                    html: inner,
                    base_url: Some(doc.url.clone()),
                    title: None,
                }));
            }
        }
    }
    Err(Error::UnexpectedContent {
        url: doc.url.to_string(),
        reason: format!("post {post_id} not found on the page"),
    })
}

#[async_trait]
impl Engine for XenForoEngine {
    fn descriptor(&self) -> &Descriptor {
        &self.desc
    }

    fn parse_url(&self, url: &Url) -> Option<SourceRef> {
        if !host_matches(&self.cfg.host, url) {
            return None;
        }
        if let Some(thread) = self.thread_of(url) {
            let canonical =
                wf_core::fetch::parse_url_or_blank(&format!("{}{}/", self.base(), thread.path()));
            return Some(SourceRef::new(
                self.cfg.provider.clone(),
                thread.id,
                canonical,
            ));
        }
        // A bare post URL identifies its work only through a redirect; accept
        // the shape (chapter_key derives its id) but mark it unpollable until
        // normalised to its thread URL.
        let post_id = post_id_from_path(url.path())?;
        Some(SourceRef::new(
            self.cfg.provider.clone(),
            format!("post-{post_id}"),
            self.post_url(&post_id),
        ))
    }

    fn chapter_key(&self, url: &Url) -> Option<String> {
        if !host_matches(&self.cfg.host, url) {
            return None;
        }
        post_id_from_url(url)
    }

    async fn list(
        &self,
        cx: &mut Ctx<'_>,
        src: &SourceRef,
        mode: ListMode,
        prev: Option<&ListState>,
    ) -> Result<Fetched<ChapterList>> {
        cx.check_deadline()?;
        let Some(thread) = self.thread_of(&src.url) else {
            return Err(Error::InvalidInput(format!(
                "{} cannot poll {} (not a thread URL on {})",
                self.cfg.provider, src.url, self.cfg.host
            )));
        };
        let full = match mode {
            ListMode::Full => true,
            ListMode::Tail => false,
            ListMode::Auto => !prev.is_some_and(|p| p.newest_key.is_some() || p.complete),
        };
        if full {
            self.list_full(cx, &thread).await
        } else {
            self.poll_feed(cx, &thread, prev).await
        }
    }

    async fn content(
        &self,
        cx: &mut Ctx<'_>,
        _src: &SourceRef,
        chapter: &ChapterRef,
        prev: Option<&ContentState>,
    ) -> Result<Fetched<ChapterBody>> {
        cx.check_deadline()?;
        let url = self.post_url(&chapter.key);
        let doc = match cx.get(&url).content_state(prev).send().await {
            Ok(Fetched::Modified(doc)) => doc,
            Ok(Fetched::NotModified) => return Ok(Fetched::NotModified),
            Err(err) => return Err(restrict_403(err)),
        };
        Ok(Fetched::Modified(extract_post(&doc, &chapter.key)?))
    }

    async fn search(&self, cx: &mut Ctx<'_>, query: &SearchQuery) -> Result<Vec<SearchHit>> {
        let mut url = wf_core::fetch::parse_url_or_blank(&format!("{}/search/search", self.base()));
        {
            let mut pairs = url.query_pairs_mut();
            pairs.append_pair("keywords", &query.text);
            pairs.append_pair("type", "thread");
            pairs.append_pair("order", "relevance");
        }
        let doc = cx
            .get(&url)
            .route(wf_core::fetch::RouteClass::Search)
            .send_doc()
            .await
            .map_err(restrict_403)?;
        let html = doc.html();
        let (Some(block), Some(title_link), Some(author), Some(snippet)) = (
            selector(".contentRow, .searchResult"),
            selector(".contentRow-title a, h3 a, h2 a"),
            selector(".username"),
            selector(".contentRow-snippet"),
        ) else {
            return Ok(Vec::new());
        };

        let mut hits = Vec::new();
        for block in html.select(&block) {
            let Some(a) = block.select(&title_link).next() else {
                continue;
            };
            let title = text_of(a);
            let Some(href) = a.attr("href") else {
                continue;
            };
            let Ok(link) = self.origin.join(href.trim()) else {
                continue;
            };
            let Some(thread) = self.thread_of(&link) else {
                continue;
            };
            let canonical =
                wf_core::fetch::parse_url_or_blank(&format!("{}{}/", self.base(), thread.path()));
            let mut info = SeriesInfo {
                title: title.clone(),
                kind: Kind::Text,
                status: PublishStatus::Unknown,
                ..SeriesInfo::default()
            };
            if let Some(u) = block.select(&author).next() {
                info.author = text_of(u);
            }
            if let Some(s) = block.select(&snippet).next() {
                info.description = text_of(s).chars().take(300).collect();
            }
            hits.push(SearchHit {
                source: SourceRef::new(self.cfg.provider.clone(), thread.id, canonical),
                info,
                chapter_count: None,
                updated_at: None,
            });
        }
        Ok(hits)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s).expect("test url")
    }

    #[test]
    fn thread_segment_parsing() {
        assert_eq!(
            parse_thread_segment("worm-complete.291693"),
            Some(ThreadRef {
                slug: Some("worm-complete".into()),
                id: "291693".into()
            })
        );
        assert_eq!(
            parse_thread_segment("12345"),
            Some(ThreadRef {
                slug: None,
                id: "12345".into()
            })
        );
        assert_eq!(parse_thread_segment("no-id-here"), None);
        assert_eq!(parse_thread_segment("slug.12x3"), None);
    }

    #[test]
    fn has_chapter_number_matches_legacy_rules() {
        assert!(has_chapter_number("Chapter 5"));
        assert!(has_chapter_number("5. Interlude"));
        assert!(has_chapter_number("Ch. 5 — Beginnings"));
        assert!(has_chapter_number("Part 5: Something"));
        assert!(has_chapter_number("Epilogue"));
        assert!(has_chapter_number("Interlude 2b"));
        assert!(!has_chapter_number("Beginnings"));
        assert!(!has_chapter_number(""));
        assert!(!has_chapter_number("Worm 2011"));
    }

    #[test]
    fn post_ids_from_every_form() {
        assert_eq!(
            post_id_from_url(&url(
                "https://forums.spacebattles.com/threads/x.1/page-5#post-127829187"
            )),
            Some("127829187".into())
        );
        assert_eq!(
            post_id_from_url(&url("https://forums.spacebattles.com/posts/127829187/")),
            Some("127829187".into())
        );
        assert_eq!(
            post_id_from_url(&url("https://forums.spacebattles.com/threads/x.1/post-99")),
            Some("99".into())
        );
        assert_eq!(
            post_id_from_url(&url("https://forums.spacebattles.com/threads/x.1/")),
            None
        );
    }
}
