//! Comic page materialisation.
//!
//! Takes a `wf_engine::types::PageManifest` (page URLs in reading order,
//! optional dimensions), fetches every page through the
//! [`crate::image::ImageFetcher`] (which means: through the `Fetcher` port,
//! bounded concurrency, per-request deadline and cancellation, single-flight,
//! magic-byte sniffing, header dimensions), stores the bytes in the blob
//! store under URL-derived keys — immutable caching semantics, one URL is
//! one key forever — and returns a manifest with dimensions and aspect
//! ratios filled in.

use bytes::Bytes;
use wf_core::{Error, Result};
use wf_engine::context::Ctx;
use wf_engine::types::{PageManifest, PageRef};

use crate::image::ImageFetcher;
use crate::sanitize::ImageRef;

/// One materialised page, in reading order.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredPage {
    /// Zero-based position (from the `PageRef`).
    pub index: u32,
    /// Blob key (URL-derived; the reader serves `/img/{key}` for pages too).
    pub key: String,
    /// Width in pixels (from the file header, falling back to the manifest).
    pub width: Option<u32>,
    /// Height in pixels (from the file header, falling back to the manifest).
    pub height: Option<u32>,
    /// Sniffed media type.
    pub content_type: &'static str,
    /// `width / height` when both are known, for aspect-ratio placeholders.
    pub aspect_ratio: Option<f64>,
    /// The page bytes (kept for CBZ export without a second store read).
    pub bytes: Bytes,
    /// Logical size in bytes.
    pub size: u64,
    /// blake3 hex of the stored bytes.
    pub hash: String,
}

/// Materialises comic chapters.
#[derive(Clone, Debug)]
pub struct PageStore {
    images: ImageFetcher,
}

impl PageStore {
    /// Builds a page store over an image fetcher (limits, blob store and the
    /// `Fetcher` port are shared).
    #[must_use]
    pub fn new(images: ImageFetcher) -> Self {
        Self { images }
    }

    /// The image fetcher in use.
    #[must_use]
    pub fn images(&self) -> &ImageFetcher {
        &self.images
    }

    /// Materialises every page of the manifest, in reading order.
    ///
    /// Pages already in the blob store are served from disk (idempotent —
    /// re-running a materialisation makes no network requests). A page
    /// without a URL, or one that fails to download, fails the whole call:
    /// a half-materialised chapter is worse than none.
    pub async fn materialise(
        &self,
        cx: &Ctx<'_>,
        manifest: &PageManifest,
    ) -> Result<Vec<StoredPage>> {
        let mut refs: Vec<&PageRef> = manifest.pages.iter().collect();
        refs.sort_by_key(|p| p.index);
        let mut images = Vec::with_capacity(refs.len());
        let mut plan = Vec::with_capacity(refs.len());
        for page in refs {
            let url = page.url.as_ref().ok_or_else(|| {
                Error::InvalidInput(format!("page {} has no URL to materialise", page.index))
            })?;
            images.push(ImageRef {
                key: crate::image::image_key(url),
                url: url.clone(),
            });
            plan.push(PlannedPage {
                index: page.index,
                manifest_width: page.width,
                manifest_height: page.height,
            });
        }

        let stored = self.images.fetch_images_strict(cx, &images).await?;
        let mut out = Vec::with_capacity(stored.len());
        for (img, planned) in stored.into_iter().zip(plan) {
            let width = img.width.or(planned.manifest_width);
            let height = img.height.or(planned.manifest_height);
            let aspect_ratio = match (width, height) {
                (Some(w), Some(h)) if h > 0 => Some(f64::from(w) / f64::from(h)),
                _ => None,
            };
            out.push(StoredPage {
                index: planned.index,
                key: img.key,
                width,
                height,
                content_type: img.content_type,
                aspect_ratio,
                bytes: img.bytes,
                size: img.size,
                hash: img.hash,
            });
        }
        Ok(out)
    }
}

/// Per-page manifest hints kept alongside the download plan.
struct PlannedPage {
    index: u32,
    manifest_width: Option<u32>,
    manifest_height: Option<u32>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blob::BlobStore;
    use crate::image::{ImageFetcher, image_key, sniff_content_type};
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use url::Url;
    use wf_core::ids::ProviderId;
    use wf_engine::EngineOptions;
    use wf_engine::context::Ctx;
    use wf_engine::testing::FixtureFetcher;

    fn png_bytes(w: u32, h: u32) -> Vec<u8> {
        let mut v = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        v.extend_from_slice(&13_u32.to_be_bytes());
        v.extend_from_slice(b"IHDR");
        v.extend_from_slice(&w.to_be_bytes());
        v.extend_from_slice(&h.to_be_bytes());
        v.extend_from_slice(&[8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        v
    }

    fn ctx(ff: &FixtureFetcher) -> Ctx<'_> {
        Ctx {
            fetcher: ff,
            creds: None,
            options: EngineOptions::empty(),
            deadline: Instant::now() + Duration::from_secs(10),
            token: wf_core::fetch::FetchRequest::get("https://unused.test/").token,
            provider: ProviderId::builtin("test"),
        }
    }

    fn store_with(ff: Arc<FixtureFetcher>) -> (PageStore, Arc<BlobStore>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let blobs = Arc::new(BlobStore::open(dir.path()).unwrap());
        let images = ImageFetcher::new(ff, Arc::clone(&blobs)).with_concurrency(2);
        (PageStore::new(images), blobs, dir)
    }

    fn page_ref(index: u32, url: &str, w: Option<u32>, h: Option<u32>) -> PageRef {
        PageRef {
            index,
            url: Some(Url::parse(url).unwrap()),
            width: w,
            height: h,
        }
    }

    #[tokio::test]
    async fn materialises_pages_with_dimensions() {
        let ff = Arc::new(
            FixtureFetcher::new()
                .with("https://img.test/p0.png", 200, &[], png_bytes(800, 1200))
                .with("https://img.test/p1.png", 200, &[], png_bytes(900, 1350)),
        );
        let (store, blobs, _dir) = store_with(Arc::clone(&ff));
        let cx = ctx(&ff);
        let manifest = PageManifest {
            pages: vec![
                page_ref(1, "https://img.test/p1.png", None, None),
                page_ref(0, "https://img.test/p0.png", None, None),
            ],
            hint: None,
        };

        let out = store.materialise(&cx, &manifest).await.unwrap();
        // Reading order, not input order.
        assert_eq!(out.iter().map(|p| p.index).collect::<Vec<_>>(), vec![0, 1]);
        assert_eq!(out[0].width, Some(800));
        assert_eq!(out[0].height, Some(1200));
        assert_eq!(out[0].aspect_ratio, Some(800.0 / 1200.0));
        assert_eq!(out[0].content_type, "image/png");
        assert_eq!(
            out[0].key,
            image_key(&Url::parse("https://img.test/p0.png").unwrap())
        );
        assert!(sniff_content_type(&out[1].bytes).is_some());
        assert_eq!(blobs.stats().unwrap().by_kind["image"].count, 2);
        assert_eq!(ff.request_count(), 2);

        // Idempotent: a second materialisation reads from the blob store.
        let again = store.materialise(&cx, &manifest).await.unwrap();
        assert_eq!(again, out);
        assert_eq!(ff.request_count(), 2);
    }

    #[tokio::test]
    async fn manifest_dimensions_fill_header_gaps() {
        let ff = Arc::new(FixtureFetcher::new().with(
            "https://img.test/dim.png",
            200,
            &[],
            png_bytes(64, 32)[..16].to_vec(),
        ));
        let (store, _blobs, _dir) = store_with(Arc::clone(&ff));
        let cx = ctx(&ff);
        // A header `imagesize` cannot read (IHDR truncated after the chunk
        // header) falls back to the manifest's declared dimensions.
        let manifest = PageManifest {
            pages: vec![page_ref(
                0,
                "https://img.test/dim.png",
                Some(1000),
                Some(500),
            )],
            hint: None,
        };
        let out = store.materialise(&cx, &manifest).await.unwrap();
        assert_eq!((out[0].width, out[0].height), (Some(1000), Some(500)));
        assert_eq!(out[0].aspect_ratio, Some(2.0));
    }

    #[tokio::test]
    async fn page_without_url_fails() {
        let ff = Arc::new(FixtureFetcher::new());
        let (store, _blobs, _dir) = store_with(Arc::clone(&ff));
        let cx = ctx(&ff);
        let manifest = PageManifest {
            pages: vec![PageRef {
                index: 0,
                url: None,
                width: None,
                height: None,
            }],
            hint: None,
        };
        let err = store.materialise(&cx, &manifest).await.unwrap_err();
        assert!(matches!(err, wf_core::Error::InvalidInput(_)), "{err:?}");
    }

    #[tokio::test]
    async fn failing_page_fails_whole_materialisation() {
        let ff = Arc::new(FixtureFetcher::new().with(
            "https://img.test/p0.png",
            200,
            &[],
            png_bytes(10, 10),
        ));
        let (store, _blobs, _dir) = store_with(Arc::clone(&ff));
        let cx = ctx(&ff);
        let manifest = PageManifest {
            pages: vec![
                page_ref(0, "https://img.test/p0.png", None, None),
                page_ref(1, "https://img.test/p1.png", None, None),
            ],
            hint: None,
        };
        let err = store.materialise(&cx, &manifest).await.unwrap_err();
        assert!(matches!(err, wf_core::Error::NotFound(_)), "{err:?}");
    }
}
