//! Dreamy Translations (dreamy-translations.com) — a Next.js translation
//! site whose HTML is fully server-rendered (re-verified live 2026-12-11).
//!
//! Protocol:
//!
//! - **Poll / full list** (one and the same page): the story page
//!   `https://dreamy-translations.com/novel/{slug}` carries the complete
//!   free-chapter list as `a[data-chapter-index]` anchors (premium chapters
//!   are filtered out by the site itself). The "Start Reading" button
//!   duplicates chapter 0, so anchors are deduplicated by index. The origin
//!   serves no validators (`private, no-cache, no-store`), so change
//!   detection is the body-hash path.
//! - **Content**: `GET /novel/{slug}/chapter/{N}` →
//!   `article.chapter-content` (fallback `main article`); the title lives in
//!   `main button.text-2xl span span` (fallbacks: the `.group/title` button,
//!   then `<title>`). A missing article plus a "Sign in for Pass" call to
//!   action means a premium chapter → [`ChapterBody::Unavailable`].
//! - **Metadata**: `h1` title; author from the `by <span>` paragraph under
//!   the title; synopsis `meta[name=description]`; cover `og:image`.
//! - **No search** (the site has none). Chapter key: the chapter index.
//!   0.5 rps, 1 concurrent; cadence target 1 hour.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use scraper::Html;
use url::Url;
use wf_core::ids::providers;
use wf_core::kinds::{Kind, PublishStatus};
use wf_core::{Error, Result};
use wf_engine::client::Doc;
use wf_engine::types::{
    ChapterBody, ChapterList, ChapterRef, ContentState, Fetched, HtmlFragment, ListState,
    SeriesInfo, SourceRef, Window,
};
use wf_engine::{Cadence, Capabilities, Ctx, Descriptor, Engine, ListMode, RateSpec};

const HOST: &str = "dreamy-translations.com";
const ORIGIN: &str = "https://dreamy-translations.com";

/// The Dreamy Translations engine.
pub struct DreamyEngine {
    desc: Descriptor,
    origin: Url,
}

/// The Dreamy Translations engine.
#[must_use]
pub fn engine() -> Arc<dyn Engine> {
    let desc = Descriptor::new(providers::DREAMY, "Dreamy Translations", ORIGIN, Kind::Text)
        .capabilities(Capabilities {
            list: true,
            content: true,
            pages: false,
            search: false,
            browse: false,
        })
        .rate(RateSpec::per_second(0.5).concurrent(1))
        .cadence(Cadence::around(Duration::from_mins(60)));
    Arc::new(DreamyEngine {
        desc,
        origin: wf_core::fetch::parse_url_or_blank(ORIGIN),
    })
}

fn host_matches(url: &Url) -> bool {
    url.host_str()
        .is_some_and(|h| h == HOST || h.ends_with(&format!(".{HOST}")))
}

/// Slug (and optional chapter number) from a `/novel/…` path:
/// `^/novel/([^/?#]+)(?:/chapter/([^/?#]+))?/?$`.
fn parse_novel_path(path: &str) -> Option<(String, Option<String>)> {
    let segments: Vec<&str> = path.trim_end_matches('/').split('/').collect();
    if segments.len() < 3 || !segments[0].is_empty() || segments[1] != "novel" {
        return None;
    }
    let slug = segments[2];
    if slug.is_empty() {
        return None;
    }
    let chapter = match segments.len() {
        3 => None,
        5 if segments[3] == "chapter" && !segments[4].is_empty() => Some(segments[4].to_string()),
        _ => return None,
    };
    Some((slug.to_string(), chapter))
}

fn selector(pattern: &str) -> Option<scraper::Selector> {
    scraper::Selector::parse(pattern).ok()
}

fn text_of(el: scraper::ElementRef<'_>) -> String {
    el.text().collect::<String>().trim().to_string()
}

fn meta_content(html: &Html, pattern: &str) -> Option<String> {
    let sel = selector(pattern)?;
    let el = html.select(&sel).next()?;
    let value = el.attr("content")?.trim().to_string();
    Some(value).filter(|v| !v.is_empty())
}

/// Strips the "Ch. " decoration the site puts on list titles (kept "N. "
/// prefixes, which are meaningful, exactly like the legacy plugin).
fn clean_title(raw: &str) -> String {
    raw.strip_prefix("Ch. ").unwrap_or(raw).trim().to_string()
}

/// Title from a chapter page: the big button under `<main>`, the
/// `.group/title` variant, or the `<title>` tag
/// ("Series - Chapter N: TITLE - Dreamy Translations").
fn chapter_title(html: &Html) -> Option<String> {
    if let Some(sel) = selector("main button.text-2xl span span")
        && let Some(el) = html.select(&sel).next()
    {
        let t = text_of(el);
        if !t.is_empty() {
            return Some(clean_title(&t));
        }
    }
    if let Some(sel) = selector(r"main .group\/title button span")
        && let Some(el) = html.select(&sel).next()
    {
        let t = text_of(el);
        if !t.is_empty() {
            return Some(clean_title(&t));
        }
    }
    let sel = selector("title")?;
    let t = html.select(&sel).next().map(text_of)?;
    let t = t.strip_suffix(" - Dreamy Translations").unwrap_or(&t);
    let t = t.split_once(": ").map_or(t, |(_, after)| after);
    Some(clean_title(t)).filter(|t| !t.is_empty())
}

/// Premium detection: no chapter article and a "Sign in for Pass" call to
/// action somewhere on the page.
fn is_premium_interstitial(html: &Html) -> bool {
    selector("body")
        .and_then(|sel| html.select(&sel).next().map(text_of))
        .is_some_and(|text| text.contains("Sign in for Pass"))
}

/// The story page URL for a slug.
fn story_url(slug: &str) -> Url {
    wf_core::fetch::parse_url_or_blank(&format!("{ORIGIN}/novel/{slug}"))
}

impl DreamyEngine {
    /// Series metadata + the complete free chapter list from the story page.
    fn parse_story(&self, doc: &Doc) -> Result<ChapterList> {
        let html = doc.html();
        let Some(title_sel) = selector("h1") else {
            return Err(Error::Parse("bad selector".into()));
        };
        let title = html
            .select(&title_sel)
            .next()
            .map(text_of)
            .filter(|t| !t.is_empty())
            .ok_or_else(|| Error::UnexpectedContent {
                url: doc.url.to_string(),
                reason: "no <h1> title on the story page".into(),
            })?;

        // Author: the "by <span>" paragraph adjacent to the title (present on
        // some stories only; empty is accepted, as in the legacy plugin).
        let mut author = String::new();
        if let Some(p_sel) = selector("h1 ~ p")
            && let Some(span_sel) = selector("span")
        {
            for p in html.select(&p_sel) {
                let text = p.text().collect::<String>();
                if text.trim_start().starts_with("by ")
                    && let Some(span) = p.select(&span_sel).next()
                {
                    author = text_of(span);
                    break;
                }
            }
        }
        if author.is_empty()
            && let Some(sel) = selector("p span.font-medium")
            && let Some(span) = html.select(&sel).next()
        {
            author = text_of(span);
        }

        let description = meta_content(&html, "meta[name=description]")
            .or_else(|| meta_content(&html, r#"meta[property="og:description"]"#))
            .unwrap_or_default();
        let cover = meta_content(&html, r#"meta[property="og:image"]"#)
            .or_else(|| {
                let sel = selector(r#"img[src*="supabase.dreamy-translations.com"]"#)?;
                html.select(&sel).next()?.attr("src").map(ToOwned::to_owned)
            })
            .and_then(|src| self.origin.join(&src).ok());

        // Chapter anchors, deduplicated by index (the "Start Reading" button
        // repeats chapter 0).
        let Some(anchor_sel) = selector("a[data-chapter-index]") else {
            return Err(Error::Parse("bad selector".into()));
        };
        let (Some(truncate_sel), Some(span_sel)) = (selector("p.truncate"), selector("span"))
        else {
            return Err(Error::Parse("bad selector".into()));
        };
        let mut by_index: std::collections::BTreeMap<u64, ChapterRef> =
            std::collections::BTreeMap::new();
        for anchor in html.select(&anchor_sel) {
            let Some(index_attr) = anchor.attr("data-chapter-index") else {
                continue;
            };
            let Ok(index) = index_attr.trim().parse::<u64>() else {
                continue;
            };
            let Some(href) = anchor.attr("href") else {
                continue;
            };
            let Ok(url) = self.origin.join(href.trim()) else {
                continue;
            };
            let raw_title = anchor
                .select(&truncate_sel)
                .next()
                .or_else(|| anchor.select(&span_sel).next())
                .map_or_else(|| format!("Ch. {index}"), text_of);
            let mut chapter = ChapterRef::new(index.to_string(), clean_title(&raw_title));
            chapter.url = Some(url);
            chapter.number = u32::try_from(index).ok().map(f64::from);
            // First anchor wins for duplicates (both carry the same text).
            by_index.entry(index).or_insert(chapter);
        }
        // BTreeMap iteration is already ascending (oldest first).
        let chapters: Vec<ChapterRef> = by_index.values().cloned().collect();
        let newest_key = chapters.last().map(|c| c.key.clone());

        Ok(ChapterList {
            info: SeriesInfo {
                title,
                author,
                description,
                cover_url: cover,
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
}

#[async_trait]
impl Engine for DreamyEngine {
    fn descriptor(&self) -> &Descriptor {
        &self.desc
    }

    fn parse_url(&self, url: &Url) -> Option<SourceRef> {
        if !host_matches(url) {
            return None;
        }
        let (slug, _chapter) = parse_novel_path(url.path())?;
        Some(SourceRef::new(
            providers::DREAMY,
            slug.clone(),
            story_url(&slug),
        ))
    }

    fn chapter_key(&self, url: &Url) -> Option<String> {
        if !host_matches(url) {
            return None;
        }
        let (_, chapter) = parse_novel_path(url.path())?;
        chapter
    }

    async fn list(
        &self,
        cx: &mut Ctx<'_>,
        src: &SourceRef,
        mode: ListMode,
        prev: Option<&ListState>,
    ) -> Result<Fetched<ChapterList>> {
        cx.check_deadline()?;
        let _ = mode; // the story page *is* the complete list
        let url = story_url(&src.ext_id);
        let doc = match cx
            .get(&url)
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
        Ok(Fetched::Modified(self.parse_story(&doc)?))
    }

    async fn content(
        &self,
        cx: &mut Ctx<'_>,
        _src: &SourceRef,
        chapter: &ChapterRef,
        prev: Option<&ContentState>,
    ) -> Result<Fetched<ChapterBody>> {
        cx.check_deadline()?;
        let url = chapter.url.clone().unwrap_or_else(|| {
            wf_core::fetch::parse_url_or_blank(&format!(
                "{ORIGIN}/novel/{}/chapter/{}",
                _src.ext_id, chapter.key
            ))
        });
        let doc = match cx.get(&url).content_state(prev).send().await {
            Ok(Fetched::Modified(doc)) => doc,
            Ok(Fetched::NotModified) => return Ok(Fetched::NotModified),
            Err(err) => return Err(err),
        };
        let html = doc.html();
        let article = selector("article.chapter-content")
            .and_then(|sel| html.select(&sel).next())
            .or_else(|| selector("main article").and_then(|sel| html.select(&sel).next()));
        let Some(article) = article else {
            if is_premium_interstitial(&html) {
                return Ok(Fetched::Modified(ChapterBody::Unavailable {
                    reason: "premium chapter (Pass required)".into(),
                }));
            }
            return Err(Error::UnexpectedContent {
                url: doc.url.to_string(),
                reason: "no chapter-content article on the page".into(),
            });
        };
        let inner = article.inner_html();
        if inner.trim().is_empty() {
            return Err(Error::UnexpectedContent {
                url: doc.url.to_string(),
                reason: "chapter article is empty".into(),
            });
        }
        Ok(Fetched::Modified(ChapterBody::Text(HtmlFragment {
            html: inner,
            base_url: Some(doc.url.clone()),
            title: chapter_title(&html),
        })))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn novel_paths_parse() {
        assert_eq!(parse_novel_path("/novel/imc"), Some(("imc".into(), None)));
        assert_eq!(
            parse_novel_path("/novel/imc/chapter/0"),
            Some(("imc".into(), Some("0".into())))
        );
        assert_eq!(parse_novel_path("/series/store/x"), None);
        assert_eq!(parse_novel_path("/novel/"), None);
    }
}
