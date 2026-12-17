//! The single HTML sanitisation policy for chapter content.
//!
//! Every path — archiver, on-demand reader fetch, v1 API import, legacy
//! import — must run through [`clean_chapter_html`]. The legacy app had a
//! split-brain policy (bluemonday with images in the archiver, without
//! images in the reader, nothing in the v1 API) and stored upstream image
//! URLs; this policy keeps images but rewrites every `src` to a stable
//! local `/img/{key}` URL and collects the originals so the caller can
//! fetch them through [`crate::image::ImageFetcher`].
//!
//! Safety model: ammonia parses with html5ever exactly per the HTML5
//! specification and serialises back — the primary defence against XSS and
//! mutation XSS. On top of that:
//! - nothing but an explicit allow-list of tags/attributes/URL schemes
//!   survives (no `style`, no `class`, no event handlers, no `data-*`);
//! - `script`/`svg`/`math`/`iframe`/`template`/form controls and friends are
//!   dropped **with their contents**;
//! - URLs are restricted to `http`/`https` (relative URLs resolved against
//!   the chapter's base URL first);
//! - `id` values are prefixed (`wfp-…`) so upstream content can never
//!   clobber or shadow the app's own DOM ids; `name` is never allowed;
//! - every link gets `rel="noopener noreferrer nofollow ugc"` and
//!   `target="_blank"`.
//!
//! The transformation is idempotent: cleaning already-clean output again
//! (with the same base URL) yields the same HTML and an empty image list.

use std::borrow::Cow;
use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use ammonia::{AttributeFilter, Builder, UrlRelative};
use url::Url;

use crate::image::image_key;

/// One image the sanitised HTML references.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageRef {
    /// Stable key derived from the absolute URL (blake3, hex, 32 chars).
    /// The sanitised HTML points at `/img/{key}`; the fetched bytes are
    /// stored in the blob store under the same key.
    pub key: String,
    /// The original absolute URL to fetch.
    pub url: Url,
}

/// Sanitised chapter content. Every field is safe by construction: `html`
/// went through the policy above, `images`/`links` are absolute
/// `http`/`https` URLs that were *in* that HTML.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanedHtml {
    /// The sanitised HTML fragment.
    pub html: String,
    /// Character count of the visible text.
    pub text_len: usize,
    /// Whitespace-split word count of the visible text.
    pub word_count: u32,
    /// Images referenced by the HTML (de-duplicated, document order).
    pub images: Vec<ImageRef>,
    /// Distinct absolute link targets (de-duplicated, document order).
    pub links: Vec<Url>,
}

/// What the attribute filter collects while ammonia walks the DOM.
#[derive(Default)]
struct Collected {
    images: Vec<ImageRef>,
    seen_images: HashSet<String>,
    links: Vec<Url>,
    seen_links: HashSet<String>,
}

type Sink = Arc<Mutex<Collected>>;

/// Sanitises a chapter HTML fragment against `base_url`.
///
/// Relative URLs (`src`, `href`, `cite`) are resolved against `base_url`
/// before the scheme check. Images become `/img/{key}`; the originals are
/// returned in [`CleanedHtml::images`]. A `src` that already *is* a local
/// `/img/{key}` URL (re-cleaning stored content) passes through unchanged
/// and collects nothing.
#[must_use]
pub fn clean_chapter_html(html: &str, base_url: &Url) -> CleanedHtml {
    let sink: Sink = Arc::new(Mutex::new(Collected::default()));
    let policy = policy(&sink, base_url.clone());
    let cleaned = policy.clean(html).to_string();
    let (images, links) = match sink.lock() {
        Ok(mut guard) => {
            let images = std::mem::take(&mut guard.images);
            let links = std::mem::take(&mut guard.links);
            (images, links)
        }
        // The filter never panics while holding the lock; a poisoned sink
        // means a bug elsewhere — serve safe content with no image list.
        Err(_) => (Vec::new(), Vec::new()),
    };
    let text = crate::text::extract_text(&cleaned);
    CleanedHtml {
        word_count: crate::text::word_count(&text),
        text_len: text.chars().count(),
        html: cleaned,
        images,
        links,
    }
}

/// Builds the ammonia policy. The attribute filter owns its captures (an
/// owned base URL and the shared sink) because `Builder` requires a
/// `'static` filter.
fn policy(sink: &Sink, base_url: Url) -> Builder<'static> {
    let mut b = Builder::default();

    b.tags(tags())
        .clean_content_tags(drop_with_content())
        .generic_attributes(hashset_of(["lang", "title", "id"]))
        .tag_attributes(tag_attributes())
        .url_schemes(hashset_of(["http", "https"]))
        .url_relative(UrlRelative::PassThrough)
        .link_rel(Some("noopener noreferrer nofollow ugc"))
        .id_prefix(Some("wfp-"))
        .strip_comments(true);

    b.set_tag_attribute_value("a", "target", "_blank");
    let filter = UrlFilter {
        base_url,
        sink: Arc::clone(sink),
    };
    b.attribute_filter(move |element: &str, attribute: &str, value: &str| {
        filter.filter(element, attribute, value)
    });
    b
}

fn tags() -> HashSet<&'static str> {
    hashset_of([
        "a",
        "abbr",
        "article",
        "aside",
        "b",
        "bdi",
        "bdo",
        "blockquote",
        "br",
        "caption",
        "center",
        "cite",
        "code",
        "col",
        "colgroup",
        "dd",
        "del",
        "details",
        "dfn",
        "div",
        "dl",
        "dt",
        "em",
        "figcaption",
        "figure",
        "footer",
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
        "header",
        "hr",
        "i",
        "img",
        "ins",
        "kbd",
        "li",
        "mark",
        "nav",
        "ol",
        "p",
        "pre",
        "q",
        "rp",
        "rt",
        "rtc",
        "ruby",
        "s",
        "samp",
        "section",
        "small",
        "span",
        "strike",
        "strong",
        "sub",
        "summary",
        "sup",
        "table",
        "tbody",
        "td",
        "tfoot",
        "th",
        "thead",
        "time",
        "tr",
        "u",
        "ul",
        "var",
        "wbr",
    ])
}

/// Tags whose *contents* are dropped along with the tag: code containers,
/// embeds, media, foreign-content roots, raw-text elements and head matter.
/// (Note `<form>` is deliberately absent: like bluemonday's UGC policy we
/// strip the tag but keep its children — form markup often wraps prose.)
fn drop_with_content() -> HashSet<&'static str> {
    hashset_of([
        "script",
        "style",
        "iframe",
        "object",
        "embed",
        "applet",
        "param",
        "audio",
        "video",
        "source",
        "track",
        "canvas",
        "svg",
        "math",
        "template",
        "noscript",
        "noembed",
        "noframes",
        "frame",
        "frameset",
        "xmp",
        "plaintext",
        "listing",
        "textarea",
        "select",
        "option",
        "optgroup",
        "datalist",
        "button",
        "input",
        "label",
        "title",
        "base",
        "link",
        "meta",
        "head",
    ])
}

fn tag_attributes() -> std::collections::HashMap<&'static str, HashSet<&'static str>> {
    let mut m = std::collections::HashMap::new();
    m.insert("a", hashset_of(["href"]));
    m.insert("img", hashset_of(["src", "alt", "width", "height"]));
    m.insert("blockquote", hashset_of(["cite"]));
    m.insert("q", hashset_of(["cite"]));
    m.insert("del", hashset_of(["cite", "datetime"]));
    m.insert("ins", hashset_of(["cite", "datetime"]));
    m.insert("time", hashset_of(["datetime"]));
    m.insert("td", hashset_of(["colspan", "rowspan"]));
    m.insert("th", hashset_of(["colspan", "rowspan"]));
    m.insert("ol", hashset_of(["start", "reversed"]));
    m.insert("li", hashset_of(["value"]));
    m.insert("bdo", hashset_of(["dir"]));
    m
}

fn hashset_of<I>(items: I) -> HashSet<&'static str>
where
    I: IntoIterator<Item = &'static str>,
{
    items.into_iter().collect()
}

/// The URL/attribute filter. Runs per surviving attribute, before any
/// serialisation: it resolves relative URLs against the base URL, enforces
/// the http/https rule (ammonia's scheme check already dropped absolute
/// non-http(s) URLs before this runs), rewrites image sources to local
/// `/img/{key}` URLs and records what it saw.
struct UrlFilter {
    base_url: Url,
    sink: Sink,
}

impl AttributeFilter for UrlFilter {
    fn filter<'a>(&self, element: &str, attribute: &str, value: &'a str) -> Option<Cow<'a, str>> {
        match (element, attribute) {
            ("img", "src") => self.img_src(value),
            ("a", "href") => self.a_href(value),
            ("blockquote" | "q" | "del" | "ins", "cite") => self.cite(value),
            ("img", "width" | "height") => numeric(value),
            ("td" | "th", "colspan" | "rowspan") | ("ol", "start") | ("li", "value") => {
                numeric(value)
            }
            _ => Some(Cow::Borrowed(value)),
        }
    }
}

impl UrlFilter {
    fn img_src<'a>(&self, value: &'a str) -> Option<Cow<'a, str>> {
        // Already a local /img/{key} URL (idempotent re-clean): pass as-is.
        if local_image_key(value).is_some() {
            return Some(Cow::Borrowed(value));
        }
        let url = resolve(&self.base_url, value)?;
        let key = image_key(&url);
        {
            let mut guard = self.sink.lock().ok()?;
            if guard.seen_images.insert(key.clone()) {
                guard.images.push(ImageRef {
                    key: key.clone(),
                    url,
                });
            }
        }
        Some(Cow::Owned(format!("/img/{key}")))
    }

    fn a_href<'a>(&self, value: &'a str) -> Option<Cow<'a, str>> {
        let url = resolve(&self.base_url, value)?;
        {
            let mut guard = self.sink.lock().ok()?;
            if guard.seen_links.insert(url.to_string()) {
                guard.links.push(url.clone());
            }
        }
        Some(Cow::Owned(url.to_string()))
    }

    fn cite<'a>(&self, value: &'a str) -> Option<Cow<'a, str>> {
        let url = resolve(&self.base_url, value)?;
        Some(Cow::Owned(url.to_string()))
    }
}

/// Resolves `value` against `base`; `None` drops the attribute.
fn resolve(base: &Url, value: &str) -> Option<Url> {
    let url = base.join(value).ok()?;
    if matches!(url.scheme(), "http" | "https") {
        Some(url)
    } else {
        None
    }
}

/// Recognises a well-formed local image URL (`/img/<32 hex>`).
fn local_image_key(value: &str) -> Option<&str> {
    let rest = value.strip_prefix("/img/")?;
    let key = rest.split(['?', '#']).next()?;
    (key.len() == 32 && key.bytes().all(|b| b.is_ascii_hexdigit())).then_some(key)
}

fn numeric(value: &str) -> Option<Cow<'_, str>> {
    let trimmed = value.trim();
    (!trimmed.is_empty() && trimmed.bytes().all(|b| b.is_ascii_digit()))
        .then_some(Cow::Borrowed(trimmed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::extract_text;
    use url::Url;

    fn base() -> Url {
        Url::parse("https://example.test/chapter/1").unwrap()
    }

    fn clean(html: &str) -> CleanedHtml {
        clean_chapter_html(html, &base())
    }

    fn assert_neutralised(html: &str) {
        let out = clean(html).html.to_ascii_lowercase();
        for needle in [
            "<script",
            "onerror",
            "onclick",
            "onload",
            "onbegin",
            "onanimationstart",
            "javascript:",
            "vbscript:",
            "data:text/html",
            "<iframe",
            "<object",
            "<embed",
            "<svg",
            "<math",
            "<form",
            "<input",
            "<iframe",
            "srcdoc",
            "<style",
            "<template",
        ] {
            assert!(
                !out.contains(needle),
                "output must not contain {needle:?}: {out}"
            );
        }
    }

    #[test]
    fn keeps_basic_prose() {
        let c = clean("<p>Hello <strong>world</strong> &amp; friends</p><p>Second</p>");
        assert_eq!(
            c.html,
            "<p>Hello <strong>world</strong> &amp; friends</p><p>Second</p>"
        );
        assert_eq!(c.word_count, 5);
        assert_eq!(c.text_len, "Hello world & friends\nSecond".chars().count());
        assert!(c.images.is_empty());
        assert!(c.links.is_empty());
    }

    #[test]
    fn allows_typographic_and_table_tags() {
        let c = clean(
            "<h2>Head</h2><blockquote><p>q</p></blockquote><em>a</em><strong>b</strong><u>c</u>\
             <s>d</s><sub>e</sub><sup>f</sup><pre><code>x</code></pre>\
             <table><thead><tr><th colspan=\"2\">h</th></tr></thead>\
             <tbody><tr><td rowspan=\"2\">cell</td><td>2</td></tr></tbody></table><hr>",
        );
        for needle in [
            "<h2>",
            "<blockquote>",
            "<em>",
            "<strong>",
            "<u>",
            "<s>",
            "<sub>",
            "<sup>",
            "<pre>",
            "<code>",
            "<table>",
            "<thead>",
            "<th colspan=\"2\">",
            "<td rowspan=\"2\">",
            "<hr>",
        ] {
            assert!(c.html.contains(needle), "missing {needle} in {}", c.html);
        }
    }

    #[test]
    fn strips_script_and_event_handlers() {
        assert_neutralised("<p onclick=\"alert(1)\">t</p><script>alert(1)</script>ok");
        let c = clean("<b onmouseover=alert('XSS')>x</b>");
        assert_eq!(c.html, "<b>x</b>");
    }

    #[test]
    fn strips_javascript_and_data_urls() {
        assert_neutralised("<a href=\"javascript:alert(1)\">x</a>");
        assert_neutralised("<a href=\"JAVASCRIPT:alert(1)\">x</a>");
        assert_neutralised("<a href=\"jav&#x09;ascript:alert(1)\">x</a>");
        assert_neutralised("<a href=\"data:text/html,<script>alert(1)</script>\">x</a>");
        assert_neutralised("<img src=\"data:text/html;base64,PHNjcmlwdD4=\">");
        let c = clean("<a href=\"vbscript:msgbox\">x</a>");
        assert!(!c.html.contains("vbscript"));
    }

    #[test]
    fn strips_foreign_content_with_contents() {
        assert_neutralised("<svg><script>alert(1)</script><circle r=\"1\"/></svg>ok");
        assert_neutralised("<math><mtext><script>alert(1)</script></mtext></math>ok");
        let c = clean("<svg><script>alert(1)</script></svg>visible");
        assert_eq!(extract_text(&c.html), "visible");
    }

    #[test]
    fn strips_iframe_object_embed_media() {
        assert_neutralised("<iframe src=\"https://evil.test\"></iframe>");
        assert_neutralised("<object data=\"x.swf\"></object><embed src=\"x.swf\">");
        assert_neutralised("<video src=\"https://x.test/v.mp4\"><track src=\"t\" /></video>");
        assert_neutralised("<audio src=\"https://x.test/a.mp3\"></audio>");
    }

    #[test]
    fn strips_form_controls_but_keeps_surrounding_prose() {
        let c = clean(
            "before <form action=\"/x\"><input value=\"<img src=x onerror=alert(1)>\">\
                       <button>go</button><select><option>a</option></select></form> after",
        );
        assert_neutralised(&c.html);
        // The form wrapper and its controls are gone; the prose survives.
        assert_eq!(extract_text(&c.html), "before after");
    }

    #[test]
    fn strips_template_and_raw_text_elements_with_contents() {
        assert_neutralised("<template><img src=x onerror=alert(1)></template>");
        assert_neutralised("<textarea><img src=x onerror=alert(1)></textarea>");
        assert_neutralised("<xmp><img src=x onerror=alert(1)></xmp>");
        assert_neutralised("<noscript><p title=\"</noscript><img src=x onerror=alert(1)>\">");
        assert_neutralised("<noembed><img src=x onerror=alert(1)></noembed>");
    }

    #[test]
    fn strips_style_and_class_and_comments() {
        let c = clean("<div class=\"fancy\" style=\"color:red\" data-x=\"1\"><!-- c -->t</div>");
        assert_eq!(c.html, "<div>t</div>");
    }

    #[test]
    fn prefixes_ids_and_strips_name() {
        let c = clean("<p id=\"summary\" name=\"a\">x</p><span id=\"summary\">y</span>");
        assert!(c.html.contains("id=\"wfp-summary\""));
        assert!(!c.html.contains(" name="));
        // Prefixing neutralises DOM-clobbering ids like `location` or `form`.
        let c = clean("<img id=\"location\" src=\"https://img.test/a.png\">");
        assert!(c.html.contains("id=\"wfp-location\""));
    }

    #[test]
    fn normalises_malformed_nesting() {
        let c = clean("<b><i>bold italic</b> orphan</i> ok");
        // html5ever re-nests per spec; every open tag has a matching close.
        assert!(c.html.contains("bold italic"));
        assert!(c.html.contains("orphan"));
        assert!(c.html.contains("ok"));
        assert_eq!(c.html.matches('<').count() % 2, 0);
    }

    #[test]
    fn rewrites_images_to_local_keys_and_collects_originals() {
        // Protocol-relative URLs (the Royal Road convention) resolve against
        // the base scheme; host-relative ones against the base host.
        let c = clean(
            "<p><img src=\"//img.test/img/page-1.jpg\" alt=\"one\"><img src=\"../c/2.png\"></p>",
        );
        assert_eq!(c.images.len(), 2);
        assert_eq!(c.images[0].url.as_str(), "https://img.test/img/page-1.jpg");
        assert_eq!(c.images[1].url.as_str(), "https://example.test/c/2.png");
        assert!(c.html.contains("<img src=\"/img/"));
        // Every src in the output is a local /img/{key} URL.
        for img in &c.images {
            assert!(c.html.contains(&format!("src=\"/img/{}\"", img.key)));
        }
    }

    #[test]
    fn image_keys_are_stable_and_deduplicated() {
        let c = clean("<img src=\"https://img.test/a.png\"><img src=\"https://img.test/a.png\">");
        assert_eq!(c.images.len(), 1);
        let c2 = clean("<img src=\"https://img.test/a.png\">");
        assert_eq!(c.images[0].key, c2.images[0].key);
        assert_eq!(c.images[0].key.len(), 32);
    }

    #[test]
    fn drops_non_http_image_sources() {
        let c = clean("<img src=\"ftp://x.test/a.png\"><img src=\"data:image/png;base64,AAAA\">");
        assert!(c.images.is_empty());
        assert!(!c.html.contains("src="));
    }

    #[test]
    fn resolves_and_records_links() {
        let c = clean(
            "<a href=\"/other\">rel</a> <a href=\"https://other.test/x\">abs</a>\
             <a href=\"https://other.test/x\">dup</a>",
        );
        assert_eq!(
            c.links,
            vec![
                Url::parse("https://example.test/other").unwrap(),
                Url::parse("https://other.test/x").unwrap(),
            ]
        );
        let out = &c.html;
        assert!(out.contains("rel=\"noopener noreferrer nofollow ugc\""));
        assert!(out.contains("target=\"_blank\""));
        assert!(out.contains("href=\"https://example.test/other\""));
    }

    #[test]
    fn cleans_cite_urls() {
        let c = clean("<blockquote cite=\"/source\">x</blockquote><q cite=\"javascript:x\">y</q>");
        assert!(c.html.contains("cite=\"https://example.test/source\""));
        assert!(!c.html.contains("javascript"));
    }

    #[test]
    fn numeric_attributes_validated() {
        // Note: the parser drops <td> outside a table, so the test wraps it.
        let c = clean(
            "<table><tr><td colspan=\"2\">x</td><td colspan=\"evil\">y</td></tr></table>                      <img src=\"https://img.test/a.png\" width=\"100\" height=\"zz\">",
        );
        assert!(c.html.contains("colspan=\"2\""));
        assert!(!c.html.contains("evil"));
        assert!(c.html.contains("width=\"100\""));
        assert!(!c.html.contains("height"));
    }

    #[test]
    fn cleaning_is_idempotent() {
        let raw = "<p>hi <img src=\"pics/a.png\" onerror=\"x\">\
                   <a href=\"b\">l</a></p><script>bad()</script>";
        let once = clean(raw);
        let twice = clean_chapter_html(&once.html, &base());
        // The HTML itself is a fixed point.
        assert_eq!(once.html, twice.html);
        assert_eq!(once.links, twice.links);
        // The second pass found no NEW images (the local ones were kept).
        assert_eq!(once.images.len(), 1);
        assert_eq!(
            once.images[0].url.as_str(),
            "https://example.test/chapter/pics/a.png"
        );
        assert!(twice.images.is_empty());
    }

    #[test]
    fn mangled_img_tags_cannot_spoof_local_urls() {
        // An upstream src claiming to be local but with a non-hex key gets
        // re-derived from the resolved URL, never trusted.
        let c = clean("<img src=\"/img/../../../../etc/passwd\">");
        assert_eq!(c.images.len(), 1);
        assert_eq!(c.images[0].url.host_str(), Some("example.test"));
        assert!(!c.html.contains("/etc/passwd"));
        assert_eq!(c.images[0].key.len(), 32);
    }

    #[test]
    fn handles_owasp_xsleak_anchors() {
        // `<a href="\u0001javascript:alert(1)">` style control-char payloads
        // parse to a scheme the policy rejects.
        let c = clean("<a href=\"\u{0001}javascript:alert(1)\">x</a>");
        assert!(!c.html.to_lowercase().contains("javascript"));
        // Entities inside attributes are decoded by the parser first.
        let c = clean("<a href=\"&#106;avascript:alert(1)\">x</a>");
        assert!(!c.html.to_lowercase().contains("javascript"));
    }

    #[test]
    fn base_url_fragment_and_query_are_preserved_in_links() {
        let c = clean("<a href=\"/x?y=1#frag\">l</a>");
        assert_eq!(c.links[0].as_str(), "https://example.test/x?y=1#frag");
    }

    #[test]
    fn scraper_agrees_on_visible_words() {
        // Differential check: the byte-scanner text extraction must find the
        // same words a real HTML5 parser (scraper) finds in sanitised output.
        let c = clean(
            "<h2>Title</h2><p>Some <em>emphasised</em> words and an              <img src=\"https://img.test/x.png\" alt=\"hidden\"> image.</p>             <blockquote cite=\"/src\">Quoted &amp; more</blockquote>",
        );
        let html = scraper::Html::parse_fragment(&c.html);
        let parser_text: String = html
            .tree
            .nodes()
            .filter_map(|n| match n.value() {
                scraper::node::Node::Text(t) => Some(" ".to_owned() + t.text.as_ref()),
                _ => None,
            })
            .collect();
        let parser_words: Vec<&str> = parser_text.split_whitespace().collect();
        let scanner_text = crate::text::extract_text(&c.html);
        let scanner_words: Vec<&str> = scanner_text.split_whitespace().collect();
        assert_eq!(scanner_words, parser_words);
        // alt text does not leak into the visible word stream.
        assert!(!scanner_words.contains(&"hidden"));
    }

    #[test]
    fn empty_and_whitespace_input() {
        let c = clean("");
        assert_eq!(c.html, "");
        assert_eq!(c.word_count, 0);
        assert_eq!(c.text_len, 0);
        let c = clean("   \n  ");
        assert_eq!(extract_text(&c.html), "");
        assert_eq!(c.word_count, 0);
    }
}
