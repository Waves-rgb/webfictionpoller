//! Cover handling.
//!
//! Stores a cover from raw bytes: sniff the content type from magic bytes,
//! read dimensions from the header (no decode, no downscale — store as
//! received), and derive a **stable key from the content itself** so the
//! same cover bytes always map to the same blob. This is the direct fix for
//! the legacy defect where the EPUB path re-fetched the cover from the
//! origin on every download: once stored, the cover's blob key can go on
//! the work row and never be fetched again.

use bytes::Bytes;
use url::Url;
use wf_core::{Error, Result};

use crate::blob::{BlobKind, BlobMeta, BlobStore};
use crate::image::{StoredImage, image_dimensions, image_extension, sniff_content_type};

/// Stores cover `bytes` in the blob store under a content-derived key.
///
/// `source`, when known, is recorded in the blob metadata for debugging.
/// The key is the first 32 hex chars of the blake3 of the bytes, so storing
/// the same cover again is a no-op and returns the same key.
pub fn store_cover(blobs: &BlobStore, bytes: &[u8], source: Option<&Url>) -> Result<StoredImage> {
    let Some(content_type) = sniff_content_type(bytes) else {
        return Err(Error::UnexpectedContent {
            url: source.map_or_else(|| "<cover bytes>".to_owned(), Url::to_string),
            reason: "cover is not a recognised raster image".into(),
        });
    };
    let (width, height) = image_dimensions(bytes).unzip();
    let key = {
        let hex = blake3::hash(bytes).to_hex();
        hex.as_str()[..32].to_owned()
    };
    let mut meta = BlobMeta::new();
    if let Some(url) = source {
        meta.set("url", url.to_string());
    }
    let r = blobs.put_keyed(&key, BlobKind::Cover, content_type, bytes, &meta)?;
    Ok(StoredImage {
        key: r.key,
        width,
        height,
        content_type,
        bytes: Bytes::copy_from_slice(bytes),
        size: r.size,
        hash: r.hash,
    })
}

/// Canonical file extension for a stored cover's media type.
#[must_use]
pub fn cover_extension(content_type: &str) -> Option<&'static str> {
    image_extension(content_type)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut v = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        v.extend_from_slice(&[0, 0, 0, 13]);
        v.extend_from_slice(b"IHDR");
        v.extend_from_slice(&w.to_be_bytes());
        v.extend_from_slice(&h.to_be_bytes());
        v.extend_from_slice(&[8, 0, 0, 0, 0, 0, 0, 0, 0]);
        v.extend_from_slice(&[0, 0, 0, 0]);
        v.extend_from_slice(&[0, 0, 0, 0]);
        v.extend_from_slice(b"IEND");
        v
    }

    #[test]
    fn stores_with_stable_content_key() {
        let dir = tempfile::tempdir().unwrap();
        let blobs = BlobStore::open(dir.path()).unwrap();
        let bytes = png(400, 600);
        let a = store_cover(&blobs, &bytes, None).unwrap();
        let b = store_cover(&blobs, &bytes, None).unwrap();
        assert_eq!(a.key, b.key);
        assert_eq!(a.key.len(), 32);
        assert_eq!(a.content_type, "image/png");
        assert_eq!((a.width, a.height), (Some(400), Some(600)));
        assert!(blobs.exists(&a.key).unwrap());
        assert_eq!(a.size, u64::try_from(bytes.len()).unwrap());
    }

    #[test]
    fn records_source_url() {
        let dir = tempfile::tempdir().unwrap();
        let blobs = BlobStore::open(dir.path()).unwrap();
        let url = Url::parse("https://img.test/cover.jpg").unwrap();
        let stored = store_cover(&blobs, b"\xff\xd8\xff\xe0-not-really", Some(&url)).unwrap();
        assert_eq!(stored.content_type, "image/jpeg");
        let info = blobs.stat(&stored.key).unwrap().unwrap();
        assert_eq!(info.meta.get("url").map(String::as_str), Some(url.as_str()));
    }

    #[test]
    fn rejects_unrecognised_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let blobs = BlobStore::open(dir.path()).unwrap();
        let err = store_cover(&blobs, b"<html>not an image</html>", None).unwrap_err();
        assert!(matches!(err, wf_core::Error::UnexpectedContent { .. }));
    }

    #[test]
    fn extension_mapping() {
        assert_eq!(cover_extension("image/jpeg"), Some("jpg"));
        assert_eq!(cover_extension("text/html"), None);
    }
}
