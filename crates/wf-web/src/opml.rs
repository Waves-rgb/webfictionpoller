//! OPML 2.0 interchange: export of the whole library and a validated
//! import that enqueues one job per new outline (the actual fetching is a
//! `wf-sync` job, never an inline fetch).


use quick_xml::Writer;
use quick_xml::events::{BytesDecl, BytesText, Event};
use wf_core::time::Timestamp;
use wf_core::{Error, Result};

use crate::api::v1::LegacySeries;
use crate::state::WebState;

/// The summary returned by an import.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ImportSummary {
    /// Outlines accepted and enqueued.
    pub imported: u32,
    /// Outlines already tracked (matched by provider + ext id).
    pub duplicates: u32,
    /// Outlines rejected (invalid or unrecognisable URLs).
    pub skipped: u32,
    /// One reason per skipped outline.
    pub skip_reasons: Vec<String>,
}

/// Exports the library as OPML 2.0. Every work becomes one outline with
/// `text` (title), `type="rss"`, `xmlUrl` (the legacy-compatible feed URL)
/// and `htmlUrl` (the canonical work URL).
pub fn export(_state: &WebState, items: &[LegacySeries]) -> Result<Vec<u8>> {
    let mut writer = Writer::new(Vec::new());
    writer
        .write_event(Event::Decl(BytesDecl::new("1.0", Some("UTF-8"), None)))
        .map_err(|err| xml_err(&err))?;

    let mut opml = writer.create_element("opml");
    opml = opml.with_attribute(("version", "2.0"));
    opml
        .write_inner_content(|writer| {
            writer
                .create_element("head")
                .write_inner_content(|head| {
                    head.create_element("title")
                        .write_text_content(BytesText::new("WebFiction Poller"))?;
                    head.create_element("dateCreated")
                        .write_text_content(BytesText::new(&Timestamp::now().to_rfc3339()))?;
                    Ok(())
                })?;

            writer
                .create_element("body")
                .write_inner_content(|body| {
                    for item in items {
                        let Some(source) = item.primary.as_ref() else {
                            continue;
                        };
                        let identity = crate::interchange::SourceIdentity {
                            provider: source.provider.clone(),
                            ext_id: source.ext_id.clone(),
                            url: source.url.clone(),
                        };
                        let feed = crate::interchange::feed_url(&identity);
                        body.create_element("outline")
                            .with_attributes([
                                ("text", item.work.title.as_str()),
                                ("type", "rss"),
                                ("xmlUrl", feed.as_str()),
                                ("htmlUrl", source.url.as_str()),
                            ])
                            .write_empty()?;
                    }
                    Ok(())
                })?;
            Ok(())
        })
        .map_err(|err| xml_err(&err))?;

    // A trailing newline keeps `curl`-piped output readable; XML parsers
    // ignore it.
    let mut bytes = writer.into_inner();
    bytes.push(b'\n');
    Ok(bytes)
}

/// One parsed outline of an OPML document.
#[derive(Debug, Clone, PartialEq)]
pub struct Outline {
    /// `text` attribute (display title; used when enqueuing the job).
    pub text: String,
    /// `xmlUrl` attribute (feed or work URL).
    pub xml_url: String,
    /// `htmlUrl` attribute, when present (preferred over `xmlUrl` when it is
    /// a work URL).
    pub html_url: Option<String>,
}

/// Parses the `<outline>` elements of an OPML 2.0 document (attributes are
/// unescaped by the reader; nested outlines flatten — categories are
/// decorative, exactly like the legacy importer).
pub fn parse(text: &str) -> Result<Vec<Outline>> {
    let mut reader = quick_xml::Reader::from_str(text);
    reader.config_mut().trim_text(true);
    let mut outlines = Vec::new();
    loop {
        let event = reader
            .read_event()
            .map_err(|e| Error::Parse(format!("invalid OPML: {e}")))?;
        match event {
            Event::Start(start) | Event::Empty(start) => {
                if start.name().as_ref() == "outline" {
                    let mut text_attr = None;
                    let mut xml_url = None;
                    let mut html_url = None;
                    for attr in start.attributes() {
                        let attr =
                            attr.map_err(|e| Error::Parse(format!("invalid OPML attribute: {e}")))?;
                        let value = attr
                            .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                            .map_err(|e| Error::Parse(format!("invalid OPML attribute: {e}")))?
                            .into_owned();
                        match attr.key.as_ref() {
                            "text" => text_attr = Some(value),
                            "xmlUrl" => xml_url = Some(value),
                            "htmlUrl" => html_url = Some(value),
                            _ => {}
                        }
                    }
                    if let Some(xml_url) = xml_url {
                        outlines.push(Outline {
                            text: text_attr.unwrap_or_default(),
                            xml_url,
                            html_url,
                        });
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(outlines)
}

/// Validates and imports an OPML document:
/// 1. parse every outline;
/// 2. normalise each URL to `(provider, ext_id)`;
/// 3. duplicates (already tracked sources) are counted and skipped;
/// 4. new outlines are enqueued as `import_opml` jobs through the
///    `JobControl` port (the app crate's adapter fetches them later);
/// 5. everything else is skipped with a reason.
///
/// Requires the `JobControl` port; without it no fetching can be enqueued
/// and the call fails.
pub async fn import(state: &WebState, text: &str) -> Result<ImportSummary> {
    let outlines = parse(text)?;
    let jobs = state
        .ports
        .jobs
        .clone()
        .ok_or_else(|| Error::Other("port `JobControl` unavailable".to_owned()))?;

    let mut summary = ImportSummary {
        imported: 0,
        duplicates: 0,
        skipped: 0,
        skip_reasons: Vec::new(),
    };
    for outline in outlines {
        // Prefer htmlUrl when present: it is the work URL; xmlUrl may be a
        // feed whose suffixes we strip anyway.
        let url = outline.html_url.as_deref().unwrap_or(&outline.xml_url);
        let identity = match crate::interchange::normalize(url, None) {
            Ok(identity) => identity,
            Err(err) => {
                summary.skipped += 1;
                summary
                    .skip_reasons
                    .push(format!("{}: {}", outline.xml_url, err));
                continue;
            }
        };
        if state
            .store
            .sources()
            .by_provider_ext(&identity.provider, &identity.ext_id)
            .await?
            .is_some()
        {
            summary.duplicates += 1;
            continue;
        }
        let title = if outline.text.is_empty() {
            None
        } else {
            Some(outline.text.clone())
        };
        let payload = serde_json::json!({
            "url": identity.url,
            "provider": identity.provider,
            "ext_id": identity.ext_id,
            "title": title,
        });
        jobs.enqueue(crate::ports::JobRequest::new("import_opml").with_payload(payload))
            .await?;
        summary.imported += 1;
    }
    Ok(summary)
}

fn xml_err(err: &std::io::Error) -> Error {
    Error::Parse(format!("OPML serialisation failed: {err}"))
}
