//! Post-import verification: re-reads the legacy database and reconciles it
//! against the target store, reporting every mismatch.
//!
//! Checks, per the carry-over checklist:
//! - per-entity counts (works, chapters, users, tokens, settings, provider
//!   configs, comic chapters, comic pages);
//! - every (work, chapter) pair, for text and comics. Text chapters are
//!   matched by the key the engine derives from their URL, so legacy rows
//!   that named one chapter under two addresses (as the legacy app stored
//!   forum posts and Royal Road chapters) are checked against the one
//!   target chapter they became, and the target's address must be one of
//!   theirs;
//! - every read flag — a chapter stored under several rows is read only
//!   when every row was;
//! - per-work unread, read and chapter counters (the maintained library
//!   counters, against distinct chapters);
//! - every reading-progress record: which chapter the owner was in, and the
//!   legacy pixel offset carried in that chapter's extras;
//! - every token (found by its verbatim hash; label, device id, expiry);
//! - every setting (mapped key, equal value);
//! - every user (username present, hash identical — never printed);
//! - content and page blobs exist where the legacy rows had bytes.
//!
//! Never prints secret material: hash and cookie mismatches are reported as
//! "differs", without the value.

use std::collections::{BTreeMap, HashMap, HashSet};

use wf_content::blob::BlobStore;
use wf_core::Result;
use wf_core::ids::WorkId;
use wf_engine::Registry;
use wf_store::Chapter;
use wf_store::{KeyVal, LibraryQuery, LibrarySort, ProgressOrigin, Store};

use crate::exec::{derived_key, entity};
use crate::legacy::{
    LEGACY_KIND_COMIC_SERIES, LEGACY_KIND_SERIES, LegacyChapterImage, LegacyComicChapter, LegacyDb,
    LegacySnapshot,
};
use crate::options::Options;

/// The works index key: legacy kind plus legacy id (the numeric ids of
/// `series` and `comic_series` can collide).
type LegacyKey = (&'static str, i64);

/// How close two imported progress fractions must be to count as equal.
const PROGRESS_EPSILON: f64 = 1e-9;

/// The extras key the import carries a legacy reader's pixel offset under.
const LEGACY_SCROLL_PX: &str = "legacy_scroll_px";

/// `f64::From<i64>` does not exist; casts keep the fractions exact for the
/// magnitudes involved (page counts are small).
fn page_index_f64(v: i64) -> f64 {
    f64::from(i32::try_from(v).unwrap_or(i32::MAX))
}

fn page_count_f64(v: i64) -> f64 {
    f64::from(i32::try_from(v).unwrap_or(i32::MAX).max(1))
}

/// The library-list page size used to enumerate works.
const PAGE: i64 = 500;

/// One reconciliation failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mismatch {
    /// The legacy table the row came from.
    pub entity: String,
    /// The legacy row id (when the row has one).
    pub legacy_id: i64,
    /// What disagrees, without secret values.
    pub detail: String,
}

/// The outcome of a verification run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Verification {
    /// Every disagreement found, in check order.
    pub mismatches: Vec<Mismatch>,
    /// How many comparisons were made per check (proves the checks ran).
    pub compared: BTreeMap<String, u64>,
}

impl Verification {
    fn bump(&mut self, check: &str) {
        *self.compared.entry(check.to_owned()).or_insert(0) += 1;
    }

    fn fail(&mut self, entity: &str, legacy_id: i64, detail: impl Into<String>) {
        self.mismatches.push(Mismatch {
            entity: entity.to_owned(),
            legacy_id,
            detail: detail.into(),
        });
    }

    /// `true` when everything compared agreed.
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.mismatches.is_empty()
    }
}

/// Re-reads the legacy database and reconciles it against the target store.
///
/// `blobs` is optional; when given, page and content blobs are additionally
/// checked for existence on disk. `options` must carry the same
/// `legacy_blob_root` the import ran with, so file-backed pages resolve the
/// same way, and `registry` the engines the import ran with (chapters are
/// matched by key).
pub async fn verify(
    store: &Store,
    blobs: Option<&BlobStore>,
    legacy: &LegacyDb,
    options: &Options,
    registry: &Registry,
) -> Result<Verification> {
    let snapshot = crate::legacy::read_snapshot(legacy).await?;
    let mut verification = Verification::default();

    verify_users(store, &snapshot, &mut verification).await?;
    verify_tokens(store, &snapshot, &mut verification).await?;
    verify_provider_configs(store, &snapshot, &mut verification).await?;
    verify_settings(store, &snapshot, &mut verification).await?;
    let works = load_works(store).await?;
    verify_text(store, blobs, &snapshot, &works, registry, &mut verification).await?;
    verify_comics(store, blobs, options, &snapshot, &works, &mut verification).await?;
    Ok(verification)
}

/// One target work: its identity, library counters and all chapter rows.
struct WorkView {
    legacy_kind: &'static str,
    work_id: WorkId,
    unread_count: i64,
    read_count: i64,
    chapter_count: i64,
    chapters: Vec<Chapter>,
}

/// Enumerates every work (keyset-paginated library list), batches the work
/// rows and per-source chapter reads, and indexes by legacy id.
async fn load_works(store: &Store) -> Result<HashMap<LegacyKey, WorkView>> {
    // 1. The library rows give ids and the maintained counters.
    let mut ids: Vec<WorkId> = Vec::new();
    let mut counters: HashMap<i64, (i64, i64, i64)> = HashMap::new();
    let mut cursor = None;
    loop {
        let page = store
            .library()
            .list(&LibraryQuery {
                search: None,
                sort: LibrarySort::RecentlyUpdated,
                cursor: cursor.take(),
                limit: PAGE,
                ..LibraryQuery::default()
            })
            .await?;
        let exhausted = usize::try_from(PAGE).is_ok_and(|p| page.len() < p);
        for item in &page {
            ids.push(item.work_id);
            counters.insert(
                item.work_id.0,
                (item.unread_count, item.read_count, item.chapter_count),
            );
        }
        match (exhausted, page.last()) {
            (false, Some(last)) => {
                cursor = Some(wf_store::KeysetCursor {
                    key: KeyVal::Int(last.library_updated_at.as_micros()),
                    id: last.work_id.0,
                });
            }
            _ => break,
        }
    }

    // 2. The work rows carry the legacy ids.
    let mut by_legacy: HashMap<LegacyKey, WorkView> = HashMap::new();
    let mut work_legacy: HashMap<i64, Option<LegacyKey>> = HashMap::new();
    for work in store.works().by_ids(&ids).await? {
        let legacy = work
            .legacy_kind
            .as_deref()
            .zip(work.legacy_id)
            .and_then(|(kind, id)| match kind {
                crate::legacy::LEGACY_KIND_SERIES => Some((LEGACY_KIND_SERIES, id)),
                crate::legacy::LEGACY_KIND_COMIC_SERIES => Some((LEGACY_KIND_COMIC_SERIES, id)),
                _ => None,
            });
        work_legacy.insert(work.id.0, legacy);
        if let Some((kind, legacy_id)) = legacy {
            let (unread, read, chapters) = counters.get(&work.id.0).copied().unwrap_or((0, 0, 0));
            by_legacy.insert(
                (kind, legacy_id),
                WorkView {
                    legacy_kind: kind,
                    work_id: work.id,
                    unread_count: unread,
                    read_count: read,
                    chapter_count: chapters,
                    chapters: Vec::new(),
                },
            );
        }
    }

    // 3. One chapters read per source, attributed to its work's legacy id.
    for work_id in &ids {
        let Some(legacy_key) = work_legacy.get(&work_id.0).copied().flatten() else {
            continue;
        };
        let Some(view) = by_legacy.get_mut(&legacy_key) else {
            continue;
        };
        for source in store.sources().list_for_work(*work_id).await? {
            view.chapters
                .extend(store.chapters().list_for_source(source.id).await?);
        }
    }
    Ok(by_legacy)
}

/// `true` when this legacy series' source URL is unique across the snapshot
/// (merged/duplicated series skip counter comparisons, which cannot match).
fn url_is_unique(snapshot: &LegacySnapshot, url: &str) -> bool {
    let count = snapshot
        .series
        .iter()
        .filter(|s| s.source_url == url)
        .count();
    let comic_count = snapshot
        .comic_series
        .iter()
        .filter(|s| s.source_url == url)
        .count();
    count + comic_count == 1
}

/// The legacy chapter images of one chapter, sorted by URL — the same order
/// the import used to assign page indexes.
fn images_of(
    snapshot: &LegacySnapshot,
    cache: &mut HashMap<i64, Vec<LegacyChapterImage>>,
    chapter_id: i64,
) -> Vec<LegacyChapterImage> {
    cache
        .entry(chapter_id)
        .or_insert_with(|| {
            let mut rows: Vec<LegacyChapterImage> = snapshot
                .chapter_images
                .iter()
                .filter(|img| img.chapter_id == chapter_id)
                .cloned()
                .collect();
            rows.sort_by(|a, b| a.url.cmp(&b.url));
            rows
        })
        .clone()
}

/// One legacy chapter as the verification sees it: every legacy row that
/// names it, under whichever address, keyed the way the import keyed it.
struct LegacyChapterGroup<'a> {
    /// The engine-derived key every row denotes.
    key: String,
    /// The first row's id, for reports.
    first_id: i64,
    /// Every legacy row carrying this chapter.
    rows: Vec<i64>,
    /// Every address the legacy rows gave it.
    urls: Vec<&'a str>,
    /// Read only when every row carrying it was read (the import's rule).
    all_read: bool,
    /// Any of its rows had an archived body.
    had_body: bool,
}

/// Verifies the text domain: one check per legacy chapter of each `series`.
// One cohesive reconciliation; splitting it would scatter the mismatch
// bookkeeping across artificial helpers.
#[allow(clippy::too_many_lines)]
async fn verify_text(
    store: &Store,
    blobs: Option<&BlobStore>,
    snapshot: &LegacySnapshot,
    works: &HashMap<LegacyKey, WorkView>,
    registry: &Registry,
    verification: &mut Verification,
) -> Result<()> {
    let mut image_cache: HashMap<i64, Vec<LegacyChapterImage>> = HashMap::new();
    let with_body: HashSet<i64> = snapshot
        .chapter_bodies
        .iter()
        .map(|b| b.chapter_id)
        .collect();
    for series in &snapshot.series {
        let Some(view) = works.get(&(LEGACY_KIND_SERIES, series.id)) else {
            verification.fail(
                entity::SERIES,
                series.id,
                "no target work carries this legacy series id",
            );
            continue;
        };
        if view.legacy_kind != LEGACY_KIND_SERIES {
            verification.fail(
                entity::SERIES,
                series.id,
                format!(
                    "target work has legacy kind {}, expected {}",
                    view.legacy_kind, LEGACY_KIND_SERIES
                ),
            );
            continue;
        }
        verification.bump("works");

        // The work's chapters, by the key every poll computes.
        let by_key: HashMap<&str, &Chapter> = view
            .chapters
            .iter()
            .map(|chapter| (chapter.ch_key.as_str(), chapter))
            .collect();

        // Every legacy chapter of the series, grouped by key: rows the
        // legacy app stored under two addresses are one chapter.
        let mut chapters: Vec<LegacyChapterGroup> = Vec::new();
        let mut index: HashMap<String, usize> = HashMap::new();
        let mut key_of_row: HashMap<i64, String> = HashMap::new();
        for row in snapshot.chapters_of(series.id) {
            let key =
                derived_key(registry, &row.url).unwrap_or_else(|| format!("legacy:{}", row.id));
            verification.bump("chapter_rows");
            key_of_row.insert(row.id, key.clone());
            if let Some(&at) = index.get(&key) {
                let chapter = &mut chapters[at];
                chapter.rows.push(row.id);
                chapter.urls.push(row.url.as_str());
                chapter.all_read &= row.is_read;
                chapter.had_body |= with_body.contains(&row.id);
                verification.bump("merged_duplicates");
                continue;
            }
            index.insert(key.clone(), chapters.len());
            chapters.push(LegacyChapterGroup {
                key,
                first_id: row.id,
                rows: vec![row.id],
                urls: vec![row.url.as_str()],
                all_read: row.is_read,
                had_body: with_body.contains(&row.id),
            });
        }

        // Presence, address, read flags and archived content per chapter.
        let mut read = 0_i64;
        let mut unread = 0_i64;
        for chapter in &chapters {
            verification.bump("chapter_pairs");
            let Some(target) = by_key.get(chapter.key.as_str()) else {
                verification.fail(
                    entity::CHAPTERS,
                    chapter.first_id,
                    format!("chapter missing under its work: {}", chapter.urls[0]),
                );
                continue;
            };
            let target_url = target.url.as_deref().unwrap_or("");
            if !chapter.urls.contains(&target_url) {
                verification.fail(
                    entity::CHAPTERS,
                    chapter.first_id,
                    format!(
                        "chapter address is {target_url}, which no legacy row carried ({})",
                        chapter.urls[0]
                    ),
                );
            }
            verification.bump("read_flags");
            let target_read = target.read_at.is_some();
            if target_read != chapter.all_read {
                verification.fail(
                    entity::CHAPTERS,
                    chapter.first_id,
                    format!(
                        "read flag differs: legacy {}, target {}",
                        chapter.all_read, target_read
                    ),
                );
            }
            if chapter.all_read {
                read += 1;
            } else {
                unread += 1;
            }
            if chapter.had_body {
                verification.bump("content");
                match target.content_key.as_deref() {
                    None => {
                        verification.fail(
                            entity::CHAPTER_CONTENT,
                            chapter.first_id,
                            "legacy content was not attached to the target chapter",
                        );
                    }
                    Some(key) => {
                        if let Some(blobs) = blobs
                            && !blobs.exists(key)?
                        {
                            verification.fail(
                                entity::CHAPTER_CONTENT,
                                chapter.first_id,
                                "content blob missing from the blob store",
                            );
                        }
                    }
                }
            }
        }

        // The maintained library counters (unique sources only), against
        // distinct chapters.
        if url_is_unique(snapshot, &series.source_url) {
            verification.bump("work_counts");
            let counts = [
                (view.unread_count, unread, "unread_count"),
                (view.read_count, read, "read_count"),
                (
                    view.chapter_count,
                    i64::try_from(chapters.len()).unwrap_or(i64::MAX),
                    "chapter_count",
                ),
            ];
            for (target, expected, name) in counts {
                if target != expected {
                    verification.fail(
                        entity::SERIES,
                        series.id,
                        format!("library {name} is {target}, expected {expected}"),
                    );
                }
            }
        }

        // Reading progress: one row per series, naming the chapter the
        // owner was in.
        if snapshot.layout.has_reading_progress
            && let Some(progress) = snapshot
                .reading_progress
                .iter()
                .find(|p| p.series_id == series.id)
        {
            verification.bump("progress_records");
            let found = chapters
                .iter()
                .find(|c| c.rows.contains(&progress.chapter_id))
                .and_then(|group| by_key.get(group.key.as_str()).map(|t| (group, *t)));
            match found {
                None => {
                    verification.fail(
                        entity::READING_PROGRESS,
                        progress.chapter_id,
                        "progress chapter missing under its work",
                    );
                }
                Some((group, chapter)) => {
                    // The legacy offset was pixels: carried as such, and
                    // never turned into a fraction.
                    let carried = match (
                        chapter.extras.get(LEGACY_SCROLL_PX),
                        (progress.scroll_position > 0.0).then_some(progress.scroll_position),
                    ) {
                        (None, None) => true,
                        (Some(value), Some(px)) => value
                            .as_f64()
                            .is_some_and(|v| (v - px).abs() <= PROGRESS_EPSILON),
                        _ => false,
                    };
                    let fraction_kept = chapter.progress.abs() <= PROGRESS_EPSILON;
                    // A read progress chapter carries the legacy timestamp
                    // as the time it was read.
                    let stamped = progress.updated_at.is_none()
                        || !group.all_read
                        || chapter.read_at == progress.updated_at;
                    if chapter.progress_origin != Some(ProgressOrigin::Legacy)
                        || !carried
                        || !fraction_kept
                        || !stamped
                    {
                        verification.fail(
                            entity::READING_PROGRESS,
                            progress.chapter_id,
                            format!(
                                "chapter does not hold the legacy position (origin {:?}, \
                                 progress {}, offset carried: {carried}, read stamp kept: {stamped})",
                                chapter.progress_origin, chapter.progress
                            ),
                        );
                    }
                    let library = store.library().get(view.work_id).await?;
                    match library {
                        Some(row)
                            if row.current_chapter_id == Some(chapter.id)
                                && row.current_progress.abs() <= PROGRESS_EPSILON => {}
                        _ => {
                            verification.fail(
                                entity::READING_PROGRESS,
                                series.id,
                                "library does not point at the legacy progress chapter",
                            );
                        }
                    }
                }
            }
        }

        // Inline images, per legacy row (a merged chapter's images all live
        // on the one target chapter).
        for row in snapshot.chapters_of(series.id) {
            let images = images_of(snapshot, &mut image_cache, row.id);
            if images.is_empty() {
                continue;
            }
            let Some(target) = key_of_row
                .get(&row.id)
                .and_then(|key| by_key.get(key.as_str()))
            else {
                continue;
            };
            let pages = store.pages().list(target.id).await?;
            for image in images {
                verification.bump("chapter_images");
                let page = pages.iter().find(|p| p.url == image.url);
                match page {
                    None => {
                        verification.fail(
                            entity::CHAPTER_IMAGES,
                            image.id,
                            format!("image row missing on the target: {}", image.url),
                        );
                    }
                    Some(page) => {
                        if page.blob_key.is_none() {
                            verification.fail(
                                entity::CHAPTER_IMAGES,
                                image.id,
                                "image row has no blob key",
                            );
                        } else if let (Some(blobs), Some(key)) = (blobs, page.blob_key.as_deref())
                            && !blobs.exists(key)?
                        {
                            verification.fail(
                                entity::CHAPTER_IMAGES,
                                image.id,
                                "image blob missing from the blob store",
                            );
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

/// Verifies the comic domain: one check per legacy `comic_series`.
/// Chapter match: by URL when the legacy row has one, else by the site's own
/// chapter id (the engine key equals it in practice).
fn match_chapter<'c>(chapters: &'c [Chapter], chapter: &LegacyComicChapter) -> Option<&'c Chapter> {
    if !chapter.source_url.is_empty()
        && let Some(found) = chapters
            .iter()
            .find(|c| c.url.as_deref() == Some(chapter.source_url.as_str()))
    {
        return Some(found);
    }
    chapters.iter().find(|c| c.ch_key == chapter.source_id)
}

// One cohesive per-domain reconciliation; splitting it would scatter the
// mismatch bookkeeping across artificial helpers.
#[allow(clippy::too_many_lines)]
async fn verify_comics(
    store: &Store,
    blobs: Option<&BlobStore>,
    options: &Options,
    snapshot: &LegacySnapshot,
    works: &HashMap<LegacyKey, WorkView>,
    verification: &mut Verification,
) -> Result<()> {
    if !snapshot.layout.has_comics {
        return Ok(());
    }
    for series in &snapshot.comic_series {
        let Some(view) = works.get(&(LEGACY_KIND_COMIC_SERIES, series.id)) else {
            verification.fail(
                entity::COMIC_SERIES,
                series.id,
                "no target work carries this legacy comic id",
            );
            continue;
        };
        if view.legacy_kind != LEGACY_KIND_COMIC_SERIES {
            verification.fail(
                entity::COMIC_SERIES,
                series.id,
                format!(
                    "target work has legacy kind {}, expected {}",
                    view.legacy_kind, LEGACY_KIND_COMIC_SERIES
                ),
            );
            continue;
        }
        verification.bump("works");

        for chapter in snapshot.comic_chapters_of(series.id) {
            verification.bump("comic_chapter_pairs");
            let Some(target) = match_chapter(&view.chapters, chapter) else {
                verification.fail(
                    entity::COMIC_CHAPTERS,
                    chapter.id,
                    format!("comic chapter missing on the target: {}", chapter.title),
                );
                continue;
            };
            verification.bump("comic_read_flags");
            let target_read = target.read_at.is_some();
            if target_read != chapter.is_read {
                verification.fail(
                    entity::COMIC_CHAPTERS,
                    chapter.id,
                    format!(
                        "read flag differs: legacy {}, target {}",
                        chapter.is_read, target_read
                    ),
                );
            }
        }

        if url_is_unique(snapshot, &series.source_url) {
            verification.bump("comic_work_counts");
            let (legacy_read, legacy_unread) = snapshot.comic_counts_of(series.id);
            if view.read_count != legacy_read {
                verification.fail(
                    entity::COMIC_SERIES,
                    series.id,
                    format!(
                        "library read_count is {}, expected {}",
                        view.read_count, legacy_read
                    ),
                );
            }
            if view.unread_count != legacy_unread {
                verification.fail(
                    entity::COMIC_SERIES,
                    series.id,
                    format!(
                        "library unread_count is {}, expected {}",
                        view.unread_count, legacy_unread
                    ),
                );
            }
        }

        // Pages: index carried verbatim; bytes must have a blob when the
        // legacy row had bytes anywhere.
        for chapter in snapshot.comic_chapters_of(series.id) {
            let pages: Vec<crate::legacy::LegacyComicPage> = snapshot
                .comic_pages
                .iter()
                .filter(|p| p.chapter_id == chapter.id)
                .cloned()
                .collect();
            if pages.is_empty() {
                continue;
            }
            let Some(target) = match_chapter(&view.chapters, chapter) else {
                continue;
            };
            let target_pages = store.pages().list(target.id).await?;
            for page in &pages {
                verification.bump("comic_pages");
                let target_page = target_pages
                    .iter()
                    .find(|p| p.page_index == page.page_index);
                let Some(target_page) = target_page else {
                    verification.fail(
                        entity::COMIC_PAGES,
                        page.id,
                        format!("page {} missing on the target", page.page_index),
                    );
                    continue;
                };
                let bytes_available = page.data.is_some()
                    || options.legacy_blob_root.as_ref().is_some_and(|root| {
                        let path = root
                            .join("comic-page")
                            .join(page.chapter_id.to_string())
                            .join(format!("page-{:06}", page.page_index));
                        path.is_file()
                    });
                if bytes_available {
                    match target_page.blob_key.as_deref() {
                        None => {
                            verification.fail(
                                entity::COMIC_PAGES,
                                page.id,
                                "page has bytes in the legacy store but no blob on the target",
                            );
                        }
                        Some(key) => {
                            if let Some(blobs) = blobs
                                && !blobs.exists(key)?
                            {
                                verification.fail(
                                    entity::COMIC_PAGES,
                                    page.id,
                                    "page blob missing from the blob store",
                                );
                            }
                        }
                    }
                }
            }
        }

        // Comic reading progress.
        if let Some(progress) = snapshot
            .comic_progress
            .iter()
            .find(|p| p.series_id == series.id)
        {
            verification.bump("comic_progress_records");
            let legacy_chapter = snapshot
                .comic_chapters
                .iter()
                .find(|c| c.id == progress.chapter_id);
            let target = legacy_chapter.and_then(|c| match_chapter(&view.chapters, c));
            match target {
                None => {
                    verification.fail(
                        entity::COMIC_READING_PROGRESS,
                        progress.chapter_id,
                        "progress chapter missing on the target",
                    );
                }
                Some(chapter) => {
                    let page_count = i64::max(legacy_chapter.map_or(0, |c| c.pages), 1);
                    let expected = (page_index_f64(progress.page_index)
                        / page_count_f64(page_count))
                    .clamp(0.0, 1.0);
                    if chapter.progress_origin != Some(ProgressOrigin::Legacy)
                        || (chapter.progress - expected).abs() > PROGRESS_EPSILON
                    {
                        verification.fail(
                            entity::COMIC_READING_PROGRESS,
                            progress.chapter_id,
                            format!(
                                "chapter progress is {}, expected the legacy page fraction {}",
                                chapter.progress, expected
                            ),
                        );
                    }
                }
            }
        }
    }
    Ok(())
}

async fn verify_users(
    store: &Store,
    snapshot: &LegacySnapshot,
    verification: &mut Verification,
) -> Result<()> {
    for user in &snapshot.users {
        verification.bump("users");
        match store.users().by_name(&user.username).await? {
            Some(existing) => {
                if existing.password_hash != user.password_hash {
                    verification.fail(
                        entity::USERS,
                        user.id,
                        format!("password hash for user {} differs", user.username),
                    );
                }
            }
            None => {
                verification.fail(
                    entity::USERS,
                    user.id,
                    format!("user {} missing on the target", user.username),
                );
            }
        }
    }
    Ok(())
}

async fn verify_tokens(
    store: &Store,
    snapshot: &LegacySnapshot,
    verification: &mut Verification,
) -> Result<()> {
    for token in &snapshot.api_tokens {
        verification.bump("tokens");
        match store.tokens().by_hash(&token.token_hash).await? {
            Some(existing) => {
                if existing.label != token.label || existing.device_id != token.device_id {
                    verification.fail(
                        entity::API_TOKENS,
                        token.id,
                        "token label or device id differs",
                    );
                }
                if existing.expires_at != token.expires_at {
                    verification.fail(entity::API_TOKENS, token.id, "token expiry differs");
                }
            }
            None => {
                verification.fail(
                    entity::API_TOKENS,
                    token.id,
                    "token (looked up by its hash) missing on the target",
                );
            }
        }
    }
    Ok(())
}

async fn verify_provider_configs(
    store: &Store,
    snapshot: &LegacySnapshot,
    verification: &mut Verification,
) -> Result<()> {
    for config in &snapshot.provider_configs {
        verification.bump("provider_configs");
        match store.providers().get(&config.provider_name).await? {
            Some(existing) => {
                if existing.cookies != config.cookie_data {
                    verification.fail(
                        entity::PROVIDER_CONFIGS,
                        0,
                        format!("cookies for provider {} differ", config.provider_name),
                    );
                }
                if existing.username != config.username {
                    verification.fail(
                        entity::PROVIDER_CONFIGS,
                        0,
                        format!("username for provider {} differs", config.provider_name),
                    );
                }
                if existing.secret != config.encrypted_password {
                    verification.fail(
                        entity::PROVIDER_CONFIGS,
                        0,
                        format!(
                            "encrypted password for provider {} differs",
                            config.provider_name
                        ),
                    );
                }
            }
            None => {
                verification.fail(
                    entity::PROVIDER_CONFIGS,
                    0,
                    format!("provider {} missing on the target", config.provider_name),
                );
            }
        }
    }
    Ok(())
}

async fn verify_settings(
    store: &Store,
    snapshot: &LegacySnapshot,
    verification: &mut Verification,
) -> Result<()> {
    for (key, value) in &snapshot.settings {
        verification.bump("settings");
        let (mapped, mapped_value) = crate::exec::mapped_setting(key, value);
        match store.settings().get(&mapped).await? {
            Some(existing) if existing == mapped_value => {}
            Some(_) => {
                verification.fail(
                    entity::SETTINGS,
                    0,
                    format!("setting {mapped} value differs"),
                );
            }
            None => {
                verification.fail(
                    entity::SETTINGS,
                    0,
                    format!("setting {mapped} missing on the target"),
                );
            }
        }
    }
    Ok(())
}
