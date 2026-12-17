//! Per-provider credentials. Cookies and secrets are opaque encrypted
//! strings; the store never interprets them.

use wf_core::Result;

use crate::row::{NewProviderConfig, ProviderConfig};
use crate::support::{json_text, sql_err};

const PROVIDER_UPSERT: &str = "INSERT INTO provider_configs (provider, cookies, username, \
    secret, options, updated_at) VALUES (?, ?, ?, ?, ?, ?) \
    ON CONFLICT (provider) DO UPDATE SET cookies = excluded.cookies, \
    username = excluded.username, secret = excluded.secret, \
    options = excluded.options, updated_at = excluded.updated_at";

const PROVIDER_GET: &str = "SELECT provider, cookies, username, secret, options, updated_at \
    FROM provider_configs WHERE provider = ?";

const PROVIDER_LIST: &str = "SELECT provider, cookies, username, secret, options, \
    updated_at FROM provider_configs ORDER BY provider ASC";

const PROVIDER_DELETE: &str = "DELETE FROM provider_configs WHERE provider = ?";

crate::repo! {
    group Providers;

    /// Inserts or replaces a provider's credentials.
    async fn upsert(pool: &Pool, config: &NewProviderConfig) -> Result<()> {
        let options = json_text(&config.options)?;
        q(PROVIDER_UPSERT)
            .bind(&config.provider)
            .bind(&config.cookies)
            .bind(&config.username)
            .bind(&config.secret)
            .bind(options)
            .bind(config.updated_at.as_micros())
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(())
    }

    /// One provider's credentials.
    async fn get(pool: &Pool, provider: &str) -> Result<Option<ProviderConfig>> {
        qa::<ProviderConfig>(PROVIDER_GET)
            .bind(provider)
            .fetch_optional(pool)
            .await
            .map_err(sql_err)
    }

    /// All providers with stored credentials.
    async fn list(pool: &Pool) -> Result<Vec<ProviderConfig>> {
        qa::<ProviderConfig>(PROVIDER_LIST)
            .fetch_all(pool)
            .await
            .map_err(sql_err)
    }

    /// Deletes a provider's credentials; returns whether they existed.
    async fn delete(pool: &Pool, provider: &str) -> Result<bool> {
        let res = q(PROVIDER_DELETE)
            .bind(provider)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        Ok(res.rows_affected() > 0)
    }
}
