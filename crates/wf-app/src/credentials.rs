//! Provider credentials as the engines need them: the stored row, with its
//! sealed password opened.
//!
//! `provider_configs` keeps the username as it was written, and the
//! password (`secret`) and the cookies sealed by the vault (hex, the format
//! the legacy program sealed passwords in). A row carried over by the
//! importer, or written by an older build, may hold its cookies as they
//! were written: those are used as they are, and sealed in place the first
//! time they are read. The default credential source in `wf-sync` hands the
//! row over as it stands, which leaves the password out; this one opens it.

use std::collections::BTreeMap;

use async_trait::async_trait;
use secrecy::ExposeSecret as _;
use wf_core::Result;
use wf_core::time::Timestamp;
use wf_engine::context::{Credentials, EngineOptions};
use wf_store::{NewProviderConfig, ProviderConfig, Store};
use wf_sync::{CredentialsSource, ProviderAuth};

use crate::secrets::Vault;

/// [`CredentialsSource`] over the store and the vault.
#[derive(Clone)]
pub struct VaultCredentials {
    store: Store,
    vault: Vault,
}

impl VaultCredentials {
    /// Over the store that holds the rows and the vault that opens them.
    #[must_use]
    pub const fn new(store: Store, vault: Vault) -> Self {
        Self { store, vault }
    }

    /// The store the rows are read from.
    #[must_use]
    pub const fn store(&self) -> &Store {
        &self.store
    }

    /// The vault in use.
    #[must_use]
    pub const fn vault(&self) -> &Vault {
        &self.vault
    }

    /// Seals a password the way stored ones are sealed.
    ///
    /// # Errors
    /// As [`Vault::seal`].
    pub fn seal(&self, plaintext: &str) -> wf_core::Result<String> {
        self.vault.seal(plaintext)
    }

    /// The cookies of a configured provider as an engine sends them. A
    /// sealed value is opened; a value stored as written is used as it is
    /// and sealed in place, so nothing plain stays at rest after it was
    /// first needed.
    ///
    /// # Errors
    /// [`ErrorClass::Permanent`] when a sealed value does not open: that is
    /// the wrong key file, and no retry will fix it. When the store fails.
    async fn cookies(&self, provider: &str, config: &ProviderConfig) -> Result<String> {
        if !looks_sealed(&config.cookies) {
            let sealed = self.seal(&config.cookies)?;
            let resealed = NewProviderConfig {
                provider: config.provider.clone(),
                cookies: sealed,
                username: config.username.clone(),
                secret: config.secret.clone(),
                options: config.options.clone(),
                updated_at: Timestamp::now(),
            };
            match self.store.providers().upsert(&resealed).await {
                Ok(()) => {
                    tracing::info!(
                        provider,
                        "a provider's cookies were sealed where they were stored as written"
                    );
                }
                Err(err) => {
                    tracing::warn!(provider, error = %err, "a provider's cookies could not be sealed in place; they are used as they are");
                }
            }
            return Ok(config.cookies.clone());
        }
        let opened = self.vault.unseal(&config.cookies).map_err(|err| {
            wf_core::Error::invalid(format!("the sealed cookies of provider {provider}: {err}"))
        })?;
        Ok(opened.expose_secret().to_owned())
    }
}

#[async_trait]
impl CredentialsSource for VaultCredentials {
    async fn for_provider(&self, provider: &str) -> Result<Option<ProviderAuth>> {
        let Some(config) = self.store.providers().get(provider).await? else {
            return Ok(None);
        };
        let cookies = if config.cookies.is_empty() {
            None
        } else {
            Some(self.cookies(provider, &config).await?)
        };
        let mut creds = Credentials {
            cookies,
            username: (!config.username.is_empty()).then(|| config.username.clone()),
            password: None,
            secrets: BTreeMap::new(),
        };
        if !config.secret.is_empty() {
            // A secret that does not open is the wrong key file: no retry
            // will fix it, and `InvalidInput` is what makes the job give up
            // at once and say so.
            let password = self.vault.unseal(&config.secret).map_err(|err| {
                wf_core::Error::invalid(format!(
                    "the sealed password of provider {provider}: {err}"
                ))
            })?;
            creds.password = Some(password.expose_secret().to_owned());
        }
        Ok(Some(ProviderAuth {
            creds,
            options: EngineOptions::new(config.options),
        }))
    }
}

/// Whether a stored value has the shape of one the vault sealed: the vault's
/// sealed values are hex, and a cookie header or a password never is (a
/// cookie is `name=value`).
fn looks_sealed(value: &str) -> bool {
    value.len() >= 56
        && value.len().is_multiple_of(2)
        && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use tempfile::TempDir;
    use wf_core::ErrorClass;
    use wf_core::ids::providers;
    use wf_core::time::Timestamp;
    use wf_store::NewProviderConfig;

    /// A migrated SQLite store under a directory that outlives it.
    async fn store() -> (TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_sqlite(dir.path().join("wfp.db")).await.unwrap();
        store.migrate().await.unwrap();
        (dir, store)
    }

    fn vault() -> (TempDir, Vault) {
        let dir = tempfile::tempdir().unwrap();
        let vault = Vault::open(&dir.path().join("secret.key")).unwrap();
        (dir, vault)
    }

    async fn configure(store: &Store, provider: &str, secret: &str) {
        store
            .providers()
            .upsert(&NewProviderConfig {
                provider: provider.to_owned(),
                cookies: "a=1".to_owned(),
                username: "someone".to_owned(),
                secret: secret.to_owned(),
                options: serde_json::json!({}),
                updated_at: Timestamp::now(),
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_provider_without_a_row_has_no_credentials() {
        let (_dir, store) = store().await;
        let (_keys, vault) = vault();
        let creds = VaultCredentials::new(store, vault);
        let auth = creds.for_provider("questionablequesting").await.unwrap();
        assert!(auth.is_none());
    }

    #[tokio::test]
    async fn the_password_is_opened_and_the_rest_passed_on() {
        let (_dir, store) = store().await;
        let (_keys, vault) = vault();
        let sealed = vault.seal("hunter2").unwrap();
        let creds = VaultCredentials::new(store.clone(), vault);
        let provider = providers::QUESTIONABLEQUESTING;
        let name = provider.as_str();
        configure(&store, name, &sealed).await;
        let auth = creds.for_provider(name).await.unwrap().expect("configured");
        assert_eq!(auth.creds.password.as_deref(), Some("hunter2"));
        assert_eq!(auth.creds.username.as_deref(), Some("someone"));
        assert_eq!(auth.creds.cookies.as_deref(), Some("a=1"));
    }

    #[tokio::test]
    async fn a_sealed_password_without_its_key_is_refused_for_good() {
        let (_dir, store) = store().await;
        let (_one, one) = vault();
        let (_two, two) = vault();
        let sealed = one.seal("hunter2").unwrap();
        let creds = VaultCredentials::new(store.clone(), two);
        configure(&store, "questionablequesting", &sealed).await;
        let err = creds
            .for_provider("questionablequesting")
            .await
            .unwrap_err();
        assert_eq!(err.class(), ErrorClass::Permanent, "{err}");
        assert!(err.to_string().contains("questionablequesting"), "{err}");
        assert!(!err.to_string().contains("hunter2"), "{err}");
    }

    #[tokio::test]
    async fn a_legacy_row_without_a_sealed_password_gives_none() {
        let (_dir, store) = store().await;
        let (_keys, vault) = vault();
        let creds = VaultCredentials::new(store.clone(), vault);
        configure(&store, "spacebattles", "").await;
        let auth = creds.for_provider("spacebattles").await.unwrap().unwrap();
        assert!(auth.creds.password.is_none());
        assert_eq!(auth.creds.cookies.as_deref(), Some("a=1"));
    }

    /// A provider row with these cookies, a password sealed by `sealer`.
    async fn configure_cookies(store: &Store, provider: &str, cookies: &str, sealer: &Vault) {
        store
            .providers()
            .upsert(&NewProviderConfig {
                provider: provider.to_owned(),
                cookies: cookies.to_owned(),
                username: String::new(),
                secret: sealer.seal("hunter2").unwrap(),
                options: serde_json::json!({}),
                updated_at: Timestamp::now(),
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn cookies_sealed_at_rest_are_opened_for_the_engine() {
        let (_dir, store) = store().await;
        let (_keys, vault) = vault();
        let creds = VaultCredentials::new(store.clone(), vault.clone());
        configure_cookies(
            &store,
            "spacebattles",
            &vault.seal("xf_user=1").unwrap(),
            &vault,
        )
        .await;
        let auth = creds.for_provider("spacebattles").await.unwrap().unwrap();
        assert_eq!(auth.creds.cookies.as_deref(), Some("xf_user=1"));
        assert_eq!(auth.creds.password.as_deref(), Some("hunter2"));
    }

    #[tokio::test]
    async fn cookies_stored_as_written_are_used_and_then_sealed_in_place() {
        let (_dir, store) = store().await;
        let (_keys, vault) = vault();
        let creds = VaultCredentials::new(store.clone(), vault.clone());
        configure(&store, "spacebattles", "").await;
        let auth = creds.for_provider("spacebattles").await.unwrap().unwrap();
        assert_eq!(auth.creds.cookies.as_deref(), Some("a=1"));

        // Nothing plain stays at rest: the row now holds a sealed value, and
        // the next engine to ask is given the same cookies from it.
        let row = store
            .providers()
            .get("spacebattles")
            .await
            .unwrap()
            .unwrap();
        assert_ne!(row.cookies, "a=1");
        assert_eq!(vault.unseal(&row.cookies).unwrap().expose_secret(), "a=1");
        let again = creds.for_provider("spacebattles").await.unwrap().unwrap();
        assert_eq!(again.creds.cookies.as_deref(), Some("a=1"));
        assert_eq!(row.username, "someone", "the rest of the row is kept");
    }

    #[tokio::test]
    async fn sealed_cookies_without_their_key_are_refused_for_good() {
        let (_dir, store) = store().await;
        let (_one, one) = vault();
        let (_two, two) = vault();
        configure_cookies(
            &store,
            "spacebattles",
            &one.seal("xf_user=1").unwrap(),
            &one,
        )
        .await;
        let creds = VaultCredentials::new(store.clone(), two);
        let err = creds.for_provider("spacebattles").await.unwrap_err();
        assert_eq!(err.class(), ErrorClass::Permanent, "{err}");
        assert!(err.to_string().contains("spacebattles"), "{err}");
        assert!(!err.to_string().contains("xf_user"), "{err}");
    }
}
