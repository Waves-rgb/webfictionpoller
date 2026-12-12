//! Versioned JSON backup: export and validated import.
//!
//! Scope: works, sources, chapters (with reading state), library rows and
//! settings. Blob content, covers, users, sessions and provider secrets are
//! **not** exported (the legacy backup had the same exclusions; passwords
//! and cookies must never leave the instance). Import is validated in full
//! before anything is written: an invalid document writes nothing.
//!
//! Atomicity note: `wf-store` does not expose cross-repository
//! transactions, so the apply phase is sequential. Validation-first means a
//! malformed import cannot corrupt data, and duplicate detection is done
//! per source identity, making the apply phase idempotent (a re-import of
//! the same backup only updates ratings and statuses).

use serde::{Deserialize, Serialize};
use serde_json::Value;
use wf_core::ids::WorkId;
use wf_core::time::Timestamp;
use wf_core::{Error, Result};
use wf_store::{ArchivePolicy, Kind, LibraryStatus, ProgressOrigin, PublishStatus};

use crate::api::v1::LegacySeries;
use crate::state::WebState;

/// Backup format version.
pub const FORMAT_VERSION: u32 = 2;

/// The exported document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Backup {
    /// Format version (must be [`FORMAT_VERSION`]).
    pub version: u32,
    /// When the backup was taken.
    pub exported_at: Timestamp,
    /// Tracked works with sources, chapters and library state.
    pub works: Vec<BackupWork>,
    /// Settings rows (`archive_all`, reader settings, poll overrides).
    pub settings: Vec<BackupSetting>,
}

/// A settings row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackupSetting {
    /// Key.
    pub key: String,
    /// Value.
    pub value: String,
}

/// One work with everything needed to restore it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackupWork {
    /// Work metadata.
    pub title: String,
    /// Author.
    pub author: String,
    /// Description.
    pub description: String,
    /// `text` or `comic`.
    pub kind: String,
    /// Publication status.
    pub publish_status: String,
    /// Legacy mapping, when the work was imported from the legacy DB.
    pub legacy: Option<Value>,
    /// Hosting locations.
    pub sources: Vec<BackupSource>,
    /// Library tracking state.
    pub library: BackupLibrary,
    /// Chapters with reading state.
    pub chapters: Vec<BackupChapter>,
}

/// One hosting location.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackupSource {
    /// Engine id.
    pub provider: String,
    /// Site id.
    pub ext_id: String,
    /// Work URL.
    pub url: String,
    /// Primary flag.
    pub is_primary: bool,
    /// Enabled flag.
    pub enabled: bool,
    /// Priority.
    pub priority: i64,
}

/// Library tracking state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackupLibrary {
    /// Reading status.
    pub status: String,
    /// Rating (-1 unrated).
    pub rating: f64,
    /// Notes.
    pub notes: String,
    /// Offline archive policy.
    pub archive_policy: String,
    /// Pinned.
    pub pinned: bool,
}

/// One chapter with reading state (no content blobs).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackupChapter {
    /// Engine-derived chapter key.
    pub ch_key: String,
    /// Chapter URL.
    pub url: Option<String>,
    /// Title.
    pub title: Option<String>,
    /// Numeric chapter number.
    pub ch_number: Option<f64>,
    /// Publication instant.
    pub published_at: Option<Timestamp>,
    /// Word count.
    pub word_count: Option<i64>,
    /// Page count.
    pub page_count: Option<i64>,
    /// Position within the source.
    pub ord: i64,
    /// Whether it has been read.
    pub read: bool,
    /// Progress fraction.
    pub progress: f64,
    /// Backlog flag (existed when the work was added).
    pub is_backlog: bool,
    /// Source-relative owner: index into `sources`.
    pub source_index: usize,
}

/// Exports the library as a restorable document.
pub async fn export(state: &WebState) -> Result<Backup> {
    let items = crate::api::v1::library_items(state).await?;
    let mut works = Vec::with_capacity(items.len());
    for item in &items {
        let (sources, chapters) = work_detail(state, item).await?;
        works.push(BackupWork {
            title: item.work.title.clone(),
            author: item.work.author.clone(),
            description: item.work.description.clone(),
            kind: item.work.kind.as_str().to_owned(),
            publish_status: item.work.publish_status.as_str().to_owned(),
            legacy: item.work.legacy_id.map(|id| {
                serde_json::json!({
                    "kind": item.work.legacy_kind.clone().unwrap_or_default(),
                    "id": id,
                })
            }),
            sources,
            library: BackupLibrary {
                status: item
                    .library
                    .as_ref()
                    .map_or("reading", |row| row.status.as_str())
                    .to_owned(),
                rating: item.library.as_ref().map_or(-1.0, |row| row.rating),
                notes: item
                    .library
                    .as_ref()
                    .map_or(String::new(), |row| row.notes.clone()),
                archive_policy: item
                    .library
                    .as_ref()
                    .map_or("none", |row| row.archive_policy.as_str())
                    .to_owned(),
                pinned: item.library.as_ref().is_some_and(|row| row.pinned),
            },
            chapters,
        });
    }
    let settings = state
        .store
        .settings()
        .list()
        .await?
        .into_iter()
        .filter(|(key, _)| !key.starts_with("data_version:"))
        .map(|(key, value)| BackupSetting { key, value })
        .collect();
    Ok(Backup {
        version: FORMAT_VERSION,
        exported_at: Timestamp::now(),
        works,
        settings,
    })
}

/// Sources and chapters of one work (ordered like the reader sees them).
async fn work_detail(
    state: &WebState,
    item: &LegacySeries,
) -> Result<(Vec<BackupSource>, Vec<BackupChapter>)> {
    let sources = state.store.sources().list_for_work(item.work.id).await?;
    let mut backup_sources = Vec::with_capacity(sources.len());
    let mut backup_chapters = Vec::new();
    for (index, source) in sources.iter().enumerate() {
        backup_sources.push(BackupSource {
            provider: source.provider.clone(),
            ext_id: source.ext_id.clone(),
            url: source.url.clone(),
            is_primary: source.is_primary,
            enabled: source.enabled,
            priority: source.priority,
        });
        for chapter in state.store.chapters().list_for_source(source.id).await? {
            backup_chapters.push(BackupChapter {
                ch_key: chapter.ch_key.clone(),
                url: chapter.url.clone(),
                title: chapter.title.clone(),
                ch_number: chapter.ch_number,
                published_at: chapter.published_at,
                word_count: chapter.word_count,
                page_count: chapter.page_count,
                ord: chapter.ord,
                read: chapter.read_at.is_some(),
                progress: chapter.progress,
                is_backlog: chapter.is_backlog,
                source_index: index,
            });
        }
    }
    Ok((backup_sources, backup_chapters))
}

/// Import summary.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ImportSummary {
    /// Works created.
    pub works_added: u32,
    /// Existing works whose rating/status were updated.
    pub works_updated: u32,
    /// Chapters inserted.
    pub chapters_added: u32,
    /// Settings written.
    pub settings: u32,
    /// Validation problems (kept empty on success — a rejected import
    /// writes nothing and returns the error instead).
    pub errors: Vec<String>,
}

/// Validates the entire document, then applies it.
///
/// Longer than the usual function here because the apply phase is one
/// sequential, documented pipeline (works, sources, chapters, read state,
/// settings); the per-work work is factored into `apply_work`.
pub async fn import(state: &WebState, backup: &Backup) -> Result<ImportSummary> {
    validate(backup)?;

    let mut summary = ImportSummary {
        works_added: 0,
        works_updated: 0,
        chapters_added: 0,
        settings: 0,
        errors: Vec::new(),
    };
    let now = Timestamp::now();
    for work in &backup.works {
        apply_work(state, work, now, &mut summary).await?;
    }
    for setting in &backup.settings {
        state
            .store
            .settings()
            .set(&setting.key, &setting.value)
            .await?;
        summary.settings += 1;
    }
    crate::api::common::bump(
        state,
        &[
            crate::api::common::scopes::LIBRARY,
            crate::api::common::scopes::INBOX,
        ],
    )
    .await?;
    Ok(summary)
}

/// Applies one backup work: update (rating/status) when any of its sources
/// is already tracked, otherwise insert work + sources + chapters and
/// re-apply the reading state.
async fn apply_work(
    state: &WebState,
    work: &BackupWork,
    now: Timestamp,
    summary: &mut ImportSummary,
) -> Result<()> {
    // Duplicate detection: match by any source identity.
    let mut existing_work: Option<WorkId> = None;
    for source in &work.sources {
        if let Some(existing) = state
            .store
            .sources()
            .by_provider_ext(&source.provider, &source.ext_id)
            .await?
        {
            existing_work = Some(existing.work_id);
            break;
        }
    }
    let kind = Kind::parse(&work.kind);
    if let Some(work_id) = existing_work {
        state
            .store
            .library()
            .set_rating(work_id, work.library.rating, now)
            .await?;
        state
            .store
            .library()
            .set_status(work_id, LibraryStatus::parse(&work.library.status), now)
            .await?;
        summary.works_updated += 1;
        return Ok(());
    }
    let new_work = wf_store::NewWork {
        kind,
        title: work.title.clone(),
        title_sort: None,
        author: work.author.clone(),
        description: work.description.clone(),
        cover_key: None,
        publish_status: PublishStatus::parse(&work.publish_status),
        started_at: None,
        aliases: Vec::new(),
        tags: Vec::new(),
        ext_ids: std::collections::BTreeMap::new(),
        legacy_kind: None,
        legacy_id: None,
    };
    let work_id = state.store.works().insert(&new_work, now).await?;
    state
        .store
        .library()
        .track(work_id, LibraryStatus::parse(&work.library.status), now)
        .await?;
    state
        .store
        .library()
        .set_rating(work_id, work.library.rating, now)
        .await?;
    state
        .store
        .library()
        .set_notes(work_id, &work.library.notes, now)
        .await?;
    state
        .store
        .library()
        .set_pinned(work_id, work.library.pinned, now)
        .await?;
    state
        .store
        .library()
        .set_archive_policy(
            work_id,
            ArchivePolicy::parse(&work.library.archive_policy),
            now,
        )
        .await?;
    summary.works_added += 1;

    let source_ids = insert_sources(state, work_id, work, kind, now).await?;
    // Chapters are grouped per source (the upsert is per source).
    for (index, source_id) in source_ids.iter().enumerate() {
        let group: Vec<wf_store::NewChapter> = backup_chapters(work, index, now);
        let inserted = state
            .store
            .chapters()
            .upsert_batch(*source_id, &group, now)
            .await?;
        summary.chapters_added += u32::try_from(inserted.len()).unwrap_or(u32::MAX);
    }
    // Reading state is applied after insertion (upserts never touch it).
    apply_read_state(state, work_id, work).await?;
    Ok(())
}

/// Inserts the backup work's sources; returns their ids in backup order.
async fn insert_sources(
    state: &WebState,
    work_id: WorkId,
    work: &BackupWork,
    kind: Kind,
    now: Timestamp,
) -> Result<Vec<wf_core::ids::SourceId>> {
    let mut source_ids = Vec::with_capacity(work.sources.len());
    for source in &work.sources {
        let source_id = state
            .store
            .sources()
            .insert(
                &wf_store::NewSource {
                    work_id,
                    provider: source.provider.clone(),
                    ext_id: source.ext_id.clone(),
                    url: source.url.clone(),
                    title: None,
                    author: None,
                    description: None,
                    cover_url: String::new(),
                    kind,
                    publish_status: PublishStatus::parse(&work.publish_status),
                    is_primary: source.is_primary,
                    priority: source.priority,
                    enabled: source.enabled,
                },
                now,
            )
            .await?;
        source_ids.push(source_id);
    }
    Ok(source_ids)
}

/// The `NewChapter` batch for one source of a backup work.
fn backup_chapters(work: &BackupWork, index: usize, now: Timestamp) -> Vec<wf_store::NewChapter> {
    work.chapters
        .iter()
        .filter(|chapter| chapter.source_index == index)
        .map(|chapter| wf_store::NewChapter {
            ch_key: chapter.ch_key.clone(),
            url: chapter.url.clone(),
            title: chapter.title.clone(),
            ch_number: chapter.ch_number,
            volume: None,
            published_at: chapter.published_at,
            word_count: chapter.word_count,
            page_count: chapter.page_count,
            ord: chapter.ord,
            extras: serde_json::Value::Null,
            first_seen_at: now,
            is_backlog: chapter.is_backlog,
        })
        .collect()
}

/// Re-applies read state to freshly imported chapters (keyed by `ch_key`).
async fn apply_read_state(state: &WebState, work_id: WorkId, work: &BackupWork) -> Result<()> {
    let sources = state.store.sources().list_for_work(work_id).await?;
    let mut read_ids: Vec<wf_core::ids::ChapterId> = Vec::new();
    let mut partial: Vec<(wf_core::ids::ChapterId, f64)> = Vec::new();
    for source in &sources {
        for chapter in state.store.chapters().list_for_source(source.id).await? {
            let Some(backup) = work.chapters.iter().find(|c| c.ch_key == chapter.ch_key) else {
                continue;
            };
            if backup.read {
                read_ids.push(chapter.id);
            } else if backup.progress > 0.0 {
                partial.push((chapter.id, backup.progress));
            }
        }
    }
    let now = Timestamp::now();
    if !read_ids.is_empty() {
        state
            .store
            .progress()
            .mark_read_many(&read_ids, now)
            .await?;
    }
    for (id, value) in partial {
        state
            .store
            .progress()
            .set_progress(&[id], value.min(0.999), None, ProgressOrigin::Legacy, now)
            .await?;
    }
    Ok(())
}

/// Full validation before any write: version, per-work consistency.
fn validate(backup: &Backup) -> Result<()> {
    if backup.version != FORMAT_VERSION {
        return Err(Error::InvalidInput(format!(
            "unsupported backup version {}: expected {FORMAT_VERSION}",
            backup.version
        )));
    }
    for work in &backup.works {
        if work.title.trim().is_empty() {
            return Err(Error::InvalidInput(
                "backup work without a title".to_owned(),
            ));
        }
        if work.sources.is_empty() {
            return Err(Error::InvalidInput(format!(
                "backup work {:?} has no sources",
                work.title
            )));
        }
        let mut primaries = 0usize;
        for source in &work.sources {
            if source.provider.trim().is_empty() || source.ext_id.trim().is_empty() {
                return Err(Error::InvalidInput(format!(
                    "backup work {:?} has a source without provider/ext_id",
                    work.title
                )));
            }
            if source.is_primary {
                primaries += 1;
            }
        }
        if primaries != 1 {
            return Err(Error::InvalidInput(format!(
                "backup work {:?} must have exactly one primary source, has {primaries}",
                work.title
            )));
        }
        for chapter in &work.chapters {
            if chapter.ch_key.trim().is_empty() {
                return Err(Error::InvalidInput(format!(
                    "backup work {:?} has a chapter without a key",
                    work.title
                )));
            }
            if chapter.source_index >= work.sources.len() {
                return Err(Error::InvalidInput(format!(
                    "backup work {:?} has a chapter with an out-of-range source index",
                    work.title
                )));
            }
        }
    }
    Ok(())
}
