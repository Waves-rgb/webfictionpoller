//! Key/value settings plus per-scope data versions backing `ETag` revalidation.

use wf_core::Result;

use crate::support::{Scalar, sql_err};

const SETTINGS_GET: &str = "SELECT value FROM settings WHERE key = ?";

const SETTINGS_SET: &str = "INSERT INTO settings (key, value) VALUES (?, ?) \
    ON CONFLICT (key) DO UPDATE SET value = excluded.value";

const SETTINGS_LIST: &str = "SELECT key, value FROM settings ORDER BY key ASC";

const SETTINGS_DELETE: &str = "DELETE FROM settings WHERE key = ?";

/// Bumps the integer version under `data_version:<scope>` and returns it.
const SETTINGS_BUMP_VERSION: &str = "INSERT INTO settings (key, value) VALUES (?, '1') \
    ON CONFLICT (key) DO UPDATE SET \
    value = CAST(CAST(settings.value AS INTEGER) + 1 AS TEXT) \
    RETURNING value";

/// `settings` keys holding data versions.
const VERSION_PREFIX: &str = "data_version:";

crate::repo! {
    group Settings;

    /// Reads one setting.
    async fn get(pool: &Pool, key: &str) -> Result<Option<String>> {
        let row: Option<Scalar<String>> = qa(SETTINGS_GET)
            .bind(key)
            .fetch_optional(pool)
            .await
            .map_err(sql_err)?;
        Ok(row.map(|r| r.0))
    }

    /// Writes one setting.
    async fn set(pool: &Pool, key: &str, value: &str) -> Result<()> {
        q(SETTINGS_SET)
            .bind(key)
            .bind(value)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(())
    }

    /// Deletes one setting; returns whether it existed.
    async fn delete(pool: &Pool, key: &str) -> Result<bool> {
        let res = q(SETTINGS_DELETE)
            .bind(key)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(res.rows_affected() > 0)
    }

    /// All settings, ordered by key.
    async fn list(pool: &Pool) -> Result<Vec<(String, String)>> {
        qa::<(String, String)>(SETTINGS_LIST)
            .fetch_all(pool)
            .await
            .map_err(sql_err)
    }

    /// Bumps and returns the data version of a scope (`ETag` invalidation).
    async fn bump_data_version(pool: &Pool, scope: &str) -> Result<i64> {
        let key = format!("{VERSION_PREFIX}{scope}");
        let row = qa::<Scalar<String>>(SETTINGS_BUMP_VERSION)
            .bind(key)
            .fetch_one(pool)
            .await
            .map_err(sql_err)?;
        row.0
            .parse::<i64>()
            .map_err(|e| wf_core::Error::Storage(format!("corrupt data version: {e}")))
    }

    /// Reads the data version of a scope (0 when never bumped).
    async fn data_version(pool: &Pool, scope: &str) -> Result<i64> {
        let key = format!("{VERSION_PREFIX}{scope}");
        let row: Option<Scalar<String>> = qa(SETTINGS_GET)
            .bind(key)
            .fetch_optional(pool)
            .await
            .map_err(sql_err)?;
        match row {
            Some(value) => value
                .0
                .parse::<i64>()
                .map_err(|e| wf_core::Error::Storage(format!("corrupt data version: {e}"))),
            None => Ok(0),
        }
    }
}
