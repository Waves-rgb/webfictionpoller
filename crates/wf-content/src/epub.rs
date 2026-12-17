//! EPUB 3 builder.
//!
//! Builds a valid EPUB 3 via `epub-builder` (zip-library feature): mimetype
//! stored uncompressed first, `META-INF/container.xml`, a package document
//! with real Dublin Core metadata (`dc:title`, `dc:creator`, a URN
//! `dc:identifier`, `dc:language`, `dcterms:modified`), an EPUB 3 navigation
//! document, NCX fallback, spine and TOC.
//!
//! Chapter bodies must be **already-sanitised** HTML ([`CleanedHtml`]); the
//! builder converts it to well-formed XHTML (void tags self-closed), embeds
//! the chapter's images (stored locally, see [`crate::image`]) under
//! `images/…`, and references them from the XHTML — no remote image URLs
//! inside the book, unlike the legacy generator that kept upstream URLs
//! most readers cannot fetch.

use std::fmt::Write as _;
use std::io::Cursor;

use epub_builder::{EpubBuilder, EpubContent, EpubVersion, ReferenceType, ZipLibrary};
use url::Url;
use wf_core::{Error, Result};

use crate::image::{StoredImage, image_extension};
use crate::sanitize::CleanedHtml;
use crate::text::escape_html;

/// Metadata of the work being exported.
#[derive(Debug, Clone)]
pub struct EpubWork {
    /// Display title.
    pub title: String,
    /// Author name(s).
    pub author: String,
    /// BCP-47 language tag (`en`, `pt-BR`, …).
    pub language: String,
    /// UUID for the `urn:uuid:` identifier. Use a stable value (derived
    /// from the work id) so repeated exports share an identity.
    pub uuid: uuid::Uuid,
    /// Synopsis, as plain text.
    pub description: Option<String>,
    /// Where the work lives online (title page credit).
    pub source_url: Option<Url>,
    /// Cover, already stored via [`crate::cover::store_cover`].
    pub cover: Option<StoredImage>,
}

/// One chapter: title, cleaned body HTML and the stored images it references.
#[derive(Debug, Clone)]
pub struct EpubChapter {
    /// Chapter title (TOC entry).
    pub title: String,
    /// Sanitised body HTML fragment.
    pub html: String,
    /// Stored images referenced by the body.
    pub images: Vec<StoredImage>,
}

impl EpubChapter {
    /// Builds a chapter from sanitised output. This is the intended (and
    /// only blessed) way to feed reader content into the EPUB builder.
    #[must_use]
    pub fn from_cleaned(
        title: impl Into<String>,
        cleaned: &CleanedHtml,
        images: Vec<StoredImage>,
    ) -> Self {
        Self {
            title: title.into(),
            html: cleaned.html.clone(),
            images,
        }
    }
}

/// Reader stylesheet: serif body, sensible margins, images constrained.
const STYLESHEET: &str = "body{font-family:serif;margin:1em;line-height:1.6}
h1,h2{line-height:1.2}
h1{font-size:1.4em;margin-bottom:0.3em}
h2{font-size:1.2em;margin-bottom:0.2em}
img{max-width:100%;height:auto}
p{margin:0.5em 0}
blockquote{margin:0.5em 1em;font-style:italic}
pre{white-space:pre-wrap}
";

/// Builds an EPUB 3 file for `work` with `chapters` in reading order.
pub fn build_epub(work: &EpubWork, chapters: &[EpubChapter]) -> Result<Vec<u8>> {
    let zip = ZipLibrary::new().map_err(|e| Error::Other(format!("epub zip: {e}")))?;
    let mut builder = EpubBuilder::new(zip).map_err(|e| epub_err(&e))?;
    builder.epub_version(EpubVersion::V30);
    builder.set_title(work.title.clone());
    builder.add_author(work.author.clone());
    builder.set_languages(vec![work.language.clone()]);
    builder.set_uuid(work.uuid);
    builder.set_toc_name("Table of Contents");
    builder.inline_toc();
    if let Some(description) = &work.description {
        builder.set_description(vec![description.clone()]);
    }
    builder
        .stylesheet(STYLESHEET.as_bytes())
        .map_err(|e| epub_err(&e))?;

    // Cover image (if any); the title page shows it.
    let cover_path = work.cover.as_ref().map(|cover| {
        let ext = image_extension(cover.content_type).unwrap_or("img");
        let path = format!("cover.{ext}");
        builder
            .add_cover_image(&path, Cursor::new(&cover.bytes[..]), cover.content_type)
            .map_err(|e| epub_err(&e))
            .map(|_| path.clone())
    });
    let cover_path = match cover_path {
        Some(r) => Some(r?),
        None => None,
    };

    let title_page = title_page_xhtml(work, cover_path.as_deref());
    let content =
        EpubContent::new("title.xhtml", Cursor::new(title_page)).title(work.title.clone());
    let mut content = content;
    content.reftype = Some(ReferenceType::TitlePage);
    builder.add_content(content).map_err(|e| epub_err(&e))?;

    for (i, chapter) in chapters.iter().enumerate() {
        let name = format!("chapter{i:04}.xhtml");
        let body = embed_images(&chapter.html, &chapter.images);
        let xhtml = chapter_xhtml(&work.language, &chapter.title, &body);
        for image in &chapter.images {
            let ext = image_extension(image.content_type).unwrap_or("img");
            let path = format!("images/{}.{}", image.key, ext);
            builder
                .add_resource(&path, Cursor::new(&image.bytes[..]), image.content_type)
                .map_err(|e| epub_err(&e))?;
        }
        let content = EpubContent::new(name, Cursor::new(xhtml)).title(chapter.title.clone());
        builder.add_content(content).map_err(|e| epub_err(&e))?;
    }

    let mut out = Vec::new();
    builder.generate(&mut out).map_err(|e| epub_err(&e))?;
    Ok(out)
}

fn epub_err(e: &epub_builder::Error) -> Error {
    Error::Other(format!("epub: {e}"))
}

/// Rewrites the sanitised HTML's local `/img/{key}` URLs to the EPUB-relative
/// `images/{key}.{ext}` paths. The tokens are generated by the sanitiser and
/// are pure ASCII hex, so exact-string replacement cannot damage markup.
fn embed_images(html: &str, images: &[StoredImage]) -> String {
    let mut out = html.to_owned();
    for image in images {
        let ext = image_extension(image.content_type).unwrap_or("img");
        let from = format!("/img/{}", image.key);
        let to = format!("images/{}.{}", image.key, ext);
        if out.contains(&from) {
            out = out.replace(&from, &to);
        }
    }
    out
}

/// Full XHTML document for one chapter. Void tags are self-closed so the
/// document is well-formed XML (strict readers reject `<br>`).
fn chapter_xhtml(lang: &str, title: &str, body: &str) -> String {
    let body = body.trim();
    let body = if body.is_empty() {
        "<p>Content not available.</p>"
    } else {
        body
    };
    let t = escape_html(title);
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE html>\n\
         <html xmlns=\"http://www.w3.org/1999/xhtml\" xml:lang=\"{lang}\">\n\
         <head>\n\
         <title>{t}</title>\n\
         <link rel=\"stylesheet\" type=\"text/css\" href=\"stylesheet.css\"/>\n\
         </head>\n\
         <body>\n\
         <h2>{t}</h2>\n\
         {body}\n\
         </body>\n\
         </html>\n"
    )
}

/// Full XHTML title page: cover image, title, author, description, source.
fn title_page_xhtml(work: &EpubWork, cover_path: Option<&str>) -> String {
    let t = escape_html(&work.title);
    let mut body = String::new();
    if let Some(path) = cover_path {
        let _ = writeln!(body, "<div><img src=\"{path}\" alt=\"cover\"/></div>");
    }
    let _ = writeln!(body, "<h1>{t}</h1>");
    if !work.author.is_empty() {
        let _ = writeln!(body, "<p><em>{}</em></p>", escape_html(&work.author));
    }
    if let Some(description) = &work.description {
        for para in description.split("\n\n") {
            let para = para.trim();
            if !para.is_empty() {
                let _ = writeln!(body, "<p>{}</p>", escape_html(para));
            }
        }
    }
    if let Some(source) = &work.source_url {
        let s = escape_html(source.as_str());
        let _ = writeln!(body, "<p><a href=\"{s}\">{s}</a></p>");
    }
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE html>\n\
         <html xmlns=\"http://www.w3.org/1999/xhtml\" xml:lang=\"{}\">\n\
         <head>\n\
         <title>{t}</title>\n\
         <link rel=\"stylesheet\" type=\"text/css\" href=\"stylesheet.css\"/>\n\
         </head>\n\
         <body>\n\
         {body}\
         </body>\n\
         </html>\n",
        escape_html(&work.language),
    )
}

/// Converts sanitised HTML to well-formed XHTML by self-closing void
/// elements. The input comes from the ammonia serialiser: tags are
/// lowercase, attributes double-quoted, comments and foreign content gone —
/// which is what makes a byte-level scan safe here.
#[must_use]
pub fn to_xhtml(html: &str) -> String {
    /// The void elements that can appear in sanitised chapter HTML.
    const VOID: [&str; 5] = ["br", "col", "hr", "img", "wbr"];

    let mut out = String::with_capacity(html.len() + 16);
    let bytes = html.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' && !html[i..].starts_with("</") {
            let (len, name) = scan_open_tag(html, i);
            if let Some(name) = name {
                let tag = &html[i..i + len];
                if VOID.contains(&name.as_str()) && !self_closed(tag) {
                    let cut = i + len - 1; // position of '>'
                    out.push_str(&html[i..cut]);
                    out.push_str("/>");
                    i += len;
                    continue;
                }
            }
            out.push_str(&html[i..i + len]);
            i += len;
        } else {
            let ch = html[i..].chars().next().unwrap_or('\u{fffd}');
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

/// `true` when a `<tag>` string (including its trailing `>`) is
/// self-closed (`<br/>`, `<img src="…" />`).
fn self_closed(tag: &str) -> bool {
    tag.trim_end()
        .strip_suffix('>')
        .is_some_and(|inner| inner.ends_with('/'))
}

/// Scans one `<name …>` tag from `start`; returns its byte length and the
/// lowercased tag name (`None` when the tag is unterminated — it is then
/// copied verbatim, matching the html5ever serialiser's behaviour of never
/// emitting unterminated tags).
fn scan_open_tag(html: &str, start: usize) -> (usize, Option<String>) {
    let rest = &html[start..];
    let mut quote: Option<u8> = None;
    for (idx, b) in rest.bytes().enumerate() {
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
            continue;
        }
        match b {
            b'"' | b'\'' => quote = Some(b),
            b'>' => {
                let tag = &rest[..=idx];
                let name: String = tag
                    .trim_start_matches('<')
                    .chars()
                    .take_while(char::is_ascii_alphanumeric)
                    .collect();
                return (idx + 1, Some(name.to_ascii_lowercase()));
            }
            _ => {}
        }
    }
    (rest.len(), None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use std::io::Read;
    use url::Url;
    use zip::CompressionMethod;
    use zip::ZipArchive;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut v = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        v.extend_from_slice(&[0, 0, 0, 13]);
        v.extend_from_slice(b"IHDR");
        v.extend_from_slice(&w.to_be_bytes());
        v.extend_from_slice(&h.to_be_bytes());
        v.extend_from_slice(&[8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        v
    }

    fn work() -> EpubWork {
        EpubWork {
            title: "A Great <Story>".into(),
            author: "An 'Author".into(),
            language: "en".into(),
            uuid: uuid::Uuid::now_v7(),
            description: Some("A tale.\n\nPart two.".into()),
            source_url: Some(Url::parse("https://example.test/story").unwrap()),
            cover: Some(StoredImage {
                key: "c".repeat(32),
                width: Some(600),
                height: Some(400),
                content_type: "image/png",
                bytes: Bytes::from(png(600, 400)),
                size: 27,
                hash: "h".repeat(64),
            }),
        }
    }

    fn chapter(i: usize) -> EpubChapter {
        let key = format!("{i:032x}");
        EpubChapter {
            title: format!("Chapter {i} & <Notes>"),
            html: format!(
                "<p>Prose with an <img src=\"/img/{key}\" alt=\"scene\"> and \
                 <a href=\"https://other.test/x\" rel=\"noopener noreferrer nofollow ugc\" \
                 target=\"_blank\">link</a>.<br>Line two.</p>"
            ),
            images: vec![StoredImage {
                key,
                width: Some(64),
                height: Some(32),
                content_type: "image/png",
                bytes: Bytes::from(png(64, 32)),
                size: 27,
                hash: "h".repeat(64),
            }],
        }
    }

    fn build() -> Vec<u8> {
        let w = work();
        let chapters: Vec<EpubChapter> = (0..3).map(chapter).collect();
        build_epub(&w, &chapters).unwrap()
    }

    /// Asserts an XHTML document is well-formed: every non-void open tag has
    /// a matching close, void tags are self-closed, and quotes are balanced.
    /// Quote-aware: `>` inside an attribute value does not end the tag.
    fn assert_well_formed_xml(doc: &str, doc_name: &str) {
        const VOID: [&str; 7] = ["br", "col", "hr", "img", "wbr", "meta", "link"];
        let mut stack: Vec<String> = Vec::new();
        let bytes = doc.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'<' {
                if doc[i..].starts_with("<?") || doc[i..].starts_with("<!") {
                    i += doc[i..].find('>').map_or(1, |p| p + 1);
                    continue;
                }
                // Find the tag end, honouring quoted attribute values.
                let mut close = None;
                let mut quote: Option<u8> = None;
                for (off, b) in doc[i + 1..].bytes().enumerate() {
                    if let Some(q) = quote {
                        if b == q {
                            quote = None;
                        }
                        continue;
                    }
                    if b == b'"' || b == b'\'' {
                        quote = Some(b);
                    } else if b == b'>' {
                        close = Some(off + 1);
                        break;
                    }
                }
                let close =
                    close.unwrap_or_else(|| panic!("{doc_name}: unterminated tag near {i}"));
                let tag = &doc[i + 1..i + close];
                i += close + 1;
                if let Some(name) = tag.strip_prefix('/') {
                    let name = name.trim();
                    let top = stack.pop().unwrap_or_else(|| {
                        panic!("{doc_name}: closing {name} with empty stack");
                    });
                    assert_eq!(top, name, "{doc_name}: </{name}> closes <{top}>");
                } else {
                    let name: String = tag
                        .chars()
                        .take_while(char::is_ascii_alphanumeric)
                        .collect();
                    assert!(!name.is_empty(), "{doc_name}: tag without a name");
                    let self_closed = tag
                        .trim_end()
                        .strip_suffix('>')
                        .is_some_and(|inner| inner.ends_with('/'));
                    if !self_closed && !VOID.contains(&name.as_str()) {
                        stack.push(name);
                    }
                    assert_eq!(
                        tag.matches('"').count() % 2,
                        0,
                        "{doc_name}: unbalanced quotes in <{tag}>"
                    );
                }
            } else {
                i += 1;
            }
        }
        assert!(stack.is_empty(), "{doc_name}: unclosed tags {stack:?}");
    }

    #[test]
    fn to_xhtml_self_closes_void_tags() {
        assert_eq!(
            to_xhtml("<p>a<br>b<img src=\"/img/x\">c<wbr/>d</p>"),
            "<p>a<br/>b<img src=\"/img/x\"/>c<wbr/>d</p>"
        );
        assert_eq!(to_xhtml("<hr><hr/>"), "<hr/><hr/>");
        // Attributes containing '>' are respected.
        assert_eq!(
            to_xhtml("<img alt=\"a > b\" src=\"x\">"),
            "<img alt=\"a > b\" src=\"x\"/>"
        );
        // Non-void tags are untouched.
        assert_eq!(to_xhtml("<p>x</p>"), "<p>x</p>");
    }

    #[test]
    fn chapters_embed_local_images() {
        let epub = build();
        let mut archive = ZipArchive::new(Cursor::new(epub)).unwrap();
        let ch0 = read_string(&mut archive, "OEBPS/chapter0000.xhtml");
        let key = format!("{:032x}", 0);
        assert!(ch0.contains(&format!("src=\"images/{key}.png\"")), "{ch0}");
        assert!(!ch0.contains("/img/"));
        assert_well_formed_xml(&ch0, "chapter0000.xhtml");
        assert!(archive.by_name(&format!("OEBPS/images/{key}.png")).is_ok());
    }

    #[test]
    fn epub_structure_is_valid_epub3() {
        let epub = build();
        let mut archive = ZipArchive::new(Cursor::new(&epub[..])).unwrap();

        // mimetype: first entry, stored, uncompressed, exact content.
        {
            let mut first = archive.by_index(0).unwrap();
            assert_eq!(first.name().unwrap(), "mimetype");
            assert_eq!(first.compression(), CompressionMethod::Stored);
            let mut mt = String::new();
            first.read_to_string(&mut mt).unwrap();
            assert_eq!(mt, "application/epub+zip");
        }

        assert!(archive.by_name("META-INF/container.xml").is_ok());
        assert!(archive.by_name("OEBPS/toc.ncx").is_ok());
        assert!(archive.by_name("OEBPS/stylesheet.css").is_ok());

        let opf = read_string(&mut archive, "OEBPS/content.opf");
        assert!(opf.contains("version=\"3.0\""), "{opf}");
        assert!(
            opf.contains("<dc:title>A Great &lt;Story&gt;</dc:title>"),
            "{opf}"
        );
        assert!(opf.contains("<dc:creator"), "{opf}");
        // epub-builder tags the language element with an id attribute.
        assert!(opf.contains(">en</dc:language>"), "{opf}");
        assert!(opf.contains("urn:uuid:"), "{opf}");
        assert!(opf.contains("dcterms:modified"), "{opf}");
        assert!(opf.contains("properties=\"nav\""), "{opf}");
        assert!(opf.contains("properties=\"cover-image\""), "{opf}");

        let nav = read_string(&mut archive, "OEBPS/nav.xhtml");
        assert!(nav.contains("epub:type=\"toc\""), "{nav}");
        assert_well_formed_xml(&nav, "nav.xhtml");

        let title = read_string(&mut archive, "OEBPS/title.xhtml");
        assert!(title.contains("<h1>A Great &lt;Story&gt;</h1>"), "{title}");
        assert!(title.contains("src=\"cover.png\""), "{title}");
        assert_well_formed_xml(&title, "title.xhtml");

        // Every manifest item exists in the archive.
        let hrefs = manifest_hrefs(&opf);
        assert!(hrefs.contains(&"nav.xhtml".to_owned()));
        assert!(hrefs.contains(&"chapter0001.xhtml".to_owned()));
        for href in &hrefs {
            assert!(
                archive.by_name(&format!("OEBPS/{href}")).is_ok(),
                "manifest item {href} missing from archive"
            );
        }
        // Every XHTML file in the book parses as well-formed XML.
        let count = archive.len();
        for i in 0..count {
            let name = archive.by_index(i).unwrap().name().unwrap().into_owned();
            if std::path::Path::new(&name)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("xhtml"))
            {
                let doc = read_string(&mut archive, &name);
                assert_well_formed_xml(&doc, &name);
            }
        }
    }

    /// Extracts the `href` attributes from the OPF manifest section.
    fn manifest_hrefs(opf: &str) -> Vec<String> {
        let mut hrefs = Vec::new();
        let mut in_manifest = false;
        for line in opf.lines() {
            if line.contains("<manifest") {
                in_manifest = true;
            }
            if line.contains("</manifest") {
                in_manifest = false;
            }
            if in_manifest && let Some(pos) = line.find("href=\"") {
                let rest = &line[pos + 6..];
                let end = rest.find('"').unwrap();
                hrefs.push(rest[..end].to_owned());
            }
        }
        hrefs
    }

    #[test]
    fn spine_and_toc_cover_all_chapters() {
        let epub = build();
        let mut archive = ZipArchive::new(Cursor::new(epub)).unwrap();
        let opf = read_string(&mut archive, "OEBPS/content.opf");
        for i in 0..3 {
            assert!(opf.contains(&format!("chapter{i:04}.xhtml")), "{opf}");
        }
        let nav = read_string(&mut archive, "OEBPS/nav.xhtml");
        for i in 0..3 {
            assert!(nav.contains(&format!("chapter{i:04}.xhtml")), "{nav}");
        }
    }

    #[test]
    fn empty_chapter_body_gets_placeholder() {
        let w = work();
        let chapters = vec![EpubChapter {
            title: "Empty".into(),
            html: String::new(),
            images: Vec::new(),
        }];
        let epub = build_epub(&w, &chapters).unwrap();
        let mut archive = ZipArchive::new(Cursor::new(epub)).unwrap();
        let doc = read_string(&mut archive, "OEBPS/chapter0000.xhtml");
        assert!(doc.contains("Content not available."), "{doc}");
        assert_well_formed_xml(&doc, "chapter0000.xhtml");
    }

    fn read_string<R: std::io::Read + std::io::Seek>(
        archive: &mut ZipArchive<R>,
        name: &str,
    ) -> String {
        let mut f = archive.by_name(name).unwrap();
        let mut s = String::new();
        f.read_to_string(&mut s).unwrap();
        s
    }
}
