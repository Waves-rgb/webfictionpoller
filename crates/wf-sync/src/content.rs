//! Chapter content: offline policies, the `fetch_content` / `fetch_pages`
//! jobs and content on demand (DESIGN §5-§7).
//!
//! One code path serves all three entry points:
//!
//! - an offline-policy job (`new` fetches chapters as they are discovered,
//!   `all` backfills everything missing),
//! - a `fetch_content` / `fetch_pages` job from the queue,
//! - a reader opening an uncached chapter ([`ContentGate`]: single-flight
//!   per chapter, bounded by a deadline, emits `ChapterContentReady`).
//!
//! Text is sanitised once with [`wf_content::sanitize::clean_chapter_html`]
//! and stored in the blob store; inline images are downloaded through the
//! port and stored under their URL-derived keys. Comic chapters resolve
//! their page manifest (lazily through `engine.resolve_pages` when the
//! manifest carries only a hint) and materialise every page.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use url::Url;
use wf_content::StoredPage;
use wf_content::blob::{BlobKind, BlobMeta};
use wf_content::sanitize::clean_chapter_html;
use wf_core::events::{EventKind, ReadyData};
use wf_core::ids::ChapterId;
use wf_core::kinds::{ArchivePolicy, Kind};
use wf_core::time::Timestamp;
use wf_core::{Error, Result};
use wf_engine::context::Ctx;
use wf_engine::types::{ChapterBody, ChapterRef, ContentState, Fetched, PageManifest};
use wf_store::{Chapter, ChapterUpdate, NewBlob, NewPage, Page, PageState, Store};

use crate::handler::{
    ApplyPolicyJob, ContentJob, JobContext, JobHandler, PagesJob, job_kinds, parse_payload,
    payload_to_value,
};
use crate::sync::Shared;

/// The `fetch_content` handler.
pub(crate) struct ContentHandler;

#[async_trait]
impl JobHandler for ContentHandler {
    async fn run(&self, cx: &JobContext<'_>, payload: &Value) -> Result<()> {
        let job: ContentJob = parse_payload(payload)?;
        run_content_job(cx, job.chapter_id).await
    }
}

/// The `fetch_pages` handler.
pub(crate) struct PagesHandler;

#[async_trait]
impl JobHandler for PagesHandler {
    async fn run(&self, cx: &JobContext<'_>, payload: &Value) -> Result<()> {
        let job: PagesJob = parse_payload(payload)?;
        run_content_job(cx, job.chapter_id).await
    }
}

/// The library row of the work a chapter belongs to, when it is tracked.
async fn library_of_chapter(
    store: &Store,
    chapter_id: ChapterId,
) -> Result<Option<wf_store::LibraryRow>> {
    let Some(chapter) = store.chapters().get(chapter_id).await? else {
        return Ok(None);
    };
    let Some(source) = store.sources().get(chapter.source_id).await? else {
        return Ok(None);
    };
    store.library().get(source.work_id).await
}

/// Runs one content job. When the reader is already fetching this chapter
/// on demand, the job waits for that fetch instead of asking the site twice.
///
/// A work dropped from the shelves is not fetched for in the background,
/// however its job was queued: nothing more of it is asked of any site until
/// it is restored. (Opening one of its chapters still fetches that chapter
/// on demand — there the owner is asking, not the queue.)
async fn run_content_job(cx: &JobContext<'_>, chapter_id: ChapterId) -> Result<()> {
    if library_of_chapter(cx.store, chapter_id)
        .await?
        .is_some_and(|library| library.dropped_at.is_some())
    {
        tracing::debug!(chapter = chapter_id.0, "not fetched: the work is dropped");
        return Ok(());
    }
    if let Some(result) = cx
        .content_gate
        .await_in_flight(chapter_id, cx.deadline)
        .await
    {
        return result.map(|_| ());
    }
    fetch_chapter_content(&cx.as_deps(), chapter_id, cx.deadline, cx.token.clone())
        .await
        .map(|_| ())
}

/// The storage/service bundle content fetching needs, shared between the job
/// path (a `JobContext`) and the on-demand path (no job involved).
pub(crate) struct ContentDeps<'a> {
    /// Storage.
    pub store: &'a Store,
    /// Event bus.
    pub bus: &'a crate::bus::EventBus,
    /// The outbound-fetch port.
    pub fetcher: &'a Arc<dyn wf_core::fetch::Fetcher>,
    /// Engines.
    pub registry: &'a wf_engine::Registry,
    /// Per-provider credentials.
    pub creds: &'a dyn crate::handler::CredentialsSource,
    /// The blob store.
    pub blobs: &'a Arc<wf_content::BlobStore>,
    /// Image downloader.
    pub images: &'a wf_content::ImageFetcher,
    /// Page materialiser.
    pub pages: &'a wf_content::PageStore,
}

impl<'a> ContentDeps<'a> {
    /// Bundles everything a job context carries.
    #[must_use]
    pub fn from_cx(cx: &'a JobContext<'a>) -> Self {
        Self {
            store: cx.store,
            bus: cx.bus,
            fetcher: cx.fetcher,
            registry: cx.registry,
            creds: cx.creds,
            blobs: cx.blobs,
            images: cx.images,
            pages: cx.pages,
        }
    }
}

impl JobContext<'_> {
    /// The content-fetching subset of this context.
    pub(crate) fn as_deps(&self) -> ContentDeps<'_> {
        ContentDeps::from_cx(self)
    }
}

/// The readable content of a chapter.
#[derive(Debug, Clone, PartialEq)]
pub enum ContentRef {
    /// Sanitised HTML in the blob store (the HTML references images as
    /// `/img/{key}`).
    Text {
        /// The blob key of the sanitised HTML.
        blob_key: String,
    },
    /// A materialised comic chapter: every page's blob is stored.
    Pages(Vec<Page>),
    /// The engine cannot provide this chapter (paywalled, link-out, ...).
    Unavailable {
        /// Why, for the UI.
        reason: String,
    },
}

/// The content already stored for `chapter_id`, if any (no fetch).
pub(crate) async fn ready_content(
    store: &Store,
    chapter_id: ChapterId,
) -> Result<Option<ContentRef>> {
    let Some(chapter) = store.chapters().get(chapter_id).await? else {
        return Ok(None);
    };
    if let Some(key) = chapter.content_key.clone() {
        return Ok(Some(ContentRef::Text { blob_key: key }));
    }
    let pages = store.pages().list(chapter_id).await?;
    if pages.is_empty() {
        Ok(None)
    } else {
        Ok(Some(ContentRef::Pages(pages)))
    }
}

/// Fetches a chapter's content through its engine and stores it.
///
/// Emits `ChapterContentReady` (text) or `PagesReady` (comics) when a fetch
/// actually happened. Errors set `content_error` first and are then returned
/// to the caller (the runner maps them onto reschedule/backoff).
pub(crate) async fn fetch_chapter_content(
    deps: &ContentDeps<'_>,
    chapter_id: ChapterId,
    deadline: Instant,
    token: CancellationToken,
) -> Result<ContentRef> {
    let store = deps.store;
    let Some(chapter) = store.chapters().get(chapter_id).await? else {
        return Err(Error::NotFound(format!("chapter {chapter_id} is gone")));
    };
    let Some(source) = store.sources().get(chapter.source_id).await? else {
        return Err(Error::NotFound(format!(
            "source of chapter {chapter_id} is gone"
        )));
    };
    let provider = wf_core::ids::ProviderId::custom(source.provider.clone());
    let engine = deps
        .registry
        .get(&provider)
        .ok_or_else(|| Error::NotFound(format!("no engine for provider {}", source.provider)))?
        .clone();
    let auth = deps
        .creds
        .for_provider(&source.provider)
        .await?
        .unwrap_or_default();
    let mut ctx = Ctx {
        fetcher: &**deps.fetcher,
        creds: Some(&auth.creds).filter(|c| !c.is_empty()),
        options: auth.options,
        deadline,
        token,
        provider,
    };
    let src_ref = source_ref_of(&source)?;
    let chref = chapter_ref_of(&chapter);

    let fetched = engine
        .content(&mut ctx, &src_ref, &chref, content_prev(&chapter).as_ref())
        .await;
    match fetched {
        Err(Error::Cancelled) => Err(Error::Cancelled),
        // Not attempted (our own pacing refused it): the chapter keeps its
        // record; the job comes back when the request can go.
        Err(err @ Error::Deferred { .. }) => Err(err),
        Err(err) => {
            store
                .chapters()
                .set_content_error(chapter_id, &err.to_string(), Timestamp::now())
                .await?;
            emit_ready(deps, &chapter, false, Some(&err.to_string()), false).await;
            Err(err)
        }
        Ok(Fetched::NotModified) => {
            // Revalidated and unchanged: whatever is stored is current.
            ready_content(store, chapter_id)
                .await?
                .ok_or_else(|| Error::UnexpectedContent {
                    url: source.url.clone(),
                    reason: "origin answered 304 with no content stored".into(),
                })
        }
        Ok(Fetched::Modified(ChapterBody::Text(fragment))) => {
            let key = store_text(deps, &chapter, &source, &fragment, &mut ctx).await?;
            Ok(ContentRef::Text { blob_key: key })
        }
        Ok(Fetched::Modified(ChapterBody::Pages(manifest))) => {
            let pages = store_pages(deps, &chapter, &source, &chref, manifest, &mut ctx).await?;
            Ok(ContentRef::Pages(pages))
        }
        Ok(Fetched::Modified(ChapterBody::Unavailable { reason })) => {
            let message = format!("unavailable: {reason}");
            store
                .chapters()
                .set_content_error(chapter_id, &message, Timestamp::now())
                .await?;
            emit_ready(deps, &chapter, false, Some(&message), false).await;
            Ok(ContentRef::Unavailable { reason })
        }
    }
}

/// `Some(state)` when the chapter has a stored content hash to revalidate
/// against. Note the contract gap: `engine.content` returns the new body but
/// not the new `ContentState`, so validators cannot round-trip per chapter;
/// the stored hash is the cleaned body's fingerprint.
fn content_prev(chapter: &Chapter) -> Option<ContentState> {
    chapter.content_hash.as_ref().map(|hash| ContentState {
        validators: None,
        body_hash: Some(hash.clone()),
    })
}

/// Builds the engine's source reference from a source row.
fn source_ref_of(source: &wf_store::Source) -> Result<wf_engine::types::SourceRef> {
    let url = Url::parse(&source.url)?;
    Ok(wf_engine::types::SourceRef::new(
        wf_core::ids::ProviderId::custom(source.provider.clone()),
        source.ext_id.clone(),
        url,
    ))
}

/// Builds the engine's chapter reference from a chapter row.
fn chapter_ref_of(chapter: &Chapter) -> ChapterRef {
    let mut chref = ChapterRef::new(
        chapter.ch_key.clone(),
        chapter.title.clone().unwrap_or_default(),
    );
    chref.url = chapter.url.as_ref().and_then(|u| Url::parse(u).ok());
    chref.number = chapter.ch_number;
    chref.volume.clone_from(&chapter.volume);
    chref.published_at = chapter.published_at;
    chref.word_count = chapter.word_count.and_then(|w| u32::try_from(w).ok());
    chref.pages = chapter.page_count.and_then(|p| u32::try_from(p).ok());
    chref
}

/// Sanitises and stores a text chapter: images downloaded first, then the
/// HTML blob, then the chapter's content pointer. Returns the blob key.
async fn store_text(
    deps: &ContentDeps<'_>,
    chapter: &Chapter,
    source: &wf_store::Source,
    fragment: &wf_engine::types::HtmlFragment,
    ctx: &mut Ctx<'_>,
) -> Result<String> {
    let base = fragment
        .base_url
        .clone()
        .or_else(|| Url::parse(&source.url).ok())
        .ok_or_else(|| Error::InvalidInput("content has no base URL".into()))?;
    let cleaned = clean_chapter_html(&fragment.html, &base);

    // Inline images: best-effort, a broken image must not fail the chapter.
    let stored_images = deps.images.fetch_images(ctx, &cleaned.images).await;
    let now = Timestamp::now();
    for image in &stored_images {
        catalogue_blob(
            deps.store,
            &image.key,
            "image",
            image.size,
            image.content_type,
            now,
        )
        .await?;
    }

    let mut meta = BlobMeta::new();
    meta.set("chapter", &chapter.ch_key);
    meta.set("source", &source.provider);
    let blob = deps
        .blobs
        .put_async(
            BlobKind::Text,
            "text/html",
            cleaned.html.clone().into_bytes(),
            meta,
        )
        .await?;
    catalogue_blob(deps.store, &blob.key, "text", blob.size, "text/html", now).await?;

    // Fingerprint of the sanitised body (the stored-content hash).
    let hash = wf_engine::client::body_hash(cleaned.html.as_bytes());
    deps.store
        .chapters()
        .set_content(
            chapter.id,
            &blob.key,
            &hash,
            Some(i64::from(cleaned.word_count)),
            now,
        )
        .await?;
    emit_ready(deps, chapter, true, None, false).await;
    Ok(blob.key)
}

/// Resolves a page manifest (through `engine.resolve_pages` when it only
/// carries a hint), materialises every page and writes the page rows.
/// Returns the stored pages.
async fn store_pages(
    deps: &ContentDeps<'_>,
    chapter: &Chapter,
    source: &wf_store::Source,
    chref: &ChapterRef,
    manifest: PageManifest,
    ctx: &mut Ctx<'_>,
) -> Result<Vec<Page>> {
    let provider = wf_core::ids::ProviderId::custom(source.provider.clone());
    let engine = deps
        .registry
        .get(&provider)
        .ok_or_else(|| Error::NotFound(format!("no engine for provider {}", source.provider)))?
        .clone();
    let resolved = if manifest.pages.is_empty() {
        if let Some(hint) = manifest.hint.as_ref() {
            // The manifest only names the chapter; ask the engine for URLs.
            engine
                .resolve_pages(ctx, &source_ref_of(source)?, chref, hint)
                .await?
        } else {
            manifest
        }
    } else {
        manifest
    };

    let original_urls: HashMap<u32, String> = resolved
        .pages
        .iter()
        .filter_map(|p| p.url.as_ref().map(|u| (p.index, u.to_string())))
        .collect();
    let stored: Vec<StoredPage> = deps.pages.materialise(ctx, &resolved).await?;
    let now = Timestamp::now();
    let mut rows = Vec::with_capacity(stored.len());
    for page in &stored {
        deps.store
            .pages()
            .upsert(&NewPage {
                chapter_id: chapter.id,
                page_index: i64::from(page.index),
                url: original_urls.get(&page.index).cloned().unwrap_or_default(),
                src: json!({}),
                blob_key: Some(page.key.clone()),
                width: page.width.map(i64::from),
                height: page.height.map(i64::from),
                content_type: page.content_type.to_owned(),
                state: PageState::Ready,
                fetched_at: Some(now),
            })
            .await?;
        catalogue_blob(
            deps.store,
            &page.key,
            "page",
            page.size,
            page.content_type,
            now,
        )
        .await?;
        let stored_row = deps
            .store
            .pages()
            .get(chapter.id, i64::from(page.index))
            .await?
            .ok_or_else(|| Error::Storage(format!("page {} vanished after upsert", page.index)))?;
        rows.push(stored_row);
    }

    // Record the page count when the chapter never had one.
    if chapter.page_count.is_none() {
        let count = i64::try_from(stored.len()).unwrap_or(i64::MAX);
        deps.store
            .chapters()
            .update(
                chapter.id,
                &ChapterUpdate {
                    page_count: Some(Some(count)),
                    ..ChapterUpdate::default()
                },
                now,
            )
            .await?;
    }
    emit_ready(deps, chapter, true, None, true).await;
    Ok(rows)
}

/// Writes the blob catalogue row for a stored blob.
async fn catalogue_blob(
    store: &Store,
    key: &str,
    kind: &str,
    size: u64,
    content_type: &str,
    now: Timestamp,
) -> Result<()> {
    store
        .blobs()
        .put(&NewBlob {
            key: key.to_owned(),
            kind: kind.to_owned(),
            size: i64::try_from(size).unwrap_or(i64::MAX),
            content_type: content_type.to_owned(),
            created_at: now,
            last_access_at: None,
        })
        .await
}

/// Emits `ChapterContentReady` (text) or `PagesReady` (comics).
async fn emit_ready(
    deps: &ContentDeps<'_>,
    chapter: &Chapter,
    ok: bool,
    error: Option<&str>,
    pages: bool,
) {
    let data = serde_json::to_value(ReadyData {
        ok,
        error: error.map(ToOwned::to_owned),
    })
    .unwrap_or(Value::Null);
    let kind = if pages {
        EventKind::PagesReady
    } else {
        EventKind::ChapterContentReady
    };
    let event = wf_core::events::Event::new(kind, data).chapter(chapter.id);
    let _ = deps.bus.publish(event).await;
}

/// Enqueues content jobs for `candidates` under `policy` (DESIGN §7):
/// `New` fetches what the caller passed (the chapters just discovered),
/// `All` backfills everything still missing content. Comics get
/// `fetch_pages`, prose gets `fetch_content`.
pub(crate) async fn enqueue_content_jobs(
    store: &Store,
    bus: &crate::bus::EventBus,
    wake: &tokio::sync::Notify,
    kind: Kind,
    policy: ArchivePolicy,
    candidates: Vec<(ChapterId, Option<String>)>,
    now: Timestamp,
) -> Result<usize> {
    if policy == ArchivePolicy::None {
        return Ok(0);
    }
    let (job_kind, job_key_prefix) = match kind {
        Kind::Comic => (job_kinds::FETCH_PAGES, "pages"),
        Kind::Text => (job_kinds::FETCH_CONTENT, "content"),
    };
    let mut enqueued = 0;
    for (chapter_id, content_key) in candidates {
        if content_key.is_some() {
            continue; // already fetched
        }
        let new_job = wf_store::NewJob {
            kind: job_kind.to_owned(),
            dedupe_key: Some(format!("{job_key_prefix}:{}", chapter_id.0)),
            payload: if kind == Kind::Comic {
                payload_to_value(&PagesJob::new(chapter_id))?
            } else {
                payload_to_value(&ContentJob::new(chapter_id))?
            },
            run_at: now,
            priority: 100,
            max_attempts: 5,
        };
        if crate::sync::enqueue_and_notify(store, bus, wake, new_job)
            .await?
            .is_some()
        {
            enqueued += 1;
        }
    }
    Ok(enqueued)
}

/// The `apply_archive_policy` handler: the owner asked for the offline
/// copies the work's policy asks for, for everything it still lacks.
pub(crate) struct ApplyPolicyHandler;

#[async_trait]
impl JobHandler for ApplyPolicyHandler {
    async fn run(&self, cx: &JobContext<'_>, payload: &Value) -> Result<()> {
        let job: ApplyPolicyJob = parse_payload(payload)?;
        let queued = apply_policy(cx.store, cx.bus, cx.wake, job.work_id).await?;
        tracing::info!(work = job.work_id.0, queued, "offline policy applied");
        Ok(())
    }
}

/// Enqueues the offline-policy jobs of one work across all its sources.
pub(crate) async fn apply_archive_policy(
    shared: &Shared,
    work_id: wf_core::ids::WorkId,
) -> Result<usize> {
    apply_policy(&shared.store, &shared.bus, &shared.wake, work_id).await
}

/// [`apply_archive_policy`] over the pieces a job context carries.
pub(crate) async fn apply_policy(
    store: &Store,
    bus: &crate::bus::EventBus,
    wake: &tokio::sync::Notify,
    work_id: wf_core::ids::WorkId,
) -> Result<usize> {
    let library = store.library().get(work_id).await?;
    // A dropped work keeps every copy it has, and gains none: its policy
    // waits for it to come back.
    if library.as_ref().is_some_and(|l| l.dropped_at.is_some()) {
        return Ok(0);
    }
    let policy = library.map_or(ArchivePolicy::None, |l| l.archive_policy);
    if policy == ArchivePolicy::None {
        return Ok(0);
    }
    let Some(work) = store.works().get(work_id).await? else {
        return Ok(0);
    };
    // `New` covers the chapters that arrived after tracking; `All` is the
    // owner's explicit request for everything the work still lacks, failed
    // ones included. A comic chapter that already has its pages is left
    // alone under either.
    let candidates: Vec<(ChapterId, Option<String>)> = store
        .chapters()
        .lacking_content(work_id, policy == ArchivePolicy::All)
        .await?
        .into_iter()
        .filter(|(_, backlog)| policy == ArchivePolicy::All || !backlog)
        .map(|(id, _)| (id, None))
        .collect();
    enqueue_content_jobs(
        store,
        bus,
        wake,
        work.kind,
        policy,
        candidates,
        Timestamp::now(),
    )
    .await
}

// ---------------------------------------------------------------------------
// content on demand: single-flight per chapter
// ---------------------------------------------------------------------------

/// Message broadcast to joiners waiting on a leader's fetch.
type GateMessage = Result<ContentRef>;

/// Single-flight gate for on-demand content (DESIGN §7).
///
/// The first caller for a chapter becomes the leader and fetches; concurrent
/// callers subscribe to the leader's result. When the leader finishes, the
/// entry is removed, so a caller that arrives after completion takes the
/// fast path (or starts a fresh fetch if that fetch failed).
#[derive(Default)]
pub(crate) struct ContentGate {
    inflight: std::sync::Mutex<HashMap<i64, tokio::sync::broadcast::Sender<GateMessage>>>,
}

impl ContentGate {
    /// The result of a fetch already in flight for this chapter, when one is
    /// and it finishes by `until`; `None` otherwise (nothing in flight, it
    /// timed out, or its leader was dropped).
    pub(crate) async fn await_in_flight(
        &self,
        chapter_id: ChapterId,
        until: Instant,
    ) -> Option<GateMessage> {
        let mut receiver = {
            let map = self
                .inflight
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            map.get(&chapter_id.0)?.subscribe()
        };
        match tokio::time::timeout_at(tokio::time::Instant::from_std(until), receiver.recv()).await
        {
            Ok(Ok(result)) => Some(result),
            _ => None,
        }
    }

    /// Waits for a leader already fetching this chapter. `None` = become the
    /// leader yourself.
    fn join(&self, chapter_id: ChapterId) -> JoinDecision {
        let mut map = self
            .inflight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(tx) = map.get(&chapter_id.0) {
            JoinDecision::Waiter(tx.subscribe())
        } else {
            let (tx, _) = tokio::sync::broadcast::channel(4);
            map.insert(chapter_id.0, tx.clone());
            JoinDecision::Leader(tx)
        }
    }

    /// Removes the gate entry if it is still ours, then broadcasts the
    /// outcome.
    fn finish(
        &self,
        chapter_id: ChapterId,
        tx: &tokio::sync::broadcast::Sender<GateMessage>,
        result: &GateMessage,
    ) {
        {
            let mut map = self
                .inflight
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if map
                .get(&chapter_id.0)
                .is_some_and(|entry| entry.same_channel(tx))
            {
                map.remove(&chapter_id.0);
            }
        }
        let _ = tx.send(result.clone());
    }
}

enum JoinDecision {
    /// We run the fetch.
    Leader(tokio::sync::broadcast::Sender<GateMessage>),
    /// Someone is already running it.
    Waiter(tokio::sync::broadcast::Receiver<GateMessage>),
}

/// Fetches content on demand: single-flight per chapter, bounded by
/// `timeout`, emitting `ChapterContentReady` when a fetch happened.
///
/// Already-stored content is served directly. Returns
/// [`ContentRef::Unavailable`] for engines that cannot provide the chapter.
pub(crate) async fn ensure_content(
    shared: &Shared,
    chapter_id: ChapterId,
    timeout: Duration,
) -> Result<ContentRef> {
    if let Some(ready) = ready_content(&shared.store, chapter_id).await? {
        return Ok(ready);
    }
    let decision = shared.content_gate.join(chapter_id);
    match decision {
        JoinDecision::Leader(tx) => {
            let deps = ContentDeps {
                store: &shared.store,
                bus: &shared.bus,
                fetcher: &shared.fetcher,
                registry: &shared.registry,
                creds: &*shared.creds,
                blobs: &shared.blobs,
                images: &shared.images,
                pages: &shared.pages,
            };
            let deadline = Instant::now() + timeout;
            let token = CancellationToken::new();
            let result = fetch_chapter_content(&deps, chapter_id, deadline, token).await;
            shared.content_gate.finish(chapter_id, &tx, &result);
            result
        }
        JoinDecision::Waiter(mut rx) => {
            // The leader finished between the map lookup and the receive (or
            // the wait timed out): fall back to the store, which now has the
            // content if the fetch worked.
            if let Ok(Ok(result)) = tokio::time::timeout(timeout, rx.recv()).await {
                return result;
            }
            if let Some(ready) = ready_content(&shared.store, chapter_id).await? {
                return Ok(ready);
            }
            Err(Error::Timeout("content on demand".into()))
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn chapter_ref_maps_row_fields() {
        let chapter = Chapter {
            id: ChapterId(5),
            source_id: wf_core::ids::SourceId(1),
            ch_key: "42".into(),
            url: Some("https://example.test/c/42".into()),
            title: Some("Title".into()),
            ch_number: Some(42.0),
            volume: None,
            published_at: None,
            word_count: Some(1200),
            page_count: None,
            ord: 7,
            progress: 0.0,
            progress_at: None,
            read_at: None,
            progress_origin: None,
            progress_anchor: None,
            content_key: None,
            content_hash: None,
            content_at: None,
            content_error: None,
            extras: Value::Null,
            first_seen_at: Timestamp::UNIX_EPOCH,
            is_backlog: false,
        };
        let chref = chapter_ref_of(&chapter);
        assert_eq!(chref.key, "42");
        assert_eq!(chref.number, Some(42.0));
        assert_eq!(chref.word_count, Some(1200));
    }
}
