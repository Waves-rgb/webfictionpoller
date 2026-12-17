//! External account sync: accounts and their per-work links (atsu first,
//! modelled generically).

use wf_core::Result;
use wf_core::ids::WorkId;
use wf_core::time::Timestamp;

use crate::row::*;
use crate::support::{json_text, sql_err};

const ACCOUNT_INSERT: &str = "INSERT INTO sync_accounts (provider, mode, label, secret, \
    status, options, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?) RETURNING id";

const ACCOUNT_GET: &str = "SELECT id, provider, mode, label, secret, status, last_sync_at, \
    last_error, options, created_at, updated_at FROM sync_accounts WHERE id = ?";

const ACCOUNT_LIST: &str = "SELECT id, provider, mode, label, secret, status, \
    last_sync_at, last_error, options, created_at, updated_at \
    FROM sync_accounts ORDER BY id ASC";

const ACCOUNT_SET_SECRET: &str = "UPDATE sync_accounts SET secret = ?, updated_at = ? WHERE id = ?";

const ACCOUNT_SET_OPTIONS: &str = "UPDATE sync_accounts SET options = ?, updated_at = ? \
    WHERE id = ?";

const ACCOUNT_SET_STATUS: &str = "UPDATE sync_accounts SET status = ?, \
    last_error = COALESCE(?, ''), last_sync_at = COALESCE(?, last_sync_at), \
    updated_at = ? WHERE id = ?";

const ACCOUNT_DELETE: &str = "DELETE FROM sync_accounts WHERE id = ?";

const LINK_UPSERT: &str = "INSERT INTO sync_links (account_id, work_id, ext_id, \
    remote_status, remote_updated_at, last_seen_at, dirty) \
    VALUES (?, ?, ?, ?, ?, ?, ?) \
    ON CONFLICT (account_id, work_id) DO UPDATE SET ext_id = excluded.ext_id, \
    remote_status = excluded.remote_status, \
    remote_updated_at = excluded.remote_updated_at, \
    last_seen_at = excluded.last_seen_at, dirty = excluded.dirty";

const LINKS_FOR_ACCOUNT: &str = "SELECT id, account_id, work_id, ext_id, remote_status, \
    remote_updated_at, last_seen_at, dirty FROM sync_links WHERE account_id = ? \
    ORDER BY id ASC";

const LINKS_FOR_WORK: &str = "SELECT id, account_id, work_id, ext_id, remote_status, \
    remote_updated_at, last_seen_at, dirty FROM sync_links WHERE work_id = ? \
    ORDER BY id ASC";

const LINK_SET_DIRTY: &str = "UPDATE sync_links SET dirty = ? WHERE id = ?";

const LINK_SEEN: &str = "UPDATE sync_links SET last_seen_at = ?, dirty = ? WHERE id = ?";

const LINK_SET_REMOTE: &str = "UPDATE sync_links SET remote_status = ?, \
    remote_updated_at = ?, last_seen_at = ?, dirty = ? WHERE id = ?";

const LINK_DELETE: &str = "DELETE FROM sync_links WHERE account_id = ? AND work_id = ?";

crate::repo! {
    group Sync;

    /// Connects an account and returns its id.
    async fn account_create(pool: &Pool, account: &NewSyncAccount, now: Timestamp) -> Result<i64> {
        let options = json_text(&account.options)?;
        let id = qs::<i64>(ACCOUNT_INSERT)
            .bind(&account.provider)
            .bind(&account.mode)
            .bind(&account.label)
            .bind(&account.secret)
            .bind(&account.status)
            .bind(options)
            .bind(now.as_micros())
            .bind(now.as_micros())
            .fetch_one(pool)
            .await
            .map_err(sql_err)?;
        Ok(id.0)
    }

    /// One account.
    async fn account_get(pool: &Pool, id: i64) -> Result<Option<SyncAccount>> {
        qa::<SyncAccount>(ACCOUNT_GET)
            .bind(id)
            .fetch_optional(pool)
            .await
            .map_err(sql_err)
    }

    /// All connected accounts.
    async fn accounts(pool: &Pool) -> Result<Vec<SyncAccount>> {
        qa::<SyncAccount>(ACCOUNT_LIST).fetch_all(pool).await.map_err(sql_err)
    }

    /// Replaces an account's encrypted secret.
    async fn account_set_secret(pool: &Pool, id: i64, secret: &str, now: Timestamp) -> Result<()> {
        q(ACCOUNT_SET_SECRET)
            .bind(secret)
            .bind(now.as_micros())
            .bind(id)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(())
    }

    /// Replaces an account's options document.
    async fn account_set_options(
        pool: &Pool,
        id: i64,
        options: &serde_json::Value,
        now: Timestamp,
    ) -> Result<()> {
        let options = json_text(options)?;
        q(ACCOUNT_SET_OPTIONS)
            .bind(options)
            .bind(now.as_micros())
            .bind(id)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(())
    }

    /// Updates an account's status; an optional error and sync stamp.
    async fn account_set_status(
        pool: &Pool,
        id: i64,
        status: &str,
        error: Option<&str>,
        last_sync_at: Option<Timestamp>,
        now: Timestamp,
    ) -> Result<()> {
        q(ACCOUNT_SET_STATUS)
            .bind(status)
            .bind(error)
            .bind(last_sync_at.map(Timestamp::as_micros))
            .bind(now.as_micros())
            .bind(id)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(())
    }

    /// Disconnects an account (links cascade).
    async fn account_delete(pool: &Pool, id: i64) -> Result<bool> {
        let res = q(ACCOUNT_DELETE).bind(id).execute(pool).await.map_err(sql_err)?;
        Ok(res.rows_affected() > 0)
    }

    /// Links (or relinks) a work to an account.
    async fn link(pool: &Pool, new: &NewSyncLink) -> Result<()> {
        q(LINK_UPSERT)
            .bind(new.account_id)
            .bind(new.work_id.0)
            .bind(&new.ext_id)
            .bind(new.remote_status.as_deref())
            .bind(new.remote_updated_at.map(Timestamp::as_micros))
            .bind(new.last_seen_at.map(Timestamp::as_micros))
            .bind(new.dirty)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(())
    }

    /// A work's links.
    async fn links_for_work(pool: &Pool, work_id: WorkId) -> Result<Vec<SyncLink>> {
        qa::<SyncLink>(LINKS_FOR_WORK)
            .bind(work_id.0)
            .fetch_all(pool)
            .await
            .map_err(sql_err)
    }

    /// An account's links.
    async fn links_for_account(pool: &Pool, account_id: i64) -> Result<Vec<SyncLink>> {
        qa::<SyncLink>(LINKS_FOR_ACCOUNT)
            .bind(account_id)
            .fetch_all(pool)
            .await
            .map_err(sql_err)
    }

    /// Flags a link's local state as dirty (needs push) or clean.
    async fn link_set_dirty(pool: &Pool, link_id: i64, dirty: bool) -> Result<()> {
        q(LINK_SET_DIRTY)
            .bind(dirty)
            .bind(link_id)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(())
    }

    /// Stamps that the remote was observed (optionally consuming dirtiness).
    async fn link_seen(pool: &Pool, link_id: i64, at: Timestamp, dirty: bool) -> Result<()> {
        q(LINK_SEEN)
            .bind(at.as_micros())
            .bind(dirty)
            .bind(link_id)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(())
    }

    /// Records remote state after a successful push/pull.
    async fn link_set_remote(
        pool: &Pool,
        link_id: i64,
        remote_status: Option<&str>,
        remote_updated_at: Option<Timestamp>,
        at: Timestamp,
    ) -> Result<()> {
        q(LINK_SET_REMOTE)
            .bind(remote_status)
            .bind(remote_updated_at.map(Timestamp::as_micros))
            .bind(at.as_micros())
            .bind(false)
            .bind(link_id)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(())
    }

    /// Unlinks a work from an account; returns whether a link existed.
    async fn unlink(pool: &Pool, account_id: i64, work_id: WorkId) -> Result<bool> {
        let res = q(LINK_DELETE)
            .bind(account_id)
            .bind(work_id.0)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(res.rows_affected() > 0)
    }
}
