//! The declarative TOML engine: RSS-and-CSS-selector sites without code.
//!
//! Unlike the legacy engine, whose biggest defect was that
//! TOML providers were never polled at all, this one implements [`Engine::list`]
//! fully:
//!
//! - **Poll**: `poll.rss_feed_template` when configured (the literal `{id}`
//!   is replaced with the series source id — the last all-numeric path
//!   segment of the series URL, else its last segment), else a scrape of the
//!   series page with `chapter_list_selector` (+ `chapter_url_attribute`,
//!   default `href`). Both go through `.listing().list_state(prev)`: a feed
//!   with validators 304s; a no-validator origin is covered by the body-hash
//!   path.
//! - **Content**: `chapter_content_selector` inner HTML, raw and unsanitised
//!   (sanitising happens once, in `wf-content`).
//! - **Search**: none — declarative engines are read-only scrapers, and the
//!   capabilities say so truthfully.
//!
//! **File formats:** a file is either one provider (the legacy layout in
//! `docs/provider.example.toml`: `name`/`homepage` at the top level plus
//! `[poll]`, `[scrape]`, `[rate]`) or several (`[[provider]]` tables with the
//! same keys), so existing `data/providers/*.toml` files load unchanged.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use quick_xml::events::Event;
use quick_xml::reader::NsReader;
use url::Url;
use wf_core::ids::ProviderId;
use wf_core::kinds::Kind;
use wf_core::time::Timestamp;
use wf_core::{Error, Result};
use wf_engine::types::{
    ChapterBody, ChapterList, ChapterRef, ContentState, Fetched, HtmlFragment, ListState,
    SeriesInfo, SourceRef, Window,
};
use wf_engine::{Cadence, Capabilities, Ctx, Descriptor, Engine, ListMode, RateSpec};

/// One declarative provider, as parsed from its TOML.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Spec {
    /// Engine id (unique; equals the legacy provider name).
    pub name: String,
    /// Display name (defaults to `name`).
    pub display_name: String,
    /// Site root, e.g. `https://example-fiction.test`.
    pub homepage: String,
    /// `poll.rss_feed_template` (the literal `{id}` is substituted).
    pub rss_feed_template: String,
    /// `poll.interval` (e.g. "30m"); the default cadence otherwise.
    pub poll_interval: Option<Duration>,
    /// `scrape.series_title_selector`.
    pub series_title_selector: String,
    /// `scrape.series_author_selector`.
    pub series_author_selector: String,
    /// `scrape.series_summary_selector`.
    pub series_summary_selector: String,
    /// `scrape.chapter_list_selector`.
    pub chapter_list_selector: String,
    /// `scrape.chapter_title_selector` (optional; element text otherwise).
    pub chapter_title_selector: String,
    /// `scrape.chapter_content_selector`.
    pub chapter_content_selector: String,
    /// `scrape.chapter_url_attribute` (default `href`).
    pub chapter_url_attribute: String,
    /// `rate.requests_per_second` (0 → the 1 rps default).
    pub requests_per_second: f64,
    /// `rate.burst` (0 → 1).
    pub burst: u32,
    /// `rate.concurrency` (0 → 1).
    pub concurrency: u32,
}

impl Spec {
    /// Fills the documented defaults (`display_name`, `href` attribute).
    #[must_use]
    pub fn with_defaults(mut self) -> Self {
        if self.display_name.is_empty() {
            self.display_name = self.name.clone();
        }
        if self.chapter_url_attribute.is_empty() {
            self.chapter_url_attribute = "href".into();
        }
        if self.requests_per_second <= 0.0 {
            self.requests_per_second = 1.0;
        }
        if self.burst == 0 {
            self.burst = 1;
        }
        if self.concurrency == 0 {
            self.concurrency = 1;
        }
        self
    }

    /// Load-time validation: a typo in a TOML file surfaces immediately
    /// rather than at first use.
    pub fn validate(&self) -> Result<()> {
        if self.name.is_empty() {
            return Err(Error::InvalidInput(
                "declarative provider: missing required field `name`".into(),
            ));
        }
        let homepage = Url::parse(&self.homepage)
            .ok()
            .filter(|u| u.host_str().is_some());
        let Some(_) = homepage else {
            return Err(Error::InvalidInput(format!(
                "provider {:?}: homepage {:?} is not a valid absolute URL",
                self.name, self.homepage
            )));
        };
        if self.rss_feed_template.is_empty() && self.chapter_list_selector.is_empty() {
            return Err(Error::InvalidInput(format!(
                "provider {:?}: must define either poll.rss_feed_template or \
                 scrape.chapter_list_selector",
                self.name
            )));
        }
        Ok(())
    }
}

/// TOML wire format of one provider (keys match `docs/provider.example.toml`).
#[derive(Debug, Default, serde::Deserialize)]
#[serde(default)]
struct SpecToml {
    name: String,
    display_name: String,
    homepage: String,
    kind: Option<String>,
    poll: PollToml,
    scrape: ScrapeToml,
    rate: RateToml,
}

#[derive(Debug, Default, serde::Deserialize)]
#[serde(default)]
struct PollToml {
    rss_feed_template: String,
    interval: Option<String>,
}

#[derive(Debug, Default, serde::Deserialize)]
#[serde(default)]
struct ScrapeToml {
    series_title_selector: String,
    series_author_selector: String,
    series_summary_selector: String,
    chapter_list_selector: String,
    chapter_title_selector: String,
    chapter_content_selector: String,
    chapter_url_attribute: String,
}

#[derive(Debug, Default, serde::Deserialize)]
#[serde(default)]
struct RateToml {
    requests_per_second: f64,
    burst: u32,
    concurrency: u32,
}

/// A file holding several providers (`[[provider]]` tables).
#[derive(Debug, Default, serde::Deserialize)]
#[serde(default)]
struct MultiToml {
    provider: Vec<SpecToml>,
}

/// Parses a Go-style interval (`"30m"`, `"1h"`, `"90s"`, `"500ms"`); a bare
/// number means minutes.
fn parse_interval(value: &str) -> Result<Duration> {
    let value = value.trim();
    let split = value
        .find(|c: char| c.is_ascii_alphabetic())
        .unwrap_or(value.len());
    let (number, unit) = value.split_at(split);
    let bad = || {
        Error::InvalidInput(format!(
            "poll.interval {value:?}: expected a duration such as \"30m\""
        ))
    };
    let n: f64 = number.trim().parse().map_err(|_| bad())?;
    let unit = unit.trim().to_ascii_lowercase();
    let seconds = match unit.as_str() {
        "" | "m" | "min" | "mins" | "minutes" => n * 60.0,
        "h" | "hr" | "hrs" | "hours" => n * 3600.0,
        "s" | "sec" | "secs" | "seconds" => n,
        "ms" => n / 1000.0,
        _ => return Err(bad()),
    };
    if !seconds.is_finite() || seconds < 0.0 {
        return Err(bad());
    }
    Ok(Duration::from_secs_f64(seconds))
}

impl TryFrom<SpecToml> for Spec {
    type Error = Error;

    fn try_from(t: SpecToml) -> Result<Self> {
        if let Some(kind) = t.kind.as_deref().map(str::trim)
            && !kind.is_empty()
            && kind != "text"
        {
            return Err(Error::InvalidInput(format!(
                "provider {:?}: kind {kind:?} is unsupported (declarative providers are text-only)",
                t.name
            )));
        }
        let poll_interval = t.poll.interval.as_deref().map(parse_interval).transpose()?;
        Ok(Self {
            name: t.name,
            display_name: t.display_name,
            homepage: t.homepage,
            rss_feed_template: t.poll.rss_feed_template,
            poll_interval,
            series_title_selector: t.scrape.series_title_selector,
            series_author_selector: t.scrape.series_author_selector,
            series_summary_selector: t.scrape.series_summary_selector,
            chapter_list_selector: t.scrape.chapter_list_selector,
            chapter_title_selector: t.scrape.chapter_title_selector,
            chapter_content_selector: t.scrape.chapter_content_selector,
            chapter_url_attribute: t.scrape.chapter_url_attribute,
            requests_per_second: t.rate.requests_per_second,
            burst: t.rate.burst,
            concurrency: t.rate.concurrency,
        })
    }
}

/// Parses TOML source into provider specs: every `[[provider]]` table, or the
/// whole file when it is a single legacy-layout provider.
pub fn parse_specs(src: &str) -> Result<Vec<Spec>> {
    let parse = |msg: &'static str| {
        toml::from_str::<MultiToml>(src)
            .map_err(|e| Error::InvalidInput(format!("declarative provider TOML ({msg}): {e}")))
    };
    let multi = parse("checking for [[provider]] tables")?;
    let raw: Vec<SpecToml> = if multi.provider.is_empty() {
        vec![
            toml::from_str(src)
                .map_err(|e| Error::InvalidInput(format!("declarative provider TOML: {e}")))?,
        ]
    } else {
        multi.provider
    };
    if raw.is_empty() {
        return Err(Error::InvalidInput(
            "declarative provider TOML: no provider defined (expected `name`/`homepage` or [[provider]] tables)".into(),
        ));
    }
    raw.into_iter().map(Spec::try_from).collect()
}

/// Builds engines from TOML source (see [`parse_specs`] for the accepted
/// layouts). Each spec gets its defaults and is validated before construction.
pub fn from_toml(src: &str) -> wf_core::Result<Vec<std::sync::Arc<dyn Engine>>> {
    let specs = parse_specs(src)?;
    specs
        .into_iter()
        .map(|spec| {
            let spec = spec.with_defaults();
            spec.validate()?;
            Ok(from_spec(spec))
        })
        .collect::<Result<Vec<_>>>()
}

/// Builds one engine from an already-validated spec.
#[must_use]
pub fn from_spec(spec: Spec) -> Arc<dyn Engine> {
    let spec = spec.with_defaults();
    let cadence = spec
        .poll_interval
        .map_or_else(|| Cadence::around(Duration::from_mins(15)), Cadence::around);
    let desc = Descriptor::new(
        ProviderId::custom(spec.name.clone()),
        spec.display_name.clone(),
        &spec.homepage,
        Kind::Text,
    )
    .capabilities(Capabilities {
        list: true,
        content: !spec.chapter_content_selector.is_empty(),
        pages: false,
        search: false,
        browse: false,
    })
    .rate(
        RateSpec::per_second(spec.requests_per_second)
            .concurrent(spec.concurrency)
            .burst(spec.burst),
    )
    .cadence(cadence);
    let origin = wf_core::fetch::parse_url_or_blank(&spec.homepage);
    Arc::new(DeclarativeEngine { spec, desc, origin })
}

/// The per-series id the `{id}` template placeholder resolves to: the last
/// all-numeric path segment, else the last non-empty segment (the legacy
/// `seriesSourceID`).
#[must_use]
pub fn series_source_id(url: &Url) -> String {
    let segments: Vec<&str> = url.path().split('/').filter(|s| !s.is_empty()).collect();
    // Walk from the end: the first all-numeric segment wins (`/fiction/12345/
    // title` -> `12345`); else the last non-empty segment.
    if let Some(numeric) = segments
        .iter()
        .rev()
        .find(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
    {
        return (*numeric).to_string();
    }
    segments
        .last()
        .map_or_else(|| url.as_str().to_string(), |seg| (*seg).to_string())
}

fn selector(pattern: &str) -> Option<scraper::Selector> {
    scraper::Selector::parse(pattern).ok()
}

fn text_of(el: scraper::ElementRef<'_>) -> String {
    el.text().collect::<String>().trim().to_string()
}

/// The declarative engine for one site.
pub struct DeclarativeEngine {
    spec: Spec,
    desc: Descriptor,
    origin: Url,
}

/// `true` when `url` lives on the spec's homepage host or a subdomain.
fn host_matches(homepage: &Url, url: &Url) -> bool {
    let Some(expected) = homepage.host_str() else {
        return false;
    };
    url.host_str()
        .is_some_and(|h| h == expected || h.ends_with(&format!(".{expected}")))
}

/// Raw fields of one generic RSS item.
struct RssItem {
    title: String,
    link: String,
    guid: String,
    pub_date: String,
    description: String,
}

impl RssItem {
    fn set(&mut self, field: &str, value: String) {
        match field {
            "title" => self.title = value,
            "link" => self.link = value,
            "guid" => self.guid = value,
            "pubdate" => self.pub_date = value,
            "description" => self.description = value,
            _ => {}
        }
    }
}

/// Minimal namespace-tolerant RSS item extraction (see the `XenForo` parser
/// for the full rationale on escaped text, entity references and CDATA).
fn parse_rss_items(text: &str) -> Result<Vec<RssItem>> {
    let mut reader = NsReader::from_str(text);
    reader.config_mut().trim_text(true);

    let mut items: Vec<RssItem> = Vec::new();
    let mut item: Option<RssItem> = None;
    let mut active: Option<&'static str> = None;
    let mut escaped = String::new();
    let mut cdata = String::new();

    macro_rules! flush {
        () => {
            if let Some(field) = active.take() {
                let mut value = std::mem::take(&mut escaped);
                if !value.is_empty()
                    && let Ok(un) = quick_xml::escape::unescape(&value)
                {
                    value = un.into_owned();
                }
                value.push_str(&cdata);
                cdata.clear();
                if let Some(it) = item.as_mut() {
                    it.set(field, value.trim().to_string());
                }
            }
        };
    }

    loop {
        let event = reader
            .read_event()
            .map_err(|e| Error::Parse(format!("rss: {e}")))?;
        match event {
            Event::Start(ref e) => {
                let name: &str = e.local_name().into_inner();
                match name {
                    "item" => {
                        flush!();
                        item = Some(RssItem {
                            title: String::new(),
                            link: String::new(),
                            guid: String::new(),
                            pub_date: String::new(),
                            description: String::new(),
                        });
                    }
                    // Case insensitive: RSS spells it `<pubDate>`.
                    local if is_rss_field(local) => {
                        flush!();
                        active = Some(rss_field(local));
                    }
                    _ => {}
                }
            }
            Event::Text(ref t) if active.is_some() => escaped.push_str(&t.xml10_content()),
            Event::GeneralRef(ref r) if active.is_some() => {
                escaped.push('&');
                escaped.push_str(&r.xml10_content());
                escaped.push(';');
            }
            Event::CData(ref t) if active.is_some() => cdata.push_str(&t.xml10_content()),
            Event::End(ref e) => {
                let name: &str = e.local_name().into_inner();
                match name {
                    "item" => {
                        flush!();
                        if let Some(it) = item.take() {
                            items.push(it);
                        }
                    }
                    local if is_rss_field(local) => flush!(),
                    _ => {}
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(items)
}

/// The canonical field key of an RSS item element (case insensitive).
fn rss_field(local: &str) -> &'static str {
    for (raw, field) in [
        ("title", "title"),
        ("link", "link"),
        ("guid", "guid"),
        ("pubdate", "pubdate"),
    ] {
        if local.eq_ignore_ascii_case(raw) {
            return field;
        }
    }
    "description"
}

/// `true` when the local name is one of the fields the engine reads.
fn is_rss_field(local: &str) -> bool {
    local.eq_ignore_ascii_case("title")
        || local.eq_ignore_ascii_case("link")
        || local.eq_ignore_ascii_case("guid")
        || local.eq_ignore_ascii_case("pubdate")
        || local.eq_ignore_ascii_case("description")
}

impl DeclarativeEngine {
    fn feed_url(&self, src: &SourceRef) -> Result<Url> {
        let template = &self.spec.rss_feed_template;
        if !template.contains("{id}") {
            return Url::parse(template).map_err(|e| {
                Error::InvalidInput(format!(
                    "provider {:?}: rss_feed_template {:?} is not a URL: {e}",
                    self.spec.name, template
                ))
            });
        }
        let id = series_source_id(&src.url);
        let replaced = template.replace(
            "{id}",
            &percent_encoding::utf8_percent_encode(&id, percent_encoding::NON_ALPHANUMERIC)
                .to_string(),
        );
        Url::parse(&replaced)
            .map_err(|e| Error::InvalidInput(format!("rss_feed_template {replaced:?}: {e}")))
    }

    async fn poll_rss(
        &self,
        cx: &mut Ctx<'_>,
        src: &SourceRef,
        prev: Option<&ListState>,
    ) -> Result<Fetched<ChapterList>> {
        let url = self.feed_url(src)?;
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
            Err(err) => return Err(err),
        };
        let items = parse_rss_items(doc.text().as_ref())?;
        let mut chapters = Vec::with_capacity(items.len());
        for item in items {
            // Identity: the guid when it is a URL, else the link.
            let key = Url::parse(&item.guid)
                .map(|u| u.as_str().to_string())
                .ok()
                .filter(|_| !item.guid.is_empty())
                .unwrap_or_else(|| item.link.clone());
            if key.is_empty() {
                continue;
            }
            let mut chapter = ChapterRef::new(key, item.title.clone());
            if let Ok(link) = Url::parse(&item.link) {
                chapter.url = Some(link);
            } else if let Ok(link) = self.origin.join(item.link.trim()) {
                chapter.url = Some(link);
            }
            chapter.published_at = Timestamp::parse_rfc2822(&item.pub_date).ok();
            if !item.description.is_empty() {
                chapter
                    .extras
                    .insert("summary".into(), item.description.into());
            }
            chapters.push(chapter);
        }
        // Feeds are newest first; the contract is oldest first.
        chapters.reverse();
        chapters.sort_by_key(|a| a.published_at);
        let newest_key = chapters.last().map(|c| c.key.clone());
        Ok(Fetched::Modified(ChapterList {
            info: SeriesInfo {
                title: doc_feed_title(doc.text().as_ref()).unwrap_or_else(|| {
                    Url::parse(src.url.as_str())
                        .ok()
                        .map_or_else(|| self.spec.name.clone(), |u| series_source_id(&u))
                }),
                kind: Kind::Text,
                ..SeriesInfo::default()
            },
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

    async fn poll_scrape(
        &self,
        cx: &mut Ctx<'_>,
        src: &SourceRef,
        prev: Option<&ListState>,
    ) -> Result<Fetched<ChapterList>> {
        let doc = match cx
            .get(&src.url)
            .listing()
            .list_state(prev)
            .accept(wf_core::fetch::Accept::Html)
            .send()
            .await
        {
            Ok(Fetched::Modified(doc)) => doc,
            Ok(Fetched::NotModified) => return Ok(Fetched::NotModified),
            Err(err) => return Err(err),
        };
        let html = doc.html();
        let Some(list_sel) = selector(&self.spec.chapter_list_selector) else {
            return Err(Error::Parse(format!(
                "provider {:?}: bad chapter_list_selector {:?}",
                self.spec.name, self.spec.chapter_list_selector
            )));
        };
        let title_sel = selector(&self.spec.chapter_title_selector);
        let mut chapters = Vec::new();
        for el in html.select(&list_sel) {
            let Some(href) = el.attr(&self.spec.chapter_url_attribute) else {
                continue;
            };
            let Ok(url) = self.origin.join(href.trim()) else {
                continue;
            };
            let mut title = text_of(el);
            if title.is_empty()
                && let Some(sel) = title_sel.as_ref()
                && let Some(inner) = el.select(sel).next()
            {
                title = text_of(inner);
            }
            chapters.push(ChapterRef::new(url.as_str().to_string(), title).with_url(url));
        }
        // Document order is the site's own order (oldest first on the
        // classic table-of-contents pages this engine targets).
        let newest_key = chapters.last().map(|c| c.key.clone());
        Ok(Fetched::Modified(ChapterList {
            info: self.scrape_series_info(&html, &doc.url),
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

    fn scrape_series_info(&self, html: &scraper::Html, url: &Url) -> SeriesInfo {
        let mut info = SeriesInfo {
            kind: Kind::Text,
            ..SeriesInfo::default()
        };
        for (pattern, target) in [
            (&self.spec.series_title_selector, InfoField::Title),
            (&self.spec.series_author_selector, InfoField::Author),
            (&self.spec.series_summary_selector, InfoField::Description),
        ] {
            if pattern.is_empty() {
                continue;
            }
            let Some(sel) = selector(pattern) else {
                continue;
            };
            if let Some(el) = html.select(&sel).next() {
                let text = text_of(el);
                match target {
                    InfoField::Title if info.title.is_empty() => info.title = text,
                    InfoField::Author if info.author.is_empty() => info.author = text,
                    InfoField::Description if info.description.is_empty() => {
                        info.description = text;
                    }
                    _ => {}
                }
            }
        }
        if info.title.is_empty() {
            info.title = series_source_id(url);
        }
        info
    }
}

#[derive(Clone, Copy)]
enum InfoField {
    Title,
    Author,
    Description,
}

/// The channel title of an RSS document (empty when absent).
fn doc_feed_title(text: &str) -> Option<String> {
    let mut reader = NsReader::from_str(text);
    reader.config_mut().trim_text(true);
    let mut in_channel = false;
    let mut capturing = false;
    let mut title = String::new();
    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => match e.local_name().as_ref() {
                "channel" => in_channel = true,
                "title" if in_channel => capturing = true,
                _ => {}
            },
            Ok(Event::Text(ref t)) if capturing => title.push_str(&t.xml10_content()),
            Ok(Event::GeneralRef(ref r)) if capturing => {
                title.push('&');
                title.push_str(&r.xml10_content());
                title.push(';');
            }
            Ok(Event::CData(ref t)) if capturing => title.push_str(&t.xml10_content()),
            Ok(Event::End(ref e)) => {
                if capturing && e.local_name().as_ref() == "title" {
                    break;
                }
                if in_channel && e.local_name().as_ref() == "channel" {
                    in_channel = false;
                }
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(_) => break,
        }
    }
    let title = quick_xml::escape::unescape(&title)
        .map_or_else(|_| title.trim().to_string(), |t| t.trim().to_string());
    Some(title).filter(|t| !t.is_empty())
}

trait ChapterUrlExt {
    fn with_url(self, url: Url) -> Self;
}

impl ChapterUrlExt for ChapterRef {
    fn with_url(mut self, url: Url) -> Self {
        self.url = Some(url);
        self
    }
}

#[async_trait]
impl Engine for DeclarativeEngine {
    fn descriptor(&self) -> &Descriptor {
        &self.desc
    }

    fn parse_url(&self, url: &Url) -> Option<SourceRef> {
        if !host_matches(&self.origin, url) || url.path() == "/" {
            return None;
        }
        let mut canonical = url.clone();
        canonical.set_fragment(None);
        canonical.set_query(None);
        Some(SourceRef::new(
            ProviderId::custom(self.spec.name.clone()),
            series_source_id(&canonical),
            canonical,
        ))
    }

    fn chapter_key(&self, url: &Url) -> Option<String> {
        if !host_matches(&self.origin, url) {
            return None;
        }
        Some(url.as_str().to_string())
    }

    async fn list(
        &self,
        cx: &mut Ctx<'_>,
        src: &SourceRef,
        mode: ListMode,
        prev: Option<&ListState>,
    ) -> Result<Fetched<ChapterList>> {
        cx.check_deadline()?;
        // Both modes produce the complete list on their own terms; the legacy
        // engine's failure to poll at all is what must never happen here.
        let _ = mode;
        if self.spec.rss_feed_template.is_empty() {
            self.poll_scrape(cx, src, prev).await
        } else {
            self.poll_rss(cx, src, prev).await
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
        if self.spec.chapter_content_selector.is_empty() {
            return Err(Error::InvalidInput(format!(
                "provider {:?} has no chapter_content_selector",
                self.spec.name
            )));
        }
        // The chapter key *is* its canonical URL for declarative engines.
        let url = chapter
            .url
            .clone()
            .or_else(|| Url::parse(chapter.key.trim()).ok())
            .ok_or_else(|| {
                Error::InvalidInput("chapter carries neither a URL nor a URL-shaped key".into())
            })?;
        let doc = match cx.get(&url).content_state(prev).send().await {
            Ok(Fetched::Modified(doc)) => doc,
            Ok(Fetched::NotModified) => return Ok(Fetched::NotModified),
            Err(err) => return Err(err),
        };
        let html = doc.html();
        let Some(sel) = selector(&self.spec.chapter_content_selector) else {
            return Err(Error::Parse(format!(
                "provider {:?}: bad chapter_content_selector {:?}",
                self.spec.name, self.spec.chapter_content_selector
            )));
        };
        let Some(el) = html.select(&sel).next() else {
            return Err(Error::UnexpectedContent {
                url: doc.url.to_string(),
                reason: format!(
                    "selector {:?} matched nothing",
                    self.spec.chapter_content_selector
                ),
            });
        };
        let inner = el.inner_html();
        if inner.trim().is_empty() {
            return Err(Error::UnexpectedContent {
                url: doc.url.to_string(),
                reason: "content selector matched an empty element".into(),
            });
        }
        Ok(Fetched::Modified(ChapterBody::Text(HtmlFragment {
            html: inner,
            base_url: Some(doc.url.clone()),
            title: Some(chapter.title.clone()).filter(|t| !t.is_empty()),
        })))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s).expect("test url")
    }

    #[test]
    fn source_ids_prefer_numeric_segments() {
        assert_eq!(
            series_source_id(&url("https://x.test/fiction/12345/title")),
            "12345"
        );
        assert_eq!(
            series_source_id(&url("https://x.test/novels/the-lost-city")),
            "the-lost-city"
        );
        assert_eq!(series_source_id(&url("https://x.test/")), "https://x.test/");
    }

    #[test]
    fn spec_validation_is_clear() {
        let base = Spec {
            name: "example".into(),
            homepage: "https://example-fiction.test".into(),
            rss_feed_template: "https://example-fiction.test/rss/{id}".into(),
            ..Spec::default()
        };
        assert!(base.validate().is_ok());
        assert!(base.validate().is_ok());

        let no_name = Spec {
            homepage: base.homepage.clone(),
            rss_feed_template: base.rss_feed_template.clone(),
            ..Spec::default()
        };
        assert!(matches!(no_name.validate(), Err(Error::InvalidInput(_))));

        let bad_homepage = Spec {
            name: "example".into(),
            homepage: "not a url".into(),
            rss_feed_template: "https://x.test/rss".into(),
            ..Spec::default()
        };
        assert!(matches!(
            bad_homepage.validate(),
            Err(Error::InvalidInput(_))
        ));

        let no_poll = Spec {
            name: "example".into(),
            homepage: base.homepage.clone(),
            ..Spec::default()
        };
        assert!(matches!(no_poll.validate(), Err(Error::InvalidInput(_))));
    }

    #[test]
    fn from_toml_validates_the_single_provider_layout() {
        // Legacy layout: one provider per file. A provider with neither a feed
        // template nor a chapter-list selector must fail validation by name.
        let bare = "name = \"example\"\nhomepage = \"https://x.test\"\n";
        match from_toml(bare) {
            Err(Error::InvalidInput(msg)) => {
                assert!(msg.contains("\"example\""), "names the provider: {msg}");
                assert!(msg.contains("rss_feed_template"), "names the fix: {msg}");
            }
            Err(other) => panic!("expected a validation error, got {other:?}"),
            Ok(engines) => panic!("expected a validation error, got {} engines", engines.len()),
        }

        let ok = "name = \"example\"\nhomepage = \"https://x.test\"\n[poll]\nrss_feed_template = \"https://x.test/rss/{id}\"\ninterval = \"45m\"\n";
        let engines = from_toml(ok).expect("valid single provider");
        assert_eq!(engines.len(), 1);
        assert_eq!(
            engines[0].descriptor().cadence.target,
            Duration::from_mins(45)
        );
    }
}
