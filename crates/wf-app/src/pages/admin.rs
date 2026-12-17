//! `/admin`: the machinery under the issue, served from the store. The
//! view-models and the rendering live in `wf_ui::pages::admin`; this module
//! fills them from what the store answers, serves the JSON each island
//! refreshes from, and carries the two writes the API does not: saving
//! provider credentials (the password sealed first, never stored as it was
//! typed) and clearing one.
//!
//! Nothing secret reaches a page, a log line or a URL here: settings whose
//! key starts `atsu.` are redacted to names before they are rendered or
//! serialised; a token's plaintext is the API's one answer, which the page
//! never sees again; provider cookies and sealed secrets are "set" or "not
//! set".

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use wf_core::ids::{ChapterId, SourceId, WorkId};
use wf_core::kinds::SourceHealth;
use wf_core::time::Timestamp;
use wf_core::{Error, Result};
use wf_store::{LibraryQuery, LibrarySort, Store};
use wf_ui::pages::admin::{
    AccountsEndpoints, AccountsVm, AdminSection, AdminVms, BlobsVm, EngineVm, EnginesEndpoints,
    EnginesVm, EventVm, FigureVm, JobVm as JobRow, JobsEndpoints, JobsVm, ProviderVm,
    ProvidersEndpoints, ProvidersVm, SectionVm, SettingVm, SettingsEndpoints, SettingsVm, SourceVm,
    StorageEndpoints, StorageVm, TokenVm, UserVm,
};
use wf_ui::pages::admin::{redact_settings, run_label, size_label};
use wf_ui::pages::{admin_section_shell, admin_shell};

use super::Pages;
use super::shared::{PageQuery, SignedIn, csrf_of, gone_wrong, html, json_err, json_ok, theme_of};
use crate::inbox::lead_of;

/// How many attention sources the page lists before it says "and N more".
const ATTENTION_SHOWN: usize = 40;

/// How many switched-off sources the Engines page lists.
const SWITCHED_OFF_SHOWN: usize = 40;

/// How many jobs the page shows.
const JOBS_SHOWN: usize = 200;

/// How many recent events the activity list carries.
const EVENTS_SHOWN: i64 = 25;

/// How long the storage figures stay trusted before they are counted again.
const STORAGE_TTL: Duration = Duration::from_secs(60);

/// The routes, for a signed-in browser.
pub(super) fn routes() -> Router<Arc<Pages>> {
    Router::new()
        .route("/admin", get(admin_page))
        .route("/admin/{section}", get(admin_section))
        .route("/admin/data/engines", get(engines_data))
        .route("/admin/data/jobs", get(jobs_data))
        .route("/admin/data/storage", get(storage_data))
        .route("/admin/data/settings", get(settings_data))
        .route("/admin/data/accounts", get(accounts_data))
        .route("/admin/data/providers", get(providers_data))
        .route("/admin/providers/{provider}", post(provider_save))
        .route(
            "/admin/providers/{provider}/clear-password",
            post(provider_clear_password),
        )
}

// ---------------------------------------------------------------- the page ---

async fn admin_page(
    State(pages): State<Arc<Pages>>,
    auth: SignedIn,
    Query(query): Query<PageQuery>,
    headers: HeaderMap,
) -> Response {
    let (theme, cookie) = theme_of(&query, &headers);
    let now = now_secs();
    let store = &pages.web.store;
    let registry = &pages.web.registry;
    let vms = AdminVms {
        engines: engines_vm(store, registry).await,
        jobs: jobs_vm(store, &pages.web, now).await,
        storage: storage_vm(store, pages.web.blobs.root(), false).await,
        settings: settings_vm(store).await,
        accounts: accounts_vm(store, auth.0.0.user_id()).await,
        providers: providers_vm(store, registry).await,
    };
    let unread = unread_count(store).await;
    match unread {
        Ok(unread) => html(
            admin_shell(theme, &csrf_of(&auth.0.0), false, Some(unread), &vms),
            StatusCode::OK,
            cookie,
        ),
        Err(err) => {
            tracing::error!(error = %err, "the admin page could not be read");
            gone_wrong(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Admin could not be read",
                "The library did not answer. The log says why; nothing was lost.",
            )
        }
    }
}

async fn admin_section(
    State(pages): State<Arc<Pages>>,
    auth: SignedIn,
    Path(section): Path<String>,
    Query(query): Query<PageQuery>,
    headers: HeaderMap,
) -> Response {
    let Some(section) = AdminSection::parse(&section) else {
        return gone_wrong(
            StatusCode::NOT_FOUND,
            "No such page",
            "Nothing is served at this address. The sections of admin are on /admin.",
        );
    };
    let (theme, cookie) = theme_of(&query, &headers);
    let now = now_secs();
    let store = &pages.web.store;
    let registry = &pages.web.registry;
    let vm = match section {
        AdminSection::Engines => SectionVm::Engines(engines_vm(store, registry).await),
        AdminSection::Jobs => SectionVm::Jobs(jobs_vm(store, &pages.web, now).await),
        AdminSection::Storage => {
            SectionVm::Storage(storage_vm(store, pages.web.blobs.root(), false).await)
        }
        AdminSection::Settings => SectionVm::Settings(settings_vm(store).await),
        AdminSection::Accounts => SectionVm::Accounts(accounts_vm(store, auth.0.0.user_id()).await),
        AdminSection::Providers => SectionVm::Providers(providers_vm(store, registry).await),
        AdminSection::Interchange => SectionVm::Interchange,
    };
    let unread = unread_count(store).await;
    match unread {
        Ok(unread) => html(
            admin_section_shell(
                theme,
                &csrf_of(&auth.0.0),
                section,
                false,
                Some(unread),
                &vm,
            ),
            StatusCode::OK,
            cookie,
        ),
        Err(err) => {
            tracing::error!(error = %err, "the admin section could not be read");
            gone_wrong(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Admin could not be read",
                "The library did not answer. The log says why; nothing was lost.",
            )
        }
    }
}

fn now_secs() -> i64 {
    Timestamp::now().as_secs()
}

async fn unread_count(store: &Store) -> Result<u32> {
    let totals = store.library().totals().await?;
    Ok(u32::try_from(totals.new_unread.max(0)).unwrap_or(u32::MAX))
}

// ------------------------------------------------------------ island data ---

async fn engines_data(State(pages): State<Arc<Pages>>, _auth: SignedIn) -> Response {
    let vm = engines_vm(&pages.web.store, &pages.web.registry).await;
    json_section(vm)
}

async fn jobs_data(State(pages): State<Arc<Pages>>, _auth: SignedIn) -> Response {
    let vm = jobs_vm(&pages.web.store, &pages.web, now_secs()).await;
    json_section(vm)
}

async fn storage_data(State(pages): State<Arc<Pages>>, _auth: SignedIn) -> Response {
    let vm = storage_vm(&pages.web.store, pages.web.blobs.root(), true).await;
    json_section(vm)
}

async fn settings_data(State(pages): State<Arc<Pages>>, _auth: SignedIn) -> Response {
    let vm = settings_vm(&pages.web.store).await;
    json_section(vm)
}

async fn accounts_data(State(pages): State<Arc<Pages>>, auth: SignedIn) -> Response {
    let vm = accounts_vm(&pages.web.store, auth.0.0.user_id()).await;
    json_section(vm)
}

async fn providers_data(State(pages): State<Arc<Pages>>, _auth: SignedIn) -> Response {
    let vm = providers_vm(&pages.web.store, &pages.web.registry).await;
    json_section(vm)
}

/// One section's view-model as the island's refresh JSON — the same shape
/// the page's slot carries: the view-model's fields at the top level, with
/// `preview: false`.
fn json_section(vm: impl serde::Serialize) -> Response {
    let mut value = match serde_json::to_value(&vm) {
        Ok(value) => value,
        Err(err) => return json_err(Error::Storage(format!("serialising the section: {err}"))),
    };
    if let Some(object) = value.as_object_mut() {
        object.insert("preview".to_owned(), serde_json::Value::Bool(false));
    }
    json_ok(value)
}

// ---------------------------------------------------- engines and sources ---

/// Engine health over every enabled source, and the sources that need
/// attention, failing and throttled first.
async fn engines_vm(store: &Store, registry: &wf_engine::Registry) -> EnginesVm {
    let far_future = Timestamp::from_micros(i64::MAX);
    let vm = sources_health(store, registry, far_future, now_secs()).await;
    match vm {
        Ok(vm) => vm,
        Err(err) => {
            tracing::error!(error = %err, "engine health could not be read");
            EnginesVm {
                engines: Vec::new(),
                attention: Vec::new(),
                attention_more: 0,
                switched_off: Vec::new(),
                switched_off_more: 0,
                endpoints: real_engine_endpoints(),
            }
        }
    }
}

fn real_engine_endpoints() -> EnginesEndpoints {
    EnginesEndpoints {
        check_all: "/api/v2/poll".to_owned(),
        source_actions: "/api/v2/sources".to_owned(),
        data: "/admin/data/engines",
        events: "/api/v2/events",
    }
}

/// One engine's aggregated health row.
#[derive(Debug, Default)]
struct EngineAcc {
    sources: u32,
    healthy: u32,
    failing: u32,
    throttled: u32,
    last_error: Option<String>,
    last_ok: Option<Timestamp>,
}

/// The name a provider wears on the page (a custom engine's own, else the
/// builtin label, else the id).
fn provider_label(
    provider: &str,
    registry: &wf_engine::Registry,
) -> (wf_ui::components::SourceLead, String) {
    let (lead, custom) = lead_of(provider, registry);
    let label = custom.unwrap_or_else(|| {
        if matches!(lead, wf_ui::components::SourceLead::Custom(_)) {
            provider.to_owned()
        } else {
            lead.label().to_owned()
        }
    });
    (lead, label)
}

/// Engine health over the enabled sources, from one listing.
async fn sources_health(
    store: &Store,
    registry: &wf_engine::Registry,
    far_future: Timestamp,
    now: i64,
) -> Result<EnginesVm> {
    let sources = store.sources().due(far_future, 10_000).await?;
    let engines = engine_rows(&sources, registry, now);
    let rows = attention_rows(store, &sources, registry, now).await?;

    // The copies switched off, the newest first — the one just switched off
    // from this page is the one being looked for. One more than shown tells
    // whether there are more.
    let mut off = store
        .sources()
        .newest_switched_off(i64::try_from(SWITCHED_OFF_SHOWN + 1).unwrap_or(41))
        .await?;
    let switched_off_more =
        u32::try_from(off.len().saturating_sub(SWITCHED_OFF_SHOWN)).unwrap_or(u32::MAX);
    off.truncate(SWITCHED_OFF_SHOWN);
    let switched_off = source_vms(store, &off, registry, now, |_: &wf_store::Source| {
        ("disabled", "switched off")
    })
    .await?;
    Ok(EnginesVm {
        engines,
        attention: rows,
        attention_more: attention_more_of(&sources),
        switched_off,
        switched_off_more,
        endpoints: real_engine_endpoints(),
    })
}

/// How many attention sources stay behind the ones shown.
fn attention_more_of(sources: &[wf_store::Source]) -> u32 {
    let needing = sources
        .iter()
        .filter(|source| source.health != SourceHealth::Ok)
        .count();
    u32::try_from(needing.saturating_sub(ATTENTION_SHOWN)).unwrap_or(u32::MAX)
}

/// The engine aggregates: one row per provider, in page order.
fn engine_rows(
    sources: &[wf_store::Source],
    registry: &wf_engine::Registry,
    now: i64,
) -> Vec<EngineVm> {
    let mut order: Vec<String> = Vec::new();
    let mut by_provider: BTreeMap<String, EngineAcc> = BTreeMap::new();
    for source in sources {
        let entry = by_provider.entry(source.provider.clone()).or_default();
        entry.sources += 1;
        match source.health {
            SourceHealth::Ok => entry.healthy += 1,
            SourceHealth::RateLimited | SourceHealth::Blocked => entry.throttled += 1,
            _ => entry.failing += 1,
        }
        if !source.last_error.is_empty() {
            entry.last_error = Some(source.last_error.clone());
        }
        if source
            .last_ok_at
            .is_some_and(|at| entry.last_ok.is_none_or(|prev| at > prev))
        {
            entry.last_ok = source.last_ok_at;
        }
        if !order.contains(&source.provider) {
            order.push(source.provider.clone());
        }
    }
    order
        .into_iter()
        .filter_map(|provider| {
            let acc = by_provider.remove(&provider)?;
            let (lead, label) = provider_label(&provider, registry);
            Some(EngineVm {
                provider,
                label,
                lead,
                sources: acc.sources,
                healthy: acc.healthy,
                failing: acc.failing,
                throttled: acc.throttled,
                last_error: acc.last_error,
                last_ok: acc.last_ok.map(|at| relative(now, at.as_secs())),
            })
        })
        .collect()
}

/// The attention rows: failing first, then throttled, the work named.
async fn attention_rows(
    store: &Store,
    sources: &[wf_store::Source],
    registry: &wf_engine::Registry,
    now: i64,
) -> Result<Vec<SourceVm>> {
    let mut attention: Vec<&wf_store::Source> = sources
        .iter()
        .filter(|source| source.health != SourceHealth::Ok)
        .collect();
    attention.sort_by_key(|source| {
        u8::from(matches!(
            source.health,
            SourceHealth::RateLimited | SourceHealth::Blocked
        ))
    });
    let shown: Vec<wf_store::Source> = attention
        .into_iter()
        .take(ATTENTION_SHOWN)
        .cloned()
        .collect();
    source_vms(store, &shown, registry, now, |source| match source.health {
        SourceHealth::RateLimited => ("throttled", "waiting out a rate limit"),
        SourceHealth::Blocked => ("throttled", "blocked by the site"),
        SourceHealth::Restricted => ("failing", "sign-in or cookies required"),
        SourceHealth::NotFound => ("failing", "the work is no longer there"),
        SourceHealth::Gone => ("failing", "removed at the source"),
        _ => ("failing", "failing"),
    })
    .await
}

/// Sources as rows, the work named; `fault` says what is wrong with each,
/// as the state the island knows and the words the page uses.
async fn source_vms(
    store: &Store,
    shown: &[wf_store::Source],
    registry: &wf_engine::Registry,
    now: i64,
    fault: impl Fn(&wf_store::Source) -> (&'static str, &'static str),
) -> Result<Vec<SourceVm>> {
    let works: BTreeMap<WorkId, String> = store
        .works()
        .by_ids(&shown.iter().map(|s| s.work_id).collect::<Vec<_>>())
        .await?
        .into_iter()
        .map(|work| (work.id, work.title))
        .collect();
    Ok(shown
        .iter()
        .map(|source| {
            let (lead, label) = provider_label(&source.provider, registry);
            // A copy switched off carries no fault of its own: whatever its
            // last poll said is not what is wrong with it now.
            let (state, state_label) = if source.enabled {
                fault(source)
            } else {
                ("disabled", "switched off")
            };
            SourceVm {
                id: source.id.0.to_string(),
                work: works
                    .get(&source.work_id)
                    .cloned()
                    .unwrap_or_else(|| format!("work {}", source.work_id.0)),
                provider_label: label,
                lead,
                url: source.url.clone(),
                state: state.to_owned(),
                state_label: state_label.to_owned(),
                last_error: if source.last_error.is_empty() {
                    state_label.to_owned()
                } else {
                    source.last_error.clone()
                },
                last_tried: source.last_polled_at.map(|at| relative(now, at.as_secs())),
                enabled: source.enabled,
                primary: source.is_primary,
            }
        })
        .collect())
}

fn relative(now: i64, at: i64) -> String {
    wf_ui::pages::inbox::relative_time(now, at)
}

// -------------------------------------------------------------------- jobs ---

async fn jobs_vm(store: &Store, web: &wf_web::WebState, now: i64) -> JobsVm {
    let Some(port) = web.ports.jobs.clone() else {
        return JobsVm {
            jobs: Vec::new(),
            running: 0,
            waiting: 0,
            failed: 0,
            endpoints: real_job_endpoints(),
        };
    };
    let views = match port.list(JOBS_SHOWN).await {
        Ok(views) => views,
        Err(err) => {
            tracing::error!(error = %err, "the job queue could not be read");
            return JobsVm {
                jobs: Vec::new(),
                running: 0,
                waiting: 0,
                failed: 0,
                endpoints: real_job_endpoints(),
            };
        }
    };
    let rows = job_rows(store, &views, now).await.unwrap_or_default();
    let count_state = |state: &str| -> u32 {
        u32::try_from(rows.iter().filter(|row| row.state == state).count()).unwrap_or(u32::MAX)
    };
    let running = count_state("running");
    let waiting = count_state("queued");
    let failed = count_state("dead");
    JobsVm {
        jobs: rows,
        running,
        waiting,
        failed,
        endpoints: real_job_endpoints(),
    }
}

fn real_job_endpoints() -> JobsEndpoints {
    JobsEndpoints {
        data: "/admin/data/jobs",
        events: "/api/v2/events",
        actions: "/api/v2/admin/jobs".to_owned(),
    }
}

/// Decodes each job's payload into what it is for, by name.
async fn job_rows(
    store: &Store,
    views: &[wf_web::ports::JobView],
    now: i64,
) -> Result<Vec<JobRow>> {
    let names = JobNames::collect(store, views).await?;
    Ok(views
        .iter()
        .enumerate()
        .map(|(index, view)| job_row(view, index, &names, now))
        .collect())
}

/// What the queue's payloads name: works, sources, chapters, accounts,
/// pasted URLs — collected in batches so two hundred jobs cost a handful of
/// queries.
#[derive(Debug, Default)]
struct JobNames {
    works: BTreeMap<i64, String>,
    /// source id → (provider, work id).
    sources: BTreeMap<i64, (String, Option<WorkId>)>,
    /// chapter id → (title, source id).
    chapters: BTreeMap<i64, (Option<String>, i64)>,
    accounts: BTreeMap<i64, String>,
    track_urls: BTreeMap<i64, String>,
}

impl JobNames {
    async fn collect(store: &Store, views: &[wf_web::ports::JobView]) -> Result<JobNames> {
        use wf_sync::job_kinds;
        let mut names = JobNames::default();
        let mut work_ids: Vec<WorkId> = Vec::new();
        let mut chapter_ids: Vec<ChapterId> = Vec::new();
        let mut source_ids: Vec<SourceId> = Vec::new();
        let mut account_ids: Vec<i64> = Vec::new();
        for (index, view) in views.iter().enumerate() {
            match view.kind.as_str() {
                job_kinds::POLL_SOURCE | wf_sync::job_kinds::REFRESH_COVER => {
                    if let Some(id) = payload_id(&view.payload, "source_id") {
                        source_ids.push(SourceId(id));
                    }
                }
                job_kinds::FETCH_CONTENT | job_kinds::FETCH_PAGES => {
                    if let Some(id) = payload_id(&view.payload, "chapter_id") {
                        chapter_ids.push(ChapterId(id));
                    }
                }
                wf_web::ports::job_kinds::APPLY_ARCHIVE_POLICY | job_kinds::LINK_WORK => {
                    if let Some(id) = payload_id(&view.payload, "work_id") {
                        work_ids.push(WorkId(id));
                    }
                }
                "sync_account" => {
                    if let Some(id) = payload_id(&view.payload, "account_id") {
                        account_ids.push(id);
                    }
                }
                _ => {
                    if let Some(url) = view.payload.get("url").and_then(|v| v.as_str()) {
                        names
                            .track_urls
                            .insert(i64::try_from(index).unwrap_or(i64::MAX), url.to_owned());
                    }
                }
            }
        }
        for work in store.works().by_ids(&work_ids).await? {
            names.works.insert(work.id.0, work.title);
        }
        for id in &source_ids {
            if let Some(source) = store.sources().get(*id).await? {
                names
                    .sources
                    .insert(source.id.0, (source.provider.clone(), Some(source.work_id)));
            }
        }
        // A chapter names its work through its source; those works may not
        // have been in the payloads.
        for (title, source_id) in store
            .chapters()
            .by_ids(&chapter_ids)
            .await?
            .into_iter()
            .map(|chapter| (chapter.title, chapter.source_id))
        {
            if !names.sources.contains_key(&source_id.0)
                && let Some(source) = store.sources().get(source_id).await?
            {
                names
                    .sources
                    .insert(source.id.0, (source.provider.clone(), Some(source.work_id)));
            }
            names.chapters.insert(source_id.0, (title, source_id.0));
        }
        let mut indirect: Vec<WorkId> = names
            .sources
            .values()
            .filter_map(|(_, work)| *work)
            .filter(|id| !names.works.contains_key(&id.0))
            .collect();
        indirect.sort_unstable();
        indirect.dedup();
        for work in store.works().by_ids(&indirect).await? {
            names.works.insert(work.id.0, work.title);
        }
        for id in &account_ids {
            if let Some(account) = store.sync().account_get(*id).await? {
                names.accounts.insert(*id, account.label);
            }
        }
        Ok(names)
    }

    fn source(&self, source_id: i64) -> Option<String> {
        let (provider, work) = self.sources.get(&source_id)?;
        let work = work.and_then(|id| self.works.get(&id.0).cloned());
        Some(match work {
            Some(title) => format!("{title} — {provider}"),
            None => format!("a source at {provider}"),
        })
    }
}

/// One job as the page says it: what it is for, by name.
fn job_row(view: &wf_web::ports::JobView, index: usize, names: &JobNames, now: i64) -> JobRow {
    use wf_sync::job_kinds;
    let target = match view.kind.as_str() {
        job_kinds::POLL_SOURCE => {
            payload_id(&view.payload, "source_id").and_then(|id| names.source(id))
        }
        wf_sync::job_kinds::REFRESH_COVER => payload_id(&view.payload, "source_id")
            .and_then(|id| names.source(id))
            .map(|name| format!("cover — {name}")),
        job_kinds::FETCH_CONTENT | job_kinds::FETCH_PAGES => {
            payload_id(&view.payload, "chapter_id").and_then(|id| {
                names.chapters.get(&id).and_then(|(title, source_id)| {
                    let work = names.source(*source_id)?;
                    let chapter = title.clone().unwrap_or_else(|| format!("chapter {id}"));
                    Some(if view.kind == job_kinds::FETCH_PAGES {
                        format!("pages of {work} — {chapter}")
                    } else {
                        format!("{work} — {chapter}")
                    })
                })
            })
        }
        wf_web::ports::job_kinds::APPLY_ARCHIVE_POLICY | job_kinds::LINK_WORK => {
            payload_id(&view.payload, "work_id")
                .and_then(|id| names.works.get(&id).cloned())
                .map(|title| {
                    if view.kind == job_kinds::LINK_WORK {
                        format!("linking {title}")
                    } else {
                        format!("offline copies — {title}")
                    }
                })
        }
        "sync_account" => payload_id(&view.payload, "account_id")
            .and_then(|id| names.accounts.get(&id).cloned())
            .map(|label| format!("{label} — atsu.moe sync")),
        job_kinds::POLL_SWEEP => Some("every enabled source".to_owned()),
        job_kinds::GC => Some("old events and orphaned blobs".to_owned()),
        _ => names
            .track_urls
            .get(&i64::try_from(index).unwrap_or(i64::MAX))
            .cloned()
            .or_else(|| {
                view.payload
                    .get("title")
                    .and_then(|t| t.as_str())
                    .map(ToOwned::to_owned)
            })
            .map(|url| format!("tracking {url}")),
    }
    .unwrap_or_else(|| view.kind.clone());
    let kind_label = match view.kind.as_str() {
        job_kinds::POLL_SOURCE => "Poll",
        job_kinds::FETCH_CONTENT => "Fetch chapter",
        job_kinds::FETCH_PAGES => "Fetch pages",
        wf_sync::job_kinds::REFRESH_COVER => "Cover",
        job_kinds::POLL_SWEEP => "Check everything",
        job_kinds::TRACK_SOURCE => "Track",
        job_kinds::IMPORT_OPML => "OPML import",
        wf_web::ports::job_kinds::APPLY_ARCHIVE_POLICY => "Offline copies",
        job_kinds::LINK_WORK => "Link",
        job_kinds::GC => "Housekeeping",
        "sync_account" => "atsu.moe sync",
        _ => "Job",
    };
    let state = view.state.as_str().to_owned();
    let state_label = match view.state {
        wf_store::JobState::Queued => "Waiting",
        wf_store::JobState::Running => "Running",
        wf_store::JobState::Done => "Done",
        wf_store::JobState::Dead => "Given up",
    };
    JobRow {
        id: view.id.0.to_string(),
        kind: view.kind.clone(),
        kind_label: kind_label.to_owned(),
        target,
        state: state.clone(),
        state_label: state_label.to_owned(),
        attempts: format!("{} of {}", view.attempts.max(0), view.max_attempts.max(1)),
        run_label: run_label(now, Some(view.run_at.as_secs()), &state),
        last_error: view.last_error.clone().filter(|e| !e.is_empty()),
    }
}

/// The id a job payload names (`source_id`, `chapter_id`, …).
fn payload_id(payload: &serde_json::Value, key: &str) -> Option<i64> {
    payload.get(key).and_then(serde_json::Value::as_i64)
}

/// What the counting background task has most recently produced: `None`
/// means "not known yet", and the page renders the breathing dash.
#[derive(Debug, Clone)]
struct StorageCounted {
    at: Instant,
    /// Chapters whose content is stored (or a comic chapter with pages).
    local_copies: Option<i64>,
    /// Comic pages with a blob on disk.
    comic_pages: Option<i64>,
    /// Rows in the events table.
    events_kept: Option<i64>,
    /// The blobs directory's size and file count.
    blob_bytes: Option<u64>,
    blob_files: Option<u64>,
}

impl StorageCounted {
    /// Nothing counted yet: every figure unknown.
    fn empty() -> StorageCounted {
        StorageCounted {
            at: Instant::now(),
            local_copies: None,
            comic_pages: None,
            events_kept: None,
            blob_bytes: None,
            blob_files: None,
        }
    }
}

fn storage_cache() -> &'static Mutex<Option<StorageCounted>> {
    static CACHE: OnceLock<Mutex<Option<StorageCounted>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

fn storage_in_flight() -> &'static Mutex<bool> {
    static IN_FLIGHT: OnceLock<Mutex<bool>> = OnceLock::new();
    IN_FLIGHT.get_or_init(|| Mutex::new(false))
}

async fn storage_vm(store: &Store, blobs_root: &std::path::Path, start_pass: bool) -> StorageVm {
    let now = now_secs();
    let figures = {
        let totals = store.library().totals().await;
        match totals {
            Ok(totals) => vec![
                FigureVm {
                    label: "Works",
                    value: Some(thousands_label(
                        u64::try_from(totals.works.max(0)).unwrap_or(0),
                    )),
                },
                FigureVm {
                    label: "Chapters",
                    value: Some(thousands_label(
                        u64::try_from((totals.read + totals.unread).max(0)).unwrap_or(0),
                    )),
                },
            ],
            Err(err) => {
                tracing::error!(error = %err, "the library totals could not be read");
                Vec::new()
            }
        }
    };
    let counted = snapshot_or_start_counting(store.clone(), blobs_root.to_path_buf(), start_pass);
    let mut figures = figures;
    figures.push(match counted.as_ref().local_copies {
        Some(n) => FigureVm {
            label: "Chapters with a local copy",
            value: Some(thousands_label(u64::try_from(n.max(0)).unwrap_or(0))),
        },
        None => FigureVm {
            label: "Chapters with a local copy",
            value: None,
        },
    });
    figures.push(match counted.as_ref().comic_pages {
        Some(n) => FigureVm {
            label: "Comic pages stored",
            value: Some(thousands_label(u64::try_from(n.max(0)).unwrap_or(0))),
        },
        None => FigureVm {
            label: "Comic pages stored",
            value: None,
        },
    });
    figures.push(match counted.as_ref().events_kept {
        Some(n) => FigureVm {
            label: "Events kept",
            value: Some(thousands_label(u64::try_from(n.max(0)).unwrap_or(0))),
        },
        None => FigureVm {
            label: "Events kept",
            value: None,
        },
    });
    let blobs = BlobsVm {
        size: counted.as_ref().blob_bytes.map(size_label),
        files: counted.as_ref().blob_files.map(thousands_label),
        measured: counted.as_ref().blob_bytes.map(|_| {
            relative(
                now,
                now - i64::try_from(counted.at.elapsed().as_secs()).unwrap_or(0),
            )
        }),
    };
    let events = recent_events(store, now).await.unwrap_or_default();
    StorageVm {
        figures,
        blobs,
        events,
        endpoints: StorageEndpoints {
            data: "/admin/data/storage",
        },
    }
}

fn thousands_label(n: u64) -> String {
    wf_ui::pages::inbox::thousands(n)
}

/// The most recent count; when it is stale, one counting pass is started
/// (single-flight) and whatever is on file answers this request. The page
/// render never waits on the count.
#[allow(clippy::unused_async)] // symmetric with the awaiting callers' shape
fn snapshot_or_start_counting(
    store: Store,
    blobs_root: std::path::PathBuf,
    start_pass: bool,
) -> Arc<StorageCounted> {
    let mut in_flight = storage_in_flight().lock().ok();
    let cached = storage_cache().lock().ok().and_then(|guard| guard.clone());
    if let Some(counted) = cached {
        if counted.at.elapsed() < STORAGE_TTL {
            return Arc::new(counted);
        }
        // Stale but on file: it answers while a new pass runs.
        if start_pass && in_flight.as_mut().is_some_and(|flag| !**flag) {
            if let Some(flag) = in_flight.as_mut() {
                **flag = true;
            }
            start_counting(store, blobs_root);
        }
        return Arc::new(counted);
    }
    // Nothing counted yet: the first pass starts now (unless a page render
    // asked, in which case only the island's fetch starts it).
    if start_pass && in_flight.as_mut().is_some_and(|flag| !**flag) {
        if let Some(flag) = in_flight.as_mut() {
            **flag = true;
        }
        start_counting(store, blobs_root);
    }
    Arc::new(StorageCounted::empty())
}

fn start_counting(store: Store, blobs_root: std::path::PathBuf) {
    tokio::spawn(async move {
        let counted = count_storage(&store, &blobs_root).await;
        if let Ok(mut guard) = storage_cache().lock() {
            *guard = Some(counted);
        }
        if let Ok(mut flag) = storage_in_flight().lock() {
            *flag = false;
        }
    });
}

/// Counts what the store has no counter for: chapters with a local copy
/// (per work: its maintained chapter count minus the chapters lacking
/// content), stored comic pages, the events in the table, and the size of
/// the blobs directory.
async fn count_storage(store: &Store, blobs_root: &std::path::Path) -> StorageCounted {
    let mut counted = StorageCounted::empty();
    // Works and chapters: the maintained counters, plus the per-work look at
    // what still lacks a local copy.
    let items = store
        .library()
        .list(&LibraryQuery {
            search: None,
            dropped: None,
            status: None,
            kind: None,
            provider: None,
            pinned: None,
            sort: LibrarySort::Title,
            cursor: None,
            limit: 10_000,
        })
        .await
        .unwrap_or_default();
    let mut comic_works: Vec<WorkId> = Vec::new();
    let mut total_chapters: i64 = 0;
    for item in &items {
        total_chapters += item.chapter_count;
        if item.kind == wf_core::kinds::Kind::Comic {
            comic_works.push(item.work_id);
        }
    }
    let mut lacking_total: i64 = 0;
    for item in &items {
        if let Ok(rows) = store.chapters().lacking_content(item.work_id, true).await {
            lacking_total += i64::try_from(rows.len()).unwrap_or(i64::MAX);
        } else {
            lacking_total = -1;
            break;
        }
    }
    if lacking_total >= 0 {
        counted.local_copies = Some((total_chapters - lacking_total).max(0));
    }
    // Comic pages: the page rows of every comic chapter that carry a blob.
    let mut pages: i64 = 0;
    let mut pages_known = true;
    for work_id in comic_works {
        let Ok(sources) = store.sources().list_for_work(work_id).await else {
            pages_known = false;
            break;
        };
        for source in sources {
            let Ok(chapters) = store.chapters().list_for_source(source.id).await else {
                pages_known = false;
                break;
            };
            for chapter in chapters {
                let Ok(rows) = store.pages().list(chapter.id).await else {
                    pages_known = false;
                    break;
                };
                pages += i64::try_from(rows.iter().filter(|p| p.blob_key.is_some()).count())
                    .unwrap_or(0);
            }
        }
    }
    if pages_known {
        counted.comic_pages = Some(pages);
    }
    // Events kept: page through the table.
    let mut events: i64 = 0;
    let mut cursor: i64 = 0;
    let mut events_known = true;
    loop {
        if let Ok(rows) = store.events().after(cursor, 1_000).await {
            let len = i64::try_from(rows.len()).unwrap_or(0);
            events += len;
            if rows.is_empty() {
                break;
            }
            match rows.last().map(|r| r.seq) {
                Some(seq) if len == 1_000 => cursor = seq,
                _ => break,
            }
        } else {
            events_known = false;
            break;
        }
    }
    if events_known {
        counted.events_kept = Some(events);
    }
    // The blobs directory, measured off the request path.
    let root = blobs_root.join("blobs");
    let walked = tokio::task::spawn_blocking(move || walk_blobs(&root)).await;
    if let Ok(Ok((bytes, files))) = walked {
        counted.blob_bytes = Some(bytes);
        counted.blob_files = Some(files);
    }
    counted.at = Instant::now();
    counted
}

/// Sizes the blobs directory: one number, one file count.
fn walk_blobs(dir: &std::path::Path) -> std::io::Result<(u64, u64)> {
    let mut bytes = 0_u64;
    let mut files = 0_u64;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let entries = std::fs::read_dir(&current)?;
        for entry in entries {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                stack.push(entry.path());
            } else if kind.is_file() {
                bytes += entry.metadata()?.len();
                files += 1;
            }
        }
    }
    Ok((bytes, files))
}

/// What changed recently, most recent first.
async fn recent_events(store: &Store, now: i64) -> Result<Vec<EventVm>> {
    let latest = store.events().latest_seq().await?;
    let first = (latest - EVENTS_SHOWN).max(0);
    let rows = store.events().after(first, EVENTS_SHOWN).await?;
    let mut works: BTreeMap<i64, String> = BTreeMap::new();
    let work_ids: Vec<WorkId> = rows.iter().filter_map(|r| r.work_id).collect();
    for work in store.works().by_ids(&work_ids).await? {
        works.insert(work.id.0, work.title);
    }
    let mut provider_of: BTreeMap<i64, String> = BTreeMap::new();
    let source_ids: Vec<SourceId> = rows.iter().filter_map(|r| r.source_id).collect();
    for id in &source_ids {
        if let Some(source) = store.sources().get(*id).await? {
            provider_of.insert(source.id.0, source.provider);
        }
    }
    let events = rows
        .iter()
        .rev()
        .map(|row| {
            let what = match row.kind {
                wf_core::events::EventKind::ChaptersAdded => {
                    let count = row
                        .data
                        .get("count")
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(0);
                    if count == 1 {
                        "1 new chapter".to_owned()
                    } else {
                        format!("{count} new chapters")
                    }
                }
                wf_core::events::EventKind::ChapterContentReady => {
                    let ok = row
                        .data
                        .get("ok")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(true);
                    if ok {
                        "content became ready".to_owned()
                    } else {
                        "a copy failed".to_owned()
                    }
                }
                wf_core::events::EventKind::PagesReady => "pages became ready".to_owned(),
                wf_core::events::EventKind::LibraryChanged => "the library changed".to_owned(),
                wf_core::events::EventKind::ProgressChanged => "reading moved on".to_owned(),
                wf_core::events::EventKind::SourcePolled => {
                    let changed = row
                        .data
                        .get("changed")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false);
                    if changed {
                        "a source found something".to_owned()
                    } else {
                        "a source was checked".to_owned()
                    }
                }
                wf_core::events::EventKind::JobChanged => "a job changed state".to_owned(),
                wf_core::events::EventKind::SyncChanged => "the atsu.moe sync moved".to_owned(),
                wf_core::events::EventKind::PollProgress => {
                    let done = row
                        .data
                        .get("done")
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(0);
                    let total = row
                        .data
                        .get("total")
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(0);
                    format!("checked {done} of {total} sources")
                }
            };
            let subject = row
                .work_id
                .and_then(|id| works.get(&id.0).cloned())
                .or_else(|| row.source_id.and_then(|id| provider_of.get(&id.0).cloned()))
                .unwrap_or_default();
            EventVm {
                seq: row.seq,
                when: relative(now, row.at.as_secs()),
                what,
                subject,
            }
        })
        .collect();
    Ok(events)
}

// ---------------------------------------------------------------- settings ---

async fn settings_vm(store: &Store) -> SettingsVm {
    let rows = store.settings().list().await.unwrap_or_default();
    let (visible, kept) = redact_settings(
        rows.into_iter()
            .map(|(key, value)| SettingVm { key, value })
            .collect(),
    );
    SettingsVm {
        rows: visible,
        kept_keys: kept,
        endpoints: SettingsEndpoints {
            put: "/api/v2/admin/settings",
            delete: "/api/v2/admin/settings",
            data: "/admin/data/settings",
        },
    }
}

// ------------------------------------------------------ accounts and tokens ---

async fn accounts_vm(store: &Store, me: wf_core::ids::UserId) -> AccountsVm {
    let now = now_secs();
    let users = store.users().list().await.unwrap_or_default();
    let tokens = store.tokens().list_for_user(me).await.unwrap_or_default();
    AccountsVm {
        users: users
            .iter()
            .map(|user| UserVm {
                id: format!("u{}", user.id.0),
                username: user.username.clone(),
                created: Some(relative(now, user.created_at.as_secs())),
                last_sign_in: user.last_login_at.map(|at| relative(now, at.as_secs())),
                me: user.id == me,
            })
            .collect(),
        tokens: tokens
            .iter()
            .map(|token| TokenVm {
                id: token.id.to_string(),
                prefix: short_prefix(&token.prefix),
                label: token.label.clone(),
                device: token.device_id.clone(),
                created: Some(relative(now, token.created_at.as_secs())),
                last_used: token.last_used_at.map(|at| relative(now, at.as_secs())),
                expires: token.expires_at.map(|at| around_label(now, at.as_secs())),
            })
            .collect(),
        endpoints: AccountsEndpoints {
            users: "/api/v2/admin/users",
            tokens: "/api/v2/tokens",
            token_revoke: "/api/v2/tokens",
            token_restore: "/api/v2/tokens",
            password: "/api/v2/auth/password",
            data: "/admin/data/accounts",
        },
    }
}

/// A timestamp that may lie ahead ("in 18 d") or behind ("2 d ago").
fn around_label(now: i64, at: i64) -> String {
    if at > now {
        format!(
            "in {}",
            wf_ui::pages::admin::run_label(now, Some(at), "queued").trim_start_matches("in ")
        )
    } else {
        relative(now, at)
    }
}

/// The prefix a page may show: the first characters of what the row keeps.
fn short_prefix(prefix: &str) -> String {
    let mut out: String = prefix.chars().take(8).collect();
    if prefix.chars().count() > 8 {
        out.push('…');
    }
    out
}

// ---------------------------------------------------------------- providers ---

async fn providers_vm(store: &Store, registry: &wf_engine::Registry) -> ProvidersVm {
    let now = now_secs();
    let rows = store.providers().list().await.unwrap_or_default();
    let mut ids: Vec<String> = registry.ids().map(|id| id.as_str().to_owned()).collect();
    for row in &rows {
        if !ids.contains(&row.provider) {
            ids.push(row.provider.clone());
        }
    }
    ids.sort();
    let by_id: BTreeMap<String, &wf_store::ProviderConfig> =
        rows.iter().map(|row| (row.provider.clone(), row)).collect();
    let providers = ids
        .into_iter()
        .map(|id| {
            let (lead, custom) = lead_of(&id, registry);
            let known = registry
                .get(&wf_core::ids::ProviderId::custom(id.clone()))
                .is_some()
                || !matches!(lead, wf_ui::components::SourceLead::Custom(_));
            let row = by_id.get(&id);
            ProviderVm {
                label: custom.unwrap_or_else(|| {
                    if matches!(lead, wf_ui::components::SourceLead::Custom(_)) {
                        id.clone()
                    } else {
                        lead.label().to_owned()
                    }
                }),
                lead,
                id,
                known,
                username: row.map_or_else(String::new, |r| r.username.clone()),
                cookies_set: row.is_some_and(|r| !r.cookies.is_empty()),
                password_set: row.is_some_and(|r| !r.secret.is_empty()),
                updated: row.map(|r| relative(now, r.updated_at.as_secs())),
            }
        })
        .collect();
    ProvidersVm {
        providers,
        endpoints: ProvidersEndpoints {
            save: "/admin/providers".to_owned(),
            clear_password: "/admin/providers".to_owned(),
            data: "/admin/data/providers",
        },
    }
}

/// The body of the provider save: every field is optional; a field the
/// request leaves out keeps what is stored.
#[derive(Debug, Default, Deserialize)]
struct ProviderSaveBody {
    #[serde(default)]
    cookies: Option<String>,
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    password: Option<String>,
}

async fn provider_save(
    State(pages): State<Arc<Pages>>,
    _auth: SignedIn,
    Path(provider): Path<String>,
    axum::Json(body): axum::Json<ProviderSaveBody>,
) -> Response {
    let provider = provider.trim();
    if provider.is_empty() || provider.len() > 128 {
        return json_err(Error::invalid("not a provider this instance knows"));
    }
    if body.cookies.is_none() && body.username.is_none() && body.password.is_none() {
        return json_err(Error::invalid("nothing to save"));
    }
    let store = &pages.web.store;
    let existing = match store.providers().get(provider).await {
        Ok(existing) => existing,
        Err(err) => return json_err(err),
    };
    let was = existing.unwrap_or(wf_store::ProviderConfig {
        provider: provider.to_owned(),
        cookies: String::new(),
        username: String::new(),
        secret: String::new(),
        options: serde_json::json!({}),
        updated_at: Timestamp::now(),
    });
    let secret = match &body.password {
        Some(password) => match pages.credentials.seal(password) {
            Ok(sealed) => sealed,
            Err(err) => return json_err(err),
        },
        None => was.secret.clone(),
    };
    let new_row = wf_store::NewProviderConfig {
        provider: provider.to_owned(),
        cookies: body.cookies.clone().unwrap_or_else(|| was.cookies.clone()),
        username: body
            .username
            .clone()
            .unwrap_or_else(|| was.username.clone()),
        secret,
        options: was.options.clone(),
        updated_at: Timestamp::now(),
    };
    match store.providers().upsert(&new_row).await {
        Ok(()) => {
            tracing::info!(provider = %provider, "provider credentials were updated from the page");
            json_ok(serde_json::json!({ "ok": true }))
        }
        Err(err) => json_err(err),
    }
}

async fn provider_clear_password(
    State(pages): State<Arc<Pages>>,
    _auth: SignedIn,
    Path(provider): Path<String>,
) -> Response {
    let provider = provider.trim();
    let store = &pages.web.store;
    let existing = match store.providers().get(provider).await {
        Ok(existing) => existing,
        Err(err) => return json_err(err),
    };
    let Some(row) = existing else {
        return wf_web::ApiError::not_found("no credentials are stored for that provider")
            .into_response();
    };
    let new_row = wf_store::NewProviderConfig {
        provider: row.provider.clone(),
        cookies: row.cookies.clone(),
        username: row.username.clone(),
        secret: String::new(),
        options: row.options.clone(),
        updated_at: Timestamp::now(),
    };
    match store.providers().upsert(&new_row).await {
        Ok(()) => {
            tracing::info!(provider = %row.provider, "a provider password was cleared from the page");
            json_ok(serde_json::json!({ "ok": true }))
        }
        Err(err) => json_err(err),
    }
}
