//! Image sniffing, header-only dimensions, and the image fetcher.
//!
//! [`ImageFetcher`] takes the [`crate::sanitize::ImageRef`] list the
//! sanitiser produced and materialises it into the blob store:
//! - every request goes through the **`wf_core::Fetcher` port** (image route
//!   class, cache-friendly `Accept`), never a direct HTTP client;
//! - the body size is capped (default 10 MiB, configurable);
//! - the content type is sniffed from magic bytes — the upstream
//!   `Content-Type` header is never trusted;
//! - dimensions are read from the file header with `imagesize` (PNG, JPEG,
//!   GIF, WebP, AVIF/HEIF, BMP) without decoding the image;
//! - bytes are stored in the blob store under the URL-derived key, so the
//!   `/img/{key}` URL in the sanitised HTML resolves to a file with no
//!   mapping table and the same image is never fetched twice;
//! - concurrency is bounded, each request carries the caller's deadline and
//!   cancellation token, and a per-key single-flight gate coalesces
//!   concurrent fetches of the same image.
//!
//! Cancellation tokens are handled without this crate naming the
//! `tokio_util` type: the token travels inside a prebuilt
//! [`FetchRequest`](wf_core::fetch::FetchRequest), whose `token` field is
//! cloned (type inferred) wherever a select race needs it.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use tokio::sync::{Mutex as AsyncMutex, Semaphore};
use url::Url;
use wf_core::fetch::{Accept, CacheMode, FetchRequest, FetchResponse, RouteClass};
use wf_core::{Error, Result};
use wf_engine::context::Ctx;

use crate::blob::{BlobKind, BlobMeta, BlobStore};
use crate::sanitize::ImageRef;

/// Default per-image size cap.
pub const DEFAULT_MAX_BYTES: usize = 10 * 1024 * 1024;

/// Default bound on concurrent image downloads.
pub const DEFAULT_CONCURRENCY: usize = 4;

/// Default per-request timeout.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// Sniffs the content type of an image from its magic bytes. Returns the
/// canonical media type (lowercase, no parameters) or `None` when the bytes
/// are not a recognised raster image.
#[must_use]
pub fn sniff_content_type(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("image/png");
    }
    if bytes.starts_with(b"\xff\xd8\xff") {
        return Some("image/jpeg");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some("image/gif");
    }
    if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        let brand = &bytes[8..12];
        if brand.starts_with(b"avif") || brand.starts_with(b"avis") {
            return Some("image/avif");
        }
        if brand.starts_with(b"heic")
            || brand.starts_with(b"heix")
            || brand.starts_with(b"hevc")
            || brand.starts_with(b"mif1")
            || brand.starts_with(b"msf1")
        {
            return Some("image/heic");
        }
    }
    if bytes.starts_with(b"BM") {
        return Some("image/bmp");
    }
    None
}

/// Reads image dimensions from the file header (no decode). `None` when the
/// bytes are not a supported image or the header is truncated.
#[must_use]
pub fn image_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let size = imagesize::blob_size(bytes).ok()?;
    let width = u32::try_from(size.width).ok()?;
    let height = u32::try_from(size.height).ok()?;
    (width > 0 && height > 0).then_some((width, height))
}

/// Canonical file extension for a media type, for EPUB/CBZ entry names.
#[must_use]
pub fn image_extension(content_type: &str) -> Option<&'static str> {
    match content_type {
        "image/jpeg" => Some("jpg"),
        "image/png" => Some("png"),
        "image/gif" => Some("gif"),
        "image/webp" => Some("webp"),
        "image/avif" => Some("avif"),
        "image/heic" => Some("heic"),
        "image/bmp" => Some("bmp"),
        _ => None,
    }
}

/// The stable key for an image URL: 32 hex characters of blake3 over the
/// absolute URL string. This is the same key the sanitiser embeds in
/// `/img/{key}`.
#[must_use]
pub fn image_key(url: &Url) -> String {
    let hex = blake3::hash(url.as_str().as_bytes()).to_hex();
    hex.as_str()[..32].to_owned()
}

/// A fully-processed image: sniffed, dimensioned and stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredImage {
    /// Blob key (URL-derived; matches the `/img/{key}` URL in the HTML).
    pub key: String,
    /// Width in pixels, from the header when readable.
    pub width: Option<u32>,
    /// Height in pixels, from the header when readable.
    pub height: Option<u32>,
    /// Sniffed media type.
    pub content_type: &'static str,
    /// The image bytes.
    pub bytes: Bytes,
    /// Logical size in bytes.
    pub size: u64,
    /// blake3 hex of the stored bytes.
    pub hash: String,
}

/// Fetches and stores chapter images through the `Fetcher` port.
#[derive(Clone)]
pub struct ImageFetcher {
    fetcher: Arc<dyn wf_core::fetch::Fetcher>,
    blobs: Arc<BlobStore>,
    max_bytes: usize,
    concurrency: usize,
    timeout: Duration,
    /// Single-flight: key -> per-key gate. The first caller fetches and
    /// stores; the rest find the blob on their double-check.
    inflight: Arc<Mutex<HashMap<String, Arc<AsyncMutex<()>>>>>,
}

impl std::fmt::Debug for ImageFetcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImageFetcher")
            .field("max_bytes", &self.max_bytes)
            .field("concurrency", &self.concurrency)
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

impl ImageFetcher {
    /// Builds a fetcher over `fetcher` and `blobs` with default limits.
    #[must_use]
    pub fn new(fetcher: Arc<dyn wf_core::fetch::Fetcher>, blobs: Arc<BlobStore>) -> Self {
        Self {
            fetcher,
            blobs,
            max_bytes: DEFAULT_MAX_BYTES,
            concurrency: DEFAULT_CONCURRENCY,
            timeout: DEFAULT_TIMEOUT,
            inflight: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Overrides the per-image size cap.
    #[must_use]
    pub fn with_max_bytes(mut self, max: usize) -> Self {
        self.max_bytes = max;
        self
    }

    /// Overrides the concurrency bound.
    #[must_use]
    pub fn with_concurrency(mut self, n: usize) -> Self {
        self.concurrency = n.max(1);
        self
    }

    /// Overrides the per-request timeout.
    #[must_use]
    pub fn with_timeout(mut self, d: Duration) -> Self {
        self.timeout = d;
        self
    }

    /// The blob store this fetcher materialises into.
    #[must_use]
    pub fn blobs(&self) -> &Arc<BlobStore> {
        &self.blobs
    }

    /// Fetches (or loads from the blob store) one image.
    pub async fn fetch_image(&self, cx: &Ctx<'_>, image: &ImageRef) -> Result<StoredImage> {
        cx.check_deadline()?;
        let req = self.request(cx, image.url.clone());
        self.fetch_pending(req, image).await
    }

    /// Fetches a batch, best-effort: duplicates coalesce, already-stored
    /// images are served from the blob store, individual failures are
    /// logged and skipped (a missing inline image must not fail a chapter).
    ///
    /// Returns the stored images in the order of first appearance in
    /// `images`.
    pub async fn fetch_images(&self, cx: &Ctx<'_>, images: &[ImageRef]) -> Vec<StoredImage> {
        self.run_batch(cx, images)
            .await
            .into_iter()
            .filter_map(|r| match r {
                Ok(img) => Some(img),
                Err(e) => {
                    tracing::warn!(error = %e, "image fetch failed; skipping");
                    None
                }
            })
            .collect()
    }

    /// Like [`ImageFetcher::fetch_images`] but strict: any failure fails the
    /// whole batch (comic pages must be complete).
    pub async fn fetch_images_strict(
        &self,
        cx: &Ctx<'_>,
        images: &[ImageRef],
    ) -> Result<Vec<StoredImage>> {
        let results = self.run_batch(cx, images).await;
        let mut out = Vec::with_capacity(results.len());
        for r in results {
            out.push(r?);
        }
        Ok(out)
    }

    /// De-duplicates, bounds concurrency and drives the batch. The
    /// cancellation token travels inside each prebuilt request.
    async fn run_batch(&self, cx: &Ctx<'_>, images: &[ImageRef]) -> Vec<Result<StoredImage>> {
        if let Err(e) = cx.check_deadline() {
            return vec![Err(e)];
        }
        let mut seen: HashSet<String> = HashSet::new();
        let unique: Vec<ImageRef> = images
            .iter()
            .filter(|i| seen.insert(i.key.clone()))
            .cloned()
            .collect();

        let semaphore = Arc::new(Semaphore::new(self.concurrency));
        let mut handles = Vec::with_capacity(unique.len());
        for image in unique {
            let Ok(permit) = Arc::clone(&semaphore).acquire_owned().await else {
                return vec![Err(Error::Cancelled)];
            };
            let req = self.request(cx, image.url.clone());
            let this = self.clone();
            handles.push(tokio::spawn(async move {
                let _permit = permit;
                this.fetch_pending(req, &image).await
            }));
        }

        let mut out = Vec::with_capacity(handles.len());
        for h in handles {
            out.push(match h.await {
                Ok(r) => r,
                Err(e) => Err(Error::Other(format!("image task: {e}"))),
            });
        }
        out
    }

    /// Cache check, single-flight gate, double-check, download, store.
    async fn fetch_pending(&self, req: FetchRequest, image: &ImageRef) -> Result<StoredImage> {
        if let Some(stored) = self.load_stored(&image.key)? {
            return Ok(stored);
        }
        let gate = self.gate(&image.key);
        let _guard = gate.lock().await;
        if let Some(stored) = self.load_stored(&image.key)? {
            return Ok(stored);
        }
        let bytes = self.download(req).await?;
        self.store(&image.key, &image.url, bytes)
    }

    /// Builds the port request for one image from the caller's context.
    fn request(&self, cx: &Ctx<'_>, url: Url) -> FetchRequest {
        FetchRequest::get(url)
            .route(RouteClass::Image)
            .accept(Accept::Image)
            .cache(CacheMode::Default)
            .max_bytes(self.max_bytes)
            .timeout(self.timeout.min(cx.remaining()))
            .token(cx.token.clone())
            .tag(cx.provider.to_string())
    }

    /// Per-key single-flight gate.
    fn gate(&self, key: &str) -> Arc<AsyncMutex<()>> {
        let mut map = self
            .inflight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Arc::clone(map.entry(key.to_owned()).or_default())
    }

    /// Downloads through the port, racing the request's own cancellation
    /// token, then classifies the response.
    async fn download(&self, req: FetchRequest) -> Result<Bytes> {
        let url = req.url.clone();
        let max_bytes = self.max_bytes;
        let token = req.token.clone();
        let fetcher = Arc::clone(&self.fetcher);
        let resp: FetchResponse = tokio::select! {
            r = fetcher.fetch(req) => r?,
            () = token.cancelled() => return Err(Error::Cancelled),
        };
        let resp = wf_engine::client::classify(resp, &url)?;
        if resp.body.len() > max_bytes {
            return Err(Error::UnexpectedContent {
                url: url.to_string(),
                reason: format!("image larger than the {max_bytes} byte cap"),
            });
        }
        Ok(resp.body)
    }

    /// Loads an already-stored image from the blob store.
    fn load_stored(&self, key: &str) -> Result<Option<StoredImage>> {
        let Some(bytes) = self.blobs.get(key)? else {
            return Ok(None);
        };
        let Some(content_type) = sniff_content_type(&bytes) else {
            // Stored garbage (crashed write, wrong kind): refetch.
            return Ok(None);
        };
        let (width, height) = image_dimensions(&bytes).unzip();
        Ok(Some(StoredImage {
            key: key.to_owned(),
            width,
            height,
            content_type,
            size: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
            hash: BlobStore::hash_bytes(&bytes),
            bytes: Bytes::from(bytes),
        }))
    }

    /// Sniffs, dimensions and stores a downloaded image.
    fn store(&self, key: &str, url: &Url, bytes: Bytes) -> Result<StoredImage> {
        let Some(content_type) = sniff_content_type(&bytes) else {
            return Err(Error::UnexpectedContent {
                url: url.to_string(),
                reason: "body is not a recognised raster image".into(),
            });
        };
        let (width, height) = image_dimensions(&bytes).unzip();
        let meta = BlobMeta::from([("url", url.to_string())]);
        let r = self
            .blobs
            .put_keyed(key, BlobKind::Image, content_type, &bytes, &meta)?;
        Ok(StoredImage {
            key: key.to_owned(),
            width,
            height,
            content_type,
            size: r.size,
            hash: r.hash,
            bytes,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sanitize::ImageRef;
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use wf_core::ids::ProviderId;
    use wf_engine::EngineOptions;
    use wf_engine::context::Ctx;
    use wf_engine::testing::FixtureFetcher;

    /// Hand-crafted PNG with a valid IHDR header (header-only parsing never
    /// looks past it). The CRCs are zeroes: `imagesize` does not check them.
    fn png_bytes(w: u32, h: u32) -> Vec<u8> {
        let mut v = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        v.extend_from_slice(&13_u32.to_be_bytes());
        v.extend_from_slice(b"IHDR");
        v.extend_from_slice(&w.to_be_bytes());
        v.extend_from_slice(&h.to_be_bytes());
        v.extend_from_slice(&[8, 0, 0, 0, 0, 0, 0, 0, 0]);
        v.extend_from_slice(&[0; 4]); // IHDR CRC (unchecked)
        v.extend_from_slice(&[0; 4]); // IDAT length
        v.extend_from_slice(b"IDAT");
        v.extend_from_slice(&[1, 2, 3, 4]);
        v.extend_from_slice(&[0; 4]); // IDAT CRC
        v.extend_from_slice(&[0; 4]); // IEND length
        v.extend_from_slice(b"IEND");
        v
    }

    fn gif_bytes(w: u16, h: u16) -> Vec<u8> {
        let mut v = b"GIF89a".to_vec();
        v.extend_from_slice(&w.to_le_bytes());
        v.extend_from_slice(&h.to_le_bytes());
        v.extend_from_slice(&[0xF0, 0x00, 0x00]);
        v
    }

    fn jpeg_bytes(w: u16, h: u16) -> Vec<u8> {
        let mut v = vec![0xFF, 0xD8]; // SOI
        v.extend_from_slice(&[0xFF, 0xE0, 0x00, 0x10]); // APP0, len 16
        v.extend_from_slice(b"JFIF\0");
        v.extend_from_slice(&[1, 1, 0, 0, 1, 0, 1, 0, 0]);
        v.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x0B, 8]); // SOF0, len 11, 8-bit
        v.extend_from_slice(&h.to_be_bytes());
        v.extend_from_slice(&w.to_be_bytes());
        v.extend_from_slice(&[3, 1, 0x11, 0, 2, 0x11, 1]);
        v.extend_from_slice(&[0xFF, 0xD9]); // EOI
        v
    }

    fn avif_bytes() -> Vec<u8> {
        // ftyp box header only: size, "ftyp", brand "avif".
        let mut v = 24_u32.to_be_bytes().to_vec();
        v.extend_from_slice(b"ftypavif");
        v.extend_from_slice(&[0; 8]);
        v
    }

    fn webp_bytes(w: u16, h: u16) -> Vec<u8> {
        let mut body = b"WEBP".to_vec();
        body.extend_from_slice(b"VP8X");
        body.extend_from_slice(&10_u32.to_le_bytes());
        body.extend_from_slice(&[0x10, 0, 0, 0]);
        let (w1, h1) = (u32::from(w) - 1, u32::from(h) - 1);
        body.extend_from_slice(&[
            u8::try_from(w1 & 0xff).unwrap_or(0),
            u8::try_from((w1 >> 8) & 0xff).unwrap_or(0),
            0,
        ]);
        body.extend_from_slice(&[
            u8::try_from(h1 & 0xff).unwrap_or(0),
            u8::try_from((h1 >> 8) & 0xff).unwrap_or(0),
            0,
        ]);
        let mut v = b"RIFF".to_vec();
        v.extend_from_slice(&u32::try_from(body.len() + 8).unwrap().to_le_bytes());
        v.extend_from_slice(&body);
        v
    }

    #[test]
    fn sniffing_from_magic_bytes() {
        assert_eq!(sniff_content_type(&png_bytes(1, 1)), Some("image/png"));
        assert_eq!(sniff_content_type(&gif_bytes(1, 1)), Some("image/gif"));
        assert_eq!(sniff_content_type(&jpeg_bytes(1, 1)), Some("image/jpeg"));
        assert_eq!(sniff_content_type(&webp_bytes(10, 10)), Some("image/webp"));
        assert_eq!(sniff_content_type(&avif_bytes()), Some("image/avif"));
        assert_eq!(sniff_content_type(b"BM\x36\x00"), Some("image/bmp"));
        assert_eq!(sniff_content_type(b"<html>nope</html>"), None);
        assert_eq!(sniff_content_type(b""), None);
        assert_eq!(sniff_content_type(b"GIF87a"), Some("image/gif"));
    }

    #[test]
    fn dimensions_from_headers_only() {
        assert_eq!(image_dimensions(&png_bytes(123, 321)), Some((123, 321)));
        assert_eq!(image_dimensions(&gif_bytes(400, 300)), Some((400, 300)));
        assert_eq!(image_dimensions(&jpeg_bytes(640, 480)), Some((640, 480)));
        assert_eq!(image_dimensions(&webp_bytes(256, 128)), Some((256, 128)));
        assert_eq!(image_dimensions(b"tiny"), None);
        assert_eq!(image_dimensions(&png_bytes(0, 10)), None);
    }

    #[test]
    fn keys_are_stable_hex32() {
        let a = Url::parse("https://img.test/x.png").unwrap();
        let b = Url::parse("https://img.test/x.png").unwrap();
        let c = Url::parse("https://img.test/y.png").unwrap();
        assert_eq!(image_key(&a), image_key(&b));
        assert_ne!(image_key(&a), image_key(&c));
        assert_eq!(image_key(&a).len(), 32);
        assert!(image_key(&a).bytes().all(|b| b.is_ascii_hexdigit()));
    }

    #[test]
    fn extension_mapping() {
        assert_eq!(image_extension("image/jpeg"), Some("jpg"));
        assert_eq!(image_extension("image/png"), Some("png"));
        assert_eq!(image_extension("image/avif"), Some("avif"));
        assert_eq!(image_extension("text/html"), None);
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

    fn fetcher_with_blobs(
        ff: Arc<FixtureFetcher>,
    ) -> (ImageFetcher, Arc<BlobStore>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let blobs = Arc::new(BlobStore::open(dir.path()).unwrap());
        let f = ImageFetcher::new(ff, Arc::clone(&blobs));
        (f, blobs, dir)
    }

    fn img_ref(url: &str) -> ImageRef {
        ImageRef {
            key: image_key(&Url::parse(url).unwrap()),
            url: Url::parse(url).unwrap(),
        }
    }

    #[tokio::test]
    async fn fetch_image_stores_sniffs_and_dimensions() {
        let ff = Arc::new(FixtureFetcher::new().with(
            "https://img.test/a.png",
            200,
            &[("content-type", "image/png")],
            png_bytes(123, 321),
        ));
        let (f, blobs, _dir) = fetcher_with_blobs(Arc::clone(&ff));
        let cx = ctx(&ff);
        let image = img_ref("https://img.test/a.png");

        let stored = f.fetch_image(&cx, &image).await.unwrap();
        assert_eq!(stored.key, image.key);
        assert_eq!(stored.content_type, "image/png");
        assert_eq!((stored.width, stored.height), (Some(123), Some(321)));
        assert_eq!(
            stored.size,
            u64::try_from(png_bytes(123, 321).len()).unwrap()
        );
        assert!(blobs.exists(&image.key).unwrap());
        assert_eq!(blobs.get(&image.key).unwrap().unwrap(), png_bytes(123, 321));
        assert_eq!(ff.request_count(), 1);

        // Second fetch comes from the blob store, not the network.
        let again = f.fetch_image(&cx, &image).await.unwrap();
        assert_eq!(again.bytes, stored.bytes);
        assert_eq!(ff.request_count(), 1);
    }

    #[tokio::test]
    async fn batch_dedupes_and_single_flights() {
        let ff = Arc::new(FixtureFetcher::new().with(
            "https://img.test/same.png",
            200,
            &[],
            png_bytes(64, 32),
        ));
        let (f, _blobs, _dir) = fetcher_with_blobs(Arc::clone(&ff));
        let cx = ctx(&ff);
        let a = img_ref("https://img.test/same.png");
        let b = img_ref("https://img.test/same.png");

        let out = f
            .fetch_images(&cx, &[a.clone(), b.clone(), a.clone()])
            .await;
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].key, a.key);
        assert_eq!(ff.request_count(), 1);
    }

    #[tokio::test]
    async fn best_effort_batch_skips_failures_strict_fails() {
        let ff = Arc::new(FixtureFetcher::new().with(
            "https://img.test/good.png",
            200,
            &[],
            gif_bytes(10, 20),
        ));
        let (f, _blobs, _dir) = fetcher_with_blobs(Arc::clone(&ff));
        let cx = ctx(&ff);
        let good = img_ref("https://img.test/good.png");
        let missing = img_ref("https://img.test/missing.png");

        let out = f.fetch_images(&cx, &[good.clone(), missing.clone()]).await;
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].content_type, "image/gif");

        let strict = f.fetch_images_strict(&cx, &[good, missing]).await;
        assert!(matches!(strict.unwrap_err(), wf_core::Error::NotFound(_)));
    }

    #[tokio::test]
    async fn oversized_body_is_rejected() {
        let ff = Arc::new(FixtureFetcher::new().with(
            "https://img.test/huge.png",
            200,
            &[],
            png_bytes(1, 1),
        ));
        let (f, _blobs, _dir) = fetcher_with_blobs(Arc::clone(&ff));
        let f = f.with_max_bytes(8);
        let cx = ctx(&ff);
        let err = f
            .fetch_image(&cx, &img_ref("https://img.test/huge.png"))
            .await;
        assert!(
            matches!(err, Err(wf_core::Error::UnexpectedContent { .. })),
            "{err:?}"
        );
    }

    #[tokio::test]
    async fn non_image_body_is_rejected() {
        let ff = Arc::new(FixtureFetcher::new().with(
            "https://img.test/page.png",
            200,
            &[("content-type", "image/png")],
            b"<html>not an image</html>".to_vec(),
        ));
        let (f, _blobs, _dir) = fetcher_with_blobs(Arc::clone(&ff));
        let cx = ctx(&ff);
        let err = f
            .fetch_image(&cx, &img_ref("https://img.test/page.png"))
            .await;
        assert!(matches!(err, Err(wf_core::Error::UnexpectedContent { .. })));
    }

    #[tokio::test]
    async fn cancelled_token_short_circuits() {
        let ff = Arc::new(FixtureFetcher::new().with(
            "https://img.test/a.png",
            200,
            &[],
            png_bytes(1, 1),
        ));
        let (f, _blobs, _dir) = fetcher_with_blobs(Arc::clone(&ff));
        let mut cx = ctx(&ff);
        // Cancel the context token (type inferred through the field).
        cx.token = {
            let cancelled = wf_core::fetch::FetchRequest::get("https://unused.test/").token;
            cancelled.cancel();
            cancelled
        };
        let err = f
            .fetch_image(&cx, &img_ref("https://img.test/a.png"))
            .await
            .unwrap_err();
        assert!(matches!(err, wf_core::Error::Cancelled), "{err:?}");
        assert_eq!(ff.request_count(), 0);
    }

    #[tokio::test]
    async fn concurrent_fetches_of_same_key_make_one_request() {
        let ff = Arc::new(FixtureFetcher::new().with(
            "https://img.test/race.png",
            200,
            &[],
            png_bytes(8, 8),
        ));
        let (f, _blobs, _dir) = fetcher_with_blobs(Arc::clone(&ff));
        let image = img_ref("https://img.test/race.png");
        let mut handles = Vec::new();
        for _ in 0..8 {
            let f = f.clone();
            let req = FetchRequest::get(image.url.clone())
                .route(RouteClass::Image)
                .accept(Accept::Image)
                .max_bytes(f.max_bytes)
                .timeout(Duration::from_secs(10))
                .tag("test");
            let image = image.clone();
            handles.push(tokio::spawn(
                async move { f.fetch_pending(req, &image).await },
            ));
        }
        for h in handles {
            h.await.unwrap().unwrap();
        }
        assert_eq!(ff.request_count(), 1);
    }
}
