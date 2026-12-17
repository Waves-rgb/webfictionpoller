//! Browser sessions, keyed by hashed token (plaintext never stored).

use wf_core::Result;
use wf_core::ids::UserId;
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

/// Ends a user's other sessions (the one asking stays).
const SESSION_DELETE_OTHERS: &str = "DELETE FROM sessions WHERE user_id = ? AND token_hash <> ?";

/// Ends every session of a user.
const SESSION_DELETE_ALL_OF: &str = "DELETE FROM sessions WHERE user_id = ?";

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

    /// Ends every session of the user except `keep` (the one asking, when
    /// it is a session); with none kept, all of them. A changed password
    /// signs the rest of the world out. Two statements, not one with an
    /// optional parameter: a placeholder used twice is one bind on Postgres
    /// and two on SQLite, where the one left out is quietly `NULL`.
    async fn delete_others(pool: &Pool, user_id: UserId, keep: Option<&str>) -> Result<u64> {
        let res = match keep {
            Some(keep) => {
                q(SESSION_DELETE_OTHERS)
                    .bind(user_id.0)
                    .bind(keep)
                    .execute(pool)
                    .await
            }
            None => q(SESSION_DELETE_ALL_OF).bind(user_id.0).execute(pool).await,
        }
        .map_err(sql_err)?;
        Ok(u64::try_from(res.rows_affected()).unwrap_or(u64::MAX))
    }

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
