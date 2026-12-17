//! Embedded asset store.
//!
//! `ui/esbuild.config.mjs` writes `assets/` (hashed app bundles, fonts,
//! icons, service worker, manifest, offline page) plus `assets.json`, which
//! maps logical names (`app.js`, `app.css`, `fonts/archivo-var-latin.woff2`,
//! `icons/favicon.svg`, …) to the hashed paths. The directory is embedded with
//! [`include_dir!`]; the manifest is parsed once, lazily.

use std::collections::HashMap;
use std::sync::OnceLock;

use include_dir::{Dir, include_dir};

use crate::ASSETS_PREFIX;

/// The build output, committed to git.
static ASSET_DIR: Dir = include_dir!("$CARGO_MANIFEST_DIR/assets");

#[derive(Debug, serde::Deserialize)]
struct ManifestEntry {
    path: String,
    #[serde(default)]
    hash: String,
    #[serde(default)]
    integrity: Option<String>,
    #[serde(default)]
    brotli: Option<String>,
    #[serde(default)]
    zstd: Option<String>,
}

#[derive(Debug, serde::Deserialize)]
struct Manifest {
    files: HashMap<String, ManifestEntry>,
}

fn manifest() -> &'static HashMap<String, ManifestEntry> {
    static MANIFEST: OnceLock<HashMap<String, ManifestEntry>> = OnceLock::new();
    MANIFEST.get_or_init(|| {
        // assets.json ships with the build; if it were missing the store is
        // still usable for stable-named files via [`asset_by_path`].
        ASSET_DIR
            .get_file("assets.json")
            .and_then(|file| serde_json::from_slice::<Manifest>(file.contents()).ok())
            .map(|m| m.files)
            .unwrap_or_default()
    })
}

/// An asset as served to the browser.
#[derive(Debug, Clone, Copy)]
pub struct Asset {
    /// Path relative to the assets root, as it appears in the URL.
    pub path: &'static str,
    pub bytes: &'static [u8],
    pub mime: &'static str,
}

/// A pre-compressed variant of an [`Asset`].
#[derive(Debug, Clone, Copy)]
pub struct CompressedAsset {
    pub path: &'static str,
    pub bytes: &'static [u8],
    /// Value for the `Content-Encoding` header (`"br"` or `"zstd"`).
    pub encoding: &'static str,
}

/// Resolves a logical asset name (`app.js`, `app.css`,
/// `fonts/archivo-var-latin.woff2`, `icons/favicon.svg`, `sw.js`, …) to its
/// hashed path, bytes and MIME type.
#[must_use]
pub fn asset_path(logical: &str) -> Option<Asset> {
    let path = manifest().get(logical).map_or(logical, |e| e.path.as_str());
    asset_by_path(path)
}

/// Looks an asset up by its on-disk path (what the URL addresses).
#[must_use]
pub fn asset_by_path(path: &str) -> Option<Asset> {
    let file = ASSET_DIR.get_file(path)?;
    Some(Asset {
        path: file.path().to_str()?,
        bytes: file.contents(),
        mime: mime_for(path),
    })
}

/// Resolves the brotli or zstd pre-compressed variant of a logical name.
///
/// `encoding` is `"br"` or `"zstd"`; the returned value carries the
/// `Content-Encoding` to set when serving it.
#[must_use]
pub fn asset_precompressed(logical: &str, encoding: &str) -> Option<CompressedAsset> {
    let entry = manifest().get(logical)?;
    let variant = match encoding {
        "br" => entry.brotli.as_deref(),
        "zstd" => entry.zstd.as_deref(),
        _ => None,
    }?;
    let file = ASSET_DIR.get_file(variant)?;
    Some(CompressedAsset {
        path: file.path().to_str()?,
        bytes: file.contents(),
        encoding: match encoding {
            "br" => "br",
            _ => "zstd",
        },
    })
}

/// Strong `ETag` for an asset (the build's content hash when known).
#[must_use]
pub fn asset_etag(logical: &str) -> Option<&'static str> {
    let entry = manifest().get(logical)?;
    if entry.hash.is_empty() {
        None
    } else {
        Some(entry.hash.as_str())
    }
}

/// Reverse lookup: a served path (hashed) back to its logical name, for
/// finding pre-compressed sidecars and `ETag`s. Falls back to the path itself
/// for stable-named files (icons, `sw.js`, …).
#[must_use]
pub fn logical_for_path(path: &str) -> String {
    static REVERSE: OnceLock<HashMap<String, String>> = OnceLock::new();
    let reverse = REVERSE.get_or_init(|| {
        manifest()
            .iter()
            .map(|(logical, entry)| (entry.path.clone(), logical.clone()))
            .collect()
    });
    reverse
        .get(path)
        .cloned()
        .unwrap_or_else(|| path.to_string())
}

/// Whether an asset's served path carries its content hash, so a browser may
/// keep it for good. Stable-named files (`sw.js`, the manifest, the icons)
/// are not: the browser has to come back and ask.
#[must_use]
pub fn is_versioned(path: &str) -> bool {
    logical_for_path(path) != path
}

/// Content-hash fallback (FNV-1a) for stable-named files that carry no
/// manifest hash — stable across runs, weak but sufficient for preview
/// caching.
#[must_use]
pub fn fallback_etag(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Public URL for a logical asset name.
#[must_use]
pub fn asset_url(logical: &str) -> Option<String> {
    manifest()
        .get(logical)
        .map(|e| format!("{ASSETS_PREFIX}{}", e.path))
}

/// The hashed stylesheet URL (falls back to the logical name if the build
/// manifest is unavailable).
#[must_use]
pub fn css_url() -> String {
    asset_url("app.css").unwrap_or_else(|| format!("{ASSETS_PREFIX}app.css"))
}

/// The hashed runtime script URL.
#[must_use]
pub fn js_url() -> String {
    asset_url("app.js").unwrap_or_else(|| format!("{ASSETS_PREFIX}app.js"))
}

/// The stylesheet's subresource-integrity attribute value.
#[must_use]
pub fn css_integrity() -> Option<&'static str> {
    manifest().get("app.css")?.integrity.as_deref()
}

/// The runtime script's subresource-integrity attribute value.
#[must_use]
pub fn js_integrity() -> Option<&'static str> {
    manifest().get("app.js")?.integrity.as_deref()
}

/// Best-effort MIME type by extension (covers everything the build emits).
#[must_use]
pub fn mime_for(path: &str) -> &'static str {
    let name = path.rsplit('/').next().unwrap_or(path);
    let ext = name
        .rsplit_once('.')
        .map_or(name, |(_, e)| e)
        .to_ascii_lowercase();
    match ext.as_str() {
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "html" => "text/html; charset=utf-8",
        "json" | "webmanifest" => "application/json",
        "svg" => "image/svg+xml",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "png" => "image/png",
        "txt" => "text/plain; charset=utf-8",
        "zst" => "application/zstd",
        "br" => "application/octet-stream",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn ext_of(path: &str) -> Option<String> {
        Path::new(path)
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_owned)
    }

    #[test]
    fn manifest_resolves_hashed_bundles() {
        let asset = asset_path("app.js").expect("app.js must be embedded");
        assert!(asset.path.starts_with("app."));
        assert_eq!(ext_of(asset.path).as_deref(), Some("js"));
        assert!(!asset.bytes.is_empty());
        assert!(asset.path.contains("app."));
    }

    #[test]
    fn css_and_js_helpers_agree() {
        let css = css_url();
        assert!(css.starts_with(ASSETS_PREFIX));
        assert!(css.contains("app."));
        assert!(js_url().contains("app."));
        assert!(css_integrity().is_some());
        assert!(js_integrity().is_some());
    }

    #[test]
    fn fonts_and_icons_are_embedded() {
        let variable = asset_path("fonts/archivo-var-latin.woff2").expect("archivo variable");
        assert_eq!(variable.mime, "font/woff2");
        assert!(variable.bytes.len() > 20_000);
        let black = asset_path("fonts/archivo-black-latin.woff2").expect("archivo black");
        assert_eq!(black.mime, "font/woff2");
        assert!(black.bytes.len() > 10_000);
        assert!(asset_path("fonts/LICENSE-Archivo-OFL.txt").is_some());
        assert!(asset_path("fonts/LICENSE-ArchivoBlack-OFL.txt").is_some());
    }

    #[test]
    fn brand_marks_are_embedded() {
        let favicon = asset_path("icons/favicon.svg").expect("favicon");
        assert_eq!(favicon.mime, "image/svg+xml");
        assert!(favicon.bytes.starts_with(b"<svg"));
        assert!(asset_path("icons/icon.svg").is_some());
        assert!(asset_path("icons/icon-maskable.svg").is_some());
    }

    #[test]
    fn precompressed_variants_exist() {
        let br = asset_precompressed("app.js", "br").expect("brotli variant");
        assert_eq!(br.encoding, "br");
        assert_eq!(ext_of(br.path).as_deref(), Some("br"));
        assert!(
            br.bytes.len()
                < asset_path("app.js")
                    .unwrap_or_else(|| unreachable!())
                    .bytes
                    .len()
        );
        let zstd = asset_precompressed("app.js", "zstd").expect("zstd variant");
        assert_eq!(zstd.encoding, "zstd");
        assert!(asset_precompressed("app.js", "gzip").is_none());
    }

    #[test]
    fn stable_named_files_are_served_by_path() {
        let sw = asset_by_path("sw.js").expect("service worker");
        assert_eq!(sw.mime, "text/javascript; charset=utf-8");
        assert!(asset_by_path("offline.html").is_some());
        assert!(asset_by_path("does-not-exist.bin").is_none());
    }

    #[test]
    fn etag_matches_hashed_name() {
        let asset = asset_path("app.css").expect("css");
        let etag = asset_etag("app.css").expect("etag");
        assert!(asset.path.contains(etag), "{asset:?} vs {etag}");
    }
}
