//! CBZ builder with an `AnansiProject` `ComicInfo.xml`.
//!
//! The archive contains the pages as **stored** (uncompressed) entries named
//! `{index:06}.{ext}` in reading order plus a `ComicInfo.xml` — what
//! Apple Books, `KOReader` and Panels expect for comic archives.

use std::fmt::Write as _;
use std::io::Cursor;
use std::io::Write;

use wf_core::{Error, Result};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::image::image_extension;
use crate::pages::StoredPage;

/// The subset of the AnansiProject/ComicRack `ComicInfo.xml` schema this
/// app fills. `Option` fields are omitted from the XML when unset.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ComicInfo {
    /// Series title (required by the schema).
    pub series: String,
    /// Chapter number, as the schema's string type allows "12.5".
    pub number: Option<String>,
    /// Total issues in the series.
    pub count: Option<u32>,
    /// Volume.
    pub volume: Option<u32>,
    /// Chapter title.
    pub title: Option<String>,
    /// Synopsis.
    pub summary: Option<String>,
    /// Genres, comma-separated.
    pub genre: Option<String>,
    /// Writer.
    pub writer: Option<String>,
    /// Penciller.
    pub penciller: Option<String>,
    /// Inker.
    pub inker: Option<String>,
    /// Colourist.
    pub colorist: Option<String>,
    /// Letterer.
    pub letterer: Option<String>,
    /// Cover artist.
    pub cover_artist: Option<String>,
    /// Publisher.
    pub publisher: Option<String>,
    /// Number of pages in this file.
    pub page_count: Option<u32>,
    /// ISO 639-1 language code.
    pub language_iso: Option<String>,
    /// Free-form notes.
    pub notes: Option<String>,
    /// Publication year.
    pub year: Option<i32>,
    /// Publication month (1–12).
    pub month: Option<u8>,
    /// Publication day (1–31).
    pub day: Option<u8>,
    /// Series web page.
    pub web: Option<String>,
    /// Format ("Web", "Digital", …).
    pub format: Option<String>,
    /// Age rating ("Everyone", "Teen", …).
    pub age_rating: Option<String>,
    /// Tags, comma-separated.
    pub tags: Option<String>,
}

impl ComicInfo {
    /// A minimal info block for one chapter of `series`.
    #[must_use]
    pub fn chapter(
        series: impl Into<String>,
        number: impl Into<String>,
        title: Option<String>,
    ) -> Self {
        Self {
            series: series.into(),
            number: Some(number.into()),
            title,
            format: Some("Web".into()),
            ..Self::default()
        }
    }

    /// Serialises to the `ComicInfo.xml` document. Element order follows the
    /// schema's conventional (`ComicRack`) order; unknown text is XML-escaped.
    #[must_use]
    pub fn to_xml(&self) -> String {
        let mut out = String::from("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<ComicInfo>\n");
        let field = |name: &str, value: Option<String>, out: &mut String| {
            if let Some(v) = value {
                let _ = writeln!(out, "  <{name}>{}</{name}>", xml_escape(&v));
            }
        };
        field("Title", self.title.clone(), &mut out);
        field("Series", non_empty(self.series.clone()), &mut out);
        field("Number", self.number.clone(), &mut out);
        field("Count", self.count.map(|v| v.to_string()), &mut out);
        field("Volume", self.volume.map(|v| v.to_string()), &mut out);
        field("Summary", self.summary.clone(), &mut out);
        field("Genre", self.genre.clone(), &mut out);
        field("Writer", self.writer.clone(), &mut out);
        field("Penciller", self.penciller.clone(), &mut out);
        field("Inker", self.inker.clone(), &mut out);
        field("Colorist", self.colorist.clone(), &mut out);
        field("Letterer", self.letterer.clone(), &mut out);
        field("CoverArtist", self.cover_artist.clone(), &mut out);
        field("Publisher", self.publisher.clone(), &mut out);
        field(
            "PageCount",
            self.page_count.map(|v| v.to_string()),
            &mut out,
        );
        field("LanguageISO", self.language_iso.clone(), &mut out);
        field("Notes", self.notes.clone(), &mut out);
        field("Year", self.year.map(|v| v.to_string()), &mut out);
        field("Month", self.month.map(|v| v.to_string()), &mut out);
        field("Day", self.day.map(|v| v.to_string()), &mut out);
        field("Web", self.web.clone(), &mut out);
        field("Format", self.format.clone(), &mut out);
        field("AgeRating", self.age_rating.clone(), &mut out);
        field("Tags", self.tags.clone(), &mut out);
        out.push_str("</ComicInfo>\n");
        out
    }
}

fn non_empty(s: String) -> Option<String> {
    (!s.is_empty()).then_some(s)
}

/// Escapes XML text content (`&`, `<`, `>`, quotes for safety in attributes).
fn xml_escape(s: &str) -> String {
    crate::text::escape_html(s)
}

/// Builds a CBZ from stored pages, in reading order (sorted by index).
/// Page entries are stored uncompressed — the payload is already
/// compressed imagery; redeflating it only burns CPU.
pub fn build_cbz(info: &ComicInfo, pages: &[StoredPage]) -> Result<Vec<u8>> {
    let mut ordered: Vec<&StoredPage> = pages.iter().collect();
    ordered.sort_by_key(|p| p.index);

    let cursor = Cursor::new(Vec::new());
    let mut zip = ZipWriter::new(cursor);

    zip.start_file(
        "ComicInfo.xml",
        SimpleFileOptions::default().compression_method(CompressionMethod::Deflated),
    )
    .map_err(|e| zip_err(&e))?;
    zip.write_all(info.to_xml().as_bytes())
        .map_err(|e| Error::Io(e.to_string()))?;

    for page in ordered {
        let ext = image_extension(page.content_type).ok_or_else(|| {
            Error::InvalidInput(format!(
                "page {} has unsupported content type {}",
                page.index, page.content_type
            ))
        })?;
        let name = format!("{:06}.{ext}", page.index);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        zip.start_file(&name, options).map_err(|e| zip_err(&e))?;
        zip.write_all(&page.bytes)
            .map_err(|e| Error::Io(e.to_string()))?;
    }

    let cursor = zip.finish().map_err(|e| zip_err(&e))?;
    Ok(cursor.into_inner())
}

fn zip_err(e: &zip::result::ZipError) -> Error {
    Error::Other(format!("cbz: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use std::io::Read;
    use zip::ZipArchive;

    fn page(index: u32, w: u32, h: u32, ct: &'static str) -> StoredPage {
        let bytes: Bytes = match ct {
            "image/png" => {
                let mut v = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
                v.extend_from_slice(&(13_u32).to_be_bytes());
                v.extend_from_slice(b"IHDR");
                v.extend_from_slice(&w.to_be_bytes());
                v.extend_from_slice(&h.to_be_bytes());
                v.extend_from_slice(&[8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
                Bytes::from(v)
            }
            "image/gif" => {
                let mut v = b"GIF89a".to_vec();
                v.extend_from_slice(&[
                    u8::try_from(w).unwrap_or(0),
                    0,
                    u8::try_from(h).unwrap_or(0),
                    0,
                ]);
                v.extend_from_slice(&[0xF0, 0x00, 0x00]);
                Bytes::from(v)
            }
            _ => Bytes::from_static(b""),
        };
        StoredPage {
            index,
            key: format!("{index:032x}"),
            width: Some(w),
            height: Some(h),
            content_type: ct,
            aspect_ratio: Some(f64::from(w) / f64::from(h)),
            bytes: bytes.clone(),
            size: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
            hash: "h".repeat(64),
        }
    }

    #[test]
    fn comicinfo_xml_contains_fields_and_escapes() {
        let info = ComicInfo {
            series: "Witch Hat <Atelier>".into(),
            number: Some("12.5".into()),
            title: Some("The&eND".into()),
            writer: Some("Kamome Shirahama".into()),
            page_count: Some(3),
            language_iso: Some("en".into()),
            year: Some(2026),
            month: Some(12),
            day: Some(11),
            ..ComicInfo::default()
        };
        let xml = info.to_xml();
        assert!(xml.starts_with("<?xml version=\"1.0\" encoding=\"utf-8\"?>"));
        assert!(
            xml.contains("<Series>Witch Hat &lt;Atelier&gt;</Series>"),
            "{xml}"
        );
        assert!(xml.contains("<Number>12.5</Number>"), "{xml}");
        assert!(xml.contains("<Title>The&amp;eND</Title>"), "{xml}");
        assert!(xml.contains("<PageCount>3</PageCount>"), "{xml}");
        assert!(xml.contains("<Year>2026</Year>"), "{xml}");
        // Unset fields are omitted.
        assert!(!xml.contains("Inker"), "{xml}");
        assert!(xml.trim_end().ends_with("</ComicInfo>"));
    }

    #[test]
    fn comicinfo_is_well_formed() {
        let info = ComicInfo::chapter("A & B <Series>", "1", Some("T <>".to_owned()));
        let xml = info.to_xml();
        // Every element that opens closes exactly once; the prolog accounts
        // for its own `<?xml … ?>`.
        let total_lt = xml.matches('<').count();
        let closes = xml.matches("</").count();
        let prolog = xml.matches("<?").count();
        assert_eq!(total_lt, closes * 2 + prolog);
    }

    #[test]
    fn cbz_lists_pages_in_order_and_stored() {
        let info = ComicInfo::chapter("Series", "1", None);
        let pages = vec![
            page(0, 800, 1200, "image/png"),
            page(1, 800, 1200, "image/png"),
            page(2, 900, 1350, "image/gif"),
        ];
        let cbz = build_cbz(&info, &pages).unwrap();
        let mut archive = ZipArchive::new(Cursor::new(cbz)).unwrap();

        let count = archive.len();
        let names: Vec<String> = (0..count)
            .map(|i| archive.by_index(i).unwrap().name().unwrap().into_owned())
            .collect();
        assert_eq!(
            names,
            vec![
                "ComicInfo.xml".to_owned(),
                "000000.png".to_owned(),
                "000001.png".to_owned(),
                "000002.gif".to_owned(),
            ]
        );

        // Pages are stored, ComicInfo deflated.
        assert_eq!(
            archive.by_name("000000.png").unwrap().compression(),
            CompressionMethod::Stored
        );
        assert_eq!(
            archive.by_name("ComicInfo.xml").unwrap().compression(),
            CompressionMethod::Deflated
        );

        // Page bytes round-trip untouched.
        let got = {
            let mut img = archive.by_name("000000.png").unwrap();
            let mut got = Vec::new();
            img.read_to_end(&mut got).unwrap();
            got
        };
        assert_eq!(got, pages[0].bytes.as_ref());

        // ComicInfo.xml parses (well-formed, fields round-trip).
        let xml = read_entry(&mut archive, "ComicInfo.xml");
        assert!(xml.contains("<Series>Series</Series>"), "{xml}");
        assert!(xml.contains("<Number>1</Number>"), "{xml}");
    }

    #[test]
    fn cbz_sorts_unordered_input_by_index() {
        let info = ComicInfo::chapter("S", "2", None);
        let pages = vec![page(2, 10, 10, "image/gif"), page(1, 10, 10, "image/gif")];
        let cbz = build_cbz(&info, &pages).unwrap();
        let mut archive = ZipArchive::new(Cursor::new(cbz)).unwrap();
        let count = archive.len();
        let names: Vec<String> = (0..count)
            .map(|i| archive.by_index(i).unwrap().name().unwrap().into_owned())
            .collect();
        assert_eq!(names, vec!["ComicInfo.xml", "000001.gif", "000002.gif"]);
    }

    /// Reads one archive entry as a UTF-8 string.
    fn read_entry(archive: &mut ZipArchive<Cursor<Vec<u8>>>, name: &str) -> String {
        let mut f = archive.by_name(name).unwrap();
        let mut s = String::new();
        f.read_to_string(&mut s).unwrap();
        s
    }

    #[test]
    fn cbz_rejects_unknown_content_type() {
        let info = ComicInfo::chapter("S", "1", None);
        let mut bad = page(0, 10, 10, "image/png");
        bad.content_type = "text/html";
        let err = build_cbz(&info, &[bad]).unwrap_err();
        assert!(matches!(err, wf_core::Error::InvalidInput(_)));
    }

    #[test]
    fn empty_page_list_still_builds() {
        let info = ComicInfo::chapter("S", "0", None);
        let cbz = build_cbz(&info, &[]).unwrap();
        let archive = ZipArchive::new(Cursor::new(cbz)).unwrap();
        assert_eq!(archive.len(), 1);
    }
}
