//! The Inbox as the library reports it: what arrived and is still waiting,
//! the serial the owner stopped reading, and what is not answering.
//!
//! An arrival is a chapter discovered after its work was tracked
//! (`is_backlog` is false) that is still unread. Chapters that predate
//! tracking are catch-up reading: they count in the Library and on the work,
//! not as news. Every figure here is counted from rows the store keeps up to
//! date on write; nothing is estimated.

use std::collections::BTreeMap;

use wf_core::ids::{ProviderId, WorkId};
use wf_core::kinds::PublishStatus;
use wf_core::time::Timestamp;
use wf_core::{Error, Result};
use wf_engine::Registry;
use wf_store::{
    InboxArrival, InboxQuery, KeyVal, KeysetCursor, LibraryItem, LibraryQuery, LibraryRow,
    LibrarySort, Source, Store, Work,
};
use wf_sync::Sync;
use wf_ui::components::SourceLead;
use wf_ui::pages::RowVm;
use wf_ui::pages::{DegradedVm, InboxVm, Serial, assemble_inbox};

/// Unread arrivals considered for one issue, newest first. Beyond this the
/// counts stay true (they come from the library) and the roll stops.
const ARRIVALS: i64 = 300;

/// Unread arrivals read at a time while marking a serial read.
const PAGE: i64 = 500;

/// The most recently read works looked through for the one to resume.
const RECENTLY_READ: i64 = 25;

/// The prefix of a row id, before the work id.
const ROW_PREFIX: &str = "w";

/// A work's unread arrivals, folded.
struct Waiting {
    parts: u32,
    /// The newest arrival, by publication and then by discovery.
    newest: InboxArrival,
}

/// What one row says about a serial's arrivals.
#[derive(Clone, Copy)]
struct Arrival {
    parts: u32,
    published_at: i64,
    number: Option<f64>,
    resume_pct: Option<u8>,
}

/// The row id the island sends back for a work.
#[must_use]
pub fn row_id(work_id: WorkId) -> String {
    format!("{ROW_PREFIX}{}", work_id.0)
}

/// The work a row id names.
fn work_of(row_id: &str) -> Result<WorkId> {
    let id = row_id
        .strip_prefix(ROW_PREFIX)
        .and_then(|rest| rest.parse::<i64>().ok())
        .ok_or_else(|| wf_core::Error::invalid("not a row of this issue"))?;
    Ok(WorkId(id))
}

/// The lead colour and, for a custom provider, its own name.
#[must_use]
pub fn lead_of(provider: &str, registry: &Registry) -> (SourceLead, Option<String>) {
    let lead = match provider {
        "royalroad" => SourceLead::RoyalRoad,
        "spacebattles" => SourceLead::SpaceBattles,
        "sufficientvelocity" => SourceLead::SufficientVelocity,
        "questionablequesting" => SourceLead::QuestionableQuesting,
        "ao3" => SourceLead::ArchiveOfOurOwn,
        "fanfictionnet" => SourceLead::FanFiction,
        "noveldex" => SourceLead::NovelDex,
        "dreamytranslations" => SourceLead::Dreamy,
        "mangadex" => SourceLead::MangaDex,
        "atsu" => SourceLead::AtsuMoe,
        // Custom providers draw from the four-colour cycle, by name.
        other => SourceLead::Custom(
            u8::try_from(other.bytes().map(usize::from).sum::<usize>() % 4).unwrap_or(0),
        ),
    };
    // A custom provider is named by its own definition, not by the cycle.
    let label = if matches!(lead, SourceLead::Custom(_)) {
        registry
            .get(&ProviderId::custom(provider.to_owned()))
            .map(|engine| engine.descriptor().display_name.clone())
            .filter(|name| !name.is_empty())
    } else {
        None
    };
    (lead, label)
}

/// The name a provider is known by on the page.
#[must_use]
pub fn source_name(provider: &str, registry: &Registry) -> String {
    let (lead, custom) = lead_of(provider, registry);
    custom.unwrap_or_else(|| lead.label().to_owned())
}

/// The plate: a chapter's number as the serial numbers it (`12`, `12.3`).
#[must_use]
pub fn part_label(number: Option<f64>) -> String {
    match number {
        Some(number) if number.fract() == 0.0 => format!("{number:.0}"),
        Some(number) => format!("{number:.1}"),
        None => String::new(),
    }
}

fn serial(
    work: &Work,
    library: &LibraryRow,
    source: Option<&Source>,
    registry: &Registry,
    arrival: Arrival,
) -> Serial {
    let provider = source.map_or("", |source| source.provider.as_str());
    let (lead, source_label) = lead_of(provider, registry);
    // A work without an author of its own goes by its source's.
    let author = if work.author.trim().is_empty() {
        source
            .and_then(|source| source.author.as_deref())
            .unwrap_or_default()
    } else {
        work.author.as_str()
    };
    let progress_text = (library.chapter_count > 0)
        .then(|| format!("{} of {} read", library.read_count, library.chapter_count));
    let plate = part_label(arrival.number);
    let work_page = format!("/works/{}", work.id.0);
    Serial {
        id: row_id(work.id),
        plate: if plate.is_empty() {
            arrival.parts.to_string()
        } else {
            plate
        },
        title: work.title.clone(),
        author: author.to_owned(),
        lead,
        source_label,
        progress_text,
        size_text: None,
        new_parts: arrival.parts,
        unread: library.unread_count > 0,
        hiatus: work.publish_status == PublishStatus::Hiatus,
        published_at: arrival.published_at,
        resume_pct: arrival.resume_pct,
        // The work's page, until the reader opens a chapter directly.
        reader_href: work_page.clone(),
        source_href: source.map_or(work_page, |source| source.url.clone()),
    }
}

fn arrived_at(chapter: &InboxArrival) -> i64 {
    chapter
        .published_at
        .unwrap_or(chapter.first_seen_at)
        .as_secs()
}

/// The page of unread arrivals, newest first, folded by work.
async fn waiting(store: &Store) -> Result<BTreeMap<WorkId, Waiting>> {
    let arrivals = store.inbox().arrivals(ARRIVALS).await?;
    let mut waiting: BTreeMap<WorkId, Waiting> = BTreeMap::new();
    for chapter in arrivals {
        let entry = waiting.entry(chapter.work_id).or_insert_with(|| Waiting {
            parts: 0,
            newest: chapter.clone(),
        });
        entry.parts += 1;
        let newer = (arrived_at(&chapter), chapter.first_seen_at.as_micros())
            > (
                arrived_at(&entry.newest),
                entry.newest.first_seen_at.as_micros(),
            );
        if newer {
            entry.newest = chapter;
        }
    }
    Ok(waiting)
}

/// The serial the owner stopped reading: of the most recently read works,
/// the first that is part-way through a chapter. A chapter left unfinished
/// counts as unread until it is finished, so there is always one to resume.
async fn reading_now(store: &Store) -> Result<Option<LibraryItem>> {
    let recent = store
        .library()
        .list(&LibraryQuery {
            search: None,
            status: None,
            kind: None,
            provider: None,
            pinned: None,
            sort: LibrarySort::RecentlyRead,
            cursor: None,
            limit: RECENTLY_READ,
        })
        .await?;
    Ok(recent.into_iter().find(|item| {
        item.current_chapter_id.is_some() && item.current_progress < 1.0 && item.unread_count > 0
    }))
}

fn library_row(item: &LibraryItem) -> LibraryRow {
    LibraryRow {
        work_id: item.work_id,
        status: item.status,
        rating: item.rating,
        notes: String::new(),
        archive_policy: item.archive_policy,
        pinned: item.pinned,
        added_at: item.added_at,
        last_read_at: item.last_read_at,
        current_chapter_id: item.current_chapter_id,
        current_progress: item.current_progress,
        chapter_count: item.chapter_count,
        unread_count: item.unread_count,
        new_unread_count: item.new_unread_count,
        read_count: item.read_count,
        last_update_at: item.last_update_at,
        updated_at: item.library_updated_at,
    }
}

/// How far in the owner is, as a percentage. A chapter part-way through
/// is never shown as finished, so the figure stops at 99.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // clamped to 0..=99
fn resume_percent(progress: f64) -> u8 {
    ((progress.clamp(0.0, 1.0) * 100.0).round().clamp(0.0, 99.0)) as u8
}

/// The rows of the issue: one per serial with waiting arrivals, and the one
/// being read.
async fn rows(
    store: &Store,
    registry: &Registry,
    waiting: BTreeMap<WorkId, Waiting>,
    reading: Option<LibraryItem>,
    now: i64,
) -> Result<Vec<RowVm>> {
    let mut ids: Vec<WorkId> = waiting.keys().copied().collect();
    if let Some(item) = &reading
        && !ids.contains(&item.work_id)
    {
        ids.push(item.work_id);
    }
    // Three queries, one answer each however many serials there are, all
    // three asked at once. Looked up a serial at a time, this was most of
    // what the issue cost.
    let works = store.works();
    let sources = store.sources();
    let library = store.library();
    let (found, primaries, shelves) = tokio::try_join!(
        works.by_ids(&ids),
        sources.primary_of(&ids),
        library.for_works(&ids)
    )?;
    let mut works: BTreeMap<WorkId, Work> = found.into_iter().map(|work| (work.id, work)).collect();
    let sources: BTreeMap<WorkId, Source> = primaries
        .into_iter()
        .map(|source| (source.work_id, source))
        .collect();
    let tracked: BTreeMap<WorkId, LibraryRow> =
        shelves.into_iter().map(|row| (row.work_id, row)).collect();

    let mut rows = Vec::with_capacity(waiting.len() + 1);
    for (work_id, entry) in &waiting {
        let (Some(work), Some(library)) = (works.remove(work_id), tracked.get(work_id)) else {
            continue;
        };
        rows.push(
            serial(
                &work,
                library,
                sources.get(work_id),
                registry,
                Arrival {
                    parts: entry.parts,
                    published_at: arrived_at(&entry.newest),
                    number: entry.newest.ch_number,
                    resume_pct: None,
                },
            )
            .row(now),
        );
    }
    // A serial that is being read and has waiting arrivals is already on
    // the roll, as one of them: it is not said twice. The resume row is for
    // the one the owner is part-way through with nothing new of its own.
    if let Some(item) = &reading
        && let Some(work) = works.remove(&item.work_id)
    {
        let parts = u32::try_from(item.new_unread_count.max(0)).unwrap_or(u32::MAX);
        rows.push(
            serial(
                &work,
                &library_row(item),
                sources.get(&item.work_id),
                registry,
                Arrival {
                    parts,
                    published_at: item.last_update_at.map_or(now, Timestamp::as_secs),
                    number: None,
                    resume_pct: Some(resume_percent(item.current_progress)),
                },
            )
            .row(now),
        );
    }
    Ok(rows)
}

fn minutes_until(at: Timestamp, now: i64) -> u32 {
    let secs = (at.as_secs() - now).max(0);
    // The check runs within the minute it is due in.
    u32::try_from((secs + 59) / 60).unwrap_or(u32::MAX).max(1)
}

/// What the masthead and the lines under it say: how many serials are
/// watched, since when, when the next check falls due, who is failing, and
/// how many arrivals are unread in all.
async fn figures(
    store: &Store,
    registry: &Registry,
    now: i64,
) -> Result<(u32, i64, u32, Option<DegradedVm>, u32)> {
    let totals = store.library().totals().await?;
    let watched = u32::try_from(totals.works.max(0)).unwrap_or(u32::MAX);
    let unread = u32::try_from(totals.new_unread.max(0)).unwrap_or(u32::MAX);
    let first_tracked = store
        .library()
        .first_tracked()
        .await?
        .map_or(now, Timestamp::as_secs);
    let next_check_min = store
        .sources()
        .next_poll()
        .await?
        .map_or(1, |at| minutes_until(at, now));
    let degraded = store
        .sources()
        .degraded()
        .await?
        .into_iter()
        .next()
        .map(|(provider, works)| DegradedVm {
            source: source_name(&provider, registry),
            works_waiting: u32::try_from(works.max(0)).unwrap_or(u32::MAX),
        });
    Ok((watched, first_tracked, next_check_min, degraded, unread))
}

/// How many issues are read at once. The parts of an issue are read together,
/// so one issue holds up to three connections of the store's pool while it
/// is; on a pool of eight, two issues at a time leave room for everything
/// else, and no issue can be left waiting for a connection another is
/// holding while it waits itself.
static READS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

/// The current issue, from the store.
pub async fn load(store: &Store, registry: &Registry, now: i64) -> Result<InboxVm> {
    let _permit = READS.acquire().await.map_err(|_| Error::Cancelled)?;
    // The roll's arrivals, the serial being read and the figures under the
    // masthead depend on nothing of each other: they are read at once.
    let (waiting, reading, figures) = tokio::try_join!(
        waiting(store),
        reading_now(store),
        figures(store, registry, now)
    )?;
    let rows = rows(store, registry, waiting, reading, now).await?;
    let (watched, first_tracked, next_check_min, degraded, unread) = figures;
    let mut vm = assemble_inbox(now, first_tracked, watched, next_check_min, degraded, rows);
    // The rail's count is every unread arrival, not only those on the roll.
    vm.unread_total = unread;
    Ok(vm)
}

/// What [`set_read`] changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadChange {
    /// The serial the chapters belong to.
    pub work_id: WorkId,
    /// Chapters that changed.
    pub chapters: usize,
}

/// Marks a serial's unread arrivals read; or, the other way, brings its
/// newest read chapter back as unread (what Undo asks for).
pub async fn set_read(store: &Store, id: &str, read: bool, now: Timestamp) -> Result<ReadChange> {
    let work_id = work_of(id)?;
    if !read {
        return bring_back(store, work_id, now).await;
    }
    let mut changed = Vec::new();
    let mut cursor = None;
    loop {
        let page = store
            .inbox()
            .page(&InboxQuery {
                unread_only: true,
                kind: None,
                cursor: cursor.clone(),
                limit: PAGE,
            })
            .await?;
        changed.extend(
            page.iter()
                .filter(|chapter| chapter.work_id == work_id)
                .map(|chapter| chapter.chapter_id),
        );
        let next = page.last().map(|chapter| KeysetCursor {
            key: KeyVal::Int(chapter.first_seen_at.as_micros()),
            id: chapter.chapter_id.0,
        });
        match next {
            Some(next) if !page.is_empty() && cursor.as_ref() != Some(&next) => cursor = Some(next),
            _ => break,
        }
    }
    let chapters = changed.len();
    if !changed.is_empty() {
        store.progress().mark_read_many(&changed, now).await?;
    }
    Ok(ReadChange { work_id, chapters })
}

/// Brings a serial's newest read chapter back as unread. A serial with
/// nothing read gives back its newest chapter.
async fn bring_back(store: &Store, work_id: WorkId, now: Timestamp) -> Result<ReadChange> {
    let Some(source) = store
        .sources()
        .list_for_work(work_id)
        .await?
        .into_iter()
        .find(|source| source.is_primary)
    else {
        return Ok(ReadChange {
            work_id,
            chapters: 0,
        });
    };
    let chapters = store.chapters().list_for_source(source.id).await?;
    let Some(back) = chapters
        .iter()
        .filter(|chapter| chapter.read_at.is_some())
        .max_by_key(|chapter| chapter.ord)
        .or_else(|| chapters.iter().max_by_key(|chapter| chapter.ord))
    else {
        return Ok(ReadChange {
            work_id,
            chapters: 0,
        });
    };
    store.progress().mark_unread(back.id, now).await?;
    Ok(ReadChange {
        work_id,
        chapters: 1,
    })
}

/// Asks every enabled source of `provider` to check now. Answers how many
/// were asked; zero when no source of that provider is tracked.
pub async fn retry_provider(store: &Store, sync: &Sync, provider: &str) -> Result<usize> {
    let sources = store.sources().list_enabled(i64::MAX).await?;
    let mut asked = 0;
    for source in sources.iter().filter(|source| source.provider == provider) {
        sync.check_now(source.id).await?;
        asked += 1;
    }
    Ok(asked)
}

/// The provider a name on the page belongs to, when a source of it is
/// tracked.
pub async fn provider_named(
    store: &Store,
    name: &str,
    registry: &Registry,
) -> Result<Option<String>> {
    let sources = store.sources().list_enabled(i64::MAX).await?;
    let mut providers: Vec<String> = Vec::new();
    for source in &sources {
        if !providers.contains(&source.provider) {
            providers.push(source.provider.clone());
        }
    }
    Ok(providers.into_iter().find(|provider| {
        source_name(provider, registry).eq_ignore_ascii_case(name.trim()) || provider == name
    }))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use std::collections::BTreeMap as Map;
    use wf_core::kinds::{Kind, LibraryStatus};
    use wf_store::{NewChapter, NewSource, NewWork, ProgressOrigin};

    /// A store with one tracked Royal Road serial of three chapters, the
    /// first `read` of them read. With `backlog`, the chapters predate
    /// tracking: they are catch-up reading, not arrivals.
    async fn serial(store: &Store, read: usize, backlog: bool) -> WorkId {
        let now = Timestamp::now();
        let work = store
            .works()
            .insert(
                &NewWork {
                    kind: Kind::Text,
                    title: "Mother of Learning".to_owned(),
                    title_sort: None,
                    author: "nobody103".to_owned(),
                    description: String::new(),
                    cover_key: None,
                    publish_status: PublishStatus::Ongoing,
                    started_at: None,
                    aliases: Vec::new(),
                    tags: Vec::new(),
                    ext_ids: Map::new(),
                    legacy_kind: None,
                    legacy_id: None,
                },
                now,
            )
            .await
            .unwrap();
        let source = store
            .sources()
            .insert(
                &NewSource {
                    work_id: work,
                    provider: "royalroad".to_owned(),
                    ext_id: "21220".to_owned(),
                    url: "https://www.royalroad.com/fiction/21220".to_owned(),
                    title: None,
                    author: None,
                    description: None,
                    cover_url: String::new(),
                    kind: Kind::Text,
                    publish_status: PublishStatus::Ongoing,
                    is_primary: true,
                    priority: 0,
                    enabled: true,
                },
                now,
            )
            .await
            .unwrap();
        if !backlog {
            store
                .library()
                .track(work, LibraryStatus::Reading, now)
                .await
                .unwrap();
        }
        let chapters: Vec<NewChapter> = (1..=3u32)
            .map(|number| NewChapter {
                ch_key: format!("ch-{number}"),
                url: Some(format!(
                    "https://www.royalroad.com/fiction/21220/chapter/{number}"
                )),
                title: Some(format!("Chapter {number}")),
                ch_number: Some(f64::from(number)),
                volume: None,
                published_at: None,
                word_count: Some(4_000),
                page_count: None,
                ord: i64::from(number),
                extras: serde_json::Value::Null,
                first_seen_at: now,
                is_backlog: backlog,
            })
            .collect();
        store
            .chapters()
            .upsert_batch(source, &chapters, now)
            .await
            .unwrap();
        if backlog {
            // Tracking after they exist is what makes them predate it.
            store
                .library()
                .track(work, LibraryStatus::Reading, now)
                .await
                .unwrap();
        }
        let stored = store.chapters().list_for_source(source).await.unwrap();
        for chapter in stored.iter().take(read) {
            store.progress().mark_read(chapter.id, now).await.unwrap();
        }
        work
    }

    async fn store() -> (tempfile::TempDir, Store, Registry) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_sqlite(dir.path().join("wfp.db")).await.unwrap();
        store.migrate().await.unwrap();
        let registry = wf_engines::build_registry(None).unwrap().registry;
        (dir, store, registry)
    }

    /// The parts of an issue are read together, so two issues at a time hold
    /// connections at once; many asked at once must all still arrive.
    #[tokio::test]
    async fn many_issues_asked_at_once_all_arrive() {
        let (_dir, store, registry) = store().await;
        serial(&store, 2, false).await;
        let now = Timestamp::now().as_secs();
        let mut asked = tokio::task::JoinSet::new();
        for _ in 0..24 {
            let store = store.clone();
            let registry = registry.clone();
            asked.spawn(async move { load(&store, &registry, now).await });
        }
        let mut arrived = 0;
        while let Some(issue) = asked.join_next().await {
            let issue = issue.unwrap().unwrap();
            assert_eq!(issue.watched, 1);
            assert_eq!(issue.groups[0].rows.len(), 1);
            arrived += 1;
        }
        assert_eq!(arrived, 24);
    }

    #[tokio::test]
    async fn the_issue_shows_what_arrived_and_still_waits() {
        let (_dir, store, registry) = store().await;
        let now = Timestamp::now().as_secs();
        let work = serial(&store, 1, false).await;

        let vm = load(&store, &registry, now).await.unwrap();
        assert_eq!(vm.watched, 1);
        assert!(vm.resume.is_none(), "the owner stopped nowhere yet");
        assert_eq!(vm.groups.len(), 1, "{:?}", vm.groups);
        let row = &vm.groups[0].rows[0];
        assert_eq!(row.id, row_id(work));
        assert_eq!(row.title, "Mother of Learning");
        assert_eq!(row.lead, SourceLead::RoyalRoad);
        assert_eq!(row.new_parts, 2);
        assert_eq!(row.plate, "3", "the newest waiting part");
        assert!(row.unread);
        assert!(
            row.facts.iter().any(|fact| fact == "1 of 3 read"),
            "{:?}",
            row.facts
        );
        assert_eq!(row.source_href, "https://www.royalroad.com/fiction/21220");
        assert_eq!(vm.unread_total, 2);
        assert_eq!(vm.today.chapters, 2);
        assert_eq!(vm.today.stories, 1);

        // Marking the row read files it out; Undo brings one chapter back.
        let change = set_read(&store, &row.id, true, Timestamp::now())
            .await
            .unwrap();
        assert_eq!(change.chapters, 2);
        let vm = load(&store, &registry, now).await.unwrap();
        assert!(vm.groups.is_empty(), "{:?}", vm.groups);
        assert_eq!(vm.unread_total, 0);
        let back = set_read(&store, &row.id, false, Timestamp::now())
            .await
            .unwrap();
        assert_eq!(back.chapters, 1);
        let vm = load(&store, &registry, now).await.unwrap();
        assert_eq!(vm.unread_total, 1);
        assert_eq!(vm.groups[0].rows[0].new_parts, 1);
    }

    #[tokio::test]
    async fn a_serial_part_way_through_is_the_resume_row() {
        let (_dir, store, registry) = store().await;
        let work = serial(&store, 1, true).await;
        let now = Timestamp::now();
        let chapters = store
            .chapters()
            .list_for_source(store.sources().list_for_work(work).await.unwrap()[0].id)
            .await
            .unwrap();
        let second = chapters.iter().find(|chapter| chapter.ord == 2).unwrap();
        store
            .progress()
            .set_progress(&[second.id], 0.62, None, ProgressOrigin::Local, now)
            .await
            .unwrap();

        // Nothing of it is news, so the roll is empty and it is resumed.
        let vm = load(&store, &registry, now.as_secs()).await.unwrap();
        assert!(vm.groups.is_empty(), "{:?}", vm.groups);
        let resume = vm.resume.as_ref().expect("a resume row");
        assert_eq!(resume.resume_pct, Some(62));
        assert_eq!(resume.id, row_id(work));
        assert_eq!(resume.lead, SourceLead::RoyalRoad);
        assert!(
            resume
                .facts
                .iter()
                .any(|fact| fact.contains("resume · 62% in")),
            "{:?}",
            resume.facts
        );
        assert!(!vm.all_rows().iter().any(|row| row.id == resume.id));
    }

    #[test]
    fn every_builtin_engine_has_its_own_lead_and_a_custom_one_its_name() {
        let registry = wf_engines::build_registry(None).unwrap().registry;
        for engine in registry.all() {
            let (lead, custom) = lead_of(engine.descriptor().provider.as_str(), &registry);
            assert!(
                !matches!(lead, SourceLead::Custom(_)),
                "{}",
                engine.descriptor().provider.as_str()
            );
            assert_eq!(custom, None);
        }
        assert!(registry.all().len() >= 10);

        // A declarative provider draws from the cycle and is named by its file.
        let dir = tempfile::tempdir().unwrap();
        std::fs::copy(
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../docs/provider.example.toml"
            ),
            dir.path().join("example.toml"),
        )
        .unwrap();
        let registry = wf_engines::build_registry(Some(dir.path()))
            .unwrap()
            .registry;
        let (lead, custom) = lead_of("example", &registry);
        assert!(matches!(lead, SourceLead::Custom(_)));
        assert!(custom.as_deref().is_some_and(|name| !name.is_empty()));
        assert_eq!(source_name("example", &registry), custom.unwrap());
        assert_eq!(source_name("spacebattles", &registry), "SpaceBattles");
    }

    #[test]
    fn plates_follow_the_serials_numbering() {
        assert_eq!(part_label(Some(12.0)), "12");
        assert_eq!(part_label(Some(12.3)), "12.3");
        assert_eq!(part_label(None), "");
    }

    #[test]
    fn a_row_id_names_its_work_and_nothing_else() {
        assert_eq!(row_id(WorkId(7)), "w7");
        assert_eq!(work_of("w7").unwrap(), WorkId(7));
        assert!(work_of("7").is_err());
        assert!(work_of("wseven").is_err());
        assert!(work_of("w-1").is_ok());
        assert_eq!(resume_percent(0.0), 0);
        assert_eq!(resume_percent(0.621), 62);
        assert_eq!(resume_percent(1.0), 99);
    }

    #[test]
    fn minutes_are_counted_up_and_never_to_zero() {
        let now = 10_000;
        let at = Timestamp::from_secs(now);
        let minute = std::time::Duration::from_secs(60);
        assert_eq!(minutes_until(at, now), 1);
        assert_eq!(
            minutes_until(at.plus(std::time::Duration::from_secs(1)), now),
            1
        );
        assert_eq!(minutes_until(at.plus(minute), now), 1);
        assert_eq!(
            minutes_until(at.plus(minute + std::time::Duration::from_secs(1)), now),
            2
        );
        assert_eq!(
            minutes_until(at.minus(std::time::Duration::from_secs(500)), now),
            1
        );
    }
}
