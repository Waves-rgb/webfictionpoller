//! The content-addressed blob store.
//!
//! Files live under `<root>/blobs/<hash[..2]>/<hash>`; the hash is the
//! `blake3` of the **stored** bytes (text bodies are zstd-compressed before
//! hashing and storage, everything else is stored as received). Reads never
//! lock; writes are a temp file plus an atomic rename into place, so
//! concurrent writers of the same content converge and readers never see a
//! torn file.
//!
//! Two addressing modes:
//! - [`BlobStore::put`] — purely content-addressed: the key *is* the hash.
//! - [`BlobStore::put_keyed`] — a deterministic caller-supplied key (the
//!   short blake3 of a source URL, see [`crate::image::image_key`]) so that
//!   sanitised HTML pointing at `/img/{key}` resolves to a file without any
//!   mapping table. The content hash is still computed and returned in
//!   [`BlobRef::hash`].
//!
//! Keys are always validated: lowercase hex, 32 or 64 characters, which makes
//! path traversal impossible. Arbitrary metadata travels in a JSON sidecar
//! under `<root>/meta/…`; losing it degrades stats only, never reads.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use wf_core::time::Timestamp;
use wf_core::{Error, Result};

/// zstd level for text bodies (good ratio, cheap).
const TEXT_ZSTD_LEVEL: i32 = 7;

/// First four bytes of every zstd frame.
const ZSTD_MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];

/// What a blob holds. `Text` bodies are zstd-compressed on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BlobKind {
    /// Sanitised chapter HTML (compressed).
    Text,
    /// Chapter/inline images (stored as received).
    Image,
    /// Comic pages (stored as received).
    Page,
    /// Series covers (stored as received).
    Cover,
    /// Anything else (stored as received).
    Binary,
}

impl BlobKind {
    /// The wire name used in sidecars and stats.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Image => "image",
            Self::Page => "page",
            Self::Cover => "cover",
            Self::Binary => "binary",
        }
    }

    /// Parses a wire name; unknown values become [`BlobKind::Binary`].
    #[must_use]
    pub fn parse(s: &str) -> Self {
        match s {
            "text" => Self::Text,
            "image" => Self::Image,
            "page" => Self::Page,
            "cover" => Self::Cover,
            _ => Self::Binary,
        }
    }

    /// `true` when bodies of this kind are zstd-compressed on disk.
    #[must_use]
    pub const fn compresses(self) -> bool {
        matches!(self, Self::Text)
    }
}

/// Free-form key/value metadata for a blob (source URL, chapter key, …).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BlobMeta(pub BTreeMap<String, String>);

impl BlobMeta {
    /// An empty map.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts one entry.
    pub fn set(&mut self, key: impl Into<String>, value: impl Into<String>) -> &mut Self {
        self.0.insert(key.into(), value.into());
        self
    }
}

impl<K: Into<String>, V: Into<String>, const N: usize> From<[(K, V); N]> for BlobMeta {
    fn from(pairs: [(K, V); N]) -> Self {
        Self(
            pairs
                .into_iter()
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
        )
    }
}

/// The outcome of a write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlobRef {
    /// The addressing key (hex). Equals `hash` for [`BlobStore::put`].
    pub key: String,
    /// Logical size of the content (before compression).
    pub size: u64,
    /// blake3 hex of the *stored* bytes.
    pub hash: String,
}

/// Everything known about one stored blob.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlobInfo {
    /// The addressing key.
    pub key: String,
    /// What it holds.
    pub kind: BlobKind,
    /// Media type as recorded at write time.
    pub content_type: String,
    /// Logical size in bytes.
    pub size: u64,
    /// Size on disk (after compression).
    pub stored_size: u64,
    /// blake3 hex of the stored bytes.
    pub hash: String,
    /// When it was written.
    pub created_at: Timestamp,
    /// The metadata given at write time.
    pub meta: BTreeMap<String, String>,
}

/// Per-kind counters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KindStats {
    /// Blob count.
    pub count: u64,
    /// Bytes on disk.
    pub stored_bytes: u64,
    /// Logical bytes (before compression).
    pub logical_bytes: u64,
}

/// Aggregates for the admin storage screen.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BlobStats {
    /// Total blob count.
    pub count: u64,
    /// Total bytes on disk.
    pub stored_bytes: u64,
    /// Total logical bytes.
    pub logical_bytes: u64,
    /// Counters per kind (sidecar information; blobs without a sidecar count
    /// under `"unknown"`).
    pub by_kind: BTreeMap<String, KindStats>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Sidecar {
    kind: String,
    content_type: String,
    size: u64,
    stored_size: u64,
    hash: String,
    created_at: i64,
    #[serde(default)]
    meta: BTreeMap<String, String>,
}

/// Cheap-cloneable store handle; all methods take `&self` and are safe to
/// call concurrently.
#[derive(Debug, Clone)]
pub struct BlobStore {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    root: PathBuf,
}

impl BlobStore {
    /// Opens (and creates) the store rooted at `root`. The `blobs`, `meta`
    /// and `tmp` subdirectories are created eagerly so a misconfigured root
    /// fails at boot, not on first write.
    pub fn open(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        for sub in ["blobs", "meta", "tmp"] {
            fs::create_dir_all(root.join(sub))
                .map_err(|e| Error::Io(format!("{}: {e}", root.join(sub).display())))?;
        }
        Ok(Self {
            inner: Arc::new(Inner { root }),
        })
    }

    /// The store root.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.inner.root
    }

    /// Stores `bytes` content-addressed: the key is the blake3 hex of the
    /// stored bytes. Idempotent — storing the same content twice is a no-op
    /// on the file and only refreshes the sidecar.
    pub fn put(
        &self,
        kind: BlobKind,
        content_type: &str,
        bytes: &[u8],
        meta: &BlobMeta,
    ) -> Result<BlobRef> {
        let stored = encode_stored(kind, bytes)?;
        let hash = hash_of(&stored);
        let plan = WritePlan {
            key: &hash,
            kind,
            content_type,
            logical: bytes,
            stored: &stored,
            hash: &hash,
            meta,
        };
        self.write_plan(plan)
    }

    /// Stores `bytes` under a caller-supplied deterministic key (see the
    /// module documentation). The key must be 32 or 64 lowercase hex chars.
    pub fn put_keyed(
        &self,
        key: &str,
        kind: BlobKind,
        content_type: &str,
        bytes: &[u8],
        meta: &BlobMeta,
    ) -> Result<BlobRef> {
        Self::validate_key(key)?;
        let stored = encode_stored(kind, bytes)?;
        let hash = hash_of(&stored);
        let plan = WritePlan {
            key,
            kind,
            content_type,
            logical: bytes,
            stored: &stored,
            hash: &hash,
            meta,
        };
        self.write_plan(plan)
    }

    /// The content-addressed key [`BlobStore::put`] would store `bytes`
    /// under, without storing anything — what a dry run compares a stored
    /// key against.
    pub fn key_of(kind: BlobKind, bytes: &[u8]) -> Result<String> {
        Ok(hash_of(&encode_stored(kind, bytes)?))
    }

    /// Reads and decodes a blob. `Ok(None)` when the key is unknown.
    pub fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
        Self::validate_key(key)?;
        let path = self.blob_path(key);
        if !path.is_file() {
            return Ok(None);
        }
        let raw = fs::read(&path).map_err(|e| Error::Io(format!("{}: {e}", path.display())))?;
        let kind = self.stat(key)?.map_or(BlobKind::Binary, |info| info.kind);
        let bytes = if kind.compresses() || raw.starts_with(&ZSTD_MAGIC) {
            zstd::decode_all(raw.as_slice()).map_err(|e| Error::Io(format!("zstd: {e}")))?
        } else {
            raw
        };
        Ok(Some(bytes))
    }

    /// Async variant of [`BlobStore::put`] (hashing/compression and file I/O
    /// run on the blocking pool).
    pub async fn put_async(
        &self,
        kind: BlobKind,
        content_type: &str,
        bytes: Vec<u8>,
        meta: BlobMeta,
    ) -> Result<BlobRef> {
        let content_type = content_type.to_owned();
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.put(kind, &content_type, &bytes, &meta))
            .await
            .map_err(|e| Error::Other(format!("join: {e}")))?
    }

    /// Async variant of [`BlobStore::put_keyed`].
    pub async fn put_keyed_async(
        &self,
        key: &str,
        kind: BlobKind,
        content_type: &str,
        bytes: Vec<u8>,
        meta: BlobMeta,
    ) -> Result<BlobRef> {
        let key = key.to_owned();
        let content_type = content_type.to_owned();
        let this = self.clone();
        tokio::task::spawn_blocking(move || {
            this.put_keyed(&key, kind, &content_type, &bytes, &meta)
        })
        .await
        .map_err(|e| Error::Other(format!("join: {e}")))?
    }

    /// Async variant of [`BlobStore::get`].
    pub async fn get_async(&self, key: &str) -> Result<Option<Vec<u8>>> {
        let key = key.to_owned();
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.get(&key))
            .await
            .map_err(|e| Error::Other(format!("join: {e}")))?
    }

    /// Async variant of [`BlobStore::delete`].
    pub async fn delete_async(&self, key: &str) -> Result<bool> {
        let key = key.to_owned();
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.delete(&key))
            .await
            .map_err(|e| Error::Other(format!("join: {e}")))?
    }

    /// Opens the *stored* bytes for streaming. Fails for compressed (`Text`)
    /// blobs — those must go through [`BlobStore::get`].
    pub fn get_stream(&self, key: &str) -> Result<fs::File> {
        Self::validate_key(key)?;
        if self.stat(key)?.is_some_and(|info| info.kind.compresses()) {
            return Err(Error::InvalidInput(
                "blob is zstd-compressed; use `get`".into(),
            ));
        }
        let path = self.blob_path(key);
        fs::File::open(&path).map_err(|e| Error::Io(format!("{}: {e}", path.display())))
    }

    /// Metadata of one blob, if present.
    pub fn stat(&self, key: &str) -> Result<Option<BlobInfo>> {
        Self::validate_key(key)?;
        let path = self.blob_path(key);
        if !path.is_file() {
            return Ok(None);
        }
        let meta_path = self.meta_path(key);
        if !meta_path.is_file() {
            let stored_size = file_len(&path)?;
            return Ok(Some(BlobInfo {
                key: key.to_owned(),
                kind: BlobKind::Binary,
                content_type: "application/octet-stream".into(),
                size: stored_size,
                stored_size,
                hash: key.to_owned(),
                created_at: Timestamp::UNIX_EPOCH,
                meta: BTreeMap::new(),
            }));
        }
        let raw =
            fs::read(&meta_path).map_err(|e| Error::Io(format!("{}: {e}", meta_path.display())))?;
        let side: Sidecar = serde_json::from_slice(&raw)
            .map_err(|e| Error::Parse(format!("{}: {e}", meta_path.display())))?;
        Ok(Some(BlobInfo {
            key: key.to_owned(),
            kind: BlobKind::parse(&side.kind),
            content_type: side.content_type,
            size: side.size,
            stored_size: side.stored_size,
            hash: side.hash,
            created_at: Timestamp::from_micros(side.created_at),
            meta: side.meta,
        }))
    }

    /// `true` when the blob exists on disk.
    pub fn exists(&self, key: &str) -> Result<bool> {
        Self::validate_key(key)?;
        Ok(self.blob_path(key).is_file())
    }

    /// Deletes a blob and its sidecar. `Ok(true)` when something was removed.
    pub fn delete(&self, key: &str) -> Result<bool> {
        Self::validate_key(key)?;
        let existed = self.blob_path(key).is_file();
        if existed {
            fs::remove_file(self.blob_path(key)).map_err(|e| Error::Io(format!("{key}: {e}")))?;
        }
        // Sidecar removal is best-effort: a blob without sidecar still reads.
        let _ = fs::remove_file(self.meta_path(key));
        Ok(existed)
    }

    /// Lists orphaned keys: every stored blob for which `referenced` returns
    /// `false`. This is the input to a garbage-collection sweep; deletion
    /// stays the caller's decision ([`BlobStore::delete`]).
    pub fn orphans(&self, referenced: &mut dyn FnMut(&str) -> bool) -> Result<Vec<String>> {
        let mut out = Vec::new();
        for key in self.list_keys()? {
            if !referenced(&key) {
                out.push(key);
            }
        }
        Ok(out)
    }

    /// Aggregated sizes for the admin UI. Walks the store; safe alongside
    /// concurrent writes (it may miss very recent blobs, never corrupts).
    pub fn stats(&self) -> Result<BlobStats> {
        let mut stats = BlobStats::default();
        for key in self.list_keys()? {
            let path = self.blob_path(&key);
            let stored = file_len(&path)?;
            stats.count += 1;
            stats.stored_bytes += stored;
            let entry = stats
                .by_kind
                .entry(
                    self.stat(&key)?
                        .map_or_else(|| "unknown".to_owned(), |i| i.kind.as_str().to_owned()),
                )
                .or_default();
            entry.count += 1;
            entry.stored_bytes += stored;
            if let Ok(Some(info)) = self.stat(&key) {
                entry.logical_bytes += info.size;
                stats.logical_bytes += info.size;
            } else {
                entry.logical_bytes += stored;
                stats.logical_bytes += stored;
            }
        }
        Ok(stats)
    }

    /// Rejects anything that is not 32 or 64 lowercase hex characters. This
    /// is the traversal guard: a key never contains `/`, `\`, `.` or `..`.
    pub fn validate_key(key: &str) -> Result<&str> {
        let ok_len = key.len() == 32 || key.len() == 64;
        let ok_chars = key
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        if ok_len && ok_chars {
            Ok(key)
        } else {
            Err(Error::InvalidInput(format!("bad blob key: {key}")))
        }
    }

    /// The blake3 hex of arbitrary stored bytes.
    #[must_use]
    pub fn hash_bytes(bytes: &[u8]) -> String {
        blake3::hash(bytes).to_hex().as_str().to_owned()
    }

    fn write_plan(&self, plan: WritePlan<'_>) -> Result<BlobRef> {
        let key = plan.key;
        let path = self.blob_path(key);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| Error::Io(format!("{}: {e}", parent.display())))?;
        }
        if !path.is_file() {
            write_atomic(&path, plan.stored)?;
        }
        let side = Sidecar {
            kind: plan.kind.as_str().to_owned(),
            content_type: plan.content_type.to_owned(),
            size: u64::try_from(plan.logical.len()).unwrap_or(u64::MAX),
            stored_size: u64::try_from(plan.stored.len()).unwrap_or(u64::MAX),
            hash: plan.hash.to_owned(),
            created_at: Timestamp::now().as_micros(),
            meta: plan.meta.0.clone(),
        };
        let side_bytes = serde_json::to_vec(&side)?;
        let meta_path = self.meta_path(key);
        if let Some(parent) = meta_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| Error::Io(format!("{}: {e}", parent.display())))?;
        }
        write_atomic(&meta_path, &side_bytes)?;
        Ok(BlobRef {
            key: key.to_owned(),
            size: side.size,
            hash: plan.hash.to_owned(),
        })
    }

    fn blob_path(&self, key: &str) -> PathBuf {
        self.inner.root.join("blobs").join(&key[..2]).join(key)
    }

    fn meta_path(&self, key: &str) -> PathBuf {
        self.inner.root.join("meta").join(&key[..2]).join(key)
    }

    fn list_keys(&self) -> Result<Vec<String>> {
        let blobs = self.inner.root.join("blobs");
        let mut out = Vec::new();
        let shards =
            fs::read_dir(&blobs).map_err(|e| Error::Io(format!("{}: {e}", blobs.display())))?;
        for shard in shards {
            let shard = shard.map_err(|e| Error::Io(e.to_string()))?;
            if !shard.path().is_dir() {
                continue;
            }
            let files = fs::read_dir(shard.path()).map_err(|e| Error::Io(e.to_string()))?;
            for file in files {
                let file = file.map_err(|e| Error::Io(e.to_string()))?;
                let name = file.file_name().to_string_lossy().into_owned();
                if Self::validate_key(&name).is_ok() && file.path().is_file() {
                    out.push(name);
                }
            }
        }
        Ok(out)
    }
}

/// zstd-compresses text bodies; everything else is stored as received.
fn encode_stored(kind: BlobKind, bytes: &[u8]) -> Result<Vec<u8>> {
    if kind.compresses() {
        zstd::encode_all(bytes, TEXT_ZSTD_LEVEL).map_err(|e| Error::Io(format!("zstd: {e}")))
    } else {
        Ok(bytes.to_vec())
    }
}

/// One pending write: everything [`BlobStore::write_plan`] needs.
#[derive(Clone, Copy)]
struct WritePlan<'a> {
    key: &'a str,
    kind: BlobKind,
    content_type: &'a str,
    logical: &'a [u8],
    stored: &'a [u8],
    hash: &'a str,
    meta: &'a BlobMeta,
}

fn hash_of(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().as_str().to_owned()
}

fn file_len(path: &Path) -> Result<u64> {
    let meta = fs::metadata(path).map_err(|e| Error::Io(format!("{}: {e}", path.display())))?;
    Ok(meta.len())
}

/// Writes via a unique temp file in the same directory and an atomic rename,
/// so concurrent writers and readers never observe a partial file.
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = path.with_extension(format!("tmp-{}", uuid::Uuid::now_v7().as_simple()));
    let write = || -> std::io::Result<()> {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        fs::rename(&tmp, path)?;
        Ok(())
    };
    match write() {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            Err(Error::Io(format!("{}: {e}", path.display())))
        }
    }
}

/// In-memory store helper used by tests and callers that want a scratch
/// store: a temp directory that is removed when the guard drops.
///
/// This is deliberately test-support code living in the crate: the store's
/// atomicity guarantees are easier to exercise close to the implementation.
#[cfg(test)]
pub(crate) fn temp_store() -> (tempfile::TempDir, BlobStore) {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = BlobStore::open(dir.path()).expect("open");
    (dir, store)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, BlobStore) {
        temp_store()
    }

    #[test]
    fn put_get_round_trip_text_is_compressed_on_disk() {
        let (_dir, s) = store();
        let body = "<p>hello chapter</p>".repeat(100);
        let r = s
            .put(
                BlobKind::Text,
                "text/html",
                body.as_bytes(),
                &BlobMeta::new(),
            )
            .unwrap();
        assert_eq!(r.size, u64::try_from(body.len()).unwrap());

        let got = s.get(&r.key).unwrap().unwrap();
        assert_eq!(got, body.as_bytes());

        // On disk the stored bytes are zstd, not the plaintext.
        let path = s.root().join("blobs").join(&r.key[..2]).join(&r.key);
        let raw = std::fs::read(&path).unwrap();
        assert_ne!(raw, body.as_bytes());
        assert!(raw.starts_with(&[0x28, 0xB5, 0x2F, 0xFD]));
        // The hash is of the stored (compressed) bytes.
        assert_eq!(r.key, r.hash);
        assert_eq!(r.hash, BlobStore::hash_bytes(&raw));

        // Streaming compressed blobs is refused.
        assert!(s.get_stream(&r.key).is_err());
    }

    #[test]
    fn put_get_image_is_stored_verbatim() {
        let (_dir, s) = store();
        let png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3];
        let r = s
            .put(BlobKind::Image, "image/png", &png, &BlobMeta::new())
            .unwrap();
        assert_eq!(s.get(&r.key).unwrap().unwrap(), png);
        let f = s.get_stream(&r.key).unwrap();
        assert_eq!(
            f.metadata().unwrap().len(),
            u64::try_from(png.len()).unwrap()
        );
        let info = s.stat(&r.key).unwrap().unwrap();
        assert_eq!(info.kind, BlobKind::Image);
        assert_eq!(info.content_type, "image/png");
    }

    #[test]
    fn put_is_idempotent_and_content_addressed() {
        let (_dir, s) = store();
        let a = s
            .put(BlobKind::Image, "image/png", b"aaa", &BlobMeta::new())
            .unwrap();
        let b = s
            .put(BlobKind::Image, "image/png", b"aaa", &BlobMeta::new())
            .unwrap();
        assert_eq!(a.key, b.key);
        let c = s
            .put(BlobKind::Image, "image/png", b"bbb", &BlobMeta::new())
            .unwrap();
        assert_ne!(a.key, c.key);
    }

    #[test]
    fn put_keyed_uses_given_key_but_still_hashes() {
        let (_dir, s) = store();
        let key = "a".repeat(32);
        let r = s
            .put_keyed(
                &key,
                BlobKind::Image,
                "image/gif",
                b"gif!",
                &BlobMeta::new(),
            )
            .unwrap();
        assert_eq!(r.key, key);
        assert_ne!(r.hash, key);
        assert_eq!(s.get(&key).unwrap().unwrap(), b"gif!");
        assert!(s.exists(&key).unwrap());
    }

    #[test]
    fn keys_are_validated() {
        let (_dir, s) = store();
        for bad in [
            "",
            "../evil",
            "ABCDEF",
            "zz",
            &"a".repeat(31),
            &"a".repeat(33),
            "a/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            &"a".repeat(32).replace('a', "g"),
        ] {
            assert!(s.get(bad).is_err(), "{bad} should be rejected");
            assert!(
                s.put_keyed(bad, BlobKind::Image, "image/png", b"x", &BlobMeta::new())
                    .is_err()
            );
        }
        // Both valid lengths pass.
        assert!(s.get(&"a".repeat(32)).unwrap().is_none());
        assert!(s.get(&"a".repeat(64)).unwrap().is_none());
    }

    #[test]
    fn delete_and_stat() {
        let (_dir, s) = store();
        let r = s
            .put(
                BlobKind::Binary,
                "application/octet-stream",
                b"x",
                &BlobMeta::new(),
            )
            .unwrap();
        assert!(s.stat(&r.key).unwrap().is_some());
        assert!(s.delete(&r.key).unwrap());
        assert!(!s.delete(&r.key).unwrap());
        assert!(s.stat(&r.key).unwrap().is_none());
        assert!(s.get(&r.key).unwrap().is_none());
    }

    #[test]
    fn orphans_lists_unreferenced() {
        let (_dir, s) = store();
        let keep = s
            .put(BlobKind::Image, "image/png", b"keep", &BlobMeta::new())
            .unwrap();
        let drop = s
            .put(BlobKind::Image, "image/png", b"drop", &BlobMeta::new())
            .unwrap();
        let mut referenced = |k: &str| k == keep.key;
        let orphans = s.orphans(&mut referenced).unwrap();
        assert_eq!(orphans, vec![drop.key.clone()]);
    }

    #[test]
    fn stats_aggregate_by_kind() {
        let (_dir, s) = store();
        let mut meta = BlobMeta::new();
        meta.set("source", "https://example.test/a.png");
        s.put(BlobKind::Image, "image/png", &[1; 10], &meta)
            .unwrap();
        let text = "abcd".repeat(100);
        s.put(
            BlobKind::Text,
            "text/html",
            text.as_bytes(),
            &BlobMeta::new(),
        )
        .unwrap();
        let stats = s.stats().unwrap();
        assert_eq!(stats.count, 2);
        assert_eq!(stats.by_kind["image"].count, 1);
        assert_eq!(stats.by_kind["image"].logical_bytes, 10);
        assert_eq!(stats.by_kind["text"].logical_bytes, 400);
        // Text was stored smaller than logical (compression kicked in).
        assert!(stats.by_kind["text"].stored_bytes < 400);
    }

    #[test]
    fn metadata_round_trip() {
        let (_dir, s) = store();
        let meta = BlobMeta::from([("chapter_key", "ch-1"), ("url", "https://x.test/i.png")]);
        let r = s.put(BlobKind::Cover, "image/jpeg", b"cov", &meta).unwrap();
        let info = s.stat(&r.key).unwrap().unwrap();
        assert_eq!(
            info.meta.get("chapter_key").map(String::as_str),
            Some("ch-1")
        );
        assert_eq!(info.kind, BlobKind::Cover);
        assert!(info.created_at.is_set());
    }

    #[test]
    fn concurrent_writes_of_same_content_converge() {
        let dir = tempfile::tempdir().unwrap();
        let s = std::sync::Arc::new(BlobStore::open(dir.path().join("s")).unwrap());
        std::thread::scope(|scope| {
            for _ in 0..8 {
                let s = std::sync::Arc::clone(&s);
                scope.spawn(move || {
                    let r = s
                        .put(
                            BlobKind::Image,
                            "image/png",
                            b"same-bytes",
                            &BlobMeta::new(),
                        )
                        .unwrap();
                    assert_eq!(s.get(&r.key).unwrap().unwrap(), b"same-bytes");
                });
            }
        });
    }

    #[test]
    fn sidecar_loss_still_reads() {
        let (_dir, s) = store();
        let png = vec![0x89, b'P', b'N', b'G'];
        let r = s
            .put(BlobKind::Image, "image/png", &png, &BlobMeta::new())
            .unwrap();
        std::fs::remove_file(s.root().join("meta").join(&r.key[..2]).join(&r.key)).unwrap();
        // Falls back to binary + magic-byte decompression heuristics.
        assert_eq!(s.get(&r.key).unwrap().unwrap(), png);
        let info = s.stat(&r.key).unwrap().unwrap();
        assert_eq!(info.kind, BlobKind::Binary);
    }

    #[test]
    fn async_put_get_work() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        rt.block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let s = BlobStore::open(dir.path()).unwrap();
            let r = s
                .put(
                    BlobKind::Text,
                    "text/html",
                    b"<p>async</p>",
                    &BlobMeta::new(),
                )
                .unwrap();
            let got = tokio::task::spawn_blocking({
                let s = s.clone();
                let key = r.key.clone();
                move || s.get(&key)
            })
            .await
            .unwrap()
            .unwrap()
            .unwrap();
            assert_eq!(got, b"<p>async</p>");
        });
    }

    #[test]
    fn open_creates_layout() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("nested").join("root");
        BlobStore::open(&root).unwrap();
        for sub in ["blobs", "meta", "tmp"] {
            assert!(root.join(sub).is_dir(), "{sub} missing");
        }
        assert_eq!(BlobStore::open(dir.path()).unwrap().root(), dir.path());
    }
}
