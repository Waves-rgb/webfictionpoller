//! Churn watch: track the deployment's `buildVersion`.
//!
//! atsu.moe's internal RPC is unversioned and its route surface can change at
//! any deploy. Clients detect that by polling the 101-byte anonymous
//! `GET /api` payload (`{"ok":true,"buildVersion":"...","deploymentSlot":...}`,
//! report 04 §1) — the site's own SPA force-reloads on a `buildVersion`
//! change, and so do we: the account is marked `needs_attention` and a
//! `SyncChanged` event is appended, instead of failing silently.
//!
//! [`start_churn_watch`] spawns the periodic task; [`check_build_version_once`]
//! is the single check the task runs (and the unit-testable seam).

use std::time::Duration;

use serde_json::json;
use tokio::task::JoinHandle;
use wf_core::events::{Event, EventKind};
use wf_core::time::Timestamp;
use wf_core::{Error, Result};
use wf_store::Store;

use crate::PROVIDER;
use crate::client::HttpCore;
use crate::config::AtsuConfig;

/// `sync_accounts.status` value when the RPC surface churned.
pub const STATUS_NEEDS_ATTENTION: &str = "needs_attention";

/// Settings key prefix holding the last seen `buildVersion`, one per account.
pub const SETTINGS_KEY_PREFIX: &str = "atsu:build_version:";

/// A `buildVersion` change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildChange {
    /// The previously seen version.
    pub from: String,
    /// The currently deployed version.
    pub to: String,
}

/// Runs one churn check: fetches `GET /api`, compares with the stored
/// version and, when it changed, marks the account `needs_attention` and
/// appends a `SyncChanged` event. The first run only records the baseline.
///
/// # Errors
/// Network/rate-limit/parse errors propagate; storage errors propagate.
pub async fn check_build_version_once(
    store: &Store,
    config: &AtsuConfig,
    account_id: i64,
) -> Result<Option<BuildChange>> {
    let core = HttpCore::new(config)?;
    let info = fetch_build_version(&core, config).await?;
    let current = info.build_version;
    if current.trim().is_empty() {
        return Err(Error::Parse(
            "atsu.moe /api response carries no buildVersion".to_string(),
        ));
    }

    let key = format!("{SETTINGS_KEY_PREFIX}{account_id}");
    let previous = store.settings().get(&key).await?;
    let Some(previous) = previous else {
        store.settings().set(&key, &current).await?;
        tracing::debug!(
            provider = PROVIDER,
            account = account_id,
            build_version = current.as_str(),
            "churn watch baseline recorded"
        );
        return Ok(None);
    };
    if previous == current {
        return Ok(None);
    }

    store.settings().set(&key, &current).await?;
    let now = Timestamp::now();
    store
        .sync()
        .account_set_status(
            account_id,
            STATUS_NEEDS_ATTENTION,
            Some(&format!(
                "atsu.moe buildVersion changed from {previous} to {current}; the internal RPC surface may have moved"
            )),
            None,
            now,
        )
        .await?;
    let event = Event::new(
        EventKind::SyncChanged,
        json!({
            "provider": PROVIDER,
            "account_id": account_id,
            "reason": "build_version_changed",
            "from": previous,
            "to": current,
            "status": STATUS_NEEDS_ATTENTION,
        }),
    );
    store.events().append(&event).await?;
    tracing::info!(
        provider = PROVIDER,
        account = account_id,
        from = previous.as_str(),
        to = current.as_str(),
        "atsu.moe deployment changed; integration needs attention"
    );
    Ok(Some(BuildChange {
        from: previous,
        to: current,
    }))
}

/// Fetches the deployment payload anonymously.
async fn fetch_build_version(
    core: &HttpCore,
    config: &AtsuConfig,
) -> Result<crate::client::BuildInfo> {
    let url = crate::client::join(&config.base_url, "api")?;
    let (status, body) = core.send(reqwest::Method::GET, &url, &[], None).await?;
    if !status.is_success() {
        return Err(Error::Status {
            status: status.as_u16(),
            url: url.to_string(),
        });
    }
    serde_json::from_str(body.trim()).map_err(|e| Error::parse(format!("atsu.moe /api: {e}")))
}

/// A running churn watch task. Drop the handle to leave it running; call
/// [`ChurnWatch::stop`] to cancel it.
#[derive(Debug)]
pub struct ChurnWatch {
    task: JoinHandle<()>,
}

impl ChurnWatch {
    /// Cancels the task. The next check may still run once mid-flight.
    pub fn stop(&self) {
        self.task.abort();
    }

    /// `true` once the task has finished (after `stop` or an unexpected exit).
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.task.is_finished()
    }

    /// Cancels and awaits the task.
    pub async fn shutdown(self) {
        self.task.abort();
        let _ = self.task.await;
    }
}

/// Spawns the periodic churn watch for one account. The first check runs
/// immediately (recording the baseline), then every `interval`.
///
/// # Errors
/// [`Error::InvalidInput`] when the interval is zero (a hot loop would be a
/// bug, and the site asked to be polled politely).
pub fn start_churn_watch(
    store: Store,
    config: AtsuConfig,
    account_id: i64,
    interval: Duration,
) -> Result<ChurnWatch> {
    if interval.is_zero() {
        return Err(Error::invalid(
            "the churn watch interval must be greater than zero",
        ));
    }
    let task = tokio::spawn(async move {
        loop {
            match check_build_version_once(&store, &config, account_id).await {
                Ok(Some(change)) => {
                    tracing::warn!(
                        provider = PROVIDER,
                        account = account_id,
                        from = change.from.as_str(),
                        to = change.to.as_str(),
                        "atsu.moe buildVersion changed"
                    );
                }
                Ok(None) => {}
                Err(e) => {
                    // Surface in logs; the next tick retries. Never fail
                    // silently, never take the process down.
                    tracing::warn!(
                        provider = PROVIDER,
                        account = account_id,
                        error = %e,
                        "churn watch check failed"
                    );
                }
            }
            tokio::time::sleep(interval).await;
        }
    });
    Ok(ChurnWatch { task })
}
