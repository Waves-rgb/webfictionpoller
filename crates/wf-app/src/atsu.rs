//! atsu.moe account sync as the running app provides it: the job the queue
//! runs, the OAuth round trip the browser is sent on, and the cadence both
//! keep.
//!
//! The official path is one OAuth account per deployment: its tokens are
//! sealed with a key derived from the vault's (`atsu tokens`), so losing
//! `secret.key` loses them too, like every other sealed secret. A round trip
//! is bound to the session that started it and lives ten minutes; the state
//! parameter never leaves this process.
//!
//! The developer app (its client id and, for a confidential client, its
//! secret) and the rich path's session cookie are configured in one of two
//! places. The deployment's configuration (`atsu.client_id`,
//! `WFP_ATSU_CLIENT_SECRET`, `WFP_ATSU_SESSION_COOKIE`, or a `_FILE` form)
//! provides them at startup, and the sync page then shows them as fixed.
//! Otherwise the sync page keeps them as settings, the secret and the cookie
//! sealed by the vault, and a change takes effect at once.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::Url;
use wf_atsu::churn::ChurnWatch;
use wf_atsu::oauth::{
    AuthorizationStart, OAuthCallback, complete_authorization, start_authorization,
};
use wf_atsu::{AtsuConfig, PROVIDER, SyncDirection, start_churn_watch};
use wf_core::ids::JobId;
use wf_core::time::Timestamp;
use wf_core::{Error, Result};
use wf_store::{NewJob, NewSyncAccount, Store, SyncAccount};
use wf_sync::{JobContext, JobHandler, Sync, parse_payload, payload_to_value};

use crate::config::{Config, Lookup};
use crate::secrets::Vault;

/// The job kind of one account's sync round.
pub const SYNC_ACCOUNT: &str = "sync_account";

/// The environment variable holding the developer app's client secret, when
/// it has one (a public client needs none).
pub const CLIENT_SECRET: &str = "WFP_ATSU_CLIENT_SECRET";

/// The environment variable holding the rich path's browser session cookie.
pub const SESSION_COOKIE: &str = "WFP_ATSU_SESSION_COOKIE";

/// How long the browser has to come back from atsu.moe.
const PENDING_TTL: Duration = Duration::from_secs(600);

/// The queue slot of an account sync: behind what the owner is waiting for.
const PRIORITY: i64 = 150;

/// The longest client id, secret or cookie kept: far past anything atsu.moe
/// issues.
const LIMIT: usize = 8 * 1024;

/// Payload of a [`SYNC_ACCOUNT`] job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncAccountJob {
    /// The account to synchronise.
    pub account_id: i64,
}

/// A secret read by name: the environment variable `name`, or the file the
/// variable `NAME_FILE` names (a container secret). Blank means unset.
///
/// # Errors
/// When the named file cannot be read.
pub fn read_secret(get: Lookup<'_>, name: &str) -> Result<Option<SecretString>> {
    if let Some(value) = get(name) {
        return Ok(Some(SecretString::from(value)));
    }
    match get(&format!("{name}_FILE")) {
        Some(path) => {
            let value = std::fs::read_to_string(&path)
                .map_err(|err| Error::Io(format!("{name}_FILE: {path}: {err}")))?;
            Ok(Some(SecretString::from(value.trim().to_owned())))
        }
        None => Ok(None),
    }
}

/// One of the three values the sync page can keep.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    /// The developer app's client id.
    ClientId,
    /// The developer app's client secret; a public client has none.
    ClientSecret,
    /// The unofficial path's browser session cookie.
    SessionCookie,
}

impl Field {
    /// Every field, in the order the page shows them.
    pub const ALL: [Field; 3] = [Self::ClientId, Self::ClientSecret, Self::SessionCookie];

    /// The field a form names.
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|field| field.name() == name)
    }

    /// The field's name in a form.
    pub const fn name(self) -> &'static str {
        match self {
            Self::ClientId => "client_id",
            Self::ClientSecret => "client_secret",
            Self::SessionCookie => "session_cookie",
        }
    }

    /// How an error names it.
    pub const fn label(self) -> &'static str {
        match self {
            Self::ClientId => "the client id",
            Self::ClientSecret => "the client secret",
            Self::SessionCookie => "the session cookie",
        }
    }

    /// The setting the page keeps it in.
    const fn setting(self) -> &'static str {
        match self {
            Self::ClientId => SETTING_CLIENT_ID,
            Self::ClientSecret => SETTING_CLIENT_SECRET,
            Self::SessionCookie => SETTING_SESSION_COOKIE,
        }
    }

    /// Whether it is stored sealed.
    const fn is_sealed(self) -> bool {
        !matches!(self, Self::ClientId)
    }

    /// Whether it identifies the developer app, so that changing it makes
    /// the accounts connected with the old one useless.
    const fn is_the_app(self) -> bool {
        !matches!(self, Self::SessionCookie)
    }
}

/// The setting the page keeps the developer app's client id in.
pub const SETTING_CLIENT_ID: &str = "atsu.client_id";

/// The setting the page keeps the sealed client secret in.
pub const SETTING_CLIENT_SECRET: &str = "atsu.client_secret";

/// The setting the page keeps the sealed session cookie in.
pub const SETTING_SESSION_COOKIE: &str = "atsu.session_cookie";

/// What the deployment's configuration provides, and the sync page shows as
/// fixed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Locked {
    /// The client id comes from the configuration.
    pub client_id: bool,
    /// The client secret comes from the environment.
    pub client_secret: bool,
    /// The session cookie comes from the environment.
    pub session_cookie: bool,
}

/// What the sync page shows of the configuration: never a secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AtsuView {
    /// The developer app's client id, when one is configured.
    pub client_id: Option<String>,
    /// Whether a client secret is set.
    pub client_secret: bool,
    /// Whether the unofficial path's session cookie is set.
    pub session_cookie: bool,
    /// Where atsu.moe sends the browser back to, which is what the developer
    /// app is registered with. `None` until the deployment has a public URL.
    pub redirect_uri: Option<String>,
    /// Whether a browser can be sent to atsu.moe now.
    pub ready: bool,
    /// Which way changes flow.
    pub direction: SyncDirection,
    /// Whether the unofficial path writes progress back to atsu.moe.
    pub write_back: bool,
    /// What the page must leave alone.
    pub locked: Locked,
}

/// An authorization the browser was sent on and has not come back from.
struct Pending {
    start: AuthorizationStart,
    /// The session that asked: a round trip completes only for the browser
    /// that started it.
    session: String,
    account_id: i64,
    expires: Instant,
}

/// What the configuration provides at startup.
struct Given {
    client_id: Option<String>,
    client_secret: Option<SecretString>,
    session_cookie: Option<SecretString>,
}

/// What the sync page kept, opened.
struct Kept {
    client_id: Option<String>,
    client_secret: Option<SecretString>,
    session_cookie: Option<SecretString>,
}

impl Kept {
    /// Reads the three settings; a sealed value that does not open counts as
    /// unset, and is logged: it means the key file was replaced.
    async fn load(store: &Store, vault: &Vault) -> Result<Self> {
        Ok(Self {
            client_id: store
                .settings()
                .get(SETTING_CLIENT_ID)
                .await?
                .and_then(|value| clean(&value)),
            client_secret: opened(store, vault, SETTING_CLIENT_SECRET).await?,
            session_cookie: opened(store, vault, SETTING_SESSION_COOKIE).await?,
        })
    }

    /// Whether the field already holds exactly this.
    fn holds(&self, field: Field, value: Option<&str>) -> bool {
        let current = match field {
            Field::ClientId => self.client_id.as_deref(),
            Field::ClientSecret => self.client_secret.as_ref().map(SecretString::expose_secret),
            Field::SessionCookie => self
                .session_cookie
                .as_ref()
                .map(SecretString::expose_secret),
        };
        current == value
    }
}

/// The sealed value kept under `setting`, opened.
async fn opened(store: &Store, vault: &Vault, setting: &str) -> Result<Option<SecretString>> {
    let Some(sealed) = store.settings().get(setting).await? else {
        return Ok(None);
    };
    if sealed.trim().is_empty() {
        return Ok(None);
    }
    match vault.unseal(&sealed) {
        Ok(value) => Ok(Some(value)),
        Err(err) => {
            tracing::error!(setting, error = %err, "a sealed setting does not open: was the key file replaced?");
            Ok(None)
        }
    }
}

/// The value trimmed, or `None` when nothing was given.
fn clean(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// What is kept for a field: trimmed, bounded and on one line.
fn kept(field: Field, raw: &str) -> Result<Option<String>> {
    let Some(value) = clean(raw) else {
        return Ok(None);
    };
    if value.len() > LIMIT {
        return Err(Error::invalid(format!(
            "{} is longer than {LIMIT} bytes",
            field.label()
        )));
    }
    if value.chars().any(char::is_control) {
        return Err(Error::invalid(format!(
            "{} must be a single line",
            field.label()
        )));
    }
    Ok(Some(value))
}

/// atsu.moe sync for this deployment.
pub struct Atsu {
    store: Store,
    vault: Vault,
    /// The developer app, once one is configured and has a way back.
    app: RwLock<Option<AtsuConfig>>,
    /// The rich path's session cookie, when one is configured.
    session_cookie: RwLock<Option<SecretString>>,
    given: Given,
    /// The way back from atsu.moe; `None` until the deployment has a public
    /// URL.
    redirect_uri: Option<String>,
    direction: SyncDirection,
    write_back: bool,
    /// How often connected accounts are synchronised.
    pub interval: Duration,
    pending: Mutex<HashMap<String, Pending>>,
}

impl std::fmt::Debug for Atsu {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Atsu")
            .field("configured", &self.is_configured())
            .field("interval", &self.interval)
            .field("waiting", &self.lock().len())
            .finish_non_exhaustive()
    }
}

/// The account the official path uses: the first official one, created
/// `pending` when there is none yet.
async fn official_account(store: &Store, now: Timestamp) -> Result<i64> {
    let accounts = store.sync().accounts().await?;
    if let Some(account) = accounts
        .iter()
        .find(|account| account.provider == PROVIDER && !is_rich(account))
    {
        return Ok(account.id);
    }
    store
        .sync()
        .account_create(
            &NewSyncAccount {
                provider: PROVIDER.to_owned(),
                mode: "official".to_owned(),
                label: "atsu.moe".to_owned(),
                secret: String::new(),
                status: "pending".to_owned(),
                options: Value::Null,
            },
            now,
        )
        .await
}

fn is_rich(account: &SyncAccount) -> bool {
    account.mode.trim().eq_ignore_ascii_case("rich")
}

impl Atsu {
    /// From the configuration, the store the page keeps settings in, the
    /// vault that opens them and the secrets `get` names.
    ///
    /// There is always an [`Atsu`]: account sync is off until a developer
    /// app is configured, which the sync page can do while the app runs.
    ///
    /// # Errors
    /// When the configuration names a client id but the round trip has no
    /// way back, a named secret file cannot be read, or the direction is not
    /// one of `pull`, `push`, `both`.
    pub async fn open(
        config: &Config,
        store: &Store,
        vault: &Vault,
        get: Lookup<'_>,
    ) -> Result<Self> {
        let redirect_uri = config.atsu_redirect_uri()?;
        let given = Given {
            client_id: config.atsu.client_id.as_deref().and_then(clean),
            client_secret: read_secret(get, CLIENT_SECRET)?,
            session_cookie: read_secret(get, SESSION_COOKIE)?,
        };
        if given.client_id.is_some() && redirect_uri.is_none() {
            return Err(Error::invalid(
                "atsu sync needs server.public_url or atsu.redirect_uri: the OAuth round trip has \
                 to know its way back",
            ));
        }
        let direction = match config.atsu.direction.as_str() {
            "pull" => SyncDirection::Pull,
            "push" => SyncDirection::Push,
            _ => SyncDirection::Both,
        };
        let atsu = Self {
            store: store.clone(),
            vault: vault.clone(),
            app: RwLock::new(None),
            session_cookie: RwLock::new(None),
            given,
            redirect_uri,
            direction,
            write_back: config.atsu.write_back,
            interval: Duration::from_secs(config.atsu.sync_interval_secs),
            pending: Mutex::new(HashMap::new()),
        };
        atsu.reload().await?;
        Ok(atsu)
    }

    /// Brings the app and the cookie in line with what is configured now:
    /// what the configuration gives, else what the page kept.
    async fn reload(&self) -> Result<()> {
        let kept = Kept::load(&self.store, &self.vault).await?;
        let client_id = self.given.client_id.clone().or(kept.client_id);
        let client_secret = self.given.client_secret.clone().or(kept.client_secret);
        let session_cookie = self.given.session_cookie.clone().or(kept.session_cookie);
        let app = match (client_id, self.redirect_uri.as_deref()) {
            (Some(client_id), Some(redirect_uri)) => {
                let mut config = AtsuConfig::new(
                    client_id,
                    redirect_uri.to_owned(),
                    self.vault.derive("atsu tokens")?,
                )?
                .with_direction(self.direction)
                .with_write_back(self.write_back);
                if let Some(client_secret) = client_secret {
                    config = config.with_client_secret(client_secret);
                }
                Some(config)
            }
            (Some(_), None) => {
                tracing::warn!(
                    "atsu.moe sync has a developer app but no way back: set server.public_url or \
                     atsu.redirect_uri"
                );
                None
            }
            (None, _) => None,
        };
        *self.app.write().unwrap_or_else(PoisonError::into_inner) = app;
        *self
            .session_cookie
            .write()
            .unwrap_or_else(PoisonError::into_inner) = session_cookie;
        Ok(())
    }

    /// What the configuration gives, field by field.
    const fn locked(&self) -> Locked {
        Locked {
            client_id: self.given.client_id.is_some(),
            client_secret: self.given.client_secret.is_some(),
            session_cookie: self.given.session_cookie.is_some(),
        }
    }

    fn app(&self) -> Option<AtsuConfig> {
        self.app
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn cookie(&self) -> Option<SecretString> {
        self.session_cookie
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Whether a browser can be sent to atsu.moe now.
    pub fn is_configured(&self) -> bool {
        self.app().is_some()
    }

    /// The redirect URI the developer app has to be registered with.
    #[must_use]
    pub fn redirect_uri(&self) -> Option<&str> {
        self.redirect_uri.as_deref()
    }

    /// What the sync page shows.
    ///
    /// # Errors
    /// When the settings cannot be read.
    pub async fn view(&self) -> Result<AtsuView> {
        let kept = Kept::load(&self.store, &self.vault).await?;
        let client_id = self.given.client_id.clone().or(kept.client_id);
        let app = self.app();
        Ok(AtsuView {
            client_id,
            client_secret: self.given.client_secret.is_some() || kept.client_secret.is_some(),
            session_cookie: self.cookie().is_some(),
            redirect_uri: self.redirect_uri.clone(),
            ready: app.is_some(),
            direction: self.direction,
            write_back: self.write_back,
            locked: self.locked(),
        })
    }

    /// Keeps one of the values the sync page owns, and applies it at once.
    /// An empty value clears the field.
    ///
    /// Changing the developer app forgets the accounts connected with the
    /// previous one: their tokens were issued to it. Answers how many.
    ///
    /// # Errors
    /// When the field is one the configuration provides, the value is not
    /// acceptable, or the store or the vault fails.
    pub async fn set(&self, field: Field, raw: &str) -> Result<usize> {
        if match field {
            Field::ClientId => self.given.client_id.is_some(),
            Field::ClientSecret => self.given.client_secret.is_some(),
            Field::SessionCookie => self.given.session_cookie.is_some(),
        } {
            return Err(Error::invalid(format!(
                "{} is set in this deployment's configuration; change it there",
                field.label()
            )));
        }
        let value = kept(field, raw)?;
        let before = Kept::load(&self.store, &self.vault).await?;
        if before.holds(field, value.as_deref()) {
            return Ok(0);
        }
        if let Some(value) = &value {
            let row = if field.is_sealed() {
                self.vault.seal(value)?
            } else {
                value.clone()
            };
            self.store.settings().set(field.setting(), &row).await?;
        } else {
            self.store.settings().delete(field.setting()).await?;
        }
        let forgotten = if field.is_the_app() {
            self.forget_accounts().await?
        } else {
            0
        };
        self.lock().clear();
        self.reload().await?;
        Ok(forgotten)
    }

    /// Removes every atsu.moe account and its links. Answers how many.
    ///
    /// # Errors
    /// When the store fails.
    pub async fn forget_accounts(&self) -> Result<usize> {
        let accounts = self.store.sync().accounts().await?;
        let mut forgotten = 0;
        for account in accounts
            .iter()
            .filter(|account| account.provider == PROVIDER)
        {
            if self.store.sync().account_delete(account.id).await? {
                forgotten += 1;
            }
        }
        Ok(forgotten)
    }

    /// Removes one account and its links, and any authorization started for
    /// it. Answers whether there was one.
    ///
    /// # Errors
    /// When the store fails.
    pub async fn disconnect(&self, account_id: i64) -> Result<bool> {
        self.lock()
            .retain(|_, waiting| waiting.account_id != account_id);
        self.store.sync().account_delete(account_id).await
    }

    /// The developer app, when one is configured.
    fn app_config(&self) -> Result<AtsuConfig> {
        self.app().ok_or_else(|| {
            Error::invalid(
                "atsu.moe sync has no developer app configured: set one on the sync page",
            )
        })
    }

    /// The configuration as one account needs it: the rich path adds its
    /// session cookie.
    fn config_for(&self, account: &SyncAccount) -> Result<AtsuConfig> {
        let config = self.app_config()?;
        if !is_rich(account) {
            return Ok(config);
        }
        let cookie = self.cookie().ok_or_else(|| {
            Error::invalid(format!(
                "account {} is in rich mode and no session cookie is configured",
                account.id
            ))
        })?;
        Ok(config.with_session_cookie(cookie))
    }

    /// Sends the browser on the OAuth round trip: where to go, on behalf of
    /// `session` (the session's token hash, which never leaves the server).
    ///
    /// # Errors
    /// When no developer app is configured or has no way back, or the store
    /// fails.
    pub async fn begin(&self, store: &Store, session: &str, now: Timestamp) -> Result<Url> {
        let config = self.app_config()?;
        let account_id = official_account(store, now).await?;
        let start = start_authorization(&config)?;
        let url = start.url.clone();
        let state = start.state.clone();
        let mut pending = self.lock();
        let now = Instant::now();
        pending.retain(|_, waiting| waiting.expires > now);
        pending.insert(
            state,
            Pending {
                start,
                session: session.to_owned(),
                account_id,
                expires: now + PENDING_TTL,
            },
        );
        Ok(url)
    }

    /// Completes the round trip that `query` (the callback's query string)
    /// came back with, for the session that started it. Answers the account.
    ///
    /// # Errors
    /// When no developer app is configured, the query is not an OAuth
    /// callback, no authorization is waiting for this browser, or atsu.moe
    /// refused it.
    pub async fn finish(&self, store: &Store, session: &str, query: &str) -> Result<i64> {
        let config = self.app_config()?;
        let callback = OAuthCallback::parse(query)?;
        let state = callback.state.clone().unwrap_or_default();
        let waiting = self.lock().remove(&state);
        let Some(waiting) = waiting else {
            return Err(Error::invalid(
                "no authorization is waiting for this browser: it expired, or it was started in \
                 another session. Start again.",
            ));
        };
        if waiting.expires < Instant::now() {
            return Err(Error::invalid(
                "the authorization expired before atsu.moe answered. Start again.",
            ));
        }
        if waiting.session != session {
            return Err(Error::Unauthenticated(
                "this authorization was started in another session. Start again from this one."
                    .to_owned(),
            ));
        }
        complete_authorization(
            store,
            &config,
            waiting.account_id,
            &waiting.start,
            &callback,
        )
        .await?;
        Ok(waiting.account_id)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Pending>> {
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Queues a sync round for `account_id`.
    ///
    /// # Errors
    /// When the queue cannot be written.
    pub async fn queue(&self, sync: &Sync, account_id: i64) -> Result<JobId> {
        sync.enqueue_job(NewJob {
            kind: SYNC_ACCOUNT.to_owned(),
            dedupe_key: Some(format!("sync_account:{account_id}")),
            payload: payload_to_value(&SyncAccountJob { account_id })?,
            run_at: Timestamp::now(),
            priority: PRIORITY,
            max_attempts: 3,
        })
        .await
    }

    /// Queues a sync for every connected account not synchronised within
    /// the interval. Answers how many were queued; nothing while no
    /// developer app is configured.
    ///
    /// # Errors
    /// When the store or the queue fails.
    pub async fn schedule(&self, sync: &Sync) -> Result<usize> {
        if !self.is_configured() {
            return Ok(0);
        }
        let accounts = sync.store().sync().accounts().await?;
        let now = Timestamp::now();
        let mut queued = 0;
        for account in accounts
            .iter()
            .filter(|account| account.provider == PROVIDER && account.status == "connected")
        {
            let due = account
                .last_sync_at
                .is_none_or(|at| now.duration_since(at) >= self.interval);
            if !due {
                continue;
            }
            self.queue(sync, account.id).await?;
            queued += 1;
        }
        Ok(queued)
    }

    /// Starts watching atsu.moe's deployed version for the accounts on the
    /// unofficial path, whose RPC changes with it. An account that has no
    /// configuration to watch with is skipped, and logged: one row does not
    /// keep the application from starting.
    #[must_use]
    pub fn watch(
        &self,
        store: &Store,
        accounts: &[SyncAccount],
        interval: Duration,
    ) -> Vec<ChurnWatch> {
        let mut watches = Vec::new();
        for account in accounts
            .iter()
            .filter(|account| account.provider == PROVIDER && is_rich(account))
        {
            let started = self
                .config_for(account)
                .and_then(|config| start_churn_watch(store.clone(), config, account.id, interval));
            match started {
                Ok(watch) => watches.push(watch),
                Err(err) => tracing::warn!(
                    account = account.id,
                    error = %err,
                    "the atsu.moe version watch for this account is off"
                ),
            }
        }
        watches
    }
}

/// Runs [`SYNC_ACCOUNT`] jobs: one sync round for one account.
pub struct AccountSync {
    atsu: Arc<Atsu>,
}

impl AccountSync {
    /// Over the deployment's atsu.moe sync.
    #[must_use]
    pub const fn new(atsu: Arc<Atsu>) -> Self {
        Self { atsu }
    }
}

#[async_trait]
impl JobHandler for AccountSync {
    async fn run(&self, cx: &JobContext<'_>, payload: &Value) -> Result<()> {
        let job: SyncAccountJob = parse_payload(payload)?;
        let account = cx.store.sync().account_get(job.account_id).await?;
        // A job for an account that is gone fails for good, as it should.
        let account = account.ok_or_else(|| {
            Error::invalid(format!("sync account {} was removed", job.account_id))
        })?;
        let config = self.atsu.config_for(&account)?;
        let report = wf_atsu::sync::run_account(cx.store, &config, job.account_id).await?;
        tracing::info!(
            account = job.account_id,
            mode = %report.mode,
            remote_library = report.remote_library,
            remote_history = report.remote_history,
            linked = report.linked,
            refreshed = report.refreshed,
            progress_applied = report.progress_applied,
            status_applied = report.status_applied,
            pushed = report.pushed,
            conflicts = report.conflicts.len(),
            unlinked = report.unlinked.len(),
            "atsu.moe account synchronised"
        );
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    /// A store and a vault in one scratch directory.
    async fn scratch() -> (tempfile::TempDir, Store, Vault) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_sqlite(dir.path().join("wfp.db")).await.unwrap();
        store.migrate().await.unwrap();
        let vault = Vault::open(&dir.path().join("secret.key")).unwrap();
        (dir, store, vault)
    }

    /// A configuration with a public URL, so the round trip has a way back.
    fn config() -> Config {
        let mut config = Config::default();
        config.server.public_url = Some("https://wfp.example.org".to_owned());
        config
    }

    async fn setting(store: &Store, key: &str) -> Option<String> {
        store.settings().get(key).await.unwrap()
    }

    async fn account(store: &Store, mode: &str) -> i64 {
        store
            .sync()
            .account_create(
                &NewSyncAccount {
                    provider: PROVIDER.to_owned(),
                    mode: mode.to_owned(),
                    label: "atsu.moe".to_owned(),
                    secret: String::new(),
                    status: "connected".to_owned(),
                    options: Value::Null,
                },
                Timestamp::now(),
            )
            .await
            .unwrap()
    }

    async fn accounts(store: &Store) -> usize {
        store.sync().accounts().await.unwrap().len()
    }

    #[tokio::test]
    async fn nothing_is_configured_until_the_page_sets_the_app() {
        let (_dir, store, vault) = scratch().await;
        let atsu = Atsu::open(&config(), &store, &vault, &|_| None)
            .await
            .unwrap();
        assert!(!atsu.is_configured());
        assert_eq!(
            atsu.redirect_uri(),
            Some("https://wfp.example.org/sync/atsu/callback")
        );

        // A secret on its own is kept, and is not an app.
        assert_eq!(
            atsu.set(Field::ClientSecret, "plain-7f3a").await.unwrap(),
            0
        );
        assert!(!atsu.is_configured());

        assert_eq!(atsu.set(Field::ClientId, "  client-1 ").await.unwrap(), 0);
        assert!(atsu.is_configured());
        let view = atsu.view().await.unwrap();
        assert_eq!(view.client_id.as_deref(), Some("client-1"));
        assert!(view.client_secret);
        assert!(!view.session_cookie);
        assert!(view.ready);
        assert_eq!(
            view.redirect_uri.as_deref(),
            Some("https://wfp.example.org/sync/atsu/callback")
        );
        assert!(
            !view.locked.client_id && !view.locked.client_secret && !view.locked.session_cookie
        );
    }

    #[tokio::test]
    async fn what_the_page_keeps_is_sealed_and_survives_a_restart() {
        let (_dir, store, vault) = scratch().await;
        let atsu = Atsu::open(&config(), &store, &vault, &|_| None)
            .await
            .unwrap();
        atsu.set(Field::ClientId, "client-1").await.unwrap();
        atsu.set(Field::ClientSecret, "plain-7f3a").await.unwrap();
        atsu.set(Field::SessionCookie, "plain-cookie-91c")
            .await
            .unwrap();

        assert_eq!(
            setting(&store, SETTING_CLIENT_ID).await.as_deref(),
            Some("client-1")
        );
        assert!(
            !setting(&store, SETTING_CLIENT_SECRET)
                .await
                .unwrap()
                .contains("plain")
        );
        assert!(
            !setting(&store, SETTING_SESSION_COOKIE)
                .await
                .unwrap()
                .contains("plain")
        );

        // The same values again change nothing, and so forget nothing.
        account(&store, "official").await;
        assert_eq!(
            atsu.set(Field::ClientSecret, "plain-7f3a").await.unwrap(),
            0
        );
        assert_eq!(accounts(&store).await, 1);

        drop(atsu);
        let again = Atsu::open(&config(), &store, &vault, &|_| None)
            .await
            .unwrap();
        let view = again.view().await.unwrap();
        assert!(view.ready);
        assert_eq!(view.client_id.as_deref(), Some("client-1"));
        assert!(view.client_secret);
        assert!(view.session_cookie);
        store.close().await;
    }

    #[tokio::test]
    async fn what_the_configuration_gives_the_page_cannot_change() {
        let (_dir, store, vault) = scratch().await;
        let atsu = Atsu::open(&config(), &store, &vault, &|name| {
            (name == CLIENT_SECRET).then(|| "from-the-environment".to_owned())
        })
        .await
        .unwrap();
        let view = atsu.view().await.unwrap();
        assert_eq!(
            view.locked,
            Locked {
                client_id: false,
                client_secret: true,
                session_cookie: false,
            }
        );
        assert!(view.client_secret);
        assert!(atsu.set(Field::ClientSecret, "another").await.is_err());
        assert_eq!(setting(&store, SETTING_CLIENT_SECRET).await, None);

        // What is not given there is the page's to set.
        atsu.set(Field::ClientId, "client-1").await.unwrap();
        atsu.set(Field::SessionCookie, "cookie-plain-5d")
            .await
            .unwrap();
        drop(atsu);
        let again = Atsu::open(&config(), &store, &vault, &|name| {
            (name == CLIENT_SECRET).then(|| "from-the-environment".to_owned())
        })
        .await
        .unwrap();
        let view = again.view().await.unwrap();
        assert!(view.ready && view.client_secret && view.session_cookie);
        store.close().await;
    }

    #[tokio::test]
    async fn changing_the_app_forgets_the_accounts_of_the_old_one() {
        let (_dir, store, vault) = scratch().await;
        let atsu = Atsu::open(&config(), &store, &vault, &|_| None)
            .await
            .unwrap();
        atsu.set(Field::ClientId, "client-1").await.unwrap();
        atsu.set(Field::SessionCookie, "cookie-plain-5d")
            .await
            .unwrap();
        account(&store, "official").await;
        account(&store, "rich").await;
        assert_eq!(accounts(&store).await, 2);

        // The same client id is not a change.
        assert_eq!(atsu.set(Field::ClientId, "client-1").await.unwrap(), 0);
        assert_eq!(accounts(&store).await, 2);

        assert_eq!(atsu.set(Field::ClientId, "client-2").await.unwrap(), 2);
        assert_eq!(accounts(&store).await, 0);

        // The cookie is not the app: clearing it keeps the accounts.
        account(&store, "rich").await;
        assert_eq!(atsu.set(Field::SessionCookie, "").await.unwrap(), 0);
        assert_eq!(accounts(&store).await, 1);

        // Removing the app altogether forgets them too.
        assert_eq!(atsu.set(Field::ClientId, "").await.unwrap(), 1);
        assert!(!atsu.is_configured());
        store.close().await;
    }

    #[tokio::test]
    async fn disconnecting_ends_the_authorization_started_for_the_account() {
        let (_dir, store, vault) = scratch().await;
        let atsu = Atsu::open(&config(), &store, &vault, &|_| None)
            .await
            .unwrap();
        atsu.set(Field::ClientId, "client-1").await.unwrap();

        let url = atsu
            .begin(&store, "session-a", Timestamp::now())
            .await
            .unwrap();
        assert_eq!(url.scheme(), "https");
        assert!(
            url.query()
                .is_some_and(|query| query.contains("redirect_uri"))
        );
        assert_eq!(accounts(&store).await, 1);

        // The query atsu.moe would send back is refused without the waiting
        // round trip, whatever it says.
        assert!(
            atsu.finish(&store, "session-a", "state=none")
                .await
                .is_err()
        );

        assert!(atsu.disconnect(1).await.unwrap());
        assert!(!atsu.disconnect(1).await.unwrap());
        assert_eq!(accounts(&store).await, 0);
        assert!(
            atsu.finish(&store, "session-a", "state=whatever&code=x")
                .await
                .is_err()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn without_a_public_url_the_app_has_no_way_back() {
        let (_dir, store, vault) = scratch().await;
        let atsu = Atsu::open(&Config::default(), &store, &vault, &|_| None)
            .await
            .unwrap();
        atsu.set(Field::ClientId, "client-1").await.unwrap();
        assert!(!atsu.is_configured());
        let view = atsu.view().await.unwrap();
        assert_eq!(view.client_id.as_deref(), Some("client-1"));
        assert_eq!(view.redirect_uri, None);

        // A client id in the configuration is a startup mistake, said at once.
        let mut config = Config::default();
        config.atsu.client_id = Some("client-1".to_owned());
        assert!(
            Atsu::open(&config, &store, &vault, &|_| None)
                .await
                .is_err()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_value_that_is_not_one_short_line_is_refused_and_nothing_is_written() {
        let (_dir, store, vault) = scratch().await;
        let atsu = Atsu::open(&config(), &store, &vault, &|_| None)
            .await
            .unwrap();
        assert!(atsu.set(Field::ClientId, "two\nlines").await.is_err());
        assert!(
            atsu.set(Field::ClientId, &"x".repeat(LIMIT + 1))
                .await
                .is_err()
        );
        assert!(atsu.set(Field::SessionCookie, " \0 ").await.is_err());
        assert_eq!(setting(&store, SETTING_CLIENT_ID).await, None);
        assert_eq!(setting(&store, SETTING_SESSION_COOKIE).await, None);

        // Blank clears; a field that was never set is cleared without error.
        assert_eq!(atsu.set(Field::ClientId, "").await.unwrap(), 0);
        assert_eq!(Field::parse("client_id"), Some(Field::ClientId));
        assert_eq!(Field::parse("cookies"), None);
        store.close().await;
    }
}
