//! Sync at `/sync`: the atsu.moe account sync, on one page, laid out as
//! "Accounts" with room for another site to join later.
//!
//! This module owns the view-model ([`SyncVm`]) and the maud rendering. It
//! never carries a secret: the client secret and the session cookie appear
//! only as *set* or *not set*, and an account's stored secret is never
//! rendered at all. What the deployment's configuration provides is shown
//! as fixed and the page renders no control for it.

use std::time::Duration;

use maud::{Markup, html};
use serde::Serialize;

use crate::components::{Notice, NoticeTone, island_data};
use crate::shell::{NavItem, Shell, layout};
use crate::theme::ThemePref;

/// What the page shows of the developer app: never a secret.
#[derive(Debug, Clone, Serialize, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AtsuAppVm {
    /// The developer app's client id, when one is set (not a secret).
    pub client_id: Option<String>,
    /// Whether a client secret is set — never its value.
    pub client_secret_set: bool,
    /// Whether the unofficial path's session cookie is set — never its value.
    pub session_cookie_set: bool,
    /// Where atsu.moe sends the browser back to: what the developer app is
    /// registered with. `None` until the deployment has a public URL.
    pub redirect_uri: Option<String>,
    /// Whether a browser can be sent to atsu.moe now.
    pub ready: bool,
    /// What the configuration provides; the page renders no control for it.
    pub locked: LockedVm,
}

/// Which values the deployment's configuration provides.
#[derive(Debug, Clone, Copy, Serialize, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LockedVm {
    pub client_id: bool,
    pub client_secret: bool,
    pub session_cookie: bool,
}

/// One connected account, as the page says it. The stored secret is never
/// part of the view-model.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AtsuAccountVm {
    pub id: i64,
    pub label: String,
    /// `official` or `rich` — which path the account talks over.
    pub mode: String,
    /// The store's status word (`pending`, `connected`, `error`, …).
    pub status: String,
    /// The last completed sync, worded against a clock; `None` when the
    /// account has never synchronised.
    pub last_sync: Option<String>,
    /// The last error, in full.
    pub last_error: Option<String>,
    /// How many works are linked to the account.
    pub links: u32,
}

/// The deployment's sync settings, shown as facts (not controls).
#[derive(Debug, Clone, Serialize, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SyncFacts {
    /// `pull`, `push` or `both`.
    pub direction: String,
    /// Whether the unofficial path writes progress back.
    pub write_back: bool,
    /// How often connected accounts synchronise, worded.
    pub interval: String,
}

/// How the round trip that just came back ended.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum SyncOutcome {
    /// atsu.moe sent the browser back with a grant.
    Connected,
    /// It came back refused, or with nothing this server had asked for.
    Refused,
}

/// Where the page's island sends its requests.
#[derive(Debug, Clone, Serialize, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SyncEndpoints {
    /// `POST {field, value}` — one field of the developer app, one save.
    pub settings: String,
    /// The form the browser is sent to atsu.moe from.
    pub connect: String,
    /// The prefix of an account's actions: `{base}/{id}/sync`,
    /// `{base}/{id}/disconnect`.
    pub base: String,
}

/// The Sync view-model.
#[derive(Debug, Clone, Serialize, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SyncVm {
    pub app: AtsuAppVm,
    pub accounts: Vec<AtsuAccountVm>,
    pub facts: SyncFacts,
    pub outcome: Option<SyncOutcome>,
    pub endpoints: SyncEndpoints,
}

impl AtsuAppVm {
    /// Exactly what is missing before a browser can be sent to atsu.moe:
    /// the client id, or the way back. Empty when both are in place.
    #[must_use]
    pub fn missing_words(&self) -> Vec<String> {
        let mut missing = Vec::new();
        if self.client_id.is_none() {
            missing.push("No developer app yet: the client id is missing.".to_owned());
        }
        if self.redirect_uri.is_none() {
            missing.push(
                "server.public_url is not set, so the round trip has no way back — an operator \
                 has to set it."
                    .to_owned(),
            );
        }
        missing
    }

    /// How many accounts are connected (for the warning before a change of
    /// the app).
    #[must_use]
    pub fn connected_accounts(&self, accounts: &[AtsuAccountVm]) -> usize {
        accounts
            .iter()
            .filter(|account| account.status == "connected")
            .count()
    }
}

/// The page's word for an account status. A `pending` account is honestly
/// pending, not "connected": its first sync runs when the worker gets to it.
#[must_use]
pub fn status_word(status: &str) -> String {
    match status {
        "pending" => "pending — its first sync is queued".to_owned(),
        "connected" => "connected".to_owned(),
        "error" => "error".to_owned(),
        other => other.to_owned(),
    }
}

/// A sync interval, worded ("every 30 minutes", "every 6 hours").
#[must_use]
pub fn interval_label(interval: Duration) -> String {
    let secs = interval.as_secs().max(1);
    let (n, unit) = if secs.is_multiple_of(86_400) {
        (secs / 86_400, "day")
    } else if secs.is_multiple_of(3_600) {
        (secs / 3_600, "hour")
    } else if secs.is_multiple_of(60) {
        (secs / 60, "minute")
    } else {
        (secs, "second")
    };
    if n == 1 {
        format!("every {unit}")
    } else {
        format!("every {n} {unit}s")
    }
}

/// The direction as the page says it.
#[must_use]
pub fn direction_word(direction: &str) -> String {
    match direction {
        "pull" => "pull — atsu.moe to this server".to_owned(),
        "push" => "push — this server to atsu.moe".to_owned(),
        "both" => "both ways — last write wins".to_owned(),
        _ => direction.to_owned(),
    }
}

impl SyncVm {
    /// Serialises the view-model for the island.
    #[must_use]
    pub fn island_json(&self, preview: bool) -> String {
        serde_json::json!({
            "preview": preview,
            "app": {
                "clientId": self.app.client_id,
                "clientSecretSet": self.app.client_secret_set,
                "sessionCookieSet": self.app.session_cookie_set,
                "redirectUri": self.app.redirect_uri,
                "ready": self.app.ready,
                "missing": self.app.missing_words(),
                "locked": self.app.locked,
            },
            "accounts": self.accounts,
            "facts": self.facts,
            "outcome": self.outcome,
            "endpoints": self.endpoints,
        })
        .to_string()
    }
}

// ------------------------------------------------------------- rendering --

/// The Sync page with a demonstration view-model (the preview's states).
#[must_use]
pub fn sync_shell(theme: ThemePref, csrf: &str, vm: &SyncVm, preview: bool) -> Markup {
    sync_layout(theme, csrf, vm, preview)
}

/// The full Sync page in the shell.
#[must_use]
pub fn sync_layout(theme: ThemePref, csrf: &str, vm: &SyncVm, preview: bool) -> Markup {
    layout(Shell {
        title: "Sync",
        active: Some(NavItem::Sync),
        theme,
        counts: crate::shell::NavCounts::default(),
        csrf,
        content: html! {
            @if preview {
                div.preview-note {
                    span { "Demonstration data — the accounts and the app are fixtures." }
                }
            }
            header.dsc-head {
                h1.dsc-head__title { "Sync" }
                p.dsc-head__fact { "Account sync — your library, statuses and progress, with another site." }
            }
            div.masthead__rule aria-hidden="true" {}
            div.roll id="sync-body" {
                @if let Some(outcome) = vm.outcome {
                    (outcome_banner(outcome))
                }
                (island_data("sync", &vm.island_json(preview)))
                div data-island-target="sync" {
                    @if connect_comes_first(vm) {
                        (connect_lead(vm, csrf))
                    }
                    (app_section(vm, csrf))
                    (accounts_section(vm))
                }
                // The configuration's facts are the page's own: the island
                // never touches them, and they keep the roll's padding.
                (facts_section(&vm.facts))
            }
        },
        extra_scripts: &["demo.js"],
    })
}

/// The round trip's outcome, said where the owner just landed.
#[must_use]
fn outcome_banner(outcome: SyncOutcome) -> Markup {
    match outcome {
        SyncOutcome::Connected => html! {
            (Notice::new(NoticeTone::Success,
                "atsu.moe is connected. Its first sync runs when the worker gets to it.")
                .role("status"))
        },
        SyncOutcome::Refused => html! {
            (Notice::new(NoticeTone::Failure,
                "atsu.moe was not connected. Start again from Connect below — the reason is in \
                 the server's log.")
                .role("alert"))
        },
    }
}

/// The developer app: what it is, its redirect address to copy, the three
/// fields with one Save each, and whether a browser can be sent off now.
#[must_use]
fn app_section(vm: &SyncVm, csrf: &str) -> Markup {
    let app = &vm.app;
    html! {
        h2.grp-h { "Developer app" }
        p.syn-prose {
            "One developer app joins this server to atsu.moe. Register it there with the \
             redirect address below, then keep its client id here; a confidential client adds \
             its secret."
        }
        @if let Some(uri) = &app.redirect_uri {
            div.syn-field {
                span.syn-field__label { "Redirect address" }
                span.syn-field__control {
                    input.input id="syn-redirect" type="text" value=(uri) readonly
                        aria-label="The redirect address the developer app is registered with";
                }
                span.syn-field__actions {
                    button.btn.btn--secondary.btn--sm type="button" data-syn-copy="syn-redirect" {
                        "Copy"
                    }
                }
            }
            p.syn-hint { "Register the developer app at atsu.moe with exactly this address." }
        } @else {
            p.syn-hint {
                "No redirect address — the server does not know its own public URL, so \
                 atsu.moe has no way back."
            }
        }
        (app_field(
            "client id",
            "syn-field-client-id",
            "client_id",
            app.client_id.as_deref(),
            app.locked.client_id,
            app.client_id.is_some(),
            FieldKind::Id,
        ))
        (app_field(
            "client secret",
            "syn-field-client-secret",
            "client_secret",
            None,
            app.locked.client_secret,
            app.client_secret_set,
            FieldKind::Secret,
        ))
        (app_field(
            "session cookie",
            "syn-field-session-cookie",
            "session_cookie",
            None,
            app.locked.session_cookie,
            app.session_cookie_set,
            FieldKind::Session,
        ))
        p.syn-hint {
            "The session cookie is the unofficial path: the server acts as your browser \
             session at atsu.moe. It never leaves this server."
        }
        // With the action first, the form does not repeat it.
        @if !connect_comes_first(vm) {
            (readiness(vm, csrf))
        }
    }
}

/// What sort of field the developer app keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FieldKind {
    /// The client id: not a secret, so it is shown.
    Id,
    /// A secret: written blind, said only to be *set* or *not set*, with a Clear.
    Secret,
    /// A secret on the unofficial path, the one the official API does not
    /// offer; its label carries the mark.
    Session,
}

impl FieldKind {
    /// Whether the input never shows a stored value.
    const fn blind(self) -> bool {
        !matches!(self, Self::Id)
    }

    /// Whether the label says the field is the unofficial path.
    const fn unofficial(self) -> bool {
        matches!(self, Self::Session)
    }
}

/// One of the three fields the page keeps. A secret is written blind: the
/// input never shows a stored value, and the page says only *set* or *not
/// set*, with a Clear. A value the configuration provides is a fact, not a
/// control.
#[must_use]
fn app_field(
    label: &str,
    id: &str,
    field: &str,
    shown: Option<&str>,
    locked: bool,
    is_set: bool,
    kind: FieldKind,
) -> Markup {
    let setting_word = if is_set || shown.is_some() {
        "set"
    } else {
        "not set"
    };
    html! {
        @if locked {
            div.syn-field.syn-field--locked {
                (field_label(label, kind.unofficial()))
                span.syn-field__control {
                    @if let Some(value) = shown {
                        span.syn-fact-value { (value) }
                    } @else {
                        span.syn-fact-value { (setting_word) }
                    }
                }
                span.syn-field__actions {}
            }
            p.syn-hint { "Set in the configuration — change it there." }
        } @else {
            form.syn-field method="post" action=""
                data-syn-field=(field)
                aria-label=(format!("Set the {label}"))
            {
                (field_label(label, kind.unofficial()))
                span.syn-field__control {
                    @if kind.blind() {
                        // A secret is written blind and never shown back.
                        input.input id=(id) type="password" name="value"
                            autocomplete="new-password" placeholder=(format!("Type a new {label}"))
                            aria-label=(format!("The new {label}"));
                    } @else {
                        // The client id is not a secret: it is shown.
                        input.input id=(id) type="text" name="value" value=[shown]
                            autocomplete="off" placeholder=(format!("Type the {label}"))
                            aria-label=(format!("The {label}"));
                    }
                }
                span.syn-field__actions {
                    button.btn.btn--secondary.btn--sm type="submit" data-syn-save {
                        "Save"
                    }
                    @if kind.blind() {
                        button.btn.btn--quiet.btn--sm type="button" data-syn-clear
                            disabled=[(!is_set).then_some("disabled")]
                            aria-label=(format!("Clear the {label}"))
                        {
                            "Clear"
                        }
                    }
                }
            }
            p.syn-hint data-syn-field-hint=(field) {
                (format!("The {label} is {setting_word}."))
            }
        }
    }
}

/// Whether the page's one thing to do is to connect an account: the app is
/// ready and none is connected yet.
fn connect_comes_first(vm: &SyncVm) -> bool {
    vm.app.ready && vm.accounts.is_empty()
}

/// That one thing to do, said before the form it belongs to: on a phone the
/// form runs past the first screen.
#[must_use]
fn connect_lead(vm: &SyncVm, csrf: &str) -> Markup {
    html! {
        div.syn-lead {
            span.syn-lead__text { "The developer app is set up." }
            (readiness(vm, csrf))
        }
    }
}

/// A field's label, with the mark of the unofficial path beside it.
fn field_label(label: &str, unofficial: bool) -> Markup {
    html! {
        span.syn-field__label {
            (label)
            @if unofficial {
                span.syn-field__tag { "unofficial" }
            }
        }
    }
}

/// Whether a browser can be sent off now, and the way to send it.
#[must_use]
fn readiness(vm: &SyncVm, csrf: &str) -> Markup {
    let missing = vm.app.missing_words();
    if missing.is_empty() {
        html! {
            form.syn-connect method="post" action=(vm.endpoints.connect) {
                input type="hidden" name="csrf_token" value=(csrf);
                button.btn.btn--primary type="submit" data-syn-connect { "Connect atsu.moe" }
            }
        }
    } else {
        let body = missing.join(" ");
        html! {
            (Notice::new(NoticeTone::Degraded, &body).role("status"))
        }
    }
}

/// The accounts: one row each, status and mode as facts, the last error in
/// full, and the two actions. Disconnect destroys the stored token, so it
/// asks first and offers no undo.
#[must_use]
fn accounts_section(vm: &SyncVm) -> Markup {
    html! {
        h2.grp-h { "Accounts" }
        @if vm.accounts.is_empty() {
            p.syn-none role="status" { "No account is connected." }
        } @else {
            div.syn-accounts {
                @for account in &vm.accounts {
                    article.syn-account data-syn-account=(account.id) {
                        div.syn-account__col {
                            div.syn-account__title { (account.label) }
                            p.fact {
                                span.dotted__item {
                                    span { (account.mode) }
                                    span.fact__sep aria-hidden="true" { "·" }
                                }
                                span.dotted__item data-syn-account-status {
                                    span { (status_word(&account.status)) }
                                    span.fact__sep aria-hidden="true" { "·" }
                                }
                                span.dotted__item {
                                    span { (format!("{} works linked", account.links)) }
                                    @if let Some(synced) = &account.last_sync {
                                        span.fact__sep aria-hidden="true" { "·" }
                                        span { (format!("synced {synced}")) }
                                    }
                                }
                            }
                            @if let Some(error) = &account.last_error {
                                div.notice.notice--failure role="alert" {
                                    span.notice__sq aria-hidden="true" {}
                                    span.notice__body { (error) }
                                }
                            }
                        }
                        div.syn-account__actions {
                            button.btn.btn--secondary.btn--sm type="button"
                                data-syn-sync=(account.id)
                            {
                                "Sync now"
                            }
                            button.btn.btn--danger.btn--sm type="button"
                                data-dialog-open=(format!("syn-disconnect-{}", account.id))
                            {
                                "Disconnect"
                            }
                        }
                        (disconnect_dialog(account))
                    }
                }
            }
        }
    }
}

/// The destructive confirmation: what disconnecting does, in the page's own
/// words. There is no undo — the token is gone.
#[must_use]
fn disconnect_dialog(account: &AtsuAccountVm) -> Markup {
    html! {
        (crate::components::Dialog::new(
            &format!("syn-disconnect-{}", account.id),
            "Disconnect atsu.moe?",
            html! {
                p {
                    (format!(
                        "{} will be forgotten on this server; nothing changes there. Its \
                         stored token is destroyed and cannot be brought back.",
                        account.label
                    ))
                }
            },
        )
        .footer(html! {
            button.btn.btn--secondary value="cancel" data-dialog-close { "Cancel" }
            button.btn.btn--danger type="button" value="confirm"
                data-syn-disconnect=(account.id) data-dialog-close
            {
                "Disconnect"
            }
        }))
    }
}

/// The deployment's own settings, as facts with where they are set. Each
/// item carries the separator that follows it, so the line breaks only
/// between facts.
#[must_use]
fn facts_section(facts: &SyncFacts) -> Markup {
    html! {
        h2.grp-h { "Set in the configuration" }
        p.fact.syn-fact {
            span.dotted__item {
                span { "Direction — " (direction_word(&facts.direction)) }
                span.fact__sep aria-hidden="true" { "·" }
            }
            span.dotted__item {
                span {
                    "Write-back — "
                    @if facts.write_back { "on" } @else { "off" }
                }
                span.fact__sep aria-hidden="true" { "·" }
            }
            span.dotted__item {
                span { (format!("Interval — {}", facts.interval)) }
                span.fact__sep aria-hidden="true" { "·" }
            }
            span.dotted__item.syn-fact__where { span { "set in the configuration" } }
        }
    }
}

// ------------------------------------------------------------ demo data ---

/// The states the preview (and the tests) tour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncDemoState {
    /// Nothing is configured: the page says exactly what is missing.
    NotConfigured,
    /// The app is set, an account is connected and has synced.
    Ready,
    /// A connected account whose last sync failed.
    FailedSync,
    /// Everything the configuration provides: the page shows facts.
    Locked,
}

fn demo_endpoints(preview: bool) -> SyncEndpoints {
    if preview {
        SyncEndpoints {
            settings: "/api/demo/sync/settings".to_owned(),
            connect: "/api/demo/sync/connect".to_owned(),
            base: "/api/demo/sync".to_owned(),
        }
    } else {
        SyncEndpoints {
            settings: "/sync/atsu/settings".to_owned(),
            connect: "/sync/atsu/connect".to_owned(),
            base: "/sync/atsu".to_owned(),
        }
    }
}

fn demo_facts() -> SyncFacts {
    SyncFacts {
        direction: "both".to_owned(),
        write_back: true,
        interval: interval_label(Duration::from_mins(30)),
    }
}

fn demo_account(id: i64, status: &str, last_error: Option<&str>) -> AtsuAccountVm {
    AtsuAccountVm {
        id,
        label: "atsu.moe".to_owned(),
        mode: if id == 2 { "rich" } else { "official" }.to_owned(),
        status: status.to_owned(),
        last_sync: match status {
            "pending" => None,
            _ => Some("2 h ago".to_owned()),
        },
        last_error: last_error.map(ToOwned::to_owned),
        links: if status == "pending" { 0 } else { 312 },
    }
}

/// A demonstration view-model for one of the page's states. Labelled as
/// demonstration data by the preview that renders it.
#[must_use]
pub fn demonstration_sync(state: SyncDemoState) -> SyncVm {
    let mut vm = SyncVm {
        app: AtsuAppVm {
            client_id: None,
            client_secret_set: false,
            session_cookie_set: false,
            redirect_uri: Some("https://wfp.example.org/sync/atsu/callback".to_owned()),
            ready: false,
            locked: LockedVm::default(),
        },
        accounts: Vec::new(),
        facts: demo_facts(),
        outcome: None,
        endpoints: demo_endpoints(true),
    };
    match state {
        SyncDemoState::NotConfigured => {
            vm.app.redirect_uri = None;
        }
        SyncDemoState::Ready => {
            vm.app.client_id = Some("wfp-dev-app".to_owned());
            vm.app.client_secret_set = true;
            vm.app.ready = true;
            vm.accounts = vec![
                demo_account(1, "connected", None),
                demo_account(2, "pending", None),
            ];
        }
        SyncDemoState::FailedSync => {
            vm.app.client_id = Some("wfp-dev-app".to_owned());
            vm.app.ready = true;
            vm.accounts = vec![demo_account(
                1,
                "error",
                Some(
                    "atsu.moe answered 502 for /api/library.pull: the site was down for \
                     maintenance for 11 minutes; the next scheduled sync retries.",
                ),
            )];
        }
        SyncDemoState::Locked => {
            vm.app.client_id = Some("wfp-dev-app".to_owned());
            vm.app.client_secret_set = true;
            vm.app.session_cookie_set = true;
            vm.app.ready = true;
            vm.app.locked = LockedVm {
                client_id: true,
                client_secret: true,
                session_cookie: true,
            };
            vm.accounts = vec![demo_account(2, "connected", None)];
        }
    }
    vm
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn missing_words_say_exactly_what_is_missing() {
        let mut app = AtsuAppVm {
            redirect_uri: Some("https://wfp.example.org/sync/atsu/callback".into()),
            ..AtsuAppVm::default()
        };
        let missing = app.missing_words();
        assert_eq!(missing.len(), 1);
        assert!(missing[0].contains("client id is missing"), "{missing:?}");
        assert!(!missing[0].contains("public_url"), "{missing:?}");

        app.client_id = Some("app".into());
        assert!(app.missing_words().is_empty());

        app.client_id = None;
        app.redirect_uri = None;
        let missing = app.missing_words();
        assert_eq!(missing.len(), 2);
        assert!(
            missing[1].contains("public_url") && missing[1].contains("operator"),
            "{missing:?}"
        );
    }

    #[test]
    fn wording_helpers_speak_print() {
        assert_eq!(status_word("pending"), "pending — its first sync is queued");
        assert_eq!(status_word("connected"), "connected");
        assert_eq!(status_word("weird"), "weird");
        assert_eq!(interval_label(Duration::from_mins(30)), "every 30 minutes");
        assert_eq!(interval_label(Duration::from_hours(6)), "every 6 hours");
        assert_eq!(interval_label(Duration::from_hours(24)), "every day");
        assert_eq!(interval_label(Duration::from_secs(45)), "every 45 seconds");
        assert_eq!(direction_word("pull"), "pull — atsu.moe to this server");
        assert_eq!(direction_word("both"), "both ways — last write wins");
    }

    #[test]
    fn the_not_configured_page_says_what_is_missing_and_offers_no_connect() {
        let vm = demonstration_sync(SyncDemoState::NotConfigured);
        let html = sync_layout(ThemePref::Auto, "tok", &vm, true).into_string();
        assert!(html.contains("No developer app yet"), "{html}");
        assert!(html.contains("public_url"), "{html}");
        assert!(!html.contains("Connect atsu.moe"), "{html}");
        assert!(html.contains("Demonstration data"), "{html}");
    }

    #[test]
    fn a_ready_page_shows_the_redirect_the_app_and_connect() {
        let vm = demonstration_sync(SyncDemoState::Ready);
        let html = sync_layout(ThemePref::Auto, "tok", &vm, false).into_string();
        // With accounts connected, the way to connect another stays with the form.
        let connect = html.find("Connect atsu.moe").unwrap_or_default();
        assert!(
            connect > html.find("Developer app</h2>").unwrap_or_default(),
            "{html}"
        );
        // With none connected yet, the one thing to do comes before the
        // form, and the form does not repeat it.
        let mut fresh = demonstration_sync(SyncDemoState::Ready);
        fresh.accounts.clear();
        let html = sync_layout(ThemePref::Auto, "tok", &fresh, false).into_string();
        let connect = html.find("Connect atsu.moe").unwrap_or_default();
        assert!(
            connect < html.find("Developer app</h2>").unwrap_or_default(),
            "{html}"
        );
        assert_eq!(html.matches("Connect atsu.moe").count(), 1, "{html}");
        assert!(
            html.contains("value=\"https://wfp.example.org/sync/atsu/callback\""),
            "{html}"
        );
        assert!(
            html.contains("Register the developer app at atsu.moe"),
            "{html}"
        );
        // The client id is shown; a secret never is.
        assert!(html.contains("value=\"wfp-dev-app\""), "{html}");
        assert!(!html.contains("type=\"password\" value="), "{html}");
        assert!(html.contains("Type a new client secret"), "{html}");
    }

    #[test]
    fn locked_fields_are_facts_without_controls() {
        let vm = demonstration_sync(SyncDemoState::Locked);
        let html = sync_layout(ThemePref::Auto, "", &vm, false).into_string();
        assert_eq!(
            html.matches("Set in the configuration — change it there.")
                .count(),
            3,
            "every locked field says so once: {html}"
        );
        // No save control for a locked field: the only Save buttons belong
        // to fields this page keeps, and the locked page has none of those.
        assert!(!html.contains("data-syn-save"), "{html}");
        // The facts section still stands.
        assert!(html.contains("Interval — every 30 minutes"), "{html}");
    }

    #[test]
    fn accounts_show_status_links_and_the_full_error() {
        let vm = demonstration_sync(SyncDemoState::FailedSync);
        let html = sync_layout(ThemePref::Auto, "", &vm, false).into_string();
        assert!(html.contains("error"), "{html}");
        assert!(html.contains("312 works linked"), "{html}");
        assert!(html.contains("synced 2 h ago"), "{html}");
        assert!(
            html.contains("the site was down for maintenance for 11 minutes"),
            "the last error is in full: {html}"
        );
        assert!(html.contains("Sync now"), "{html}");
        assert!(html.contains("Disconnect"), "{html}");
        assert!(
            html.contains("will be forgotten on this server; nothing changes there"),
            "{html}"
        );
    }

    #[test]
    fn an_account_is_never_shown_its_secret() {
        // The view-model itself cannot carry one: there is no field for it.
        let vm = demonstration_sync(SyncDemoState::Ready);
        let json = vm.island_json(false);
        assert!(!json.contains("secret\""), "{json}");
        assert!(!json.to_lowercase().contains("token"), "{json}");
    }

    #[test]
    fn outcome_banners_say_which_way_the_round_trip_went() {
        let mut vm = demonstration_sync(SyncDemoState::Ready);
        vm.outcome = Some(SyncOutcome::Connected);
        let html = sync_layout(ThemePref::Auto, "", &vm, false).into_string();
        assert!(html.contains("atsu.moe is connected"), "{html}");
        assert!(
            html.contains("Its first sync runs when the worker gets to it"),
            "pending is honest: {html}"
        );

        vm.outcome = Some(SyncOutcome::Refused);
        let html = sync_layout(ThemePref::Auto, "", &vm, false).into_string();
        assert!(html.contains("was not connected"), "{html}");
        assert!(html.contains("Start again from Connect"), "{html}");
    }

    #[test]
    fn the_page_is_csp_clean_and_carries_the_island() {
        let mut vm = demonstration_sync(SyncDemoState::Ready);
        vm.endpoints = SyncEndpoints {
            settings: "/sync/atsu/settings".to_owned(),
            connect: "/sync/atsu/connect".to_owned(),
            base: "/sync/atsu".to_owned(),
        };
        let html = sync_layout(ThemePref::Auto, "tok", &vm, false).into_string();
        assert!(!html.contains("style=\""), "no inline styles: {html}");
        for tag in html.split("<script").skip(1) {
            let attrs = tag.split('>').next().unwrap_or("");
            let is_json = attrs.contains("type=\"application/json\"");
            let is_external = attrs.contains("src=\"");
            assert!(
                is_json || is_external,
                "script tag must be a JSON slot or external: <script{attrs}"
            );
        }
        assert!(html.contains(r#"data-island="sync""#), "{html}");
        assert!(html.contains(r#"data-island-target="sync""#), "{html}");
        assert!(html.contains("/sync/atsu/settings"), "{html}");
    }

    #[test]
    fn the_island_payload_declares_what_the_island_reads() {
        let mut vm = demonstration_sync(SyncDemoState::Ready);
        vm.outcome = Some(SyncOutcome::Refused);
        let payload: serde_json::Value =
            serde_json::from_str(&vm.island_json(false)).expect("payload is JSON");
        for key in ["app", "accounts", "facts", "outcome", "endpoints"] {
            assert!(payload.get(key).is_some(), "missing {key}: {payload}");
        }
        for key in [
            "clientId",
            "clientSecretSet",
            "sessionCookieSet",
            "redirectUri",
            "ready",
            "missing",
            "locked",
        ] {
            assert!(payload["app"].get(key).is_some(), "app missing {key}");
        }
        let account = &payload["accounts"][0];
        for key in [
            "id",
            "label",
            "mode",
            "status",
            "lastSync",
            "lastError",
            "links",
        ] {
            assert!(account.get(key).is_some(), "account missing {key}");
        }
        for key in ["settings", "connect", "base"] {
            assert!(
                payload["endpoints"].get(key).is_some(),
                "endpoints missing {key}"
            );
        }
    }

    #[test]
    fn connected_accounts_counts_what_a_change_of_app_would_forget() {
        let vm = demonstration_sync(SyncDemoState::Ready);
        assert_eq!(vm.app.connected_accounts(&vm.accounts), 1);
        let pending = demonstration_sync(SyncDemoState::NotConfigured);
        assert_eq!(pending.app.connected_accounts(&pending.accounts), 0);
    }
}
