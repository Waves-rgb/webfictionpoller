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
//! The rich path's session cookie is a deployment secret
//! (`WFP_ATSU_SESSION_COOKIE`, or `WFP_ATSU_SESSION_COOKIE_FILE`), as is the
//! developer app's client secret (`WFP_ATSU_CLIENT_SECRET`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use secrecy::SecretString;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::Url;
use wf_atsu::PROVIDER;
use wf_atsu::churn::ChurnWatch;
use wf_atsu::oauth::{
    AuthorizationStart, OAuthCallback, complete_authorization, start_authorization,
};
use wf_atsu::{AtsuConfig, SyncDirection, start_churn_watch};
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

/// An authorization the browser was sent on and has not come back from.
struct Pending {
    start: AuthorizationStart,
    /// The session that asked: a round trip completes only for the browser
    /// that started it.
    session: String,
    account_id: i64,
    expires: Instant,
}

/// atsu.moe sync for this deployment.
pub struct Atsu {
    config: AtsuConfig,
    /// The rich path's session cookie, when the deployment has one.
    session_cookie: Option<SecretString>,
    /// How often connected accounts are synchronised.
    pub interval: Duration,
    pending: Mutex<HashMap<String, Pending>>,
}

impl std::fmt::Debug for Atsu {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Atsu")
            .field("config", &self.config)
            .field("interval", &self.interval)
            .field("waiting", &self.pending.lock().map_or(0, |p| p.len()))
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
    /// From the configuration and the secrets `get` names.
    ///
    /// `Ok(None)` until a client id is configured: account sync is opt-in.
    ///
    /// # Errors
    /// When a redirect URI cannot be derived, a named secret file cannot be
    /// read, or the direction is not one of `pull`, `push`, `both`.
    pub fn open(config: &Config, vault: &Vault, get: Lookup<'_>) -> Result<Option<Self>> {
        let Some(client_id) = config
            .atsu
            .client_id
            .as_deref()
            .map(str::trim)
            .filter(|client_id| !client_id.is_empty())
        else {
            return Ok(None);
        };
        let redirect_uri = config.atsu_redirect_uri()?.ok_or_else(|| {
            Error::invalid(
                "atsu sync needs server.public_url or atsu.redirect_uri: the OAuth round trip has \
                 to know its way back",
            )
        })?;
        let direction = match config.atsu.direction.as_str() {
            "pull" => SyncDirection::Pull,
            "push" => SyncDirection::Push,
            _ => SyncDirection::Both,
        };
        let mut atsu = AtsuConfig::new(
            client_id.to_owned(),
            redirect_uri,
            vault.derive("atsu tokens")?,
        )?
        .with_direction(direction)
        .with_write_back(config.atsu.write_back);
        if let Some(secret) = read_secret(get, CLIENT_SECRET)? {
            atsu = atsu.with_client_secret(secret);
        }
        let session_cookie = read_secret(get, SESSION_COOKIE)?;
        Ok(Some(Self {
            config: atsu,
            session_cookie,
            interval: Duration::from_secs(config.atsu.sync_interval_secs),
            pending: Mutex::new(HashMap::new()),
        }))
    }

    /// The configuration as one account needs it: the rich path adds its
    /// session cookie.
    fn config_for(&self, account: &SyncAccount) -> Result<AtsuConfig> {
        if !is_rich(account) {
            return Ok(self.config.clone());
        }
        let cookie = self.session_cookie.clone().ok_or_else(|| {
            Error::invalid(format!(
                "account {} is in rich mode and {SESSION_COOKIE} is not set",
                account.id
            ))
        })?;
        Ok(self.config.clone().with_session_cookie(cookie))
    }

    /// The redirect URI the developer app is registered with.
    #[must_use]
    pub fn redirect_uri(&self) -> &str {
        &self.config.redirect_uri
    }

    /// Sends the browser on the OAuth round trip: where to go, on behalf of
    /// `session` (the session's token hash, which never leaves the server).
    pub async fn begin(&self, store: &Store, session: &str, now: Timestamp) -> Result<Url> {
        let account_id = official_account(store, now).await?;
        let start = start_authorization(&self.config)?;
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
    pub async fn finish(&self, store: &Store, session: &str, query: &str) -> Result<i64> {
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
            &self.config,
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
    /// the interval. Answers how many were queued.
    pub async fn schedule(&self, sync: &Sync) -> Result<usize> {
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
    /// unofficial path, whose RPC changes with it.
    ///
    /// # Errors
    /// When a rich account has no session cookie configured.
    pub fn watch(
        &self,
        store: &Store,
        accounts: &[SyncAccount],
        interval: Duration,
    ) -> Result<Vec<ChurnWatch>> {
        accounts
            .iter()
            .filter(|account| account.provider == PROVIDER && is_rich(account))
            .map(|account| {
                start_churn_watch(
                    store.clone(),
                    self.config_for(account)?,
                    account.id,
                    interval,
                )
            })
            .collect()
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
