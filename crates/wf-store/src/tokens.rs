//! API bearer tokens. Hashes are SHA-256 hex (or legacy bcrypt hashes copied
//! verbatim at import); the store treats them as opaque strings.

use wf_core::Result;
use wf_core::ids::UserId;
use wf_core::time::Timestamp;

use crate::row::{ApiToken, NewApiToken};
use crate::support::sql_err;

const TOKEN_INSERT: &str = "INSERT INTO api_tokens (user_id, token_hash, prefix, label, \
    device_id, legacy_bcrypt, created_at, expires_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?) \
    RETURNING id";

const TOKEN_BY_HASH: &str = "SELECT id, user_id, token_hash, prefix, label, device_id, \
    legacy_bcrypt, created_at, last_used_at, expires_at, revoked_at \
    FROM api_tokens WHERE token_hash = ?";

const TOKEN_LIST_FOR_USER: &str = "SELECT id, user_id, token_hash, prefix, label, \
    device_id, legacy_bcrypt, created_at, last_used_at, expires_at, revoked_at \
    FROM api_tokens WHERE user_id = ? AND revoked_at IS NULL ORDER BY id ASC";

const TOKEN_REVOKE: &str = "UPDATE api_tokens SET revoked_at = ? \
    WHERE id = ? AND revoked_at IS NULL";

/// Takes a revocation back, for the owner who revoked by mistake: the row
/// was kept, and the token's bearer still holds the plaintext or does not.
const TOKEN_RESTORE: &str = "UPDATE api_tokens SET revoked_at = NULL \
    WHERE id = ? AND user_id = ? AND revoked_at IS NOT NULL";

/// Tokens imported with their legacy bcrypt hash, still live. They cannot be
/// found by hash and are the only ones a caller must compare against.
const TOKEN_LIST_LEGACY: &str = "SELECT id, user_id, token_hash, prefix, label, \
    device_id, legacy_bcrypt, created_at, last_used_at, expires_at, revoked_at \
    FROM api_tokens WHERE legacy_bcrypt IS NOT NULL AND revoked_at IS NULL \
    ORDER BY id ASC";

/// Replaces a legacy bcrypt hash with the SHA-256 of the same plaintext, in
/// place: the token keeps its id, label and issue date.
const TOKEN_UPGRADE: &str = "UPDATE api_tokens SET token_hash = ?, legacy_bcrypt = NULL \
    WHERE id = ?";

const TOKEN_TOUCH_USED: &str = "UPDATE api_tokens SET last_used_at = ? WHERE id = ?";

const TOKEN_SET_STAMPS: &str = "UPDATE api_tokens SET last_used_at = ?, revoked_at = ? \
    WHERE id = ?";

crate::repo! {
    group Tokens;

    /// Issues a token and returns its id.
    async fn issue(pool: &Pool, token: &NewApiToken, now: Timestamp) -> Result<i64> {
        let id = qs::<i64>(TOKEN_INSERT)
            .bind(token.user_id.0)
            .bind(&token.token_hash)
            .bind(&token.prefix)
            .bind(&token.label)
            .bind(&token.device_id)
            .bind(token.legacy_bcrypt.as_deref())
            .bind(now.as_micros())
            .bind(token.expires_at.map(Timestamp::as_micros))
            .fetch_one(pool)
            .await
            .map_err(sql_err)?;
        Ok(id.0)
    }

    /// Constant-time-friendly lookup by (deterministic) hash.
    async fn by_hash(pool: &Pool, token_hash: &str) -> Result<Option<ApiToken>> {
        qa::<ApiToken>(TOKEN_BY_HASH)
            .bind(token_hash)
            .fetch_optional(pool)
            .await
            .map_err(sql_err)
    }

    /// A user's active tokens.
    async fn list_for_user(pool: &Pool, user_id: UserId) -> Result<Vec<ApiToken>> {
        qa::<ApiToken>(TOKEN_LIST_FOR_USER)
            .bind(user_id.0)
            .fetch_all(pool)
            .await
            .map_err(sql_err)
    }

    /// The live tokens that still carry an imported bcrypt hash.
    async fn list_legacy_active(pool: &Pool) -> Result<Vec<ApiToken>> {
        qa::<ApiToken>(TOKEN_LIST_LEGACY)
            .fetch_all(pool)
            .await
            .map_err(sql_err)
    }

    /// Replaces the hash of token `id` (an imported token verified for the
    /// first time). Returns whether the token still existed.
    async fn set_hash(pool: &Pool, id: i64, token_hash: &str) -> Result<bool> {
        let res = q(TOKEN_UPGRADE)
            .bind(token_hash)
            .bind(id)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(res.rows_affected() > 0)
    }

    /// Revokes a token; returns whether it was still active.
    async fn revoke(pool: &Pool, id: i64, now: Timestamp) -> Result<bool> {
        let res = q(TOKEN_REVOKE)
            .bind(now.as_micros())
            .bind(id)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(res.rows_affected() > 0)
    }

    /// Takes a revocation back. Returns whether the token was revoked;
    /// an active one, another user's, or a missing one is left alone.
    async fn restore(pool: &Pool, id: i64, user_id: UserId) -> Result<bool> {
        let res = q(TOKEN_RESTORE)
            .bind(id)
            .bind(user_id.0)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(res.rows_affected() > 0)
    }

    /// Restores the exact stamps of a token carried over from the legacy
    /// app: when it was last used and when, if ever, it was revoked.
    /// `issue` cannot set them.
    async fn set_stamps(
        pool: &Pool,
        id: i64,
        last_used_at: Option<Timestamp>,
        revoked_at: Option<Timestamp>,
    ) -> Result<()> {
        q(TOKEN_SET_STAMPS)
            .bind(last_used_at.map(Timestamp::as_micros))
            .bind(revoked_at.map(Timestamp::as_micros))
            .bind(id)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(())
    }

    /// Stamps usage (throttled by the caller).
    async fn touch_used(pool: &Pool, id: i64, now: Timestamp) -> Result<()> {
        q(TOKEN_TOUCH_USED)
            .bind(now.as_micros())
            .bind(id)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(())
    }
}
