//! `/admin`: what the owner needs to run the instance — the machinery under
//! the issue. One page, seven sections, each with its own URL and readable
//! without JavaScript; the actions are islands (see
//! `ui/src/islands/admin.tsx`).
//!
//! This module owns the view-models (owned data, so the store, the demo and
//! a test can all feed them), the wording (every figure the page shows is
//! pre-worded here — counts with separators, times relative to a clock the
//! caller passes), and the maud rendering. `wf-app/src/pages/admin.rs`
//! fills the view-models from the real store; `demo_admin_router` serves
//! demonstration data for the preview.
//!
//! What an island may act on travels as data attributes: sections carry
//! `data-admin-*` hooks (`data-source-action`, `data-setting-key`,
//! `data-token-action`, `data-provider-action`, `data-import-action`), and
//! the endpoints live on each section's JSON, so no URL is hard-coded in
//! the island.

use maud::{Markup, html};
use serde::Serialize;

use crate::components::{SourceLead, island_data};
use crate::pages::inbox::{now_unix, relative_time, thousands};
use crate::shell::{NavCounts, NavItem, Shell, layout};
use crate::theme::ThemePref;

/// A figure that has not been counted renders as a dash and says it is
/// still counting. Never a zero standing in for an unknown.
pub const STILL_COUNTING: &str = "still counting";

// --------------------------------------------------------------- sections ---

/// The sections of the admin page, in page order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdminSection {
    /// Engine health and the sources that need attention.
    Engines,
    /// The job queue as it is.
    Jobs,
    /// What the store counts, the blobs on disk, recent events.
    Storage,
    /// The settings table.
    Settings,
    /// Accounts and API tokens.
    Accounts,
    /// Provider credentials.
    Providers,
    /// OPML and backups.
    Interchange,
}

pub use AdminSection::*;

impl AdminSection {
    /// Every section, in page order.
    pub const ALL: [AdminSection; 7] = [
        Engines,
        Jobs,
        Storage,
        Settings,
        Accounts,
        Providers,
        Interchange,
    ];

    /// URL and anchor key.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Engines => "engines",
            Jobs => "jobs",
            Storage => "storage",
            Settings => "settings",
            Accounts => "accounts",
            Providers => "providers",
            Interchange => "import-export",
        }
    }

    /// Heading in the page's own words.
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Engines => "Engines and sources",
            Jobs => "Jobs",
            Storage => "Storage and activity",
            Settings => "Settings",
            Accounts => "Accounts and API tokens",
            Providers => "Provider credentials",
            Interchange => "Import and export",
        }
    }

    /// The island that takes the section's actions over.
    #[must_use]
    pub const fn island(self) -> &'static str {
        match self {
            Engines => "admin-engines",
            Jobs => "admin-jobs",
            Storage => "admin-storage",
            Settings => "admin-settings",
            Accounts => "admin-accounts",
            Providers => "admin-providers",
            Interchange => "admin-interchange",
        }
    }

    /// The section an URL names; unknown keys answer nothing.
    #[must_use]
    pub fn parse(key: &str) -> Option<AdminSection> {
        AdminSection::ALL.into_iter().find(|s| s.key() == key)
    }
}

/// The view-model one section URL needs.
#[derive(Debug, Clone)]
pub enum SectionVm {
    Engines(EnginesVm),
    Jobs(JobsVm),
    Storage(StorageVm),
    Settings(SettingsVm),
    Accounts(AccountsVm),
    Providers(ProvidersVm),
    Interchange,
}

// ------------------------------------------------------------- view models ---

/// One engine's health over its enabled sources.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EngineVm {
    pub provider: String,
    /// The name the page knows the engine by.
    pub label: String,
    pub lead: SourceLead,
    /// Enabled sources at this engine.
    pub sources: u32,
    pub healthy: u32,
    pub failing: u32,
    pub throttled: u32,
    /// The last error any source of this engine reported.
    pub last_error: Option<String>,
    /// How long ago the engine's newest success was.
    pub last_ok: Option<String>,
}

/// The sources that need attention, failing and throttled first.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SourceVm {
    /// The source's id, as the island sends it back: the id the API's
    /// source routes take (it was sent with a letter in front, which they
    /// refused).
    pub id: String,
    /// The work this source carries a copy of.
    pub work: String,
    pub provider_label: String,
    pub lead: SourceLead,
    pub url: String,
    /// What is wrong: `failing`, `throttled` or `disabled`.
    pub state: String,
    /// The state in the page's words.
    pub state_label: String,
    /// The error, as the poller recorded it.
    pub last_error: String,
    /// How long ago the source was last tried.
    pub last_tried: Option<String>,
    pub enabled: bool,
    /// Whether this is the work's primary copy.
    pub primary: bool,
}

/// The endpoints the engines island acts through.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EnginesEndpoints {
    /// `POST` — check every enabled source now.
    pub check_all: String,
    /// Prefix; `{id}/check-now|enable|disable|promote` follows, with the
    /// source's own id.
    pub source_actions: String,
    /// Where this section's JSON lives.
    pub data: &'static str,
    /// The event stream that says when to look again.
    pub events: &'static str,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EnginesVm {
    pub engines: Vec<EngineVm>,
    pub attention: Vec<SourceVm>,
    /// Sources that need attention beyond the ones shown.
    pub attention_more: u32,
    /// Sources switched off: not polled, not read, their chapters kept.
    /// They are listed so that one can be found and switched back on.
    pub switched_off: Vec<SourceVm>,
    /// Switched-off sources beyond the ones shown.
    pub switched_off_more: u32,
    pub endpoints: EnginesEndpoints,
}

/// One job of the queue, as it stands.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct JobVm {
    /// The job's id, as the island sends it back to the queue's routes.
    pub id: String,
    pub kind: String,
    /// The kind in the page's words.
    pub kind_label: String,
    /// What the job is for, decoded from its payload: a work or a source by
    /// name, a sweep, the housekeeping.
    pub target: String,
    /// `queued`, `running`, `done` or `dead`.
    pub state: String,
    /// The state in the page's words.
    pub state_label: String,
    /// Attempts used of the attempts allowed, as `3 of 5`.
    pub attempts: String,
    /// When it runs, ran or will run again, in the page's words.
    pub run_label: String,
    /// What the last attempt said, if it said anything.
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct JobsEndpoints {
    /// Where this section's JSON lives.
    pub data: &'static str,
    /// The event stream (`job_changed`, `poll_progress`, `progress_changed`).
    pub events: &'static str,
    /// `POST` prefix; `{id}/retry` (one the queue gave up on) and
    /// `{id}/cancel` (one still waiting) follow.
    pub actions: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct JobsVm {
    pub jobs: Vec<JobVm>,
    pub running: u32,
    pub waiting: u32,
    pub failed: u32,
    pub endpoints: JobsEndpoints,
}

/// One figure of the storage table.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FigureVm {
    pub label: &'static str,
    /// The count, already separated; `None` while it is still counting.
    pub value: Option<String>,
}

/// The size of the blobs directory, measured off the request path.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BlobsVm {
    /// Human size (`34.1 GB`), or `None` while the walk runs.
    pub size: Option<String>,
    /// How many files make that size, when known.
    pub files: Option<String>,
    /// When the walk finished, in the page's words.
    pub measured: Option<String>,
}

/// One recent event.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EventVm {
    pub seq: i64,
    /// How long ago it happened.
    pub when: String,
    /// What happened, in the page's words.
    pub what: String,
    /// What it happened to, by name.
    pub subject: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StorageEndpoints {
    /// Where this section's JSON lives.
    pub data: &'static str,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StorageVm {
    pub figures: Vec<FigureVm>,
    pub blobs: BlobsVm,
    pub events: Vec<EventVm>,
    pub endpoints: StorageEndpoints,
}

/// One row of the settings table. A value whose key starts `atsu.` is never
/// carried: such keys are listed under `kept_keys`, names only.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SettingVm {
    pub key: String,
    pub value: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SettingsEndpoints {
    /// `PUT {key,value}` on the API.
    pub put: &'static str,
    /// `DELETE` prefix; the key follows.
    pub delete: &'static str,
    /// Where this section's JSON lives (the redacted view).
    pub data: &'static str,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SettingsVm {
    pub rows: Vec<SettingVm>,
    /// The `atsu.` keys, names only: they belong to the Sync page, and two
    /// of them are sealed secrets.
    pub kept_keys: Vec<String>,
    pub endpoints: SettingsEndpoints,
}

/// One account.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UserVm {
    pub id: String,
    pub username: String,
    pub created: Option<String>,
    pub last_sign_in: Option<String>,
    /// Whether this is the browser's own account.
    pub me: bool,
}

/// One API token, as far as a page may ever see it.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TokenVm {
    pub id: String,
    /// The `wfp_…` prefix the plaintext starts with.
    pub prefix: String,
    pub label: String,
    pub device: String,
    pub created: Option<String>,
    pub last_used: Option<String>,
    pub expires: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AccountsEndpoints {
    /// `GET/POST` on the API.
    pub users: &'static str,
    /// `GET/POST` on the API.
    pub tokens: &'static str,
    /// `DELETE` prefix; the id follows.
    pub token_revoke: &'static str,
    /// `POST` prefix; `{id}/restore` follows, for a token revoked by mistake.
    pub token_restore: &'static str,
    /// `POST` — the signed-in account's own password, with the current one.
    pub password: &'static str,
    /// Where this section's JSON lives.
    pub data: &'static str,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AccountsVm {
    pub users: Vec<UserVm>,
    pub tokens: Vec<TokenVm>,
    pub endpoints: AccountsEndpoints,
}

/// One provider's credentials, as far as a page may see them: the username
/// is shown; cookies and the password are "set" or "not set", never
/// rendered.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ProviderVm {
    pub id: String,
    /// The name the page knows the provider by.
    pub label: String,
    pub lead: SourceLead,
    /// Whether the engine is loaded (a stored row can outlive its engine).
    pub known: bool,
    pub username: String,
    pub cookies_set: bool,
    pub password_set: bool,
    pub updated: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ProvidersEndpoints {
    /// `POST {cookies?, username?, password?}` prefix; the provider id
    /// follows. A password is sealed before it is stored.
    pub save: String,
    /// `POST` prefix; the provider id follows.
    pub clear_password: String,
    /// Where this section's JSON lives.
    pub data: &'static str,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ProvidersVm {
    pub providers: Vec<ProviderVm>,
    pub endpoints: ProvidersEndpoints,
}

/// Everything the full page needs.
#[derive(Debug, Clone)]
pub struct AdminVms {
    pub engines: EnginesVm,
    pub jobs: JobsVm,
    pub storage: StorageVm,
    pub settings: SettingsVm,
    pub accounts: AccountsVm,
    pub providers: ProvidersVm,
}

impl AdminVms {
    /// The view-model of one section.
    #[must_use]
    pub fn of(&self, section: AdminSection) -> SectionVm {
        match section {
            Engines => SectionVm::Engines(self.engines.clone()),
            Jobs => SectionVm::Jobs(self.jobs.clone()),
            Storage => SectionVm::Storage(self.storage.clone()),
            Settings => SectionVm::Settings(self.settings.clone()),
            Accounts => SectionVm::Accounts(self.accounts.clone()),
            Providers => SectionVm::Providers(self.providers.clone()),
            Interchange => SectionVm::Interchange,
        }
    }
}

// ----------------------------------------------------------------- wording ---

/// Human size: `812 B`, `19.0 KB`, `34 GB`.
#[must_use]
pub fn size_label(bytes: u64) -> String {
    const UNIT: f64 = 1024.0;
    #[allow(clippy::cast_precision_loss)] // sizes past 2^52 bytes are not a storage concern
    let size = bytes as f64;
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let (value, unit) = if size < UNIT * UNIT {
        (size / UNIT, "KB")
    } else if size < UNIT * UNIT * UNIT {
        (size / (UNIT * UNIT), "MB")
    } else {
        (size / (UNIT * UNIT * UNIT), "GB")
    };
    if value >= 100.0 {
        format!("{value:.0} {unit}")
    } else {
        format!("{value:.1} {unit}")
    }
}

/// When a job runs, ran or will run again, in the page's words.
#[must_use]
pub fn run_label(now: i64, at: Option<i64>, state: &str) -> String {
    let Some(at) = at else {
        return "—".to_owned();
    };
    match state {
        "queued" => {
            if at <= now {
                "due now".to_owned()
            } else {
                format!("in {}", short_span(at - now))
            }
        }
        "running" => format!("started {}", relative_time(now, at)),
        _ => relative_time(now, at),
    }
}

/// A span in the page's words, rounded the way the queue rounds.
#[must_use]
fn short_span(seconds: i64) -> String {
    let minutes = (seconds + 59) / 60;
    if minutes < 60 {
        return format!("{minutes} min");
    }
    let hours = seconds / 3_600;
    if hours < 48 {
        format!("{hours} h")
    } else {
        format!("{} d", seconds / 86_400)
    }
}

/// The settings keys that are sealed secrets, named so the page can say so.
#[must_use]
pub fn is_sealed_setting(key: &str) -> bool {
    matches!(key, "atsu.client_secret" | "atsu.session_cookie")
}

/// The settings rows a page may carry: everything whose key starts `atsu.`
/// is the Sync page's, and two of those are sealed — their values never
/// leave the server.
#[must_use]
pub fn redact_settings(rows: Vec<SettingVm>) -> (Vec<SettingVm>, Vec<String>) {
    let mut kept = Vec::new();
    let mut visible = Vec::new();
    for row in rows {
        if row.key.starts_with("atsu.") {
            kept.push(row.key);
        } else {
            visible.push(row);
        }
    }
    kept.sort();
    (visible, kept)
}

// ----------------------------------------------------------------- the page ---

/// The full page: every section, in order.
#[must_use]
pub fn admin_shell(
    theme: ThemePref,
    csrf: &str,
    preview: bool,
    unread: Option<u32>,
    vms: &AdminVms,
) -> Markup {
    layout(Shell {
        title: "Admin",
        active: Some(NavItem::Admin),
        theme,
        counts: NavCounts {
            inbox_unread: unread,
        },
        csrf,
        content: html! {
            @if preview {
                div.preview-note {
                    span { "Demonstration data — nothing here touches a real instance." }
                }
            }
            div.admin-page {
                (admin_head(None))
                @for section in AdminSection::ALL {
                    (admin_section_block(section, &vms.of(section), preview))
                }
            }
        },
        extra_scripts: &["admin.js"],
    })
}

/// One section as its own page (the section's URL).
#[must_use]
pub fn admin_section_shell(
    theme: ThemePref,
    csrf: &str,
    section: AdminSection,
    preview: bool,
    unread: Option<u32>,
    vm: &SectionVm,
) -> Markup {
    layout(Shell {
        title: "Admin",
        active: Some(NavItem::Admin),
        theme,
        counts: NavCounts {
            inbox_unread: unread,
        },
        csrf,
        content: html! {
            @if preview {
                div.preview-note {
                    span { "Demonstration data — nothing here touches a real instance." }
                }
            }
            div.admin-page {
                (admin_head(Some(section)))
                (admin_section_block(section, vm, preview))
            }
        },
        extra_scripts: &["admin.js"],
    })
}

/// The masthead band of the machinery: heading, fact line, the double rule,
/// and the page's sections as the world's text tabs — the current one in
/// ink with the underline, the rest as links.
#[must_use]
fn admin_head(current: Option<AdminSection>) -> Markup {
    html! {
        header.admin-head {
            h1.admin-head__title { "Admin" }
            p.admin-head__meta { "The machinery under the issue — what polls, what runs, what is kept, who gets in." }
            div.masthead__rule aria-hidden="true" {}
            nav.admin-contents.tabs aria-label="Sections of the admin page" {
                @for section in AdminSection::ALL {
                    a.tab href=(format!("/admin/{}", section.key()))
                        aria-current=[(Some(section) == current).then_some("page")] {
                        (section.title())
                    }
                }
            }
        }
    }
}

/// One section: heading with its aside, the island slot (the JSON the
/// island takes over from), and the server-rendered content inside the
/// target — nothing is blank before the island runs.
#[must_use]
fn admin_section_block(section: AdminSection, vm: &SectionVm, preview: bool) -> Markup {
    let body = match (section, vm) {
        (Engines, SectionVm::Engines(vm)) => engines_section(vm),
        (Jobs, SectionVm::Jobs(vm)) => jobs_section(vm),
        (Storage, SectionVm::Storage(vm)) => storage_section(vm),
        (Settings, SectionVm::Settings(vm)) => settings_section(vm),
        (Accounts, SectionVm::Accounts(vm)) => accounts_section(vm),
        (Providers, SectionVm::Providers(vm)) => providers_section(vm),
        (Interchange, _) => interchange_section(),
        _ => html! {},
    };
    let aside = section_aside(section, vm);
    html! {
        section.admin-sec id=(section.key()) {
            h2.grp-h {
                (section.title())
                @if let Some(aside) = aside {
                    span.grp-h__aside { (aside) }
                }
            }
            (island_data(section.island(), &section_json(section, vm, preview)))
            div data-island-target=(section.island()) { (body) }
        }
    }
}

/// The aside fact of a section heading, when the view-model can say one.
#[must_use]
fn section_aside(section: AdminSection, vm: &SectionVm) -> Option<String> {
    match (section, vm) {
        (Engines, SectionVm::Engines(vm)) => {
            let sources: u32 = vm.engines.iter().map(|e| e.sources).sum();
            Some(format!(
                "{} engines · {} sources",
                vm.engines.len(),
                thousands(u64::from(sources))
            ))
        }
        (Jobs, SectionVm::Jobs(vm)) => Some(format!(
            "{} running · {} waiting · {} given up",
            vm.running, vm.waiting, vm.failed
        )),
        (Settings, SectionVm::Settings(vm)) => Some(format!("{} rows", vm.rows.len())),
        (Accounts, SectionVm::Accounts(vm)) => Some(format!(
            "{} accounts · {} tokens",
            vm.users.len(),
            vm.tokens.len()
        )),
        (Providers, SectionVm::Providers(vm)) => Some(format!("{} providers", vm.providers.len())),
        _ => None,
    }
}

/// The JSON of one section's view-model (the island refreshes from it).
#[must_use]
pub fn section_json(section: AdminSection, vm: &SectionVm, preview: bool) -> String {
    let inner = match (section, vm) {
        (Engines, SectionVm::Engines(vm)) => serde_json::to_value(vm),
        (Jobs, SectionVm::Jobs(vm)) => serde_json::to_value(vm),
        (Storage, SectionVm::Storage(vm)) => serde_json::to_value(vm),
        (Settings, SectionVm::Settings(vm)) => serde_json::to_value(vm),
        (Accounts, SectionVm::Accounts(vm)) => serde_json::to_value(vm),
        (Providers, SectionVm::Providers(vm)) => serde_json::to_value(vm),
        (Interchange, _) => Ok(serde_json::json!({})),
        _ => Ok(serde_json::json!({})),
    };
    let mut value = inner.unwrap_or_else(|_| serde_json::json!({}));
    if let Some(object) = value.as_object_mut() {
        object.insert("preview".to_owned(), serde_json::Value::Bool(preview));
    }
    value.to_string()
}

// ----------------------------------------------------- engines and sources ---

#[must_use]
fn engines_section(vm: &EnginesVm) -> Markup {
    html! {
        div.roll.admin-roll {
            div.admin-toolrow {
                p.admin-toolrow__hint {
                    "One engine per site; a source is one work's copy at one engine."
                }
                button.btn.btn--primary type="button"
                    data-admin-action="check-all" data-busy-label="Checking…"
                {
                    "Check everything"
                }
            }
            (engine_table(vm))
            h3.admin-sub { "Needs attention" }
            @if vm.attention.is_empty() {
                p.admin-quiet {
                    "Nothing is failing or waiting; every enabled source answered at its last check."
                }
            } @else {
                @if vm.attention_more > 0 {
                    p.admin-quiet {
                        "and "
                        (thousands(u64::from(vm.attention_more)))
                        " more below these, failing the same ways."
                    }
                }
                @for source in &vm.attention {
                    (attention_row(source))
                }
            }
            // Only when there is one: an instance with nothing switched off
            // has nothing to say about it.
            @if !vm.switched_off.is_empty() {
                h3.admin-sub { "Switched off" }
                @if vm.switched_off_more > 0 {
                    p.admin-quiet {
                        "and "
                        (thousands(u64::from(vm.switched_off_more)))
                        " more, older than these."
                    }
                }
                @for source in &vm.switched_off {
                    (attention_row(source))
                }
                p.admin-quiet {
                    "A switched-off copy is neither polled nor read; the chapters it \
                     already brought stay. Enable one to poll it again."
                }
            }
        }
    }
}

/// The engine table: one row per engine, figures in tabular numerals; a
/// failing or throttled figure wears its state colour.
#[must_use]
fn engine_table(vm: &EnginesVm) -> Markup {
    html! {
        div.table-wrap {
            table.table aria-label="Engine health over the enabled sources" {
                thead {
                    tr {
                        th scope="col" { "Engine" }
                        th scope="col" class="num" { "Sources" }
                        th scope="col" class="num" { "Healthy" }
                        th scope="col" class="num" { "Failing" }
                        th scope="col" class="num" { "Throttled" }
                        th scope="col" { "Last success" }
                    }
                }
                tbody {
                    @for engine in &vm.engines {
                        tr data-engine=(engine.provider) {
                            td {
                                div.engine {
                                    span.sq data-lead=(engine.lead.key()) aria-hidden="true" {}
                                    (engine.label)
                                }
                                @if let Some(error) = &engine.last_error {
                                    p.fact { span.fact--error { (error) } }
                                }
                            }
                            td class="num" { (thousands(u64::from(engine.sources))) }
                            td class="num" { (thousands(u64::from(engine.healthy))) }
                            td class="num" {
                                @if engine.failing > 0 {
                                    span.num--failing { (engine.failing) }
                                } @else {
                                    (engine.failing)
                                }
                            }
                            td class="num" {
                                @if engine.throttled > 0 {
                                    span.num--throttled { (engine.throttled) }
                                } @else {
                                    (engine.throttled)
                                }
                            }
                            td { (engine.last_ok.clone().unwrap_or_else(|| "—".to_owned())) }
                        }
                    }
                }
            }
        }
    }
}

/// One source that needs attention, with its actions.
#[must_use]
fn attention_row(source: &SourceVm) -> Markup {
    let state_class = match source.state.as_str() {
        "throttled" => "sq--degraded",
        "disabled" => "sq--idle",
        _ => "sq--failure",
    };
    let mut facts: Vec<String> = vec![source.provider_label.clone()];
    if !source.last_error.is_empty() {
        facts.push(source.last_error.clone());
    }
    facts.push(match &source.last_tried {
        Some(tried) => format!("last tried {tried}"),
        None => "never tried".to_owned(),
    });
    facts.push(if source.primary {
        "primary".to_owned()
    } else {
        "fallback".to_owned()
    });
    html! {
        div.mrow data-source-id=(source.id) {
            div.mrow__col {
                div.mrow__title {
                    span class=(format!("sq {state_class}")) aria-hidden="true" {}
                    (source.work)
                }
                p.fact {
                    @for (i, fact) in facts.iter().enumerate() {
                        @if i > 0 {
                            span.fact__sep aria-hidden="true" { "·" }
                        }
                        @if i == 1 {
                            span.fact--error { (fact) }
                        } @else {
                            span { (fact) }
                        }
                    }
                }
            }
            div.mrow__actions {
                // A switched-off copy has nothing to check until it is on.
                @if source.enabled {
                    (source_action(source, "check-now", "Check now"))
                    (source_action(source, "disable", "Disable"))
                } @else {
                    (source_action(source, "enable", "Enable"))
                }
                @if !source.primary {
                    (source_action(source, "promote", "Promote"))
                }
            }
        }
    }
}

#[must_use]
fn source_action(source: &SourceVm, action: &'static str, label: &'static str) -> Markup {
    html! {
        button.btn.btn--quiet.btn--sm type="button"
            data-source-action=(action) data-source-id=(source.id)
        {
            (label)
        }
    }
}

// -------------------------------------------------------------------- jobs ---

#[must_use]
fn jobs_section(vm: &JobsVm) -> Markup {
    html! {
        div.roll.admin-roll {
            @if vm.jobs.is_empty() {
                div.empty role="status" {
                    p.empty__title { "The queue is empty." }
                    p.empty__hint {
                        "What the instance has to do — polls, downloads, imports — \
                         appears here as it happens."
                    }
                }
            } @else {
                div.table-wrap {
                    table.table aria-label="The job queue" {
                        thead {
                            tr {
                                th scope="col" { "What" }
                                th scope="col" { "Kind" }
                                th scope="col" { "State" }
                                th scope="col" class="num" { "Attempts" }
                                th scope="col" { "Run time" }
                                th scope="col" { "Here" }
                            }
                        }
                        tbody {
                            @for job in &vm.jobs {
                                (job_row(job))
                            }
                        }
                    }
                }
                p.admin-quiet {
                    "The queue retries a failing job itself, up to what its attempts say. \
                     One it gave up on can be tried again from here, and one still waiting \
                     can be withdrawn; a job that is running is left to finish."
                }
            }
        }
    }
}

#[must_use]
fn job_row(job: &JobVm) -> Markup {
    let state_class = match job.state.as_str() {
        "running" => "sq--running",
        "dead" => "sq--failure",
        _ => "sq--idle",
    };
    html! {
        tr data-job-id=(job.id) {
            td {
                div.mrow__title { (job.target) }
                @if let Some(error) = &job.last_error {
                    p.fact { span.fact--error { (error) } }
                }
            }
            td { (job.kind_label) }
            td {
                span.job-state {
                    span class=(format!("sq {state_class}")) aria-hidden="true" {}
                    (job.state_label)
                }
            }
            td class="num" { (job.attempts) }
            td { (job.run_label) }
            td {
                div.mrow__actions {
                    @if job.state == "dead" {
                        button.btn.btn--quiet.btn--sm type="button"
                            data-job-action="retry" data-job-id=(job.id)
                        {
                            "Try again"
                        }
                    } @else if job.state == "queued" {
                        button.btn.btn--quiet.btn--sm type="button"
                            data-job-action="cancel" data-job-id=(job.id)
                        {
                            "Withdraw"
                        }
                    }
                }
            }
        }
    }
}

// ----------------------------------------------------------------- storage ---

#[must_use]
fn storage_section(vm: &StorageVm) -> Markup {
    html! {
        div.roll.admin-roll {
            dl.figures {
                @for figure in &vm.figures {
                    div.figures__row {
                        dt.figures__label { (figure.label) }
                        dd.figures__value {
                            @if let Some(value) = &figure.value {
                                (value)
                            } @else {
                                (still_counting())
                            }
                        }
                    }
                }
                div.figures__row {
                    dt.figures__label { "Blobs on disk" }
                    dd.figures__value {
                        @if let Some(size) = &vm.blobs.size {
                            (size)
                            @if let Some(files) = &vm.blobs.files {
                                span.figures__note { " in " (files) " files" }
                            }
                        } @else {
                            (measuring())
                        }
                    }
                }
            }
            h3.admin-sub { "Recent activity" }
            @if vm.events.is_empty() {
                p.admin-quiet { "Nothing has happened in the window the instance keeps." }
            } @else {
                @for event in &vm.events {
                    div.mrow.mrow--event {
                        div.mrow__col {
                            div.mrow__title { (event.what) }
                            p.fact {
                                span { (event.subject) }
                                span.fact__sep aria-hidden="true" { "·" }
                                span { (event.when) }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The dash that breathes while a figure is still being counted.
#[must_use]
fn still_counting() -> Markup {
    html! {
        span.masthead__pending aria-busy="true" { "—" }
        span.figures__note { " " (STILL_COUNTING) }
    }
}

/// The blob walk's own word while it runs.
#[must_use]
fn measuring() -> Markup {
    html! {
        span.masthead__pending aria-busy="true" { "—" }
        span.figures__note { " measuring" }
    }
}

// ---------------------------------------------------------------- settings ---

#[must_use]
fn settings_section(vm: &SettingsVm) -> Markup {
    html! {
        div.roll.admin-roll {
            p.admin-quiet.admin-quiet--lead {
                "Everything the settings table holds. The atsu.moe keys are the Sync \
                 page's; their names are listed below, their values are never shown here."
            }
            @if vm.rows.is_empty() {
                div.empty role="status" {
                    p.empty__title { "No settings are set." }
                    p.empty__hint { "Add a row below; the engines and the sync read this table." }
                }
            } @else {
                @for row in &vm.rows {
                    (setting_row(row))
                }
            }
            div.setting-add {
                input.input id="setting-add-key" type="text" placeholder="key"
                    autocomplete="off" aria-label="Key of the new setting";
                input.input id="setting-add-value" type="text" placeholder="value"
                    autocomplete="off" aria-label="Value of the new setting";
                button.btn.btn--secondary type="button" data-setting-action="add" {
                    "Add a row"
                }
            }
            @if !vm.kept_keys.is_empty() {
                p.admin-quiet {
                    "Kept on the Sync page: "
                    @for (i, key) in vm.kept_keys.iter().enumerate() {
                        @if i > 0 { ", " }
                        code.setting-key { (key) }
                        @if is_sealed_setting(key) {
                            " (sealed)"
                        }
                    }
                }
            }
        }
    }
}

#[must_use]
fn setting_row(row: &SettingVm) -> Markup {
    html! {
        div.setting-row data-setting-key=(row.key) {
            code.setting-key { (row.key) }
            span.setting-value { (row.value) }
            div.setting-actions {
                button.btn.btn--quiet.btn--sm type="button"
                    data-setting-action="edit" data-setting-key=(row.key)
                {
                    "Edit"
                }
                button.btn.btn--danger.btn--sm type="button"
                    data-setting-action="delete" data-setting-key=(row.key)
                {
                    "Delete"
                }
            }
        }
    }
}

// ------------------------------------------------------- accounts and tokens ---

#[must_use]
fn accounts_section(vm: &AccountsVm) -> Markup {
    html! {
        div.roll.admin-roll {
            h3.admin-sub { "Accounts" }
            @for user in &vm.users {
                div.mrow data-user-id=(user.id) {
                    div.mrow__col {
                        div.mrow__title {
                            (user.username)
                            @if user.me {
                                span.grp-h__aside { " — you" }
                            }
                        }
                        p.fact {
                            @if let Some(created) = &user.created {
                                span { "signed up " (created) }
                            }
                            @if let Some(last) = &user.last_sign_in {
                                span.fact__sep aria-hidden="true" { "·" }
                                span { "last signed in " (last) }
                            }
                        }
                    }
                }
            }
            div.setting-add {
                input.input id="user-add-name" type="text" placeholder="name"
                    autocomplete="off" autocapitalize="none" spellcheck="false"
                    aria-label="Name of the new account";
                input.input id="user-add-password" type="text" placeholder="password"
                    autocomplete="off" aria-label="Initial password of the new account";
                button.btn.btn--secondary type="button" data-user-action="add" {
                    "Create the account"
                }
            }
            p.admin-quiet {
                "Another account's password is changed from the command line: "
                code.setting-key { "webfictionpoller user set-password <name>" }
            }
            h3.admin-sub { "Your password" }
            div.setting-add {
                input.input id="password-current" type="password"
                    placeholder="current password" autocomplete="current-password"
                    aria-label="Your current password";
                input.input id="password-new" type="password"
                    placeholder="new password, 8 characters or more" autocomplete="new-password"
                    aria-label="The new password";
                button.btn.btn--secondary type="button" data-password-action="change" {
                    "Change the password"
                }
            }
            p.admin-quiet {
                "Changing it signs out every other browser and reader signed in as \
                 you: a password is changed when something else may have it."
            }
            h3.admin-sub { "API tokens" }
            p.admin-quiet.admin-quiet--lead {
                "A token is a password for a reader or a script. Its plaintext is shown \
                 once, when it is issued; afterwards only its prefix is kept. One revoked \
                 by mistake can be restored for a moment afterwards, where it was revoked."
            }
            @if vm.tokens.is_empty() {
                p.admin-quiet { "No token is active." }
            } @else {
                @for token in &vm.tokens {
                    (token_row(token))
                }
            }
            div.setting-add {
                input.input id="token-issue-label" type="text" placeholder="label"
                    autocomplete="off" aria-label="Label of the new token";
                input.input id="token-issue-device" type="text" placeholder="device"
                    autocomplete="off" aria-label="Device the new token is for";
                button.btn.btn--secondary type="button" data-token-action="issue" {
                    "Issue a token"
                }
            }
            div data-token-reveal aria-live="polite" {}
        }
    }
}

#[must_use]
fn token_row(token: &TokenVm) -> Markup {
    html! {
        div.mrow data-token-id=(token.id) {
            div.mrow__col {
                div.mrow__title {
                    (if token.label.is_empty() { "Token".to_owned() } else { token.label.clone() })
                }
                p.fact {
                    @if !token.device.is_empty() {
                        span { (token.device) }
                        span.fact__sep aria-hidden="true" { "·" }
                    }
                    span { "starts " code.setting-key { (token.prefix) } }
                    @if let Some(created) = &token.created {
                        span.fact__sep aria-hidden="true" { "·" }
                        span { "issued " (created) }
                    }
                    @if let Some(used) = &token.last_used {
                        span.fact__sep aria-hidden="true" { "·" }
                        span { "last used " (used) }
                    }
                    @if let Some(expires) = &token.expires {
                        span.fact__sep aria-hidden="true" { "·" }
                        span { "expires " (expires) }
                    }
                }
            }
            div.mrow__actions {
                button.btn.btn--danger.btn--sm type="button"
                    data-token-action="revoke" data-token-id=(token.id)
                {
                    "Revoke"
                }
            }
        }
    }
}

// ---------------------------------------------------------------- providers ---

#[must_use]
fn providers_section(vm: &ProvidersVm) -> Markup {
    html! {
        div.roll.admin-roll {
            p.admin-quiet.admin-quiet--lead {
                "Cookies are the header an engine sends to its site; they are stored as \
                 written and are never shown again. A password is sealed before it is \
                 stored and cannot be read back — only replaced or cleared."
            }
            @for provider in &vm.providers {
                (provider_row(provider))
            }
        }
    }
}

#[must_use]
fn provider_row(provider: &ProviderVm) -> Markup {
    let mut facts: Vec<String> = Vec::new();
    if !provider.username.is_empty() {
        facts.push(format!("username {}", provider.username));
    }
    facts.push(if provider.cookies_set {
        "cookies set".to_owned()
    } else {
        "cookies not set".to_owned()
    });
    facts.push(if provider.password_set {
        "password set".to_owned()
    } else {
        "password not set".to_owned()
    });
    if let Some(updated) = &provider.updated {
        facts.push(format!("changed {updated}"));
    }
    html! {
        div.mrow.mrow--provider data-provider-id=(provider.id) {
            div.mrow__col {
                div.mrow__title {
                    span.sq data-lead=(provider.lead.key()) aria-hidden="true" {}
                    (provider.label)
                    @if !provider.known {
                        span.grp-h__aside { " — engine not loaded" }
                    }
                }
                p.fact {
                    @for (i, fact) in facts.iter().enumerate() {
                        @if i > 0 {
                            span.fact__sep aria-hidden="true" { "·" }
                        }
                        span { (fact) }
                    }
                }
            }
            div.mrow__actions {
                button.btn.btn--quiet.btn--sm type="button"
                    data-provider-action="edit" data-provider-id=(provider.id)
                {
                    "Edit"
                }
                @if provider.password_set {
                    button.btn.btn--danger.btn--sm type="button"
                        data-provider-action="clear-password" data-provider-id=(provider.id)
                    {
                        "Clear password"
                    }
                }
            }
            div.provider-form data-provider-form=(provider.id) hidden {
                label.provider-form__label for=(format!("{}-cookies", provider.id)) {
                    "Cookie header (stored as written, never shown)"
                }
                textarea.input.provider-form__cookies
                    id=(format!("{}-cookies", provider.id)) rows="3"
                    autocomplete="off" spellcheck="false"
                    placeholder="paste the cookie header; leave blank to keep what is stored"
                    {}
                label.provider-form__label for=(format!("{}-username", provider.id)) {
                    "Username (shown here)"
                }
                input.input id=(format!("{}-username", provider.id)) type="text"
                    autocomplete="off" value=(provider.username);
                label.provider-form__label for=(format!("{}-password", provider.id)) {
                    "Password (sealed before it is stored; leave blank to keep)"
                }
                input.input id=(format!("{}-password", provider.id)) type="password"
                    autocomplete="new-password";
                div.provider-form__actions {
                    button.btn.btn--secondary.btn--sm type="button"
                        data-provider-action="save" data-provider-id=(provider.id)
                    {
                        "Save"
                    }
                    button.btn.btn--quiet.btn--sm type="button"
                        data-provider-action="cancel" data-provider-id=(provider.id)
                    {
                        "Cancel"
                    }
                }
            }
        }
    }
}

// -------------------------------------------------------------- interchange ---

#[must_use]
fn interchange_section() -> Markup {
    html! {
        div.roll.admin-roll {
            div.interchange {
                div.interchange__block {
                    h3.admin-sub { "Take out" }
                    p.interchange__fact {
                        a.link href="/api/v2/export/opml" download { "Download the OPML" }
                        " — every work as outlines any reader can take."
                    }
                    p.interchange__fact {
                        a.link href="/api/v2/export/backup" download { "Download the backup" }
                        " — works, chapters, reading state and settings as JSON. \
                         Provider secrets are never in it."
                    }
                }
                div.interchange__block {
                    h3.admin-sub { "Take in" }
                    p.interchange__fact {
                        "An OPML import reads each outline and queues a tracking job for \
                         the works you do not have yet; what you already follow is \
                         counted, not duplicated."
                    }
                    div.upload-row {
                        input.input type="file" accept=".opml,.xml,text/xml"
                            data-import-kind="opml" aria-label="OPML file to import";
                        button.btn.btn--secondary type="button" data-import-action="opml" {
                            "Import the OPML"
                        }
                    }
                    p.interchange__fact {
                        "A backup import updates the works you already have (their rating \
                         and reading status, by their primary source) and inserts the \
                         unknown ones with their chapters and read state. It adds; it \
                         does not delete."
                    }
                    div.upload-row {
                        input.input type="file" accept=".json,application/json"
                            data-import-kind="backup" aria-label="Backup file to import";
                        button.btn.btn--secondary type="button" data-import-action="backup" {
                            "Import the backup"
                        }
                    }
                }
            }
            p.admin-quiet {
                "The legacy app's database is imported by a command, not here: "
                code.setting-key { "webfictionpoller import" }
                " — run it where that database lives."
            }
        }
    }
}

// ---------------------------------------------------------------- demo data ---

/// The endpoints of the preview (the demo handlers under `/api/demo`).
pub fn demo_endpoints() -> (
    EnginesEndpoints,
    JobsEndpoints,
    StorageEndpoints,
    SettingsEndpoints,
    AccountsEndpoints,
    ProvidersEndpoints,
) {
    (
        EnginesEndpoints {
            check_all: "/api/demo/admin/check-all".to_owned(),
            source_actions: "/api/demo/admin/sources".to_owned(),
            data: "/admin/data/engines",
            events: "/api/demo/events",
        },
        JobsEndpoints {
            data: "/admin/data/jobs",
            events: "/api/demo/events",
            actions: "/api/demo/admin/jobs".to_owned(),
        },
        StorageEndpoints {
            data: "/admin/data/storage",
        },
        SettingsEndpoints {
            put: "/api/demo/admin/settings",
            delete: "/api/demo/admin/settings",
            data: "/admin/data/settings",
        },
        AccountsEndpoints {
            users: "/api/demo/admin/users",
            tokens: "/api/demo/admin/tokens",
            token_revoke: "/api/demo/admin/tokens",
            token_restore: "/api/demo/admin/tokens",
            password: "/api/demo/admin/password",
            data: "/admin/data/accounts",
        },
        ProvidersEndpoints {
            save: "/api/demo/admin/providers".to_owned(),
            clear_password: "/api/demo/admin/providers".to_owned(),
            data: "/admin/data/providers",
        },
    )
}

/// The demonstration view-models at a believable scale: eleven engines, one
/// failing and one throttled; a queue with running, waiting and failed
/// jobs; three providers, two with credentials.
#[must_use]
pub fn demo_vms() -> AdminVms {
    let (engines_e, jobs_e, storage_e, settings_e, accounts_e, providers_e) = demo_endpoints();
    AdminVms {
        engines: EnginesVm::demo(engines_e),
        jobs: JobsVm::demo(jobs_e),
        storage: StorageVm::demo(storage_e),
        settings: SettingsVm::demo(settings_e),
        accounts: AccountsVm::demo(accounts_e),
        providers: ProvidersVm::demo(providers_e),
    }
}

impl EnginesVm {
    /// Demonstration engines and sources.
    #[must_use]
    #[allow(clippy::too_many_lines)] // demonstration data, one entry per row
    pub fn demo(endpoints: EnginesEndpoints) -> EnginesVm {
        let now = now_unix();
        let ago = |seconds: i64| Some(relative_time(now, now - seconds));
        let engine = |provider: &str,
                      label: &str,
                      lead: SourceLead,
                      sources: u32,
                      healthy: u32,
                      failing: u32,
                      throttled: u32,
                      last_error: Option<&str>,
                      last_ok: Option<String>| {
            EngineVm {
                provider: provider.to_owned(),
                label: label.to_owned(),
                lead,
                sources,
                healthy,
                failing,
                throttled,
                last_error: last_error.map(ToOwned::to_owned),
                last_ok,
            }
        };
        let hour: i64 = 3_600;
        let engines = vec![
            engine(
                "royalroad",
                "Royal Road",
                SourceLead::RoyalRoad,
                214,
                214,
                0,
                0,
                None,
                ago(2 * hour),
            ),
            engine(
                "spacebattles",
                "SpaceBattles",
                SourceLead::SpaceBattles,
                96,
                96,
                0,
                0,
                None,
                ago(hour / 2),
            ),
            engine(
                "sufficientvelocity",
                "Sufficient Velocity",
                SourceLead::SufficientVelocity,
                41,
                41,
                0,
                0,
                None,
                ago(3 * hour),
            ),
            engine(
                "questionablequesting",
                "Questionable Questing",
                SourceLead::QuestionableQuesting,
                33,
                33,
                0,
                0,
                None,
                ago(4 * hour),
            ),
            engine(
                "ao3",
                "Archive of Our Own",
                SourceLead::ArchiveOfOurOwn,
                18,
                17,
                1,
                0,
                Some("502 Bad Gateway from the archive after 4 attempts"),
                ago(5 * hour),
            ),
            engine(
                "fanfictionnet",
                "FanFiction.net",
                SourceLead::FanFiction,
                52,
                52,
                0,
                0,
                None,
                ago(6 * hour),
            ),
            engine(
                "noveldex",
                "NovelDex",
                SourceLead::NovelDex,
                61,
                58,
                3,
                0,
                Some("list came back with no chapter rows"),
                ago(20 * 60),
            ),
            engine(
                "dreamytranslations",
                "Dreamy Translations",
                SourceLead::Dreamy,
                27,
                12,
                0,
                15,
                Some("429 Too Many Requests; waiting out the site's pause"),
                ago(35 * 60),
            ),
            engine(
                "mangadex",
                "MangaDex",
                SourceLead::MangaDex,
                38,
                38,
                0,
                0,
                None,
                ago(50 * 60),
            ),
            engine(
                "atsu",
                "atsu.moe",
                SourceLead::AtsuMoe,
                24,
                24,
                0,
                0,
                None,
                ago(hour),
            ),
            engine(
                "europa",
                "Europa Scans (custom)",
                SourceLead::Custom(1),
                6,
                6,
                0,
                0,
                None,
                ago(2 * hour),
            ),
        ];
        let source = |id: u64,
                      work: &str,
                      label: &str,
                      lead: SourceLead,
                      state: &str,
                      state_label: &str,
                      error: &str,
                      tried: Option<String>,
                      enabled: bool,
                      primary: bool| {
            SourceVm {
                id: id.to_string(),
                work: work.to_owned(),
                provider_label: label.to_owned(),
                lead,
                url: format!("https://example.invalid/{id}"),
                state: state.to_owned(),
                state_label: state_label.to_owned(),
                last_error: error.to_owned(),
                last_tried: tried,
                enabled,
                primary,
            }
        };
        let attention = vec![
            source(
                812,
                "The Medieval Heretic King Develops Way Too Well and Poses Assiduously",
                "NovelDex",
                SourceLead::NovelDex,
                "failing",
                "failing",
                "list came back with no chapter rows after 3 attempts",
                Some(relative_time(now, now - 20 * 60)),
                true,
                true,
            ),
            source(
                404,
                "The Wandering Inn",
                "Archive of Our Own",
                SourceLead::ArchiveOfOurOwn,
                "failing",
                "failing",
                "502 Bad Gateway from the archive",
                Some(relative_time(now, now - 52 * 60)),
                true,
                false,
            ),
            source(
                977,
                "Shadow Slave",
                "Dreamy Translations",
                SourceLead::Dreamy,
                "throttled",
                "waiting out a pause",
                "429 Too Many Requests; the site asked for a slower pace",
                Some(relative_time(now, now - 35 * 60)),
                true,
                true,
            ),
            source(
                1024,
                "Kaiju No. 8",
                "MangaDex",
                SourceLead::MangaDex,
                "failing",
                "failing",
                "the chapter list request timed out",
                Some(relative_time(now, now - 2 * hour)),
                true,
                false,
            ),
        ];
        EnginesVm {
            engines,
            attention,
            attention_more: 2,
            switched_off: vec![source(
                2318,
                "Worth the Candle",
                "SpaceBattles",
                SourceLead::SpaceBattles,
                "disabled",
                "switched off",
                "",
                Some(relative_time(now, now - 9 * hour)),
                false,
                false,
            )],
            switched_off_more: 0,
            endpoints,
        }
    }
}

impl JobsVm {
    /// Demonstration queue: running, waiting and failed jobs beside done
    /// ones, with a decoded target each.
    #[must_use]
    #[allow(clippy::too_many_lines)] // demonstration data, one entry per row
    pub fn demo(endpoints: JobsEndpoints) -> JobsVm {
        let now = now_unix();
        let ago = |seconds: i64| now - seconds;
        let job = |id: u64,
                   kind: &str,
                   kind_label: &str,
                   target: &str,
                   state: &str,
                   state_label: &str,
                   attempts: i64,
                   run_at: i64,
                   error: Option<&str>| {
            JobVm {
                id: id.to_string(),
                kind: kind.to_owned(),
                kind_label: kind_label.to_owned(),
                target: target.to_owned(),
                state: state.to_owned(),
                state_label: state_label.to_owned(),
                attempts: format!("{attempts} of 5"),
                run_label: run_label(now, Some(run_at), state),
                last_error: error.map(ToOwned::to_owned),
            }
        };
        let hour: i64 = 3_600;
        JobsVm {
            running: 2,
            waiting: 3,
            failed: 1,
            jobs: vec![
                job(
                    41,
                    "poll_source",
                    "Poll",
                    "Mother of Learning — Royal Road",
                    "running",
                    "Running",
                    1,
                    ago(90),
                    None,
                ),
                job(
                    42,
                    "fetch_content",
                    "Fetch chapter",
                    "Worth the Candle — chapter 143 “Ink in the Blood”",
                    "running",
                    "Running",
                    1,
                    ago(30),
                    None,
                ),
                job(
                    43,
                    "poll_source",
                    "Poll",
                    "Shadow Slave — Dreamy Translations",
                    "queued",
                    "Waiting",
                    0,
                    now + 6 * 60,
                    None,
                ),
                job(
                    44,
                    "apply_archive_policy",
                    "Offline copies",
                    "A Practical Guide to Evil",
                    "queued",
                    "Waiting",
                    0,
                    now + 15 * 60,
                    None,
                ),
                job(
                    45,
                    "poll_sweep",
                    "Check everything",
                    "every enabled source",
                    "queued",
                    "Waiting",
                    0,
                    now + 40 * 60,
                    None,
                ),
                job(
                    39,
                    "refresh_cover",
                    "Cover",
                    "Kaiju No. 8 — MangaDex",
                    "dead",
                    "Given up",
                    5,
                    ago(hour + 200),
                    Some("the cover URL kept answering 404, five attempts running"),
                ),
                job(
                    38,
                    "poll_source",
                    "Poll",
                    "Super Supportive — Royal Road",
                    "done",
                    "Done",
                    1,
                    ago(hour),
                    None,
                ),
                job(
                    37,
                    "fetch_pages",
                    "Fetch pages",
                    "One Punch Man — chapter 260",
                    "done",
                    "Done",
                    1,
                    ago(2 * hour),
                    None,
                ),
                job(
                    36,
                    "gc",
                    "Housekeeping",
                    "old events and orphaned blobs",
                    "done",
                    "Done",
                    1,
                    ago(3 * hour),
                    None,
                ),
            ],
            endpoints,
        }
    }
}

impl StorageVm {
    /// Demonstration storage: real-looking counts, one still counting, and
    /// a short activity page.
    #[must_use]
    pub fn demo(endpoints: StorageEndpoints) -> StorageVm {
        let now = now_unix();
        let ago = |seconds: i64| relative_time(now, now - seconds);
        let figure = |label: &'static str, value: Option<u64>| FigureVm {
            label,
            value: value.map(thousands),
        };
        let hour: i64 = 3_600;
        StorageVm {
            figures: vec![
                figure("Works", Some(684)),
                figure("Chapters", Some(32_046)),
                figure("Chapters with a local copy", Some(21_977)),
                figure("Comic pages stored", Some(9_312)),
                figure("Events kept", None),
            ],
            blobs: BlobsVm {
                size: Some("34.1 GB".to_owned()),
                files: Some(thousands(63_206)),
                measured: Some(ago(hour)),
            },
            events: vec![
                EventVm {
                    seq: 8_812,
                    when: ago(6 * 60),
                    what: "3 new chapters".to_owned(),
                    subject: "Mother of Learning — Royal Road".to_owned(),
                },
                EventVm {
                    seq: 8_811,
                    when: ago(20 * 60),
                    what: "a source failed".to_owned(),
                    subject: "The Medieval Heretic King… — NovelDex".to_owned(),
                },
                EventVm {
                    seq: 8_810,
                    when: ago(52 * 60),
                    what: "content became ready".to_owned(),
                    subject: "Worth the Candle — chapter 143".to_owned(),
                },
                EventVm {
                    seq: 8_809,
                    when: ago(2 * hour),
                    what: "the library changed".to_owned(),
                    subject: "Kaiju No. 8 moved to Reading".to_owned(),
                },
            ],
            endpoints,
        }
    }
}

impl SettingsVm {
    /// Demonstration settings, with the atsu.moe keys kept on their page.
    #[must_use]
    pub fn demo(endpoints: SettingsEndpoints) -> SettingsVm {
        let setting = |key: &str, value: &str| SettingVm {
            key: key.to_owned(),
            value: value.to_owned(),
        };
        let (rows, kept_keys) = redact_settings(vec![
            setting("poll.interval_secs", "900"),
            setting("archive.policy_default", "tail"),
            setting("reader.font_size", "19"),
            setting("atsu.client_id", "demo-app-id"),
            setting("atsu.client_secret", "sealed"),
            setting("atsu.session_cookie", "sealed"),
            setting("search.timeout_secs", "6"),
        ]);
        SettingsVm {
            rows,
            kept_keys,
            endpoints,
        }
    }
}

impl AccountsVm {
    /// Demonstration accounts and tokens; no secret of a token is ever in
    /// it.
    #[must_use]
    pub fn demo(endpoints: AccountsEndpoints) -> AccountsVm {
        let now = now_unix();
        let ago = |seconds: i64| Some(relative_time(now, now - seconds));
        let hour: i64 = 3_600;
        let day: i64 = 86_400;
        AccountsVm {
            users: vec![
                UserVm {
                    id: "u1".to_owned(),
                    username: "owner".to_owned(),
                    created: ago(412 * day),
                    last_sign_in: ago(20 * 60),
                    me: true,
                },
                UserVm {
                    id: "u2".to_owned(),
                    username: "kobo".to_owned(),
                    created: ago(201 * day),
                    last_sign_in: None,
                    me: false,
                },
            ],
            tokens: vec![
                TokenVm {
                    id: "t7".to_owned(),
                    prefix: "wfp_9f2e…".to_owned(),
                    label: "Kobo reader".to_owned(),
                    device: "kobo-clara".to_owned(),
                    created: ago(88 * day),
                    last_used: ago(2 * hour),
                    expires: None,
                },
                TokenVm {
                    id: "t9".to_owned(),
                    prefix: "wfp_5c01…".to_owned(),
                    label: "Backup script".to_owned(),
                    device: "nas".to_owned(),
                    created: ago(12 * day),
                    last_used: None,
                    expires: Some("in 18 d".to_owned()),
                },
            ],
            endpoints,
        }
    }
}

impl ProvidersVm {
    /// Demonstration providers: three, two with credentials.
    #[must_use]
    pub fn demo(endpoints: ProvidersEndpoints) -> ProvidersVm {
        let now = now_unix();
        let ago = |seconds: i64| Some(relative_time(now, now - seconds));
        let provider = |id: &str,
                        label: &str,
                        lead: SourceLead,
                        known: bool,
                        username: &str,
                        cookies: bool,
                        password: bool,
                        updated: Option<String>| {
            ProviderVm {
                id: id.to_owned(),
                label: label.to_owned(),
                lead,
                known,
                username: username.to_owned(),
                cookies_set: cookies,
                password_set: password,
                updated,
            }
        };
        let day: i64 = 86_400;
        ProvidersVm {
            providers: vec![
                provider(
                    "questionablequesting",
                    "Questionable Questing",
                    SourceLead::QuestionableQuesting,
                    true,
                    "qed",
                    true,
                    true,
                    ago(2 * day),
                ),
                provider(
                    "ao3",
                    "Archive of Our Own",
                    SourceLead::ArchiveOfOurOwn,
                    true,
                    "reader_account",
                    true,
                    false,
                    ago(30 * day),
                ),
                provider(
                    "royalroad",
                    "Royal Road",
                    SourceLead::RoyalRoad,
                    true,
                    "",
                    false,
                    false,
                    None,
                ),
            ],
            endpoints,
        }
    }
}

// --------------------------------------------------------------- demo router ---

/// The preview's admin routes: the page and every section URL, the JSON
/// each island refreshes from, and demo endpoints that confirm (or, where
/// the demonstration wants it, refuse) the page's actions.
pub fn demo_admin_router() -> axum::Router {
    use axum::routing::{get, post};
    axum::Router::new()
        .route("/admin", get(admin_demo_page))
        .route("/admin/{section}", get(admin_demo_section))
        .route("/admin/data/engines", get(demo_engines_data))
        .route("/admin/data/jobs", get(demo_jobs_data))
        .route("/admin/data/storage", get(demo_storage_data))
        .route("/admin/data/settings", get(demo_settings_data))
        .route("/admin/data/accounts", get(demo_accounts_data))
        .route("/admin/data/providers", get(demo_providers_data))
        .route("/api/demo/admin/check-all", post(demo_ok))
        .route(
            "/api/demo/admin/sources/{id}/{action}",
            post(demo_source_action),
        )
        .route("/api/demo/admin/jobs/{id}/{action}", post(demo_job_action))
        .route("/api/demo/admin/password", post(demo_password))
        .route("/api/demo/admin/tokens/{id}/restore", post(demo_ok))
        .route(
            "/api/demo/admin/settings",
            post(demo_ok).put(demo_ok).delete(demo_ok),
        )
        .route("/api/demo/admin/users", post(demo_ok))
        .route(
            "/api/demo/admin/tokens",
            post(demo_token_issue).delete(demo_ok),
        )
        .route("/api/demo/admin/providers", post(demo_ok))
        .route("/api/demo/import/{kind}", post(demo_import))
}

#[derive(Debug, serde::Deserialize)]
struct DemoQuery {
    theme: Option<String>,
}

/// The theme the page renders with (the `?theme=` choice wins and is
/// persisted) and, as a second value, the cookie that records it.
fn demo_theme(
    query: &DemoQuery,
    headers: &axum::http::HeaderMap,
) -> (ThemePref, Option<axum::http::HeaderValue>) {
    use axum::http::header;
    if let Some(value) = &query.theme {
        let pref = ThemePref::from_value(value);
        let cookie = pref
            .set_cookie_value()
            .parse::<axum::http::HeaderValue>()
            .ok();
        (pref, cookie)
    } else {
        let cookie_header = headers.get(header::COOKIE).and_then(|v| v.to_str().ok());
        (ThemePref::from_cookie_header(cookie_header), None)
    }
}

fn demo_page_response(
    theme: ThemePref,
    cookie: Option<axum::http::HeaderValue>,
    markup: Markup,
) -> axum::response::Response {
    use axum::http::header;
    let mut response = crate::http::page(markup);
    if let Some(cookie) = cookie {
        response.headers_mut().append(header::SET_COOKIE, cookie);
    }
    let _ = theme;
    response
}

async fn admin_demo_page(
    Query(query): Query<DemoQuery>,
    headers: axum::http::HeaderMap,
) -> axum::response::Response {
    let (theme, cookie) = demo_theme(&query, &headers);
    let vms = demo_vms();
    demo_page_response(
        theme,
        cookie,
        admin_shell(theme, "preview-csrf-token", true, Some(19), &vms),
    )
}

async fn admin_demo_section(
    axum::extract::Path(section): axum::extract::Path<String>,
    Query(query): Query<DemoQuery>,
    headers: axum::http::HeaderMap,
) -> axum::response::Response {
    let Some(section) = AdminSection::parse(&section) else {
        use axum::response::IntoResponse as _;
        return axum::http::StatusCode::NOT_FOUND.into_response();
    };
    let (theme, cookie) = demo_theme(&query, &headers);
    let vms = demo_vms();
    let vm = vms.of(section);
    demo_page_response(
        theme,
        cookie,
        admin_section_shell(theme, "preview-csrf-token", section, true, Some(19), &vm),
    )
}

macro_rules! demo_data {
    ($name:ident, $section:expr) => {
        async fn $name() -> axum::response::Response {
            json_demo_str(&section_json($section, &demo_vms().of($section), true))
        }
    };
}

demo_data!(demo_engines_data, Engines);
demo_data!(demo_jobs_data, Jobs);
demo_data!(demo_storage_data, Storage);
demo_data!(demo_settings_data, Settings);
demo_data!(demo_accounts_data, Accounts);
demo_data!(demo_providers_data, Providers);

async fn demo_ok() -> axum::response::Response {
    json_demo(serde_json::json!({ "ok": true }))
}

/// A source action confirms — unless the demonstration wants the failure
/// path visible: source `404` always fails.
#[allow(clippy::unused_async)]
async fn demo_source_action(
    axum::extract::Path((id, action)): axum::extract::Path<(String, String)>,
) -> axum::response::Response {
    if id == "404" {
        use axum::response::IntoResponse as _;
        return (
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            axum::Json(serde_json::json!({
                "code": "server_error",
                "detail": "the demonstration refuses this one on purpose",
            })),
        )
            .into_response();
    }
    let _ = action;
    json_demo(serde_json::json!({ "ok": true }))
}

/// A job action answers as the queue does: tried again, or withdrawn.
#[allow(clippy::unused_async)]
async fn demo_job_action(
    axum::extract::Path((id, action)): axum::extract::Path<(String, String)>,
) -> axum::response::Response {
    json_demo(serde_json::json!({ "ok": true, "id": id, "action": action }))
}

/// A password change answers as the API does: how many other sessions ended.
#[allow(clippy::unused_async)]
async fn demo_password() -> axum::response::Response {
    json_demo(serde_json::json!({ "ok": true, "message": "password changed", "sessions_ended": 0 }))
}

/// A token issue answers a plaintext once — demonstration text.
async fn demo_token_issue() -> axum::response::Response {
    json_demo(serde_json::json!({
        "id": 42,
        "token": "wfp_demo_0123456789abcdef0123456789abcdef",
        "note": "store it now; it is never shown again",
    }))
}

async fn demo_import() -> axum::response::Response {
    json_demo(serde_json::json!({
        "summary": { "imported": 3, "duplicates": 11, "skipped": 0 },
    }))
}

fn json_demo(value: serde_json::Value) -> axum::response::Response {
    use axum::http::{HeaderValue, header};
    use axum::response::IntoResponse as _;
    (
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        axum::Json(value),
    )
        .into_response()
}

/// Same answer, from a pre-serialised payload (a section's island JSON).
fn json_demo_str(value: &str) -> axum::response::Response {
    use axum::http::{HeaderValue, header};
    use axum::response::IntoResponse as _;
    let value: serde_json::Value = serde_json::from_str(value).unwrap_or_default();
    (
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        axum::Json(value),
    )
        .into_response()
}

use axum::extract::Query;

// -------------------------------------------------------------------- tests ---

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn demo() -> AdminVms {
        demo_vms()
    }

    #[test]
    fn sections_have_keys_titles_and_parse() {
        assert_eq!(AdminSection::ALL.len(), 7);
        assert_eq!(Engines.key(), "engines");
        assert_eq!(Interchange.key(), "import-export");
        assert_eq!(AdminSection::parse("providers"), Some(Providers));
        assert_eq!(AdminSection::parse("nope"), None);
        for section in AdminSection::ALL {
            assert_eq!(AdminSection::parse(section.key()), Some(section));
        }
    }

    #[test]
    fn sizes_and_spans_are_worded_for_people() {
        assert_eq!(size_label(812), "812 B");
        assert_eq!(size_label(19 * 1024), "19.0 KB");
        assert_eq!(size_label(34_100_000_000), "31.8 GB");
        let now = 10_000;
        assert_eq!(run_label(now, Some(now - 3_600), "done"), "1 h ago");
        assert_eq!(run_label(now, Some(now + 180), "queued"), "in 3 min");
        assert_eq!(run_label(now, Some(now - 10), "queued"), "due now");
        assert!(run_label(now, Some(now - 90), "running").starts_with("started"));
        assert_eq!(run_label(now, None, "queued"), "—");
    }

    #[test]
    fn redaction_moves_atsu_rows_to_names_only() {
        let rows = vec![
            SettingVm {
                key: "poll.interval_secs".to_owned(),
                value: "900".to_owned(),
            },
            SettingVm {
                key: "atsu.client_id".to_owned(),
                value: "app-id-value".to_owned(),
            },
            SettingVm {
                key: "atsu.client_secret".to_owned(),
                value: "sealed".to_owned(),
            },
        ];
        let (visible, kept) = redact_settings(rows);
        assert_eq!(visible.len(), 1);
        assert!(visible[0].key.starts_with("poll."));
        assert_eq!(kept, vec!["atsu.client_id", "atsu.client_secret"]);
    }

    #[test]
    fn the_full_page_renders_every_section_and_stays_csp_clean() {
        let html = admin_shell(ThemePref::Auto, "tok", false, Some(7), &demo()).into_string();
        for section in AdminSection::ALL {
            assert!(
                html.contains(&format!("id=\"{}\"", section.key())),
                "{} missing",
                section.key()
            );
            assert!(
                html.contains(section.title()),
                "{} title missing",
                section.key()
            );
        }
        // Real numbers where the demo has them; a dash where it does not.
        assert!(html.contains("32,046"), "{html}");
        assert!(html.contains(STILL_COUNTING), "{html}");
        assert!(html.contains("aria-busy=\"true\""), "{html}");
        // The atsu.moe values are nowhere; the keys are, marked sealed.
        assert!(html.contains("atsu.client_secret"), "{html}");
        assert!(html.contains("(sealed)"), "{html}");
        assert!(
            !html.contains("wfp_demo_"),
            "no token plaintext on a server-rendered page"
        );
        assert!(!html.contains("style=\""), "no inline styles: {html}");
        for tag in html.split("<script").skip(1) {
            let attrs = tag.split('>').next().unwrap_or("");
            let is_json = attrs.contains("type=\"application/json\"");
            let is_external = attrs.contains("src=\"");
            assert!(
                is_json || is_external,
                "script must be inert or external: <script{attrs}"
            );
        }
    }

    #[test]
    fn a_section_url_renders_only_its_section() {
        let html = admin_section_shell(ThemePref::Auto, "", Jobs, false, None, &demo().of(Jobs))
            .into_string();
        assert!(html.contains("id=\"jobs\""), "{html}");
        assert!(!html.contains("id=\"engines\""), "{html}");
        assert!(html.contains("Given up"), "{html}");
        assert!(
            html.contains("can be tried again from here"),
            "the queue says what can be done about a failed job: {html}"
        );
    }

    /// One row's markup: from `start` to the next row, or the end.
    fn row_of(html: &str, start: usize) -> String {
        let rest = &html[start..];
        let end = ["<div class=\"mrow\"", "<tr "]
            .iter()
            .filter_map(|needle| rest[1..].find(needle).map(|at| at + 1))
            .min()
            .unwrap_or(rest.len());
        rest[..end].to_owned()
    }

    #[test]
    fn a_job_the_queue_gave_up_on_is_offered_again_and_a_waiting_one_withdrawn() {
        let jobs = demo().jobs.clone();
        let html = admin_section_shell(
            ThemePref::Auto,
            "",
            Jobs,
            false,
            None,
            &SectionVm::Jobs(jobs.clone()),
        )
        .into_string();
        for job in &jobs.jobs {
            let at = html
                .find(&format!("<tr data-job-id=\"{}\"", job.id))
                .expect("the job has a row");
            let row = row_of(&html, at);
            match job.state.as_str() {
                "dead" => {
                    assert!(row.contains("data-job-action=\"retry\""), "{row}");
                    assert!(row.contains("Try again"), "{row}");
                    assert!(!row.contains("cancel"), "{row}");
                }
                "queued" => {
                    assert!(row.contains("data-job-action=\"cancel\""), "{row}");
                    assert!(row.contains("Withdraw"), "{row}");
                    assert!(!row.contains("retry"), "{row}");
                }
                _ => assert!(
                    !row.contains("data-job-action"),
                    "{} is left to the queue: {row}",
                    job.state
                ),
            }
            // The id is the queue's own: what its routes take.
            assert!(
                job.id.chars().all(|c| c.is_ascii_digit()),
                "{} is sent back as the job's id",
                job.id
            );
        }
        assert!(html.contains("is left to finish"), "{html}");
        let payload: serde_json::Value =
            serde_json::from_str(&section_json(Jobs, &SectionVm::Jobs(jobs.clone()), true))
                .expect("the payload is JSON");
        assert_eq!(payload["endpoints"]["actions"], "/api/demo/admin/jobs");
    }

    #[test]
    fn the_copies_switched_off_are_listed_to_be_switched_back_on() {
        let engines = demo().engines.clone();
        let html = admin_section_shell(
            ThemePref::Auto,
            "",
            Engines,
            false,
            None,
            &SectionVm::Engines(engines.clone()),
        )
        .into_string();
        assert!(html.contains("Switched off"), "{html}");
        assert_eq!(engines.switched_off.len(), 1);
        let off = &engines.switched_off[0];
        assert_eq!((off.state.as_str(), off.enabled), ("disabled", false));
        let at = html
            .find(&format!("data-source-id=\"{}\"", off.id))
            .expect("the switched-off copy has a row");
        let row = row_of(&html, at);
        assert!(row.contains("data-source-action=\"enable\""), "{row}");
        assert!(row.contains("Enable"), "{row}");
        assert!(
            !row.contains("check-now") && !row.contains("data-source-action=\"disable\""),
            "nothing to check, nothing to switch off again: {row}"
        );
        assert!(html.contains("neither polled nor read"), "{html}");

        // With none switched off, the page says nothing about it.
        let mut none = engines.clone();
        none.switched_off.clear();
        let quiet = admin_section_shell(
            ThemePref::Auto,
            "",
            Engines,
            false,
            None,
            &SectionVm::Engines(none),
        )
        .into_string();
        assert!(!quiet.contains("Switched off"), "{quiet}");

        // Every id is the API's own, and the payload says where to send it.
        assert!(
            engines
                .attention
                .iter()
                .chain(&engines.switched_off)
                .all(|source| source.id.chars().all(|c| c.is_ascii_digit())),
            "the page hands the island the ids the API's routes take"
        );
        let payload: serde_json::Value = serde_json::from_str(&section_json(
            Engines,
            &SectionVm::Engines(engines.clone()),
            true,
        ))
        .expect("the payload is JSON");
        assert_eq!(payload["switchedOff"].as_array().map(Vec::len), Some(1));
        assert_eq!(payload["switchedOff"][0]["state"], "disabled");
        assert_eq!(payload["switchedOffMore"], 0);
    }

    #[test]
    fn the_password_is_changed_here_and_a_revocation_can_be_taken_back() {
        let accounts = demo().accounts.clone();
        let html = admin_section_shell(
            ThemePref::Auto,
            "",
            Accounts,
            false,
            None,
            &SectionVm::Accounts(accounts.clone()),
        )
        .into_string();
        assert!(html.contains("Your password"), "{html}");
        assert!(html.contains("id=\"password-current\""), "{html}");
        assert!(html.contains("id=\"password-new\""), "{html}");
        assert_eq!(html.matches("type=\"password\"").count(), 2, "{html}");
        assert!(
            html.contains("autocomplete=\"current-password\"")
                && html.contains("autocomplete=\"new-password\""),
            "the browser is told which is which: {html}"
        );
        assert!(html.contains("Change the password"), "{html}");
        assert!(
            html.contains("signs out every other browser"),
            "what it costs is said: {html}"
        );
        // Not a form: a password must never ride a URL, and a typed one is
        // never left on the page.
        assert!(!html.contains("<form"), "{html}");
        assert!(html.contains("restored"), "{html}");

        let payload: serde_json::Value = serde_json::from_str(&section_json(
            Accounts,
            &SectionVm::Accounts(accounts.clone()),
            true,
        ))
        .expect("the payload is JSON");
        assert_eq!(payload["endpoints"]["password"], "/api/demo/admin/password");
        assert_eq!(
            payload["endpoints"]["tokenRestore"],
            "/api/demo/admin/tokens"
        );
    }

    #[test]
    fn the_engines_section_shows_health_and_attention() {
        let html = admin_section_shell(
            ThemePref::Auto,
            "",
            Engines,
            false,
            None,
            &demo().of(Engines),
        )
        .into_string();
        assert!(html.contains("Check everything"), "{html}");
        assert!(html.contains("Dreamy Translations"), "{html}");
        assert!(html.contains("Needs attention"), "{html}");
        assert!(html.contains("data-source-action=\"check-now\""), "{html}");
        assert!(html.contains("data-source-action=\"disable\""), "{html}");
        assert!(html.contains("data-source-action=\"promote\""), "{html}");
        assert!(html.contains("last tried"), "{html}");
        assert!(html.contains("429 Too Many Requests"), "{html}");
    }

    #[test]
    fn a_settings_value_whose_key_is_atsus_never_reaches_the_page() {
        let (rows, kept) = redact_settings(vec![
            SettingVm {
                key: "poll.interval_secs".to_owned(),
                value: "900".to_owned(),
            },
            SettingVm {
                key: "atsu.client_id".to_owned(),
                value: "the Sync page keeps this".to_owned(),
            },
            SettingVm {
                key: "atsu.client_secret".to_owned(),
                value: "sealed-value".to_owned(),
            },
        ]);
        let vm = SettingsVm {
            rows,
            kept_keys: kept,
            endpoints: SettingsEndpoints {
                put: "/p",
                delete: "/p",
                data: "/d",
            },
        };
        let html = admin_section_shell(
            ThemePref::Auto,
            "",
            Settings,
            false,
            None,
            &SectionVm::Settings(vm),
        )
        .into_string();
        assert!(
            !html.contains("the Sync page keeps this"),
            "the atsu value is not carried: {html}"
        );
        assert!(html.contains("atsu.client_id"), "{html}");
        assert!(html.contains("(sealed)"), "{html}");
    }

    #[test]
    fn the_accounts_section_shows_the_token_once_rule_and_the_command_line() {
        let html = admin_section_shell(
            ThemePref::Auto,
            "",
            Accounts,
            false,
            None,
            &demo().of(Accounts),
        )
        .into_string();
        assert!(html.contains("shown"), "{html}");
        assert!(html.contains("once"), "{html}");
        assert!(html.contains("user set-password"), "{html}");
        assert!(html.contains("data-token-reveal"), "{html}");
        assert!(html.contains("Revoke"), "{html}");
        // No token plaintext anywhere on the server-rendered page; the
        // display-only prefix is the most any page ever carries.
        assert!(!html.contains("wfp_demo_0123"), "{html}");
        assert!(html.contains("wfp_9f2e…"), "{html}");
    }

    #[test]
    fn the_providers_section_shows_set_or_not_set_only() {
        let html = admin_section_shell(
            ThemePref::Auto,
            "",
            Providers,
            false,
            None,
            &demo().of(Providers),
        )
        .into_string();
        assert!(html.contains("cookies set"), "{html}");
        assert!(html.contains("cookies not set"), "{html}");
        assert!(html.contains("password set"), "{html}");
        assert!(html.contains("sealed before it is stored"), "{html}");
        assert!(html.contains("Clear password"), "{html}");
        // The username may be shown; nothing secret is a value anywhere.
        assert!(!html.contains("type=\"password\" value"), "{html}");
    }

    #[test]
    fn the_interchange_section_says_what_each_side_does() {
        let html = admin_section_shell(
            ThemePref::Auto,
            "",
            Interchange,
            false,
            None,
            &SectionVm::Interchange,
        )
        .into_string();
        assert!(html.contains("/api/v2/export/opml"), "{html}");
        assert!(html.contains("/api/v2/export/backup"), "{html}");
        assert!(html.contains("counted, not duplicated"), "{html}");
        assert!(html.contains("it does not delete"), "{html}");
        assert!(html.contains("webfictionpoller import"), "{html}");
        assert!(html.contains("data-import-kind=\"opml\""), "{html}");
        assert!(html.contains("data-import-kind=\"backup\""), "{html}");
    }

    #[test]
    fn every_section_mounts_its_island_from_its_own_json() {
        let html = admin_shell(ThemePref::Auto, "tok", false, Some(7), &demo()).into_string();
        for section in AdminSection::ALL {
            assert!(
                html.contains(&format!("data-island=\"{}\"", section.island())),
                "{} slot missing",
                section.key()
            );
            assert!(
                html.contains(&format!("data-island-target=\"{}\"", section.island())),
                "{} target missing",
                section.key()
            );
        }
        // The settings payload carries the endpoints and no atsu value.
        assert!(
            !html.contains("the Sync page keeps this"),
            "no atsu value in any island slot"
        );
    }

    #[test]
    fn the_demo_view_models_hold_the_scale_the_preview_promises() {
        let engines = demo().engines;
        assert_eq!(engines.engines.len(), 11);
        assert!(engines.engines.iter().any(|e| e.failing > 0));
        assert!(engines.engines.iter().any(|e| e.throttled > 0));
        let jobs = demo().jobs;
        for state in ["running", "queued", "dead", "done"] {
            assert!(
                jobs.jobs.iter().any(|job| job.state == state),
                "{state} missing"
            );
        }
        let providers = demo().providers;
        assert_eq!(providers.providers.len(), 3);
        assert_eq!(
            providers
                .providers
                .iter()
                .filter(|p| p.password_set)
                .count(),
            1
        );
        assert_eq!(
            providers.providers.iter().filter(|p| p.cookies_set).count(),
            2
        );
    }

    #[test]
    fn figures_render_a_breathing_dash_not_a_zero() {
        let vm = StorageVm {
            figures: vec![FigureVm {
                label: "Works",
                value: None,
            }],
            blobs: BlobsVm {
                size: None,
                files: None,
                measured: None,
            },
            events: Vec::new(),
            endpoints: StorageEndpoints { data: "/x" },
        };
        let html = storage_section(&vm).into_string();
        assert!(html.contains("—"), "{html}");
        assert!(html.contains(STILL_COUNTING), "{html}");
        assert!(html.contains("measuring"), "{html}");
        assert!(!html.contains(">0<"), "a zero never stands in: {html}");
    }
}
