//! Browser sessions, keyed by hashed token (plaintext never stored).

use wf_core::Result;
use wf_core::time::Timestamp;

use crate::row::{NewSession, Session};
use crate::support::{json_text, sql_err};

const SESSION_UPSERT: &str = "INSERT INTO sessions (token_hash, user_id, csrf_token, data, \
    created_at, expires_at, last_seen_at) VALUES (?, ?, ?, ?, ?, ?, ?) \
    ON CONFLICT (token_hash) DO UPDATE SET user_id = excluded.user_id, \
    csrf_token = excluded.csrf_token, data = excluded.data, \
    expires_at = excluded.expires_at, last_seen_at = excluded.last_seen_at";

const SESSION_GET: &str = "SELECT token_hash, user_id, csrf_token, data, created_at, \
    expires_at, last_seen_at FROM sessions WHERE token_hash = ?";

const SESSION_DELETE: &str = "DELETE FROM sessions WHERE token_hash = ?";

const SESSION_DELETE_EXPIRED: &str = "DELETE FROM sessions WHERE expires_at < ?";

const SESSION_TOUCH: &str = "UPDATE sessions SET last_seen_at = ?, expires_at = ? \
    WHERE token_hash = ?";

crate::repo! {
    group Sessions;

    /// Inserts or renews a session (sliding window handled by the caller).
    async fn put(pool: &Pool, session: &NewSession) -> Result<()> {
        let data = json_text(&session.data)?;
        q(SESSION_UPSERT)
            .bind(&session.token_hash)
            .bind(session.user_id.0)
            .bind(&session.csrf_token)
            .bind(data)
            .bind(session.created_at.as_micros())
            .bind(session.expires_at.as_micros())
            .bind(session.last_seen_at.as_micros())
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(())
    }

    /// One session by hashed token.
    async fn get(pool: &Pool, token_hash: &str) -> Result<Option<Session>> {
        qa::<Session>(SESSION_GET)
            .bind(token_hash)
            .fetch_optional(pool)
            .await
            .map_err(sql_err)
    }

    /// Deletes one session (logout); returns whether it existed.
    async fn delete(pool: &Pool, token_hash: &str) -> Result<bool> {
        let res = q(SESSION_DELETE)
            .bind(token_hash)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(res.rows_affected() > 0)
    }

    /// Deletes expired sessions; returns how many went away.
    async fn delete_expired(pool: &Pool, now: Timestamp) -> Result<u64> {
        let res = q(SESSION_DELETE_EXPIRED)
            .bind(now.as_micros())
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(res.rows_affected())
    }

    /// Sliding-window renewal.
    async fn touch(
        pool: &Pool,
        token_hash: &str,
        last_seen_at: Timestamp,
        expires_at: Timestamp,
    ) -> Result<()> {
        q(SESSION_TOUCH)
            .bind(last_seen_at.as_micros())
            .bind(expires_at.as_micros())
            .bind(token_hash)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(())
    }
}
