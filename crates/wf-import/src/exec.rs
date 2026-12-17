//! Applies a [`LegacySnapshot`] to the new store.
//!
//! One code path serves both the real import and a dry run: every entity is
//! checked for existence on the target first (so re-runs and dry runs both
//! produce an accurate already-present picture) and only then written —
//! unless [`Options::dry_run`], which suppresses every write. Entities are
//! imported work by work, so an interrupted run leaves at most one partial
//! work behind, which the next run completes (idempotently: a second run
//! against an unchanged target performs no writes at all).
//!
//! Identity rules (so polling and importing agree):
//! - a source's identity is `(provider, ext_id)` — the engine's parse of the
//!   source URL when one recognises it, otherwise the legacy provider name
//!   and (for text) the raw URL or (for comics) the legacy `source_id`;
//!   carried and reported, never dropped;
//! - a chapter's key is the engine's `chapter_key` of its URL, else the raw
//!   URL; for comics the engine's key or the legacy `source_id`.
//!
//! Chapter `ord` is the rank in `(published_at, ch_key)` order across the
//! union of legacy and target rows of a source, so merged series and
//! re-runs agree with the legacy reader's `published_at ASC` order.
//!
//! The legacy app stored one chapter under several rows when a site offered
//! it under several addresses (a forum post as `posts/N/` and as
//! `threads/…#post-N`, a Royal Road chapter by its pretty and its short
//! link). They collapse into one target chapter; the report counts them as
//! merged duplicates rather than rows written, and a chapter counts as read
//! only when every row carrying it was read.
//!
//! The legacy reader saved reading progress as a pixel offset into the
//! chapter. That is not a fraction of anything this import can measure, so
//! the chapter's progress stays `0`, the offset travels in the chapter's
//! extras as `legacy_scroll_px`, and the row's real value — which chapter
//! the owner was in, and when — becomes the work's continue-reading pointer.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use serde_json::{Value, json};
use url::Url;
use wf_content::blob::{BlobKind, BlobMeta, BlobStore};
use wf_content::sanitize::clean_chapter_html;
use wf_content::{image_dimensions, image_key, sniff_content_type};
use wf_core::ids::{ChapterId, SourceId, UserId, WorkId};
use wf_core::kinds::{ArchivePolicy, Kind, LibraryStatus, SourceHealth};
use wf_core::time::Timestamp;
use wf_core::{Error, Result};
use wf_engine::Registry;
use wf_store::{
    Chapter, ImportSourceState, NewApiToken, NewChapter, NewPage, NewProviderConfig, NewSource,
    NewUser, NewWork, PageState, ProgressOrigin, PublishStatus, Store,
};

use crate::legacy::{
    LegacyChapter, LegacyChapterBody, LegacyChapterImage, LegacyComicChapter, LegacyComicPage,
    LegacySeries, LegacySeriesSource, LegacySnapshot,
};
use crate::options::Options;
use crate::report::{ImportReport, Warning, WarningKind};

/// Entity names used in the report (the legacy table names).
pub(crate) mod entity {
    pub const USERS: &str = "users";
    pub const SETTINGS: &str = "settings";
    pub const PROVIDER_CONFIGS: &str = "provider_configs";
    pub const API_TOKENS: &str = "api_tokens";
    pub const SERIES: &str = "series";
    pub const SERIES_SOURCES: &str = "series_sources";
    pub const CHAPTERS: &str = "chapters";
    pub const CHAPTER_CONTENT: &str = "chapter_content";
    pub const CHAPTER_IMAGES: &str = "chapter_images";
    pub const READING_PROGRESS: &str = "reading_progress";
    pub const COMIC_SERIES: &str = "comic_series";
    pub const COMIC_CHAPTERS: &str = "comic_chapters";
    pub const COMIC_PAGES: &str = "comic_pages";
    pub const COMIC_READING_PROGRESS: &str = "comic_reading_progress";
}

/// Legacy settings keys the new system reads under the same name and value;
/// anything else is carried under a `legacy:` prefix so no setting is
/// dropped. (`poll_interval:<engine>` is read under another name and in
/// another unit — see [`mapped_setting`].)
const MAPPED_SETTING_PREFIXES: [&str; 2] = ["archive_all", "reader_settings"];

/// Progress values imported from legacy reading positions are clamped just
/// below finished so they never implicitly mark a chapter read: the legacy
/// `is_read` flag is the only source of read state.
const MAX_IMPORTED_PROGRESS: f64 = 0.999_999;

/// How many of a serial's unread chapters become its waiting arrivals when
/// it is carried over. A serial opened once and abandoned must not fill the
/// first issue; what is older than this is catch-up reading.
const WAITING_MAX: i64 = 5;

/// Legacy ids mapped to new ids. On a dry run only entities that already
/// existed on the target get real ids; planned ones have none yet.
#[derive(Debug, Default)]
pub(crate) struct IdMaps {
    /// Legacy `series.id` -> new work id.
    pub works: HashMap<i64, WorkId>,
    /// Legacy `comic_series.id` -> new work id.
    pub comic_works: HashMap<i64, WorkId>,
    /// (Legacy `series.id`, source URL) -> new source id.
    pub sources: HashMap<(i64, String), SourceId>,
    /// Legacy `comic_series.id` -> new source id.
    pub comic_sources: HashMap<i64, SourceId>,
    /// Legacy `chapters.id` -> new chapter id.
    pub chapters: HashMap<i64, ChapterId>,
    /// Legacy `comic_chapters.id` -> new chapter id.
    pub comic_chapters: HashMap<i64, ChapterId>,
    /// Legacy `users.id` -> new user id.
    pub users: HashMap<i64, UserId>,
}

/// A source's identity in the new store.
#[derive(Debug, Clone)]
struct SourceIdentity {
    provider: String,
    ext_id: String,
    url: String,
    /// No engine recognised the URL; identity fell back to legacy values.
    unrecognised: bool,
}

/// A target chapter row, reduced to what the import compares.
#[derive(Debug, Clone)]
struct KnownChapter {
    id: ChapterId,
    ord: i64,
    published_at: Option<Timestamp>,
    content_key: Option<String>,
    progress: f64,
    progress_at: Option<Timestamp>,
    progress_origin: Option<ProgressOrigin>,
    read_at: Option<Timestamp>,
    word_count: Option<i64>,
}

impl KnownChapter {
    fn from_row(row: &Chapter) -> Self {
        Self {
            id: row.id,
            ord: row.ord,
            published_at: row.published_at,
            content_key: row.content_key.clone(),
            progress: row.progress,
            progress_at: row.progress_at,
            progress_origin: row.progress_origin,
            read_at: row.read_at,
            word_count: row.word_count,
        }
    }
}

/// Everything the write phase needs.
pub(crate) struct Ctx<'a> {
    /// The target store; `None` during a dry run.
    pub store: Option<&'a Store>,
    /// The new blob store; `None` during a dry run.
    pub blobs: Option<&'a BlobStore>,
    /// Engine registry for URL identity and chapter keys.
    pub registry: &'a Registry,
    /// Import options.
    pub options: &'a Options,
}

/// The write phase. Entry point: [`run`].
pub(crate) struct Executor<'a> {
    ctx: Ctx<'a>,
    snapshot: &'a LegacySnapshot,
    report: ImportReport,
    ids: IdMaps,
    /// Legacy source URL -> first legacy series id that claimed it.
    seen_series_urls: HashMap<String, i64>,
    /// The instant this run attributes imported-now values to.
    now: Timestamp,
}

/// Runs the whole write phase, returning the report and the id maps.
pub(crate) async fn run<'a>(
    ctx: Ctx<'a>,
    snapshot: &'a LegacySnapshot,
    report: ImportReport,
) -> Result<(ImportReport, IdMaps)> {
    let mut executor = Executor {
        now: ctx.options.clock(),
        ctx,
        snapshot,
        report,
        ids: IdMaps::default(),
        seen_series_urls: HashMap::new(),
    };
    executor.import_users().await?;
    executor.import_tokens().await?;
    executor.import_provider_configs().await?;
    executor.import_settings().await?;
    executor.import_text().await?;
    executor.import_comics().await?;
    let Executor { report, ids, .. } = executor;
    Ok((report, ids))
}

impl<'a> Executor<'a> {
    fn dry_run(&self) -> bool {
        self.ctx.options.dry_run
    }

    fn store(&self) -> Result<&'a Store> {
        self.ctx
            .store
            .ok_or_else(|| Error::InvalidInput("cannot write during a dry run".into()))
    }

    fn warn(&mut self, kind: WarningKind, entity: &str, legacy_id: i64, detail: impl Into<String>) {
        self.report.warn(Warning {
            kind,
            entity: entity.to_owned(),
            legacy_id,
            detail: detail.into(),
        });
    }

    /// Context wrapper for a per-entity failure.
    fn failed(what: &str, e: &Error) -> Error {
        Error::Other(format!("{what}: {e}"))
    }

    /// Resolves a source URL to the engine's identity, or the legacy
    /// `(provider, ext_id)` fallback when no engine recognises it.
    fn resolve_source(
        &self,
        legacy_provider: &str,
        url: &str,
        fallback_ext_id: &str,
    ) -> SourceIdentity {
        if let Ok(parsed) = Url::parse(url)
            && let Some((engine, src)) = self.ctx.registry.by_url(&parsed)
        {
            return SourceIdentity {
                provider: engine.descriptor().provider.as_str().to_owned(),
                ext_id: src.ext_id,
                url: url.to_owned(),
                unrecognised: false,
            };
        }
        SourceIdentity {
            provider: legacy_provider.to_owned(),
            ext_id: fallback_ext_id.to_owned(),
            url: url.to_owned(),
            unrecognised: true,
        }
    }

    /// The chapter key for a URL: the engine's derivation when one recognises
    /// the URL, otherwise the raw URL (reported). `None` means "no URL".
    fn resolve_chapter_key(&mut self, entity: &str, legacy_id: i64, url: &str) -> Option<String> {
        if url.trim().is_empty() {
            return None;
        }
        if let Ok(parsed) = Url::parse(url)
            && let Some((_, key)) = self.ctx.registry.chapter_key(&parsed)
        {
            return Some(key);
        }
        self.warn(
            WarningKind::UnrecognisedUrl,
            entity,
            legacy_id,
            "no engine recognises this chapter URL; the raw URL becomes its key",
        );
        Some(url.to_owned())
    }

    /// A warning-free re-derivation of [`Executor::resolve_chapter_key`],
    /// including the raw-URL fallback (chapters already warned once).
    fn chapter_key_of(&self, url: &str) -> Option<String> {
        derived_key(self.ctx.registry, url)
    }

    async fn existing_source(
        &self,
        provider: &str,
        ext_id: &str,
    ) -> Result<Option<wf_store::Source>> {
        let Some(store) = self.ctx.store else {
            return Ok(None);
        };
        store.sources().by_provider_ext(provider, ext_id).await
    }

    /// `true` when another legacy series already claimed this URL in this run
    /// (duplicate rows across series merge into one target work).
    fn claim_series_url(&mut self, url: &str, series_id: i64) -> bool {
        if let Some(first) = self.seen_series_urls.get(url) {
            *first != series_id
        } else {
            self.seen_series_urls.insert(url.to_owned(), series_id);
            false
        }
    }

    /// Reads the target's known chapters of one source, reduced for
    /// comparison. Empty on a dry run with nothing imported yet.
    async fn known_chapters(&self, source_id: SourceId) -> Result<HashMap<String, KnownChapter>> {
        let Some(store) = self.ctx.store else {
            return Ok(HashMap::new());
        };
        let rows = store.chapters().list_for_source(source_id).await?;
        Ok(rows
            .iter()
            .map(|row| (row.ch_key.clone(), KnownChapter::from_row(row)))
            .collect())
    }
}

// ---------------------------------------------------------------------------
// users, tokens, provider configs, settings
// ---------------------------------------------------------------------------

impl Executor<'_> {
    async fn import_users(&mut self) -> Result<()> {
        let started = Instant::now();
        let users: Vec<crate::legacy::LegacyUser> = self.snapshot.users.clone();
        for user in &users {
            {
                let entity = self.report.entity(entity::USERS);
                entity.rows_read += 1;
            }
            let Some(store) = self.ctx.store else {
                self.report.entity(entity::USERS).written += 1;
                continue;
            };
            if let Some(existing) = store.users().by_name(&user.username).await? {
                // Presence is the idempotent outcome; hashes are never
                // compared, logged or clobbered here.
                self.ids.users.insert(user.id, existing.id);
                self.report.entity(entity::USERS).already_present += 1;
            } else {
                if !self.dry_run() {
                    let new_id = store
                        .users()
                        .create(
                            &NewUser {
                                username: user.username.clone(),
                                password_hash: user.password_hash.clone(),
                            },
                            self.now,
                        )
                        .await
                        .map_err(|e| Executor::failed("creating user", &e))?;
                    self.ids.users.insert(user.id, new_id);
                }
                self.report.entity(entity::USERS).written += 1;
            }
        }
        self.report.time("import_users", started.elapsed());
        Ok(())
    }

    async fn import_tokens(&mut self) -> Result<()> {
        let started = Instant::now();
        let tokens: Vec<crate::legacy::LegacyApiToken> = self.snapshot.api_tokens.clone();
        for token in &tokens {
            {
                let entity = self.report.entity(entity::API_TOKENS);
                entity.rows_read += 1;
            }
            let Some(store) = self.ctx.store else {
                self.report.entity(entity::API_TOKENS).written += 1;
                continue;
            };
            if store.tokens().by_hash(&token.token_hash).await?.is_some() {
                self.report.entity(entity::API_TOKENS).already_present += 1;
                continue;
            }
            let Some(user_id) = self.ids.users.get(&token.user_id).copied() else {
                let dry = self.dry_run();
                let entity = self.report.entity(entity::API_TOKENS);
                if dry {
                    entity.written += 1;
                } else {
                    entity.unmapped_row(token.id, "token references a user that did not import");
                }
                continue;
            };
            self.report.entity(entity::API_TOKENS).written += 1;
            if self.dry_run() {
                continue;
            }
            let new = NewApiToken {
                user_id,
                // The bcrypt hash cannot be reversed, so it is the identity:
                // it goes into `token_hash` (UNIQUE) and again into
                // `legacy_bcrypt`, so verification can find it explicitly.
                token_hash: token.token_hash.clone(),
                prefix: "wfp_".to_owned(),
                label: token.label.clone(),
                device_id: token.device_id.clone(),
                legacy_bcrypt: Some(token.token_hash.clone()),
                expires_at: token.expires_at,
            };
            let id = store
                .tokens()
                .issue(&new, token.created_at.unwrap_or(self.now))
                .await
                .map_err(|e| Executor::failed("issuing token", &e))?;
            if token.last_used_at.is_some() || token.revoked_at.is_some() {
                store
                    .tokens()
                    .set_stamps(id, token.last_used_at, token.revoked_at)
                    .await?;
            }
        }
        self.report.time("import_tokens", started.elapsed());
        Ok(())
    }

    async fn import_provider_configs(&mut self) -> Result<()> {
        let started = Instant::now();
        let configs: Vec<crate::legacy::LegacyProviderConfig> =
            self.snapshot.provider_configs.clone();
        for config in &configs {
            {
                let entity = self.report.entity(entity::PROVIDER_CONFIGS);
                entity.rows_read += 1;
            }
            let mut options = serde_json::Map::new();
            if self.snapshot.layout.has_provider_login_tested {
                options.insert("login_tested".to_owned(), json!(config.login_tested));
            }
            if self.snapshot.layout.has_provider_secret {
                options.insert(
                    "last_polled_micros".to_owned(),
                    json!(config.last_polled.map(Timestamp::as_micros)),
                );
            }
            let new = NewProviderConfig {
                provider: config.provider_name.clone(),
                cookies: config.cookie_data.clone(),
                username: config.username.clone(),
                // The legacy AES-256-GCM hex, verbatim: the new system keeps
                // the legacy encrypted format for provider credentials.
                secret: config.encrypted_password.clone(),
                options: Value::Object(options),
                updated_at: config.last_polled.unwrap_or(self.now),
            };
            let Some(store) = self.ctx.store else {
                self.report.entity(entity::PROVIDER_CONFIGS).written += 1;
                continue;
            };
            let same = match store.providers().get(&config.provider_name).await? {
                Some(existing) => {
                    existing.cookies == new.cookies
                        && existing.username == new.username
                        && existing.secret == new.secret
                        && existing.options == new.options
                }
                None => false,
            };
            if same {
                self.report.entity(entity::PROVIDER_CONFIGS).already_present += 1;
                continue;
            }
            if !self.dry_run() {
                store
                    .providers()
                    .upsert(&new)
                    .await
                    .map_err(|e| Executor::failed("upserting provider config", &e))?;
            }
            self.report.entity(entity::PROVIDER_CONFIGS).written += 1;
        }
        self.report
            .time("import_provider_configs", started.elapsed());
        Ok(())
    }

    async fn import_settings(&mut self) -> Result<()> {
        let started = Instant::now();
        let settings: Vec<(String, String)> = self.snapshot.settings.clone();
        for (key, value) in &settings {
            {
                let entity = self.report.entity(entity::SETTINGS);
                entity.rows_read += 1;
            }
            let (mapped, mapped_value) = mapped_setting(key, value);
            let Some(store) = self.ctx.store else {
                self.report.entity(entity::SETTINGS).written += 1;
                continue;
            };
            if store.settings().get(&mapped).await?.as_deref() == Some(mapped_value.as_str()) {
                self.report.entity(entity::SETTINGS).already_present += 1;
                continue;
            }
            if !self.dry_run() {
                store
                    .settings()
                    .set(&mapped, &mapped_value)
                    .await
                    .map_err(|e| Executor::failed("writing setting", &e))?;
            }
            self.report.entity(entity::SETTINGS).written += 1;
        }
        self.report.time("import_settings", started.elapsed());
        Ok(())
    }
}

/// The key a legacy chapter URL denotes: the engine's derivation when one
/// recognises the URL, otherwise the raw URL. `None` for no URL.
///
/// The same function serves the import and the verification, so the two can
/// never disagree about which legacy rows are the same chapter.
#[must_use]
pub fn derived_key(registry: &Registry, url: &str) -> Option<String> {
    if url.trim().is_empty() {
        return None;
    }
    if let Ok(parsed) = Url::parse(url)
        && let Some((_, key)) = registry.chapter_key(&parsed)
    {
        return Some(key);
    }
    Some(url.to_owned())
}

/// Maps a legacy setting onto the new model: the key the new system reads
/// it under, and its value there.
///
/// The legacy per-engine poll interval (`poll_interval:<engine>`, a Go
/// duration such as `30m` or `1h30m`) is the new `poll_target_ms:<engine>`
/// in milliseconds. An empty or unreadable interval meant "the engine's
/// default" and is carried under the `legacy:` prefix instead.
#[must_use]
pub fn mapped_setting(key: &str, value: &str) -> (String, String) {
    if let Some(engine) = key.strip_prefix("poll_interval:") {
        return match parse_go_duration(value) {
            Some(millis) => (format!("poll_target_ms:{engine}"), millis.to_string()),
            None => (legacy_setting_key(key), value.to_owned()),
        };
    }
    (mapped_setting_key(key), value.to_owned())
}

/// The key a legacy setting is carried under when the new system does not
/// read it: known keys keep their name, everything else gets a `legacy:`
/// prefix.
#[must_use]
pub fn mapped_setting_key(key: &str) -> String {
    if MAPPED_SETTING_PREFIXES.iter().any(|p| key.starts_with(p)) {
        key.to_owned()
    } else {
        legacy_setting_key(key)
    }
}

fn legacy_setting_key(key: &str) -> String {
    format!("legacy:{key}")
}

/// When the legacy app last recorded a chapter of a serial arriving: the last
/// change of that listing as far as this library knows. `None` for a serial
/// it recorded no chapter of.
fn newest_arrival(snapshot: &LegacySnapshot, series: &LegacySeries) -> Option<Timestamp> {
    snapshot
        .chapters
        .iter()
        .filter(|chapter| chapter.series_id == series.id)
        .filter_map(|chapter| chapter.created_at)
        .max()
}

/// Reads a Go duration (`h`, `m`, `s`, `ms`, `us`, `ns`; `1h30m`, `2.5h`,
/// `300ms`) into whole milliseconds. `None` when it is not one, or not a
/// whole millisecond (nothing polls at that resolution).
#[must_use]
pub fn parse_go_duration(text: &str) -> Option<u64> {
    let text = text.trim();
    let (negative, body) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    if body.is_empty() {
        return None;
    }
    // Counted in nanoseconds, the finest unit Go writes, so nothing is
    // rounded before the end.
    let mut nanos: u128 = 0;
    let mut rest = body;
    let mut units = 0;
    while !rest.is_empty() {
        let number_len = rest
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(rest.len());
        let (number, tail) = rest.split_at(number_len);
        let unit_len = tail
            .find(|c: char| c.is_ascii_digit() || c == '.')
            .unwrap_or(tail.len());
        let (unit, tail) = tail.split_at(unit_len);
        let unit_nanos: u128 = match unit {
            "ns" => 1,
            "us" | "µs" | "μs" => 1_000,
            "ms" => 1_000_000,
            "s" => 1_000_000_000,
            "m" => 60_000_000_000,
            "h" => 3_600_000_000_000,
            _ => return None,
        };
        let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
        if (whole.is_empty() && fraction.is_empty()) || fraction.len() > 18 {
            return None;
        }
        let whole: u128 = if whole.is_empty() {
            0
        } else {
            whole.parse().ok()?
        };
        let part: u128 = if fraction.is_empty() {
            0
        } else {
            fraction.parse().ok()?
        };
        let scale = 10_u128.pow(u32::try_from(fraction.len()).ok()?);
        let value = whole
            .checked_mul(unit_nanos)?
            .checked_add(part.checked_mul(unit_nanos)? / scale)?;
        nanos = nanos.checked_add(value)?;
        units += 1;
        rest = tail;
    }
    let millis = nanos / 1_000_000;
    if units == 0 || (negative && nanos != 0) || !nanos.is_multiple_of(1_000_000) {
        return None;
    }
    u64::try_from(millis).ok()
}

// ---------------------------------------------------------------------------
// text fiction: series -> works, sources, chapters, content, progress
// ---------------------------------------------------------------------------

impl Executor<'_> {
    async fn import_text(&mut self) -> Result<()> {
        let started = Instant::now();
        for index in 0..self.snapshot.series.len() {
            let series = self.snapshot.series[index].clone();
            self.import_one_series(&series).await.map_err(|e| {
                Executor::failed(
                    &format!("importing legacy series {} ({})", series.id, series.title),
                    &e,
                )
            })?;
        }
        self.report.time("import_text", started.elapsed());
        Ok(())
    }

    /// Imports one legacy `series` row with everything under it.
    async fn import_one_series(&mut self, series: &LegacySeries) -> Result<()> {
        {
            let entity = self.report.entity(entity::SERIES);
            entity.rows_read += 1;
        }

        // The work's primary source: the legacy primary `series_sources` row,
        // or the series' own columns when the table predates the install.
        let source_rows: Vec<LegacySeriesSource> = self
            .snapshot
            .sources_of(series.id)
            .into_iter()
            .cloned()
            .collect();
        let (legacy_provider, primary_url, primary_row) = match source_rows.first() {
            Some(row) => (
                row.provider_name.clone(),
                row.source_url.clone(),
                Some(row.clone()),
            ),
            None => (
                series.provider_name.clone(),
                series.source_url.clone(),
                None,
            ),
        };
        let identity = self.resolve_source(&legacy_provider, &primary_url, &primary_url);
        if identity.unrecognised {
            self.warn(
                WarningKind::UnrecognisedUrl,
                entity::SERIES,
                series.id,
                "no engine recognises the source URL; carried with the legacy provider name",
            );
        }
        if self.claim_series_url(&identity.url, series.id) {
            self.warn(
                WarningKind::DuplicateSourceUrl,
                entity::SERIES,
                series.id,
                "this source URL was already claimed by another legacy series; \
                 chapters are merged into that work",
            );
        }

        let existing = self
            .existing_source(&identity.provider, &identity.ext_id)
            .await?;
        let (work_id, source_id, fresh) = if let Some(source) = existing {
            {
                let entity = self.report.entity(entity::SERIES);
                entity.already_present += 1;
            }
            let work_id = WorkId(
                self.store()?
                    .sources()
                    .work_of(source.id)
                    .await
                    .map_err(|e| Executor::failed("resolving source work", &e))?,
            );
            (work_id, source.id, false)
        } else {
            let work_id = self.create_text_work(series).await?;
            let source_id = self
                .create_series_source(work_id, &identity, primary_row.as_ref(), series)
                .await?;
            (work_id, source_id, true)
        };
        self.ids.works.insert(series.id, work_id);
        self.ids
            .sources
            .insert((series.id, identity.url.clone()), source_id);
        if source_rows.is_empty() {
            // A synthesised primary source (a layout without series_sources):
            // count it as a read row. Its write was counted on creation; on a
            // re-run it is already present.
            let entity = self.report.entity(entity::SERIES_SOURCES);
            entity.rows_read += 1;
            if !fresh {
                entity.already_present += 1;
            }
        }
        self.apply_library(series, work_id).await?;
        self.carry_series_status(series).await?;
        self.import_series_sources(work_id, &identity, &source_rows, fresh)
            .await?;
        if fresh && self.dry_run() {
            // Planned work: the dependent rows have no ids yet, so count them
            // as would-write without further checks.
            self.count_series_dependents(series);
            return Ok(());
        }
        self.import_series_chapters(series, source_id).await
    }

    /// Dry-run counting for a series whose work would be newly created:
    /// chapters, content bodies, images and progress, all would-write.
    fn count_series_dependents(&mut self, series: &LegacySeries) {
        let snapshot = self.snapshot;
        let ordered: Vec<LegacyChapter> = snapshot
            .chapters_of(series.id)
            .into_iter()
            .cloned()
            .collect();
        let plan = self.plan_chapters(series, &ordered, &HashMap::new());
        {
            let entity = self.report.entity(entity::CHAPTERS);
            entity.rows_read += ordered.len() as u64;
            entity.written += plan.batch.len() as u64;
            entity.merged_duplicates += plan.merged;
        }
        let ids: HashSet<i64> = ordered.iter().map(|c| c.id).collect();
        let with_body: HashSet<i64> = snapshot
            .chapter_bodies
            .iter()
            .map(|b| b.chapter_id)
            .filter(|id| ids.contains(id))
            .collect();
        {
            let entity = self.report.entity(entity::CHAPTER_CONTENT);
            for rows in plan.rows.values() {
                let bodies = rows.iter().filter(|id| with_body.contains(*id)).count();
                if bodies > 0 {
                    entity.rows_read += bodies as u64;
                    entity.written += 1;
                    entity.merged_duplicates += (bodies - 1) as u64;
                }
            }
        }
        {
            let mut seen = HashSet::new();
            let mut rows_read = 0_u64;
            let mut written = 0_u64;
            for chapter in &ordered {
                let key = self.chapter_key_of(&chapter.url);
                for image in snapshot
                    .chapter_images
                    .iter()
                    .filter(|img| img.chapter_id == chapter.id)
                {
                    rows_read += 1;
                    if seen.insert((key.clone(), image.url.clone())) {
                        written += 1;
                    }
                }
            }
            let entity = self.report.entity(entity::CHAPTER_IMAGES);
            entity.rows_read += rows_read;
            entity.written += written;
            entity.merged_duplicates += rows_read - written;
        }
        if snapshot.layout.has_reading_progress
            && snapshot
                .reading_progress
                .iter()
                .any(|p| p.series_id == series.id)
        {
            let entity = self.report.entity(entity::READING_PROGRESS);
            entity.rows_read += 1;
            entity.written += 1;
        }
    }

    /// Creates the text work row (metadata, legacy ids).
    async fn create_text_work(&mut self, series: &LegacySeries) -> Result<WorkId> {
        let created_at = series.created_at.unwrap_or(self.now);
        let mut new = NewWork::text(series.title.clone());
        new.author = series.author.clone();
        new.description = series.summary.clone();
        new.publish_status = PublishStatus::Unknown;
        new.legacy_kind = Some(crate::legacy::LEGACY_KIND_SERIES.to_owned());
        new.legacy_id = Some(series.id);
        if self.dry_run() {
            self.report.entity(entity::SERIES).written += 1;
            return Ok(WorkId(0)); // placeholder; a dry run never writes
        }
        let work_id = self
            .store()?
            .works()
            .insert(&new, created_at)
            .await
            .map_err(|e| Executor::failed("inserting work", &e))?;
        self.report.entity(entity::SERIES).written += 1;
        Ok(work_id)
    }

    /// Library state: legacy status, rating (with the pre-migration 0..10
    /// rating scheme) and the archive bookmark flag (-> offline policy).
    /// Tracking an already-tracked work is a no-op, so a re-run never
    /// clobbers state the user changed after the import.
    async fn apply_library(&mut self, series: &LegacySeries, work_id: WorkId) -> Result<()> {
        let store = self.store()?;
        if store.library().get(work_id).await?.is_some() {
            return Ok(());
        }
        let created_at = series.created_at.unwrap_or(self.now);
        let status = LibraryStatus::parse_legacy(&series.status);
        if self.dry_run() {
            return Ok(());
        }
        store
            .library()
            .track(work_id, status, created_at)
            .await
            .map_err(|e| Executor::failed("tracking work", &e))?;
        // `has_series_summary == false` marks the pre-`unrated_rating` era,
        // where `rating = 0` means unrated (the legacy migration's rule).
        let mut rating = series.rating;
        if !self.snapshot.layout.has_series_summary && rating == 0.0 {
            rating = -1.0;
        }
        // Exact comparison is intentional: -1 is the legacy "unrated"
        // sentinel, not a computed value.
        #[allow(clippy::float_cmp)]
        if rating != -1.0 {
            store
                .library()
                .set_rating(work_id, rating, created_at)
                .await
                .map_err(|e| Executor::failed("setting rating", &e))?;
        }
        if series.archive {
            store
                .library()
                .set_archive_policy(work_id, ArchivePolicy::All, created_at)
                .await
                .map_err(|e| Executor::failed("setting archive policy", &e))?;
        }
        Ok(())
    }

    /// Carries the legacy status string verbatim under a `legacy:` settings
    /// key, so the documented mapping (`active`/`binge` -> `reading`,
    /// `hiatus` -> `on_hold`, `dropped` -> `dropped`) loses nothing.
    async fn carry_series_status(&mut self, series: &LegacySeries) -> Result<()> {
        let store = self.store()?;
        let key = format!("legacy:series:{}:status", series.id);
        if store.settings().get(&key).await?.as_deref() == Some(series.status.as_str()) {
            return Ok(());
        }
        if !self.dry_run() {
            store
                .settings()
                .set(&key, &series.status)
                .await
                .map_err(|e| Executor::failed("carrying legacy status", &e))?;
        }
        self.report.entity(entity::SERIES).carried_partially += 1;
        Ok(())
    }

    /// Creates the primary source row from an identity, with legacy health.
    async fn create_series_source(
        &mut self,
        work_id: WorkId,
        identity: &SourceIdentity,
        row: Option<&LegacySeriesSource>,
        series: &LegacySeries,
    ) -> Result<SourceId> {
        let created_at = row.and_then(|r| r.created_at).unwrap_or(self.now);
        let new = NewSource {
            work_id,
            provider: identity.provider.clone(),
            ext_id: identity.ext_id.clone(),
            url: identity.url.clone(),
            title: Some(series.title.clone()),
            author: Some(series.author.clone()),
            description: Some(series.summary.clone()),
            cover_url: series.image_url.clone(),
            kind: Kind::Text,
            publish_status: PublishStatus::Unknown,
            is_primary: row.is_none_or(|r| r.is_primary),
            priority: row.map_or(0, |r| r.priority),
            enabled: row.is_none_or(|r| !r.disabled),
        };
        if self.dry_run() {
            self.report.entity(entity::SERIES_SOURCES).written += 1;
            return Ok(SourceId(0)); // placeholder; a dry run never writes
        }
        let id = self
            .store()?
            .sources()
            .insert(&new, created_at)
            .await
            .map_err(|e| Executor::failed("inserting source", &e))?;
        self.report.entity(entity::SERIES_SOURCES).written += 1;
        match row {
            // When the legacy app last saw a chapter of this serial arrive is
            // when its listing last changed, and what the scheduler measures
            // dormancy from. Without it a carried serial is dormant since its
            // source was created, and one that updated yesterday is polled
            // as if it had been quiet for months.
            Some(row) => {
                let last_change_at = newest_arrival(self.snapshot, series);
                self.apply_source_health(id, row, last_change_at).await?;
            }
            None => self.apply_listed(id).await?,
        }
        Ok(id)
    }

    /// Imports the legacy `series_sources` rows of a series that were not
    /// already handled as the primary.
    async fn import_series_sources(
        &mut self,
        work_id: WorkId,
        primary_identity: &SourceIdentity,
        source_rows: &[LegacySeriesSource],
        fresh: bool,
    ) -> Result<()> {
        let primary_row_id = source_rows
            .iter()
            .find(|row| row.source_url == primary_identity.url)
            .map(|row| row.id);
        for row in source_rows {
            {
                let entity = self.report.entity(entity::SERIES_SOURCES);
                entity.rows_read += 1;
            }
            if Some(row.id) == primary_row_id {
                // Written (or found) as the primary already. On a re-run the
                // row predates this run, so it counts as already present.
                if !fresh {
                    self.report.entity(entity::SERIES_SOURCES).already_present += 1;
                }
                continue;
            }
            let identity =
                self.resolve_source(&row.provider_name, &row.source_url, &row.source_url);
            if identity.unrecognised {
                self.warn(
                    WarningKind::UnrecognisedUrl,
                    entity::SERIES_SOURCES,
                    row.id,
                    "no engine recognises this source URL; carried with the legacy provider name",
                );
            }
            // A second row claiming the primary flag stays an alternate: the
            // new model keeps exactly one primary per work.
            let mut is_primary = row.is_primary;
            if is_primary {
                is_primary = false;
                self.warn(
                    WarningKind::DuplicateSourceUrl,
                    entity::SERIES_SOURCES,
                    row.id,
                    "a second legacy row claimed the primary flag; imported as an alternate",
                );
            }
            let existing = self
                .existing_source(&identity.provider, &identity.ext_id)
                .await?;
            match existing {
                Some(_) => {
                    self.report.entity(entity::SERIES_SOURCES).already_present += 1;
                }
                None if self.dry_run() => {
                    self.report.entity(entity::SERIES_SOURCES).written += 1;
                }
                None => {
                    let new = NewSource {
                        work_id,
                        provider: identity.provider.clone(),
                        ext_id: identity.ext_id.clone(),
                        url: identity.url.clone(),
                        title: None,
                        author: None,
                        description: None,
                        cover_url: String::new(),
                        kind: Kind::Text,
                        publish_status: PublishStatus::Unknown,
                        is_primary,
                        priority: row.priority,
                        enabled: !row.disabled,
                    };
                    let created_at = row.created_at.unwrap_or(self.now);
                    let id = self
                        .store()?
                        .sources()
                        .insert(&new, created_at)
                        .await
                        .map_err(|e| Executor::failed("inserting alternate source", &e))?;
                    self.report.entity(entity::SERIES_SOURCES).written += 1;
                    // An alternate carries no chapters of its own; the
                    // serial's are the primary's.
                    self.apply_source_health(id, row, None).await?;
                }
            }
        }
        Ok(())
    }

    /// Restores the legacy failover health state on a source this run just
    /// created, and marks it as listed. A source that already exists is left
    /// alone: by now its bookkeeping is this instance's own, from polls it
    /// made since. `last_change_at` is when the legacy app last saw this
    /// source's listing change.
    async fn apply_source_health(
        &self,
        id: SourceId,
        row: &LegacySeriesSource,
        last_change_at: Option<Timestamp>,
    ) -> Result<()> {
        if self.dry_run() {
            return Ok(());
        }
        self.store()?
            .sources()
            .apply_import_state(
                id,
                &ImportSourceState {
                    health: if row.consecutive_fails > 0 {
                        SourceHealth::Error
                    } else {
                        SourceHealth::Ok
                    },
                    last_error: row.last_error.clone(),
                    last_ok_at: row.last_ok,
                    last_polled_at: row.last_ok.max(row.last_fail),
                    consecutive_failures: row.consecutive_fails,
                    list_state: Some(wf_store::LIST_STATE_LISTED.to_owned()),
                    last_change_at,
                },
                self.now,
            )
            .await
    }

    /// Marks a source this run just created from an identity alone (no
    /// legacy `series_sources` row) as listed: its chapters are carried the
    /// same way.
    async fn apply_listed(&self, id: SourceId) -> Result<()> {
        if self.dry_run() {
            return Ok(());
        }
        self.store()?
            .sources()
            .set_list_state(id, wf_store::LIST_STATE_LISTED, self.now)
            .await
            .map_err(|e| Executor::failed("marking a carried source as listed", &e))
    }

    /// Imports the series' chapters (batched upsert), their archived content
    /// and inline images, the read flags, and the reading-progress row.
    async fn import_series_chapters(
        &mut self,
        series: &LegacySeries,
        source_id: SourceId,
    ) -> Result<()> {
        let snapshot = self.snapshot;
        let ordered: Vec<LegacyChapter> = snapshot
            .chapters_of(series.id)
            .into_iter()
            .cloned()
            .collect();
        let known = self.known_chapters(source_id).await?;
        let plan = self.plan_chapters(series, &ordered, &known);
        {
            let entity = self.report.entity(entity::CHAPTERS);
            entity.rows_read += ordered.len() as u64;
            entity.already_present += plan.present;
            entity.merged_duplicates += plan.merged;
        }
        let dry = self.dry_run();
        if dry {
            let entity = self.report.entity(entity::CHAPTERS);
            entity.written += plan.batch.len() as u64;
        } else if !plan.batch.is_empty() {
            let inserted = self
                .store()?
                .chapters()
                .upsert_batch(source_id, &plan.batch, self.now)
                .await
                .map_err(|e| Executor::failed("upserting chapter batch", &e))?;
            let entity = self.report.entity(entity::CHAPTERS);
            entity.written += inserted.len() as u64 + plan.reordered;
        }

        // The authoritative key -> row map (includes rows this run inserted).
        let known = if plan.batch.is_empty() || dry {
            known
        } else {
            self.known_chapters(source_id).await?
        };
        for chapter in &ordered {
            if let Some(key) = self.chapter_key_of(&chapter.url)
                && let Some(row) = known.get(&key)
            {
                self.ids.chapters.insert(chapter.id, row.id);
            }
        }

        self.import_series_content(series, &ordered, &known).await?;
        self.import_series_images(&ordered, &known).await?;
        let work_id = self.ids.works.get(&series.id).copied();
        self.import_series_read_state(work_id, &plan, &known)
            .await?;
        self.import_series_waiting(work_id, &plan).await?;
        self.import_series_progress(series, &plan, &known).await
    }

    /// What the owner had not read in a serial they follow is what they are
    /// waiting for: the newest of those chapters (at most [`WAITING_MAX`])
    /// become the work's arrivals, so the first issue after a carry-over
    /// shows what the legacy app showed as unread. A serial the owner never
    /// opened keeps everything as backlog.
    async fn import_series_waiting(
        &mut self,
        work_id: Option<WorkId>,
        plan: &ChapterPlan,
    ) -> Result<()> {
        let Some(work_id) = work_id else {
            return Ok(());
        };
        if self.dry_run() || !plan.all_read.values().any(|read| *read) {
            return Ok(());
        }
        self.store()?
            .chapters()
            .waiting_arrivals(work_id, WAITING_MAX, self.now)
            .await
            .map_err(|e| Executor::failed("setting the waiting chapters", &e))?;
        Ok(())
    }

    /// What one legacy series' chapters become on the target.
    ///
    /// A legacy chapter is one target chapter per engine-derived key. The
    /// legacy app stored the same chapter more than once when a site offered
    /// it under two addresses (a forum post as `posts/N/` and again as
    /// `threads/…#post-N`; a Royal Road chapter by its pretty and its short
    /// link), so rows that name a chapter another row brought are counted as
    /// merged, not lost: the earliest row lends the chapter its address.
    #[allow(clippy::too_many_lines)]
    fn plan_chapters(
        &mut self,
        series: &LegacySeries,
        ordered: &[LegacyChapter],
        known: &HashMap<String, KnownChapter>,
    ) -> ChapterPlan {
        let snapshot = self.snapshot;

        // Reading order over the union of legacy rows and target rows, so
        // merged series and re-runs assign consistent `ord`s: rank in
        // `(published_at, ch_key)` order.
        let mut entries: Vec<(Option<Timestamp>, String)> = known
            .iter()
            .map(|(key, row)| (row.published_at, key.clone()))
            .collect();
        for chapter in ordered {
            if let Some(key) = self.chapter_key_of(&chapter.url) {
                entries.push((chapter.published_at, key));
            }
        }
        entries.sort();
        entries.dedup();
        let ords: HashMap<String, i64> = entries
            .into_iter()
            .enumerate()
            .map(|(i, (_, key))| (key, i64::try_from(i).unwrap_or(i64::MAX)))
            .collect();

        // The legacy reader saved a pixel offset into the chapter (its
        // `scrollTop`), which is not a fraction of anything this import can
        // measure: the number rides along for the new reader to honour once.
        let legacy_scroll_px = snapshot
            .reading_progress
            .iter()
            .find(|p| snapshot.layout.has_reading_progress && p.series_id == series.id)
            .filter(|p| p.scroll_position > 0.0)
            .map(|p| (p.chapter_id, p.scroll_position));

        let mut plan = ChapterPlan::default();
        let mut placed: HashMap<String, Placement> = HashMap::new();
        for chapter in ordered {
            let key = if let Some(key) =
                self.resolve_chapter_key(entity::CHAPTERS, chapter.id, &chapter.url)
            {
                key
            } else {
                self.warn(
                    WarningKind::UnrecognisedUrl,
                    entity::CHAPTERS,
                    chapter.id,
                    "chapter has no URL; keyed by its legacy id",
                );
                format!("legacy:{}", chapter.id)
            };
            plan.rows.entry(key.clone()).or_default().push(chapter.id);
            plan.all_read
                .entry(key.clone())
                .and_modify(|read| *read &= chapter.is_read)
                .or_insert(chapter.is_read);
            let ord = ords.get(&key).copied().unwrap_or(i64::MAX);
            if let Some(placement) = placed.get(&key) {
                plan.merged += 1;
                if let Placement::Batch(index) = placement
                    && plan.batch[*index].word_count.is_none()
                    && chapter.word_count > 0
                {
                    plan.batch[*index].word_count = Some(chapter.word_count);
                }
                continue;
            }
            let mut extras = serde_json::Map::new();
            extras.insert("legacy_id".to_owned(), json!(chapter.id));
            if chapter.premium {
                extras.insert("premium".to_owned(), json!(true));
            }
            if !chapter.preview_html.is_empty() {
                extras.insert("preview_html".to_owned(), json!(chapter.preview_html));
            }
            if let Some((chapter_id, px)) = legacy_scroll_px
                && chapter_id == chapter.id
            {
                extras.insert("legacy_scroll_px".to_owned(), json!(px));
            }
            let row = NewChapter {
                ch_key: key.clone(),
                url: Some(chapter.url.clone()),
                title: Some(chapter.title.clone()),
                ch_number: None,
                volume: None,
                published_at: chapter.published_at,
                word_count: (chapter.word_count > 0).then_some(chapter.word_count),
                page_count: None,
                ord,
                extras: Value::Object(extras),
                first_seen_at: chapter.created_at.unwrap_or(self.now),
                is_backlog: true,
            };
            if known
                .get(&key)
                .is_some_and(|known_row| known_row.ord == ord)
            {
                plan.present += 1;
                placed.insert(key, Placement::Present);
            } else {
                if known.contains_key(&key) {
                    plan.reordered += 1;
                }
                placed.insert(key, Placement::Batch(plan.batch.len()));
                plan.batch.push(row);
            }
        }
        plan
    }

    /// Decodes, sanitises and stores archived chapter bodies. Of several
    /// archived copies of one chapter the first is kept, deterministically.
    #[allow(clippy::too_many_lines)]
    async fn import_series_content(
        &mut self,
        series: &LegacySeries,
        ordered: &[LegacyChapter],
        known: &HashMap<String, KnownChapter>,
    ) -> Result<()> {
        let snapshot = self.snapshot;
        let ids: HashSet<i64> = ordered.iter().map(|c| c.id).collect();
        let bodies: HashMap<i64, &LegacyChapterBody> = snapshot
            .chapter_bodies
            .iter()
            .filter(|b| ids.contains(&b.chapter_id))
            .map(|b| (b.chapter_id, b))
            .collect();
        let mut kept = HashSet::new();
        for chapter in ordered {
            let Some(body) = bodies.get(&chapter.id) else {
                continue;
            };
            {
                let entity = self.report.entity(entity::CHAPTER_CONTENT);
                entity.rows_read += 1;
            }
            let Some(key) = self.chapter_key_of(&chapter.url) else {
                self.report
                    .entity(entity::CHAPTER_CONTENT)
                    .unmapped_row(chapter.id, "chapter has no URL to key its content");
                continue;
            };
            if !kept.insert(key.clone()) {
                // A second archived copy of a chapter another row brought.
                self.report
                    .entity(entity::CHAPTER_CONTENT)
                    .merged_duplicates += 1;
                continue;
            }
            let base_url = Url::parse(&chapter.url)
                .or_else(|_| Url::parse(&series.source_url))
                .map_err(|e| Error::InvalidInput(format!("chapter URL: {e}")))?;
            let html = self.decode_body(body, chapter.id);
            let cleaned = clean_chapter_html(&html, &base_url);
            let bytes = cleaned.html.into_bytes();
            if self.dry_run() {
                // What the stored body would be keyed, without storing it.
                let present = known.get(&key).is_some_and(|row| {
                    BlobStore::key_of(BlobKind::Text, &bytes).ok().as_deref()
                        == row.content_key.as_deref()
                });
                let entity = self.report.entity(entity::CHAPTER_CONTENT);
                if present {
                    entity.already_present += 1;
                } else {
                    entity.written += 1;
                }
                continue;
            }
            let Some(row) = known.get(&key) else {
                self.report.entity(entity::CHAPTER_CONTENT).unmapped_row(
                    chapter.id,
                    "its chapter row did not import, so the content cannot attach",
                );
                continue;
            };
            // The stored word count wins when the legacy archiver measured
            // one (on this row or a merged twin); otherwise the sanitiser's
            // count is exact for this body.
            let word_count = row
                .word_count
                .filter(|count| *count > 0)
                .unwrap_or(i64::from(cleaned.word_count));
            let blobs = self
                .ctx
                .blobs
                .ok_or_else(|| Error::Other("storing content needs the blob store".to_owned()))?;
            let reference = blobs
                .put_async(
                    BlobKind::Text,
                    "text/html",
                    bytes,
                    BlobMeta::from([
                        ("legacy_series_id", series.id.to_string()),
                        ("legacy_chapter_id", chapter.id.to_string()),
                    ]),
                )
                .await
                .map_err(|e| Executor::failed("storing chapter content", &e))?;
            if row.content_key.as_deref() == Some(reference.key.as_str()) {
                self.report.entity(entity::CHAPTER_CONTENT).already_present += 1;
                continue;
            }
            self.store()?
                .chapters()
                .set_content(
                    row.id,
                    &reference.key,
                    &reference.hash,
                    Some(word_count),
                    self.now,
                )
                .await
                .map_err(|e| Executor::failed("attaching chapter content", &e))?;
            self.report.entity(entity::CHAPTER_CONTENT).written += 1;
        }
        Ok(())
    }

    /// Decompresses a legacy body (`content_compressed`), warning and falling
    /// back to lossy raw decoding when the gzip stream is corrupt.
    fn decode_body(&mut self, body: &LegacyChapterBody, chapter_id: i64) -> String {
        if !body.compressed {
            return String::from_utf8_lossy(&body.bytes).into_owned();
        }
        let mut decoder = flate2::read::GzDecoder::new(body.bytes.as_slice());
        let mut out = Vec::with_capacity(body.bytes.len() * 4);
        match std::io::Read::read_to_end(&mut decoder, &mut out) {
            Ok(_) if !out.is_empty() => String::from_utf8_lossy(&out).into_owned(),
            _ => {
                self.warn(
                    WarningKind::DecompressFailed,
                    entity::CHAPTER_CONTENT,
                    chapter_id,
                    "gzipped chapter content failed to decompress; \
                     the raw bytes were carried with lossy decoding",
                );
                wf_content::text::decode_legacy_body(&body.bytes, false)
            }
        }
    }

    /// Stores legacy `chapter_images` into the blob store and the pages
    /// catalogue. Images of one target chapter are indexed by URL sort order,
    /// so merged series and re-runs assign the same indexes.
    #[allow(clippy::too_many_lines)]
    async fn import_series_images(
        &mut self,
        ordered: &[LegacyChapter],
        known: &HashMap<String, KnownChapter>,
    ) -> Result<()> {
        let snapshot = self.snapshot;
        // Group the legacy rows by their target chapter first.
        let mut grouped: Vec<(ChapterId, Vec<LegacyChapterImage>)> = Vec::new();
        for chapter in ordered {
            let Some(key) = self.chapter_key_of(&chapter.url) else {
                continue;
            };
            let Some(row) = known.get(&key) else {
                continue;
            };
            let mine: Vec<LegacyChapterImage> = snapshot
                .chapter_images
                .iter()
                .filter(|img| img.chapter_id == chapter.id)
                .cloned()
                .collect();
            if mine.is_empty() {
                continue;
            }
            match grouped.iter_mut().find(|(id, _)| *id == row.id) {
                Some((_, rows)) => rows.extend(mine),
                None => grouped.push((row.id, mine)),
            }
        }
        for (chapter_id, mut rows) in grouped {
            rows.sort_by(|a, b| a.url.cmp(&b.url));
            let before = rows.len();
            let mut seen = HashSet::new();
            rows.retain(|row| seen.insert(row.url.clone()));
            let entity = self.report.entity(entity::CHAPTER_IMAGES);
            entity.rows_read += rows.len() as u64;
            entity.merged_duplicates += (before - rows.len()) as u64;
            // Reading the target is what makes a dry run's counts true.
            let existing = self.store()?.pages().list(chapter_id).await?;
            for (index, image) in rows.iter().enumerate() {
                let page_index = i64::try_from(index).unwrap_or(i64::MAX);
                let blob_key = if let Ok(url) = Url::parse(&image.url) {
                    image_key(&url)
                } else {
                    // Deterministic fallback for a URL that will not parse
                    // (the sanitiser could never have referenced it anyway).
                    let hash = BlobStore::hash_bytes(image.url.as_bytes());
                    hash[..32].to_owned()
                };
                let content_type = if image.content_type.is_empty() {
                    sniff_content_type(&image.data)
                        .unwrap_or("application/octet-stream")
                        .to_owned()
                } else {
                    image.content_type.clone()
                };
                if existing.iter().any(|p| {
                    p.page_index == page_index && p.blob_key.as_deref() == Some(blob_key.as_str())
                }) {
                    self.report.entity(entity::CHAPTER_IMAGES).already_present += 1;
                    continue;
                }
                if self.dry_run() {
                    self.report.entity(entity::CHAPTER_IMAGES).written += 1;
                    continue;
                }
                let Some(blobs) = self.ctx.blobs else {
                    continue;
                };
                blobs
                    .put_keyed_async(
                        &blob_key,
                        BlobKind::Image,
                        &content_type,
                        image.data.clone(),
                        BlobMeta::from([("url", image.url.clone())]),
                    )
                    .await
                    .map_err(|e| Executor::failed("storing chapter image", &e))?;
                self.store()?
                    .pages()
                    .upsert(&NewPage {
                        chapter_id,
                        page_index,
                        url: image.url.clone(),
                        src: json!({"legacy_id": image.id}),
                        blob_key: Some(blob_key),
                        width: None,
                        height: None,
                        content_type: content_type.clone(),
                        state: PageState::Ready,
                        fetched_at: None,
                    })
                    .await
                    .map_err(|e| Executor::failed("upserting chapter image row", &e))?;
                self.report.entity(entity::CHAPTER_IMAGES).written += 1;
            }
        }
        Ok(())
    }

    /// Marks the legacy-read chapters read (`progress 1`, origin `legacy`)
    /// in one call per series. A chapter the legacy app held under several
    /// rows is read only when every one of them was: a row left unread is
    /// the one the owner still has queued. Chapters already read on the
    /// target are left untouched and nothing else is marked read.
    ///
    /// Marking stamps the work as read *now*, and now is not when the owner
    /// read anything: the legacy schema kept bare flags. The date is cleared
    /// again here, and only a legacy progress row (which does date their
    /// reading) puts one back.
    async fn import_series_read_state(
        &mut self,
        work_id: Option<WorkId>,
        plan: &ChapterPlan,
        known: &HashMap<String, KnownChapter>,
    ) -> Result<()> {
        let mut to_mark: Vec<ChapterId> = Vec::new();
        for (key, all_read) in &plan.all_read {
            if !all_read {
                continue;
            }
            if let Some(row) = known.get(key)
                && row.read_at.is_none()
            {
                to_mark.push(row.id);
            }
        }
        if to_mark.is_empty() || self.dry_run() {
            return Ok(());
        }
        self.store()?
            .progress()
            .set_progress(
                &to_mark,
                1.0,
                Some(self.now),
                ProgressOrigin::Legacy,
                self.now,
            )
            .await
            .map_err(|e| Executor::failed("marking read state", &e))?;
        if let Some(work_id) = work_id {
            self.store()?
                .library()
                .set_last_read_at(work_id, None, self.now)
                .await
                .map_err(|e| Executor::failed("clearing the read date", &e))?;
        }
        Ok(())
    }

    /// Applies the legacy reading-progress row (one per series): it names the
    /// chapter the owner was in, which becomes the work's continue-reading
    /// pointer, and — for a chapter they had read — when they read it.
    ///
    /// The legacy `scroll_position` is a pixel offset, not a fraction of the
    /// chapter, so it sets no progress here: the fraction stays `0` and the
    /// offset travels in the chapter's extras as `legacy_scroll_px` (see
    /// [`Executor::plan_chapters`]).
    async fn import_series_progress(
        &mut self,
        series: &LegacySeries,
        plan: &ChapterPlan,
        known: &HashMap<String, KnownChapter>,
    ) -> Result<()> {
        if !self.snapshot.layout.has_reading_progress {
            return Ok(());
        }
        let Some(progress) = self
            .snapshot
            .reading_progress
            .iter()
            .find(|p| p.series_id == series.id)
            .cloned()
        else {
            return Ok(());
        };
        {
            let entity = self.report.entity(entity::READING_PROGRESS);
            entity.rows_read += 1;
        }
        let key = plan
            .rows
            .iter()
            .find(|(_, rows)| rows.contains(&progress.chapter_id))
            .map(|(key, _)| key);
        let Some(key) = key else {
            self.report.entity(entity::READING_PROGRESS).unmapped_row(
                progress.chapter_id,
                "reading progress references a chapter this series does not hold",
            );
            return Ok(());
        };
        let at = progress.updated_at.unwrap_or(self.now);
        // A chapter the owner had finished carries the legacy timestamp as
        // the time it was read (the legacy schema kept no other).
        let read_at = plan
            .all_read
            .get(key)
            .copied()
            .unwrap_or(false)
            .then_some(at);
        if let Some(row) = known.get(key)
            && row.progress_origin == Some(ProgressOrigin::Legacy)
            && row.progress_at == Some(at)
        {
            self.report.entity(entity::READING_PROGRESS).already_present += 1;
            return Ok(());
        }
        if self.dry_run() {
            self.report.entity(entity::READING_PROGRESS).written += 1;
            return Ok(());
        }
        let Some(row) = known.get(key) else {
            self.report.entity(entity::READING_PROGRESS).unmapped_row(
                progress.chapter_id,
                "reading progress references a chapter that did not import",
            );
            return Ok(());
        };
        self.store()?
            .progress()
            .set_progress(&[row.id], 0.0, read_at, ProgressOrigin::Legacy, at)
            .await
            .map_err(|e| Executor::failed("applying reading progress", &e))?;
        self.report.entity(entity::READING_PROGRESS).written += 1;
        Ok(())
    }
}

/// What one legacy series' chapters become on the target.
#[derive(Debug, Default)]
struct ChapterPlan {
    /// The rows to insert, plus known rows whose position moved: one per
    /// distinct chapter key.
    batch: Vec<NewChapter>,
    /// Legacy chapters already on the target at their final position.
    present: u64,
    /// Known chapters whose position moved and only need re-ordering.
    reordered: u64,
    /// Legacy rows that named a chapter another row had brought.
    merged: u64,
    /// Per chapter key: whether every legacy row carrying it is read.
    all_read: HashMap<String, bool>,
    /// Per chapter key: the legacy chapter ids carrying it, in reading order.
    rows: HashMap<String, Vec<i64>>,
}

/// Where a chapter key's row lives in a [`ChapterPlan`].
#[derive(Debug, Clone, Copy)]
enum Placement {
    /// In the batch, at this index.
    Batch(usize),
    /// Already on the target at its final position.
    Present,
}

// ---------------------------------------------------------------------------
// comics
// ---------------------------------------------------------------------------

impl Executor<'_> {
    async fn import_comics(&mut self) -> Result<()> {
        let started = Instant::now();
        for index in 0..self.snapshot.comic_series.len() {
            let series = self.snapshot.comic_series[index].clone();
            self.import_one_comic(&series).await.map_err(|e| {
                Executor::failed(
                    &format!("importing legacy comic {} ({})", series.id, series.title),
                    &e,
                )
            })?;
        }
        self.report.time("import_comics", started.elapsed());
        Ok(())
    }

    /// Imports one legacy `comic_series` with chapters, pages and progress.
    #[allow(clippy::too_many_lines)]
    async fn import_one_comic(&mut self, series: &crate::legacy::LegacyComicSeries) -> Result<()> {
        {
            let entity = self.report.entity(entity::COMIC_SERIES);
            entity.rows_read += 1;
        }

        // Comics have one source per series. Identity: the engine's parse of
        // the source URL when one recognises it, else the legacy provider and
        // the site's own chapter/series id.
        let identity = match Url::parse(&series.source_url) {
            Ok(parsed) => match self.ctx.registry.by_url(&parsed) {
                Some((engine, src)) => SourceIdentity {
                    provider: engine.descriptor().provider.as_str().to_owned(),
                    ext_id: src.ext_id,
                    url: series.source_url.clone(),
                    unrecognised: false,
                },
                None => SourceIdentity {
                    provider: series.provider_name.clone(),
                    ext_id: series.source_id.clone(),
                    url: series.source_url.clone(),
                    unrecognised: true,
                },
            },
            Err(_) => SourceIdentity {
                provider: series.provider_name.clone(),
                ext_id: series.source_id.clone(),
                url: series.source_url.clone(),
                unrecognised: !series.source_url.trim().is_empty(),
            },
        };
        if identity.unrecognised {
            self.warn(
                WarningKind::UnrecognisedUrl,
                entity::COMIC_SERIES,
                series.id,
                "no engine recognises the comic source URL; carried with the legacy provider and id",
            );
        }
        if self.claim_series_url(&identity.url, series.id) {
            self.warn(
                WarningKind::DuplicateSourceUrl,
                entity::COMIC_SERIES,
                series.id,
                "this source URL was already claimed by another legacy comic",
            );
        }

        let existing = self
            .existing_source(&identity.provider, &identity.ext_id)
            .await?;
        let (work_id, source_id) = if let Some(source) = existing {
            {
                let entity = self.report.entity(entity::COMIC_SERIES);
                entity.already_present += 1;
            }
            let work_id = WorkId(
                self.store()?
                    .sources()
                    .work_of(source.id)
                    .await
                    .map_err(|e| Executor::failed("resolving comic source work", &e))?,
            );
            (work_id, source.id)
        } else {
            let work_id = self.create_comic_work(series).await?;
            let created_at = series.created_at.unwrap_or(self.now);
            let new = NewSource {
                work_id,
                provider: identity.provider.clone(),
                ext_id: identity.ext_id.clone(),
                url: if series.source_url.is_empty() {
                    format!("legacy-comic:{}", series.id)
                } else {
                    series.source_url.clone()
                },
                title: Some(series.title.clone()),
                author: Some(series.author.clone()),
                description: Some(series.description.clone()),
                cover_url: series.cover_url.clone(),
                kind: Kind::Comic,
                publish_status: PublishStatus::Unknown,
                is_primary: true,
                priority: 0,
                enabled: true,
            };
            if self.dry_run() {
                self.report.entity(entity::COMIC_SERIES).written += 1;
                (work_id, SourceId(0)) // placeholder; a dry run never writes
            } else {
                let source_id = self
                    .store()?
                    .sources()
                    .insert(&new, created_at)
                    .await
                    .map_err(|e| Executor::failed("inserting comic source", &e))?;
                self.apply_listed(source_id).await?;
                self.report.entity(entity::COMIC_SERIES).written += 1;
                (work_id, source_id)
            }
        };
        self.ids.comic_works.insert(series.id, work_id);
        self.ids.comic_sources.insert(series.id, source_id);
        self.apply_comic_library(series, work_id).await?;
        self.carry_comic_meta(series).await?;
        self.import_comic_chapters(series, source_id).await
    }

    /// Creates the comic work row.
    async fn create_comic_work(
        &mut self,
        series: &crate::legacy::LegacyComicSeries,
    ) -> Result<WorkId> {
        let created_at = series.created_at.unwrap_or(self.now);
        let mut new = NewWork::comic(series.title.clone());
        new.author = series.author.clone();
        new.description = series.description.clone();
        new.publish_status = PublishStatus::Unknown;
        new.legacy_kind = Some(crate::legacy::LEGACY_KIND_COMIC_SERIES.to_owned());
        new.legacy_id = Some(series.id);
        if self.dry_run() {
            return Ok(WorkId(0)); // placeholder; a dry run never writes
        }
        self.store()?
            .works()
            .insert(&new, created_at)
            .await
            .map_err(|e| Executor::failed("inserting comic work", &e))
    }

    /// Comic library state (no archive flag existed on comics).
    async fn apply_comic_library(
        &mut self,
        series: &crate::legacy::LegacyComicSeries,
        work_id: WorkId,
    ) -> Result<()> {
        let store = self.store()?;
        if store.library().get(work_id).await?.is_some() {
            return Ok(());
        }
        let created_at = series.created_at.unwrap_or(self.now);
        let status = LibraryStatus::parse_legacy(&series.status);
        if self.dry_run() {
            return Ok(());
        }
        store
            .library()
            .track(work_id, status, created_at)
            .await
            .map_err(|e| Executor::failed("tracking comic work", &e))?;
        // Exact comparison is intentional: -1 is the legacy "unrated" sentinel.
        #[allow(clippy::float_cmp)]
        if series.rating != -1.0 {
            store
                .library()
                .set_rating(work_id, series.rating, created_at)
                .await
                .map_err(|e| Executor::failed("setting comic rating", &e))?;
        }
        Ok(())
    }

    /// Carries the comic columns with no new-model slot (artist, genres,
    /// verbatim status) under a `legacy:` settings key as JSON.
    async fn carry_comic_meta(&mut self, series: &crate::legacy::LegacyComicSeries) -> Result<()> {
        let store = self.store()?;
        let key = format!("legacy:comic_series:{}", series.id);
        let value = json!({
            "status": series.status,
            "artist": series.artist,
            "genres": series.genres,
        })
        .to_string();
        if store.settings().get(&key).await?.as_deref() == Some(value.as_str()) {
            return Ok(());
        }
        if !self.dry_run() {
            store
                .settings()
                .set(&key, &value)
                .await
                .map_err(|e| Executor::failed("carrying legacy comic meta", &e))?;
        }
        self.report.entity(entity::COMIC_SERIES).carried_partially += 1;
        Ok(())
    }

    /// The chapter key used while importing this comic chapter: the engine's
    /// key of the chapter URL, else the site's own chapter id.
    fn comic_key_of(&self, chapter: &LegacyComicChapter) -> String {
        self.chapter_key_of(&chapter.source_url)
            .unwrap_or_else(|| chapter.source_id.clone())
    }

    /// Imports one comic's chapters, their pages, read flags and progress.
    #[allow(clippy::too_many_lines)]
    async fn import_comic_chapters(
        &mut self,
        series: &crate::legacy::LegacyComicSeries,
        source_id: SourceId,
    ) -> Result<()> {
        let ordered: Vec<LegacyComicChapter> = self
            .snapshot
            .comic_chapters_of(series.id)
            .into_iter()
            .cloned()
            .collect();
        let known = self.known_chapters(source_id).await?;

        // Reading order over the union of legacy rows and target rows:
        // rank in `(published_at, ch_key)` order.
        let mut entries: Vec<(Option<Timestamp>, String)> = known
            .iter()
            .map(|(key, row)| (row.published_at, key.clone()))
            .collect();
        for chapter in &ordered {
            entries.push((chapter.published_at, self.comic_key_of(chapter)));
        }
        entries.sort();
        entries.dedup();
        let ords: HashMap<String, i64> = entries
            .into_iter()
            .enumerate()
            .map(|(i, (_, key))| (key, i64::try_from(i).unwrap_or(i64::MAX)))
            .collect();

        let mut batch: Vec<NewChapter> = Vec::with_capacity(ordered.len());
        let mut present = 0_u64;
        for chapter in &ordered {
            // Identity: the engine's key of the chapter URL when it parses;
            // otherwise the site's own chapter id (legacy `source_id`).
            let engine_key = self.chapter_key_of(&chapter.source_url);
            if let Some(engine_key) = &engine_key
                && !chapter.source_id.is_empty()
                && engine_key != &chapter.source_id
            {
                self.warn(
                    WarningKind::IdentityMismatch,
                    entity::COMIC_CHAPTERS,
                    chapter.id,
                    "engine-derived key differs from the legacy chapter id; \
                     the engine key wins so polling agrees",
                );
            }
            let key = engine_key.unwrap_or_else(|| chapter.source_id.clone());
            let ord = ords.get(&key).copied().unwrap_or(i64::MAX);
            let mut extras = serde_json::Map::new();
            extras.insert("legacy_id".to_owned(), json!(chapter.id));
            if chapter.downloaded {
                extras.insert("downloaded".to_owned(), json!(true));
            }
            if let Some(row) = known.get(&key)
                && row.ord == ord
            {
                present += 1;
                continue;
            }
            batch.push(NewChapter {
                ch_key: key,
                url: (!chapter.source_url.is_empty()).then(|| chapter.source_url.clone()),
                title: Some(chapter.title.clone()),
                ch_number: chapter.chapter_num.trim().parse::<f64>().ok(),
                volume: (!chapter.volume_num.is_empty()).then(|| chapter.volume_num.clone()),
                published_at: chapter.published_at,
                word_count: None,
                page_count: (chapter.pages > 0).then_some(chapter.pages),
                ord,
                extras: Value::Object(extras),
                first_seen_at: chapter.created_at.unwrap_or(self.now),
                is_backlog: true,
            });
        }
        let dry = self.dry_run();
        {
            let entity = self.report.entity(entity::COMIC_CHAPTERS);
            entity.rows_read += ordered.len() as u64;
            entity.already_present += present;
            if dry {
                entity.written += batch.len() as u64;
            }
        }
        if !batch.is_empty() && !dry {
            let inserted = self
                .store()?
                .chapters()
                .upsert_batch(source_id, &batch, self.now)
                .await
                .map_err(|e| Executor::failed("upserting comic chapter batch", &e))?;
            self.report.entity(entity::COMIC_CHAPTERS).written += inserted.len() as u64;
        }
        let known = if batch.is_empty() || self.dry_run() {
            known
        } else {
            self.known_chapters(source_id).await?
        };
        for chapter in &ordered {
            let key = self.comic_key_of(chapter);
            if let Some(row) = known.get(&key) {
                self.ids.comic_chapters.insert(chapter.id, row.id);
            }
        }

        self.import_comic_pages(&ordered, &known).await?;
        self.import_comic_read_state(&ordered, &known).await?;
        self.import_comic_progress(series, &known).await
    }

    /// Stores comic pages: inline bytes, else a file from the legacy blob
    /// store root, else a metadata-only row (reported as a warning).
    #[allow(clippy::too_many_lines)]
    async fn import_comic_pages(
        &mut self,
        ordered: &[LegacyComicChapter],
        known: &HashMap<String, KnownChapter>,
    ) -> Result<()> {
        // Group the legacy rows by their target chapter first.
        let mut grouped: Vec<(ChapterId, Vec<LegacyComicPage>)> = Vec::new();
        for chapter in ordered {
            let Some(row) = known.get(&self.comic_key_of(chapter)) else {
                continue;
            };
            let mine: Vec<LegacyComicPage> = self
                .snapshot
                .comic_pages
                .iter()
                .filter(|p| p.chapter_id == chapter.id)
                .cloned()
                .collect();
            if mine.is_empty() {
                continue;
            }
            match grouped.iter_mut().find(|(id, _)| *id == row.id) {
                Some((_, rows)) => rows.extend(mine),
                None => grouped.push((row.id, mine)),
            }
        }
        for (chapter_id, mut rows) in grouped {
            rows.sort_by_key(|p| p.page_index);
            let mut seen = HashSet::new();
            rows.retain(|p| seen.insert(p.page_index));
            // Reading the target is what makes a dry run's counts true.
            let existing = self.store()?.pages().list(chapter_id).await?;
            for page in &rows {
                {
                    let entity = self.report.entity(entity::COMIC_PAGES);
                    entity.rows_read += 1;
                }
                let resolved = self.resolve_page_bytes(page);
                if let PageBytes::None = resolved.bytes {
                    self.warn(
                        WarningKind::MissingBytes,
                        entity::COMIC_PAGES,
                        page.id,
                        "page has no inline bytes and no file in the legacy blob store",
                    );
                }
                let same = match existing.iter().find(|p| p.page_index == page.page_index) {
                    Some(existing_row) => {
                        resolved.bytes.is_some()
                            && existing_row.blob_key.as_deref() == Some(resolved.blob_key.as_str())
                            && existing_row.state == PageState::Ready
                    }
                    None => false,
                };
                if same {
                    self.report.entity(entity::COMIC_PAGES).already_present += 1;
                    continue;
                }
                if self.dry_run() {
                    self.report.entity(entity::COMIC_PAGES).written += 1;
                    continue;
                }
                let (blob_key, content_type, width, height, state) = match resolved.bytes {
                    PageBytes::None => (
                        None,
                        page.content_type.clone(),
                        (page.width > 0).then_some(page.width),
                        (page.height > 0).then_some(page.height),
                        PageState::Pending,
                    ),
                    PageBytes::Some(bytes) => {
                        let content_type = if page.content_type.is_empty() {
                            sniff_content_type(&bytes)
                                .unwrap_or("application/octet-stream")
                                .to_owned()
                        } else {
                            page.content_type.clone()
                        };
                        let dims = image_dimensions(&bytes);
                        let width = if page.width > 0 {
                            Some(page.width)
                        } else {
                            dims.map(|(w, _)| i64::from(w))
                        };
                        let height = if page.height > 0 {
                            Some(page.height)
                        } else {
                            dims.map(|(_, h)| i64::from(h))
                        };
                        let Some(blobs) = self.ctx.blobs else {
                            continue;
                        };
                        let reference = blobs
                            .put_keyed_async(
                                &resolved.blob_key,
                                BlobKind::Page,
                                &content_type,
                                bytes,
                                BlobMeta::from([("url", page.image_url.clone())]),
                            )
                            .await
                            .map_err(|e| Executor::failed("storing comic page", &e))?;
                        (
                            Some(reference.key),
                            content_type,
                            width,
                            height,
                            PageState::Ready,
                        )
                    }
                };
                self.store()?
                    .pages()
                    .upsert(&NewPage {
                        chapter_id,
                        page_index: page.page_index,
                        url: page.image_url.clone(),
                        src: json!({"legacy_id": page.id}),
                        blob_key,
                        width,
                        height,
                        content_type,
                        state,
                        fetched_at: None,
                    })
                    .await
                    .map_err(|e| Executor::failed("upserting comic page row", &e))?;
                self.report.entity(entity::COMIC_PAGES).written += 1;
            }
        }
        Ok(())
    }

    /// Resolves a page's bytes: inline data first, then the legacy blob store
    /// file (`{root}/comic-page/{chapter}/page-%06d`). The key is URL-derived
    /// when the URL parses (one URL is one key forever), otherwise a stable
    /// hash of the raw string.
    fn resolve_page_bytes(&self, page: &LegacyComicPage) -> ResolvedPage {
        let blob_key = if let Ok(url) = Url::parse(&page.image_url) {
            image_key(&url)
        } else {
            let hash = BlobStore::hash_bytes(page.image_url.as_bytes());
            hash[..32].to_owned()
        };
        if let Some(bytes) = &page.data {
            return ResolvedPage {
                blob_key,
                bytes: PageBytes::Some(bytes.clone()),
            };
        }
        if let Some(root) = &self.ctx.options.legacy_blob_root {
            let path = root
                .join("comic-page")
                .join(page.chapter_id.to_string())
                .join(format!("page-{:06}", page.page_index));
            if let Ok(bytes) = std::fs::read(&path) {
                return ResolvedPage {
                    blob_key,
                    bytes: PageBytes::Some(bytes),
                };
            }
        }
        ResolvedPage {
            blob_key,
            bytes: PageBytes::None,
        }
    }

    /// Marks legacy-read comic chapters read.
    async fn import_comic_read_state(
        &mut self,
        ordered: &[LegacyComicChapter],
        known: &HashMap<String, KnownChapter>,
    ) -> Result<()> {
        let mut to_mark: Vec<ChapterId> = Vec::new();
        for chapter in ordered {
            if !chapter.is_read {
                continue;
            }
            let key = self.comic_key_of(chapter);
            if let Some(row) = known.get(&key)
                && row.read_at.is_none()
            {
                to_mark.push(row.id);
            }
        }
        if to_mark.is_empty() || self.dry_run() {
            return Ok(());
        }
        self.store()?
            .progress()
            .set_progress(
                &to_mark,
                1.0,
                Some(self.now),
                ProgressOrigin::Legacy,
                self.now,
            )
            .await
            .map_err(|e| Executor::failed("marking comic read state", &e))
    }

    /// Applies the legacy comic reading progress: page index over page count
    /// as the progress fraction, never implicitly marking read.
    async fn import_comic_progress(
        &mut self,
        series: &crate::legacy::LegacyComicSeries,
        known: &HashMap<String, KnownChapter>,
    ) -> Result<()> {
        if !self.snapshot.layout.has_comics {
            return Ok(());
        }
        let Some(progress) = self
            .snapshot
            .comic_progress
            .iter()
            .find(|p| p.series_id == series.id)
            .cloned()
        else {
            return Ok(());
        };
        {
            let entity = self.report.entity(entity::COMIC_READING_PROGRESS);
            entity.rows_read += 1;
        }
        let chapter = self
            .snapshot
            .comic_chapters
            .iter()
            .find(|c| c.id == progress.chapter_id)
            .cloned();
        let chapter_id = if let Some(row) = chapter
            .as_ref()
            .and_then(|c| known.get(&self.comic_key_of(c)))
        {
            row.id
        } else {
            let entity = self.report.entity(entity::COMIC_READING_PROGRESS);
            entity.unmapped_row(
                progress.chapter_id,
                "comic progress references a chapter that did not import",
            );
            return Ok(());
        };
        let page_count = chapter
            .as_ref()
            .map(|c| c.pages)
            .filter(|n| *n > 0)
            .unwrap_or(1);
        // Page counts are small; the i32 narrowing is exact.
        let page_index = f64::from(i32::try_from(progress.page_index).unwrap_or(i32::MAX));
        let count = f64::from(i32::try_from(page_count).unwrap_or(i32::MAX).max(1));
        let fraction = (page_index / count).clamp(0.0, MAX_IMPORTED_PROGRESS);
        let at = progress.updated_at.unwrap_or(self.now);
        if let Some(row) = known.values().find(|row| row.id == chapter_id)
            && row.progress_origin == Some(ProgressOrigin::Legacy)
            && row.progress_at == Some(at)
            && (row.progress - fraction).abs() < 1e-9
        {
            self.report
                .entity(entity::COMIC_READING_PROGRESS)
                .already_present += 1;
            return Ok(());
        }
        if self.dry_run() {
            self.report.entity(entity::COMIC_READING_PROGRESS).written += 1;
            return Ok(());
        }
        self.store()?
            .progress()
            .set_progress(&[chapter_id], fraction, None, ProgressOrigin::Legacy, at)
            .await
            .map_err(|e| Executor::failed("applying comic reading progress", &e))?;
        self.report.entity(entity::COMIC_READING_PROGRESS).written += 1;
        Ok(())
    }
}

/// A page's byte source.
enum PageBytes {
    /// Bytes found (inline or in the legacy blob store).
    Some(Vec<u8>),
    /// Nowhere: the page stays metadata-only.
    None,
}

impl PageBytes {
    fn is_some(&self) -> bool {
        matches!(self, Self::Some(_))
    }
}

/// A page with its resolved bytes and blob key.
struct ResolvedPage {
    blob_key: String,
    bytes: PageBytes,
}
