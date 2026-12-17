//! The HTTP cache: a memory LRU for small hot bodies plus a persistent disk
//! cache — a redb index with content-addressed zstd body files.
//!
//! Freshness itself is decided by the pipeline with `http-cache-semantics`
//! policies stored inside each entry's metadata, so the cache survives a
//! restart with full RFC 9111 state (see `pipeline.rs`).

use std::collections::{BTreeSet, HashMap};

use redb::{ReadableDatabase, ReadableTable};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use http::{HeaderMap, HeaderName, HeaderValue};
use http_cache_semantics::CachePolicy;
use serde::{Deserialize, Serialize};
use wf_core::{Error, Result};

use crate::config::MEMORY_CACHE_MAX_BODY;

/// redb tables shared by the cache and the escalation ladder.
pub(crate) mod tables {
    use redb::TableDefinition;

    /// URL -> serialized [`crate::cache::CacheMeta`].
    pub const ENTRIES: TableDefinition<&str, &[u8]> = TableDefinition::new("cache_entries");
    /// `(host, route class)` -> sticky ladder tier (u8 discriminant).
    pub const LADDER_TIERS: TableDefinition<&str, u8> = TableDefinition::new("ladder_tiers");
    /// host -> serialized browser session (JSON).
    pub const SESSIONS: TableDefinition<&str, &[u8]> = TableDefinition::new("browser_sessions");
}

/// One cached response: metadata, freshness policy and the decoded body.
#[derive(Debug, Clone)]
pub(crate) struct CachedResponse {
    /// Index metadata (also persisted).
    pub meta: CacheMeta,
    /// Uncompressed body bytes.
    pub body: Bytes,
}

/// Persisted metadata for one cached response.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct CacheMeta {
    /// The requested URL (the cache key is exactly this string).
    pub url: String,
    /// Status the origin answered with.
    pub status: u16,
    /// Response headers as `(name, value)` pairs (lowercase names).
    pub headers: Vec<(String, String)>,
    /// `ETag` of the stored representation, if any.
    pub etag: Option<String>,
    /// `Last-Modified` of the stored representation, if any.
    pub last_modified: Option<String>,
    /// blake3 hex of the *uncompressed* body; names the body file.
    pub body_hash: String,
    /// Uncompressed body size in bytes.
    pub body_size: u64,
    /// When the response was stored (epoch micros).
    pub stored_at_micros: i64,
    /// When the entry was last used (epoch micros; LRU order).
    pub last_used_micros: i64,
    /// `ClientTier` discriminant that produced this copy.
    pub tier: u8,
    /// Final URL after redirects.
    pub final_url: String,
    /// `http::Version` discriminant, when known.
    pub http_version: Option<u8>,
    /// RFC 9111 policy state (serialized `http-cache-semantics::CachePolicy`).
    pub policy: CachePolicy,
}

impl CacheMeta {
    /// Rebuilds the header map from the stored pairs.
    #[must_use]
    pub fn header_map(&self) -> HeaderMap {
        let mut map = HeaderMap::with_capacity(self.headers.len());
        for (name, value) in &self.headers {
            if let (Ok(name), Ok(value)) = (
                HeaderName::from_bytes(name.as_bytes()),
                HeaderValue::from_str(value),
            ) {
                map.append(name, value);
            }
        }
        map
    }
}

/// Which layer satisfied a lookup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CacheLayer {
    /// The in-memory LRU.
    Memory,
    /// The disk cache.
    Disk,
}

/// The full cache: moka memory LRU + redb/zstd disk store.
pub(crate) struct Cache {
    disk: Arc<DiskCache>,
    mem: moka::future::Cache<String, Arc<CachedResponse>>,
    hits: AtomicU64,
    misses: AtomicU64,
}

impl Cache {
    /// Opens (or creates) the cache in `dir`.
    ///
    /// # Errors
    /// Filesystem or redb failures.
    pub async fn open(dir: &Path, max_bytes: u64, memory_bytes: u64) -> Result<Self> {
        let disk = DiskCache::open(dir, max_bytes).await?;
        let mem = moka::future::Cache::builder()
            .max_capacity(memory_bytes.max(1))
            .weigher(|_k, v: &Arc<CachedResponse>| u32::try_from(v.body.len()).unwrap_or(u32::MAX))
            .build();
        Ok(Self {
            disk: Arc::new(disk),
            mem,
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
        })
    }

    /// Looks up `key`; memory first, then disk (small bodies are promoted).
    ///
    /// # Errors
    /// Cache I/O failures (a corrupt entry is dropped and reported as a miss).
    pub async fn lookup(
        &self,
        key: &str,
        now_micros: i64,
    ) -> Result<Option<(Arc<CachedResponse>, CacheLayer)>> {
        if let Some(hit) = self.mem.get(key).await {
            self.hits.fetch_add(1, Ordering::Relaxed);
            return Ok(Some((hit, CacheLayer::Memory)));
        }
        let disk = Arc::clone(&self.disk);
        let key = key.to_string();
        match disk.load(&key, now_micros).await {
            Ok(Some(entry)) => {
                self.hits.fetch_add(1, Ordering::Relaxed);
                if entry.body.len() <= MEMORY_CACHE_MAX_BODY {
                    self.mem.insert(key, Arc::clone(&entry)).await;
                }
                Ok(Some((entry, CacheLayer::Disk)))
            }
            Ok(None) => {
                self.misses.fetch_add(1, Ordering::Relaxed);
                Ok(None)
            }
            Err(e) => {
                self.misses.fetch_add(1, Ordering::Relaxed);
                tracing::warn!(key, error = %e, "dropping unreadable cache entry");
                let _ = disk.remove(&key).await;
                Ok(None)
            }
        }
    }

    /// Reads a cached copy without touching freshness (stale-if-error path).
    /// Falls back to disk even when the memory cache was already checked and
    /// never promotes on this path.
    ///
    /// # Errors
    /// Cache I/O failures.
    pub async fn lookup_stale(&self, key: &str) -> Result<Option<Arc<CachedResponse>>> {
        if let Some(hit) = self.mem.get(key).await {
            return Ok(Some(hit));
        }
        self.disk.load(key, i64::MIN).await
    }

    /// Stores a response (memory when small, always disk).
    ///
    /// # Errors
    /// Cache I/O failures (the fetch result is still returned by the caller).
    pub async fn store(&self, entry: CachedResponse, now_micros: i64) -> Result<()> {
        if entry.body.len() <= MEMORY_CACHE_MAX_BODY {
            self.mem
                .insert(entry.meta.url.clone(), Arc::new(entry.clone()))
                .await;
        }
        self.disk.store(entry, now_micros).await
    }

    /// Drops any entry for `key` from both layers and the disk.
    ///
    /// # Errors
    /// Cache I/O failures.
    pub async fn invalidate(&self, key: &str) -> Result<()> {
        self.mem.invalidate(key).await;
        self.disk.remove(key).await
    }

    /// Cache statistics for the admin UI.
    #[must_use]
    pub fn stats(&self) -> crate::CacheStats {
        crate::CacheStats {
            entries: self.disk.entries.load(Ordering::Relaxed),
            bytes: self.disk.total_bytes.load(Ordering::Relaxed),
            hits: self.hits.load(Ordering::Relaxed),
            misses: self.misses.load(Ordering::Relaxed),
        }
    }

    /// The disk layer handle (for escalation-state persistence).
    #[must_use]
    pub fn disk_handle(&self) -> Arc<DiskCache> {
        Arc::clone(&self.disk)
    }
}

/// Content-addressed body files plus the redb index.
pub(crate) struct DiskCache {
    db: Arc<redb::Database>,
    dir: PathBuf,
    max_bytes: u64,
    /// key -> `last_used` micros (mirrors `order`).
    last_used: Mutex<HashMap<String, i64>>,
    /// (`last_used`, key) in LRU order.
    order: Mutex<BTreeSet<(i64, String)>>,
    /// key -> uncompressed body size.
    sizes: Mutex<HashMap<String, u64>>,
    /// Sum of `sizes`.
    pub(crate) total_bytes: AtomicU64,
    /// Number of index entries.
    pub(crate) entries: AtomicU64,
}

fn now_micros() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_micros()).unwrap_or(i64::MAX))
}

fn body_file(dir: &Path, hash: &str) -> PathBuf {
    let head: &str = hash.get(..2).unwrap_or("zz");
    dir.join("bodies").join(head).join(hash)
}

fn zstd_compress(body: &[u8]) -> Result<Vec<u8>> {
    zstd::encode_all(body, 3).map_err(|e| Error::Storage(format!("zstd: {e}")))
}

fn zstd_decode(data: &[u8]) -> Result<Vec<u8>> {
    zstd::decode_all(data).map_err(|e| Error::Storage(format!("zstd: {e}")))
}

impl DiskCache {
    /// Opens or creates the cache directory: index DB, body files, in-memory
    /// LRU bookkeeping; garbage-collects orphan body files.
    ///
    /// # Errors
    /// Filesystem or redb failures.
    pub async fn open(dir: &Path, max_bytes: u64) -> Result<Self> {
        let dir = dir.to_path_buf();
        let db_path = dir.join("cache.redb");
        std::fs::create_dir_all(dir.join("bodies"))
            .map_err(|e| Error::Io(format!("{}: {e}", dir.display())))?;
        let opened = tokio::task::spawn_blocking(move || redb::Database::create(db_path))
            .await
            .map_err(|e| Error::Storage(format!("cache open task: {e}")))?
            .map_err(|e| Error::Storage(format!("cache index: {e}")))?;
        {
            // Create the tables up front: read transactions fail on missing
            // tables, and every caller here assumes they exist.
            let wx = opened
                .begin_write()
                .map_err(|e| Error::Storage(e.to_string()))?;
            {
                let _entries = wx
                    .open_table(tables::ENTRIES)
                    .map_err(|e| Error::Storage(e.to_string()))?;
                let _tiers = wx
                    .open_table(tables::LADDER_TIERS)
                    .map_err(|e| Error::Storage(e.to_string()))?;
                let _sessions = wx
                    .open_table(tables::SESSIONS)
                    .map_err(|e| Error::Storage(e.to_string()))?;
            }
            wx.commit().map_err(|e| Error::Storage(e.to_string()))?;
        }

        let mut last_used = HashMap::new();
        let mut order = BTreeSet::new();
        let mut sizes = HashMap::new();
        let mut total = 0u64;
        let mut referenced = std::collections::HashSet::new();
        {
            let rx = opened
                .begin_read()
                .map_err(|e| Error::Storage(e.to_string()))?;
            let table = rx
                .open_table(tables::ENTRIES)
                .map_err(|e| Error::Storage(e.to_string()))?;
            for row in table.iter().map_err(|e| Error::Storage(e.to_string()))? {
                let (k, v) = row.map_err(|e| Error::Storage(e.to_string()))?;
                let key = k.value().to_string();
                let Ok(meta) = serde_json::from_slice::<CacheMeta>(v.value()) else {
                    tracing::warn!(key = %key, "dropping unparsable cache entry");
                    continue;
                };
                referenced.insert(meta.body_hash.clone());
                let used = meta.last_used_micros;
                let size = meta.body_size;
                last_used.insert(key.clone(), used);
                order.insert((used, key.clone()));
                sizes.insert(key, size);
                total = total.saturating_add(size);
            }
        }

        // Garbage-collect body files that no index entry references.
        let bodies = dir.join("bodies");
        if bodies.is_dir() {
            let mut remove_dirs = Vec::new();
            for head in std::fs::read_dir(&bodies).map_err(|e| Error::Io(e.to_string()))? {
                let head = head.map_err(|e| Error::Io(e.to_string()))?;
                if !head.path().is_dir() {
                    continue;
                }
                let mut any_left = false;
                for file in std::fs::read_dir(head.path()).map_err(|e| Error::Io(e.to_string()))? {
                    let file = file.map_err(|e| Error::Io(e.to_string()))?;
                    let name = file.file_name().to_string_lossy().to_string();
                    if referenced.contains(&name) {
                        any_left = true;
                    } else {
                        let _ = std::fs::remove_file(file.path());
                    }
                }
                if !any_left {
                    remove_dirs.push(head.path());
                }
            }
            for d in remove_dirs {
                let _ = std::fs::remove_dir(d);
            }
        }

        let entries = u64::try_from(sizes.len()).unwrap_or(u64::MAX);
        Ok(Self {
            db: Arc::new(opened),
            dir,
            max_bytes,
            last_used: Mutex::new(last_used),
            order: Mutex::new(order),
            sizes: Mutex::new(sizes),
            total_bytes: AtomicU64::new(total),
            entries: AtomicU64::new(entries),
        })
    }

    fn touch(&self, key: &str, used: i64) {
        let mut last = self
            .last_used
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut order = self
            .order
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(old) = last.insert(key.to_string(), used) {
            order.remove(&(old, key.to_string()));
        }
        order.insert((used, key.to_string()));
    }

    fn forget(&self, key: &str) -> Option<u64> {
        let mut last = self
            .last_used
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut order = self
            .order
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut sizes = self
            .sizes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(old) = last.remove(key) {
            order.remove(&(old, key.to_string()));
        }
        sizes.remove(key)
    }

    fn record(&self, key: &str, size: u64, used: i64) {
        self.sizes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key.to_string(), size);
        self.total_bytes.fetch_add(size, Ordering::Relaxed);
        self.entries.fetch_add(1, Ordering::Relaxed);
        self.touch(key, used);
    }

    async fn load(&self, key: &str, touch_micros: i64) -> Result<Option<Arc<CachedResponse>>> {
        let db = Arc::clone(&self.db);
        let key = key.to_string();
        let key_in_task = key.clone();
        let loaded = tokio::task::spawn_blocking(move || -> Result<Option<CacheMeta>> {
            let rx = db.begin_read().map_err(|e| Error::Storage(e.to_string()))?;
            let table = rx
                .open_table(tables::ENTRIES)
                .map_err(|e| Error::Storage(e.to_string()))?;
            match table
                .get(key_in_task.as_str())
                .map_err(|e| Error::Storage(e.to_string()))?
            {
                Some(v) => Ok(Some(
                    serde_json::from_slice::<CacheMeta>(v.value())
                        .map_err(|e| Error::Storage(format!("cache meta: {e}")))?,
                )),
                None => Ok(None),
            }
        })
        .await
        .map_err(|e| Error::Storage(format!("cache load task: {e}")))??;
        let Some(meta) = loaded else { return Ok(None) };

        let file = body_file(&self.dir, &meta.body_hash);
        let hash = meta.body_hash.clone();
        let packed = tokio::task::spawn_blocking(move || -> Result<Vec<u8>> {
            zstd_decode(
                &std::fs::read(&file).map_err(|e| Error::Io(format!("{}: {e}", file.display())))?,
            )
            .map(|mut v| {
                v.shrink_to_fit();
                v
            })
            .inspect_err(|e| tracing::debug!(hash = %hash, error = %e, "cache body decode failed"))
        })
        .await
        .map_err(|e| Error::Storage(format!("cache read task: {e}")))?
        .inspect_err(
            |e| tracing::debug!(error = %e, hash = %meta.body_hash, "cache body read failed"),
        )?;
        if blake3::hash(&packed).to_hex().to_string() != meta.body_hash {
            tracing::warn!(key = %key, "cache body hash mismatch; dropping entry");
            let _ = self.remove(&key).await;
            return Ok(None);
        }
        if touch_micros != i64::MIN {
            self.touch(&key, touch_micros);
        }
        Ok(Some(Arc::new(CachedResponse {
            meta,
            body: Bytes::from(packed),
        })))
    }

    async fn store(&self, entry: CachedResponse, now_micros: i64) -> Result<()> {
        let mut meta = entry.meta;
        meta.body_size = u64::try_from(entry.body.len()).unwrap_or(u64::MAX);
        meta.last_used_micros = now_micros;
        meta.body_hash = blake3::hash(&entry.body).to_hex().to_string();

        let old_hash = {
            let db = Arc::clone(&self.db);
            let key = meta.url.clone();
            let meta_in_task = meta.clone();
            tokio::task::spawn_blocking(move || -> Result<Option<String>> {
                let wx = db
                    .begin_write()
                    .map_err(|e| Error::Storage(e.to_string()))?;
                let old = {
                    let mut table = wx
                        .open_table(tables::ENTRIES)
                        .map_err(|e| Error::Storage(e.to_string()))?;
                    let old = table
                        .get(key.as_str())
                        .map_err(|e| Error::Storage(e.to_string()))?
                        .and_then(|v| serde_json::from_slice::<CacheMeta>(v.value()).ok())
                        .map(|m| m.body_hash);
                    let bytes = serde_json::to_vec(&meta_in_task)
                        .map_err(|e| Error::Storage(e.to_string()))?;
                    table
                        .insert(key.as_str(), bytes.as_slice())
                        .map_err(|e| Error::Storage(e.to_string()))?;
                    old
                };
                wx.commit().map_err(|e| Error::Storage(e.to_string()))?;
                Ok(old)
            })
            .await
            .map_err(|e| Error::Storage(format!("cache store task: {e}")))??
        };

        // Write the body file (overwrite is fine: content-addressed).
        let packed = zstd_compress(&entry.body)?;
        let file = body_file(&self.dir, &meta.body_hash);
        let wrote = tokio::task::spawn_blocking(move || -> Result<()> {
            if let Some(parent) = file.parent() {
                std::fs::create_dir_all(parent).map_err(|e| Error::Io(e.to_string()))?;
            }
            let tmp = file.with_extension("tmp");
            std::fs::write(&tmp, &packed).map_err(|e| Error::Io(e.to_string()))?;
            std::fs::rename(&tmp, &file).map_err(|e| Error::Io(e.to_string()))?;
            Ok(())
        })
        .await
        .map_err(|e| Error::Storage(format!("cache write task: {e}")))?;

        if wrote.is_ok() {
            // Replaced entries release their old size accounting; a changed
            // body hash releases the old file if nothing else references it.
            if let Some(old_size) = self.forget(&meta.url) {
                self.total_bytes.fetch_sub(old_size, Ordering::Relaxed);
                self.entries.fetch_sub(1, Ordering::Relaxed);
            }
            self.record(&meta.url, meta.body_size, now_micros);
            if let Some(old) = old_hash
                && old != meta.body_hash
            {
                self.drop_body_if_unreferenced(&old).await;
            }
            self.evict().await;
        }
        wrote
    }

    async fn drop_body_if_unreferenced(&self, hash: &str) {
        let db = Arc::clone(&self.db);
        let hash = hash.to_string();
        let hash_in_task = hash.clone();
        let unreferenced = tokio::task::spawn_blocking(move || -> bool {
            let Ok(rx) = db.begin_read() else {
                return false;
            };
            let Ok(table) = rx.open_table(tables::ENTRIES) else {
                return false;
            };
            let Ok(iter) = table.iter() else { return false };
            for row in iter.flatten() {
                let (_, v) = row;
                let Ok(m) = serde_json::from_slice::<CacheMeta>(v.value()) else {
                    continue;
                };
                if m.body_hash == hash_in_task {
                    return false;
                }
            }
            true
        })
        .await
        .unwrap_or(false);
        if unreferenced {
            let dir = self.dir.clone();
            let _ =
                tokio::task::spawn_blocking(move || std::fs::remove_file(body_file(&dir, &hash)))
                    .await;
        }
    }

    async fn remove(&self, key: &str) -> Result<()> {
        let db = Arc::clone(&self.db);
        let key = key.to_string();
        let key_for_task = key.clone();
        let old = tokio::task::spawn_blocking(move || -> Result<Option<String>> {
            let wx = db
                .begin_write()
                .map_err(|e| Error::Storage(e.to_string()))?;
            let old = {
                let mut table = wx
                    .open_table(tables::ENTRIES)
                    .map_err(|e| Error::Storage(e.to_string()))?;

                table
                    .remove(key_for_task.as_str())
                    .map_err(|e| Error::Storage(e.to_string()))?
                    .and_then(|v| serde_json::from_slice::<CacheMeta>(v.value()).ok())
                    .map(|m| m.body_hash)
            };
            wx.commit().map_err(|e| Error::Storage(e.to_string()))?;
            Ok(old)
        })
        .await
        .map_err(|e| Error::Storage(format!("cache remove task: {e}")))??;
        if let Some(size) = self.forget(&key) {
            self.total_bytes.fetch_sub(size, Ordering::Relaxed);
            self.entries.fetch_sub(1, Ordering::Relaxed);
        }
        if let Some(hash) = old {
            self.drop_body_if_unreferenced(&hash).await;
        }
        Ok(())
    }

    /// LRU-evicts entries until the cache fits in `max_bytes`.
    async fn evict(&self) {
        loop {
            if self.total_bytes.load(Ordering::Relaxed) <= self.max_bytes {
                return;
            }
            let victim = self
                .order
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .first()
                .cloned();
            let Some((_, key)) = victim else { return };
            if self.remove(&key).await.is_err() {
                return;
            }
            tracing::debug!(key = %key, "evicted cache entry (size cap)");
        }
    }

    // ---- escalation-ladder persistence (same redb index) ----

    /// Loads every persisted sticky tier.
    ///
    /// # Errors
    /// redb failures.
    pub async fn load_tiers(&self) -> Result<HashMap<String, u8>> {
        let db = Arc::clone(&self.db);
        tokio::task::spawn_blocking(move || -> Result<HashMap<String, u8>> {
            let rx = db.begin_read().map_err(|e| Error::Storage(e.to_string()))?;
            let table = rx
                .open_table(tables::LADDER_TIERS)
                .map_err(|e| Error::Storage(e.to_string()))?;
            let mut out = HashMap::new();
            for row in table.iter().map_err(|e| Error::Storage(e.to_string()))? {
                let (k, v) = row.map_err(|e| Error::Storage(e.to_string()))?;
                out.insert(k.value().to_string(), v.value());
            }
            Ok(out)
        })
        .await
        .map_err(|e| Error::Storage(format!("tier load task: {e}")))?
    }

    /// Persists one sticky tier.
    ///
    /// # Errors
    /// redb failures.
    pub async fn save_tier(&self, key: &str, tier: u8) -> Result<()> {
        let db = Arc::clone(&self.db);
        let key = key.to_string();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let wx = db
                .begin_write()
                .map_err(|e| Error::Storage(e.to_string()))?;
            {
                let mut table = wx
                    .open_table(tables::LADDER_TIERS)
                    .map_err(|e| Error::Storage(e.to_string()))?;
                table
                    .insert(key.as_str(), tier)
                    .map_err(|e| Error::Storage(e.to_string()))?;
            }
            wx.commit().map_err(|e| Error::Storage(e.to_string()))?;
            Ok(())
        })
        .await
        .map_err(|e| Error::Storage(format!("tier save task: {e}")))?
    }

    /// Loads every persisted browser session (raw JSON per host).
    ///
    /// # Errors
    /// redb failures.
    pub async fn load_sessions(&self) -> Result<HashMap<String, Vec<u8>>> {
        let db = Arc::clone(&self.db);
        tokio::task::spawn_blocking(move || -> Result<HashMap<String, Vec<u8>>> {
            let rx = db.begin_read().map_err(|e| Error::Storage(e.to_string()))?;
            let table = rx
                .open_table(tables::SESSIONS)
                .map_err(|e| Error::Storage(e.to_string()))?;
            let mut out = HashMap::new();
            for row in table.iter().map_err(|e| Error::Storage(e.to_string()))? {
                let (k, v) = row.map_err(|e| Error::Storage(e.to_string()))?;
                out.insert(k.value().to_string(), v.value().to_vec());
            }
            Ok(out)
        })
        .await
        .map_err(|e| Error::Storage(format!("session load task: {e}")))?
    }

    /// Persists one browser session as JSON (empty JSON object deletes it).
    ///
    /// # Errors
    /// redb failures.
    pub async fn save_session(&self, host: &str, json: &[u8]) -> Result<()> {
        let db = Arc::clone(&self.db);
        let host = host.to_string();
        let json = json.to_vec();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let wx = db
                .begin_write()
                .map_err(|e| Error::Storage(e.to_string()))?;
            {
                let mut table = wx
                    .open_table(tables::SESSIONS)
                    .map_err(|e| Error::Storage(e.to_string()))?;
                table
                    .insert(host.as_str(), json.as_slice())
                    .map_err(|e| Error::Storage(e.to_string()))?;
            }
            wx.commit().map_err(|e| Error::Storage(e.to_string()))?;
            Ok(())
        })
        .await
        .map_err(|e| Error::Storage(format!("session save task: {e}")))?
    }
}

/// Microseconds now, for cache bookkeeping.
#[must_use]
pub fn micros_now() -> i64 {
    now_micros()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta_for(url: &str) -> CacheMeta {
        CacheMeta {
            url: url.to_string(),
            status: 200,
            headers: vec![("content-type".into(), "text/plain".into())],
            etag: Some("\"v1\"".into()),
            last_modified: None,
            body_hash: String::new(),
            body_size: 0,
            stored_at_micros: 1,
            last_used_micros: 1,
            tier: 0,
            final_url: url.to_string(),
            http_version: Some(11),
            policy: CachePolicy::new(
                &http::Request::builder().uri(url).body(()).unwrap(),
                &http::Response::builder()
                    .header("etag", "\"v1\"")
                    .header("cache-control", "max-age=3600")
                    .body(())
                    .unwrap(),
            ),
        }
    }

    #[tokio::test]
    async fn roundtrip_survives_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path(), 1 << 20, 1 << 20).await.unwrap();
        let entry = CachedResponse {
            meta: meta_for("https://x.test/a"),
            body: Bytes::from_static(b"hello cache"),
        };
        cache.store(entry, micros_now()).await.unwrap();
        let (hit, layer) = cache
            .lookup("https://x.test/a", micros_now())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(hit.body, Bytes::from_static(b"hello cache"));
        assert_eq!(layer, CacheLayer::Memory);
        drop(cache);

        let again = Cache::open(dir.path(), 1 << 20, 1 << 20).await.unwrap();
        let (hit, layer) = again
            .lookup("https://x.test/a", micros_now())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(hit.body, Bytes::from_static(b"hello cache"));
        assert_eq!(layer, CacheLayer::Disk);
        assert_eq!(hit.meta.etag.as_deref(), Some("\"v1\""));
    }

    #[tokio::test]
    async fn evicts_to_cap() {
        let dir = tempfile::tempdir().unwrap();
        // 600-byte cap: each ~200-byte body forces eviction of older entries.
        let cache = Cache::open(dir.path(), 600, 0).await.unwrap();
        for i in 0..5u32 {
            let url = format!("https://x.test/{i}");
            cache
                .store(
                    CachedResponse {
                        meta: meta_for(&url),
                        body: Bytes::from(vec![b'a'; 200]),
                    },
                    micros_now(),
                )
                .await
                .unwrap();
        }
        let stats = cache.stats();
        assert!(
            stats.bytes <= 600,
            "bytes={} entries={}",
            stats.bytes,
            stats.entries
        );
        assert!(stats.entries < 5);
    }

    #[tokio::test]
    async fn invalidate_removes_everywhere() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path(), 1 << 20, 1 << 20).await.unwrap();
        cache
            .store(
                CachedResponse {
                    meta: meta_for("https://x.test/b"),
                    body: Bytes::from_static(b"data"),
                },
                micros_now(),
            )
            .await
            .unwrap();
        cache.invalidate("https://x.test/b").await.unwrap();
        assert!(
            cache
                .lookup("https://x.test/b", micros_now())
                .await
                .unwrap()
                .is_none()
        );
    }
}
