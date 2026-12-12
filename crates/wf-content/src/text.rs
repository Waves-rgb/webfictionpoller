//! Text helpers: plain text to HTML, text extraction from HTML, previews,
//! word counts, and the legacy Go storage decoder.
//!
//! The legacy app stored chapter HTML gzip-compressed in
//! `chapters.content_html` with `content_compressed = TRUE`
//! (`internal/handlers/store_archive.go`). [`decode_legacy_body`] reverses
//! that so the importer can re-run stored bodies through
//! [`crate::sanitize::clean_chapter_html`].

use std::io::Read;

/// Converts plain text (as some engines return it) into a safe HTML fragment.
///
/// Paragraphs are split on blank lines, wrapped in `<p>…</p>`; single
/// newlines become `<br>`. Every special character is escaped, so the result
/// is safe by construction (it contains no tags other than `p` and `br`).
#[must_use]
pub fn text_to_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let mut para: Vec<&str> = Vec::new();
    let flush = |para: &mut Vec<&str>, out: &mut String| {
        while para.last().is_some_and(|l| l.trim().is_empty()) {
            para.pop();
        }
        if !para.is_empty() {
            out.push_str("<p>");
            for (i, line) in para.iter().enumerate() {
                if i > 0 {
                    out.push_str("<br>");
                }
                out.push_str(&escape_html(line));
            }
            out.push_str("</p>\n");
            para.clear();
        }
    };
    for line in text.lines() {
        if line.trim().is_empty() {
            flush(&mut para, &mut out);
        } else {
            para.push(line);
        }
    }
    flush(&mut para, &mut out);
    out.trim_end_matches('\n').to_owned()
}

/// Escapes the characters that are special in HTML text and attribute
/// contexts (`&`, `<`, `>`, `"`, `'`).
#[must_use]
pub fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

/// Extracts the visible text of an HTML fragment.
///
/// Every tag contributes a separator (a line break for block-level tags, a
/// space for inline tags) so words never merge across element boundaries;
/// entities are decoded; whitespace runs collapse.
/// Script/style content is *not* stripped here — feed this the sanitised
/// HTML from [`crate::sanitize::clean_chapter_html`] (or accept that raw
/// script text shows up in the extraction, never in a live context).
#[must_use]
pub fn extract_text(html: &str) -> String {
    let mut raw = String::with_capacity(html.len());
    let bytes = html.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let (skip, sep) = scan_tag(html, i);
            if let Some(sep) = sep {
                raw.push(sep);
            }
            i += skip;
        } else {
            let ch = html[i..].chars().next().unwrap_or('\u{fffd}');
            raw.push(ch);
            i += ch.len_utf8();
        }
    }
    let decoded = decode_entities(&raw);
    collapse_whitespace(&decoded)
}

/// Whitespace-split word count of `text` (the visible-text convention the
/// legacy `plugin.CountWords` used). Empty or whitespace-only text counts 0.
#[must_use]
pub fn word_count(text: &str) -> u32 {
    let n = text.split_whitespace().count();
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// Word count of the visible text of an HTML fragment.
#[must_use]
pub fn word_count_html(html: &str) -> u32 {
    word_count(&extract_text(html))
}

/// Builds a plain-text preview of an HTML fragment of at most `max_chars`
/// characters (cut at a word boundary, ending in `…` when truncated).
///
/// Panics-free for `max_chars == 0` (returns an empty string).
#[must_use]
pub fn preview(html: &str, max_chars: usize) -> String {
    let text = extract_text(html);
    if text.chars().count() <= max_chars {
        return text;
    }
    if max_chars == 0 {
        return String::new();
    }
    let mut cut: usize = 0;
    for (i, c) in text.char_indices() {
        if i >= max_chars {
            break;
        }
        cut = i + c.len_utf8();
    }
    let head = &text[..cut];
    match head.rfind(char::is_whitespace) {
        Some(pos) if pos > 0 => format!("{}\u{2026}", head[..pos].trim_end()),
        _ => format!("{}\u{2026}", head.trim_end()),
    }
}

/// Decodes legacy Go-archived chapter content: gzip-compressed bytes when
/// `compressed` (`content_compressed`), raw bytes otherwise, both decoded as
/// UTF-8 with lossy replacement.
///
/// The returned HTML is whatever the Go app stored — it was bluemonday-
/// sanitised on the primary paths but **not** on the v1 API path. Always run
/// it through [`crate::sanitize::clean_chapter_html`] before serving.
#[must_use]
pub fn decode_legacy_body(bytes: &[u8], compressed: bool) -> String {
    if compressed {
        let mut decoder = flate2::read::GzDecoder::new(bytes);
        let mut out = Vec::with_capacity(bytes.len() * 4);
        match decoder.read_to_end(&mut out) {
            Ok(_) if !out.is_empty() => return String::from_utf8_lossy(&out).into_owned(),
            _ => {}
        }
    }
    String::from_utf8_lossy(bytes).into_owned()
}

/// Result of [`scan_tag`]: how many bytes the tag spans and what separator
/// it contributes in [`extract_text`] (`None` for whitespace-only output).
fn scan_tag(html: &str, start: usize) -> (usize, Option<char>) {
    const BLOCK_TAGS: [&str; 35] = [
        "article",
        "aside",
        "blockquote",
        "br",
        "caption",
        "dd",
        "details",
        "div",
        "dl",
        "dt",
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
        "li",
        "ol",
        "p",
        "pre",
        "section",
        "summary",
        "table",
        "tbody",
        "td",
        "tfoot",
        "th",
        "thead",
        "tr",
        "ul",
    ];
    let rest = &html[start..];
    let mut len = 0;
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
                len = idx + 1;
                break;
            }
            _ => {}
        }
    }
    if len == 0 {
        // Unterminated tag: treat the rest as text.
        return (rest.len(), None);
    }
    let tag = &rest[..len];
    let name: String = tag
        .trim_start_matches("</")
        .trim_start_matches('<')
        .chars()
        .take_while(char::is_ascii_alphanumeric)
        .collect();
    let sep = if BLOCK_TAGS.contains(&name.to_ascii_lowercase().as_str()) {
        '\n'
    } else {
        ' '
    };
    (len, Some(sep))
}

/// Decodes the entities the html5ever serialiser emits (`&amp;`, `&lt;`,
/// `&gt;`, `&quot;`, `&apos;` and numeric forms). Unknown entities are left
/// alone.
fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        let tail = &rest[pos..];
        // Only bounded, terminated entities decode; longer or unterminated
        // `&` sequences stay literal.
        let entity_end = tail.find(';').filter(|&sc| (1..=12).contains(&sc));
        if let Some(text) = entity_end.and_then(|sc| decode_entity(&tail[..sc])) {
            out.push_str(&text);
            rest = &tail[entity_end.unwrap_or(0) + 1..];
        } else {
            out.push('&');
            rest = &tail[1..];
        }
    }
    out.push_str(rest);
    out
}

fn decode_entity(entity: &str) -> Option<String> {
    let ch = match entity {
        "&amp" => '&',
        "&lt" => '<',
        "&gt" => '>',
        "&quot" => '"',
        "&apos" => '\'',
        "&nbsp" => '\u{a0}',
        _ => {
            let num = entity
                .strip_prefix("&#x")
                .or_else(|| entity.strip_prefix("&#X"))
                .and_then(|d| u32::from_str_radix(d, 16).ok())
                .or_else(|| {
                    entity
                        .strip_prefix("&#")
                        .and_then(|d| d.parse::<u32>().ok())
                })?;
            char::from_u32(num)?
        }
    };
    Some(ch.to_string())
}

/// Collapses whitespace runs to single spaces, keeping line breaks as
/// separators, and trims the ends.
fn collapse_whitespace(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut pending_space = false;
    for c in s.chars() {
        if c == '\n' {
            if !out.ends_with('\n') {
                out.push('\n');
            }
            pending_space = false;
        } else if c.is_whitespace() {
            pending_space = true;
        } else {
            if pending_space && !out.is_empty() && !out.ends_with('\n') {
                out.push(' ');
            }
            out.push(c);
            pending_space = false;
        }
    }
    out.trim_matches(['\n', ' ']).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn text_to_html_paragraphs_and_escapes() {
        let html = text_to_html("Hello\nworld\n\nSecond <para> & \"quote\"");
        assert_eq!(
            html,
            "<p>Hello<br>world</p>\n<p>Second &lt;para&gt; &amp; &quot;quote&quot;</p>"
        );
    }

    #[test]
    fn text_to_html_empty() {
        assert_eq!(text_to_html(""), "");
        assert_eq!(text_to_html("  \n\n  "), "");
    }

    #[test]
    fn text_to_html_single_line_is_one_paragraph() {
        assert_eq!(text_to_html("one"), "<p>one</p>");
    }

    #[test]
    fn extract_text_blocks_and_entities() {
        let html = "<p>Hello <em>brave</em> new<br>world</p><p>Second &amp; last</p>";
        assert_eq!(extract_text(html), "Hello brave new\nworld\nSecond & last");
    }

    #[test]
    fn extract_text_ignores_attributes_and_unknown_tags() {
        let html = "<p title=\"a > b\">x</p><span>y</span><custom>z</custom>";
        assert_eq!(extract_text(html), "x\ny z");
    }

    #[test]
    fn extract_text_collapses_whitespace() {
        let html = "<p>\n  spaced\t out  \n</p>";
        assert_eq!(extract_text(html), "spaced out");
    }

    #[test]
    fn extract_text_numeric_entities() {
        let html = "<p>&#39;quoted&#39; &#x2665;</p>";
        assert_eq!(extract_text(html), "'quoted' \u{2665}");
    }

    #[test]
    fn word_counts() {
        assert_eq!(word_count(""), 0);
        assert_eq!(word_count("   "), 0);
        assert_eq!(word_count("a b  c\n d"), 4);
        assert_eq!(
            word_count_html("<p>two words</p><p>three words here</p>"),
            5
        );
    }

    #[test]
    fn preview_cuts_at_word_boundary() {
        let html = "<p>one two three four five</p>";
        assert_eq!(preview(html, 100), "one two three four five");
        let p = preview(html, 12);
        assert_eq!(p, "one two\u{2026}");
        let p = preview(html, 14);
        assert_eq!(p, "one two three\u{2026}");
        assert_eq!(preview(html, 0), "");
        assert_eq!(preview(html, 3), "one\u{2026}");
    }

    #[test]
    fn preview_long_single_word() {
        let html = "<p>abcdefghij</p>";
        assert_eq!(preview(html, 4), "abcd\u{2026}");
    }

    #[test]
    fn legacy_gzip_round_trip() {
        let original = "<p>stored by Go</p>";
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(original.as_bytes()).unwrap();
        let gz = encoder.finish().unwrap();
        assert_eq!(decode_legacy_body(&gz, true), original);
        // Uncompressed flag with raw bytes.
        assert_eq!(decode_legacy_body(original.as_bytes(), false), original);
        // Broken gzip falls back to lossy raw bytes instead of losing data.
        assert_eq!(decode_legacy_body(b"<p>raw</p>", true), "<p>raw</p>");
    }

    #[test]
    fn legacy_lossy_utf8() {
        let bad = [b'<', 0xff, b'>'];
        let decoded = decode_legacy_body(&bad, false);
        assert!(decoded.contains('\u{fffd}'));
    }
}
