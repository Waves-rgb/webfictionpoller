//! User accounts. Password hashes are opaque strings to the store.

use wf_core::Result;
use wf_core::ids::UserId;
use wf_core::time::Timestamp;

use crate::row::{NewUser, User};
use crate::support::sql_err;

const USER_INSERT: &str = "INSERT INTO users (username, password_hash, created_at) \
    VALUES (?, ?, ?) RETURNING id";

const USER_GET: &str = "SELECT id, username, password_hash, created_at, last_login_at \
    FROM users WHERE id = ?";

const USER_BY_NAME: &str = "SELECT id, username, password_hash, created_at, last_login_at \
    FROM users WHERE username = ?";

const USER_SET_PASSWORD: &str = "UPDATE users SET password_hash = ? WHERE id = ?";

const USER_TOUCH_LOGIN: &str = "UPDATE users SET last_login_at = ? WHERE id = ?";

const USER_COUNT: &str = "SELECT COUNT(*) FROM users";

crate::repo! {
    group Users;

    /// Creates a user and returns its id.
    async fn create(pool: &Pool, user: &NewUser, now: Timestamp) -> Result<UserId> {
        let id = qs::<i64>(USER_INSERT)
            .bind(&user.username)
            .bind(&user.password_hash)
            .bind(now.as_micros())
            .fetch_one(pool)
            .await
            .map_err(sql_err)?;
        Ok(UserId(id.0))
    }

    /// One user by id.
    async fn get(pool: &Pool, id: UserId) -> Result<Option<User>> {
        qa::<User>(USER_GET).bind(id.0).fetch_optional(pool).await.map_err(sql_err)
    }

    /// One user by name (login lookup).
    async fn by_name(pool: &Pool, username: &str) -> Result<Option<User>> {
        qa::<User>(USER_BY_NAME)
            .bind(username)
            .fetch_optional(pool)
            .await
            .map_err(sql_err)
    }

    /// Replaces the password hash.
    async fn set_password(pool: &Pool, id: UserId, password_hash: &str) -> Result<()> {
        q(USER_SET_PASSWORD)
            .bind(password_hash)
            .bind(id.0)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(())
    }

    /// Stamps the last login time.
    async fn touch_login(pool: &Pool, id: UserId, now: Timestamp) -> Result<()> {
        q(USER_TOUCH_LOGIN)
            .bind(now.as_micros())
            .bind(id.0)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(())
    }

    /// How many users exist (the first-run/setup gate).
    async fn count(pool: &Pool) -> Result<i64> {
        let n = qs::<i64>(USER_COUNT).fetch_one(pool).await.map_err(sql_err)?;
        Ok(n.0)
    }
}
