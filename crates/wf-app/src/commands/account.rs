//! `user` and `provider`: the account, and what the sites are told.
//!
//! Passwords are read from standard input, so they never appear in a shell
//! history or in the process list:
//!
//! ```text
//! printf '%s\n' "$PASSWORD" | webfictionpoller user add qed
//! ```

use std::io::Read as _;

use wf_core::time::Timestamp;
use wf_core::{Error, Result};
use wf_store::{NewProviderConfig, NewUser, ProviderConfig};
use wf_web::auth::password::hash_password;

use crate::app::open_store;
use crate::cli::{ProviderCommand, UserCommand};
use crate::config::Config;
use crate::secrets::Vault;

/// The first line of standard input, without its line ending. Never empty.
fn secret_from_stdin(what: &str) -> Result<String> {
    let mut text = String::new();
    std::io::stdin()
        .read_to_string(&mut text)
        .map_err(|err| Error::Io(format!("reading the {what}: {err}")))?;
    let line = text
        .lines()
        .next()
        .unwrap_or_default()
        .trim_end_matches('\r')
        .to_owned();
    if line.is_empty() {
        return Err(Error::invalid(format!(
            "the {what} is empty: pass it on standard input"
        )));
    }
    Ok(line)
}

/// Creates the account, or sets its password.
///
/// # Errors
/// When the store cannot be opened, the password is empty, the account
/// exists already (`add`) or does not (`set-password`).
pub async fn user(config: &Config, action: UserCommand) -> Result<()> {
    let store = open_store(config).await?;
    let outcome = match action {
        UserCommand::Ls => {
            for user in store.users().list().await? {
                println!("{}", user.username);
            }
            Ok(())
        }
        UserCommand::Add { name } => {
            if name.trim().is_empty() {
                return Err(Error::invalid("the account needs a name"));
            }
            let password = secret_from_stdin("password")?;
            let created = store
                .users()
                .create_first(
                    &NewUser {
                        username: name.clone(),
                        password_hash: hash_password(&password)?,
                    },
                    Timestamp::now(),
                )
                .await?;
            if created.is_none() {
                Err(Error::invalid(format!(
                    "an account exists already: use `user set-password {name}`"
                )))
            } else {
                println!("created the account {name}");
                Ok(())
            }
        }
        UserCommand::SetPassword { name } => {
            let password = secret_from_stdin("password")?;
            let Some(user) = store.users().by_name(&name).await? else {
                return Err(Error::NotFound(format!("no account is named {name}")));
            };
            store
                .users()
                .set_password(user.id, &hash_password(&password)?)
                .await?;
            println!("set the password of {name}");
            Ok(())
        }
    };
    store.close().await;
    outcome
}

/// What a provider is configured with now; empty where it is not.
fn configured(existing: Option<&ProviderConfig>) -> (String, String, String, serde_json::Value) {
    existing.map_or_else(
        || {
            (
                String::new(),
                String::new(),
                String::new(),
                serde_json::json!({}),
            )
        },
        |row| {
            (
                row.cookies.clone(),
                row.username.clone(),
                row.secret.clone(),
                row.options.clone(),
            )
        },
    )
}

/// Lists the providers, or sets what one is given. A password is sealed by
/// the vault before it is stored; it is never written as it was typed.
///
/// # Errors
/// When the store or the vault cannot be opened, nothing was given to set,
/// or the password could not be read.
pub async fn provider(config: &Config, action: ProviderCommand) -> Result<()> {
    let store = open_store(config).await?;
    let outcome = match action {
        ProviderCommand::Ls => {
            let providers = store.providers().list().await?;
            if providers.is_empty() {
                println!("no provider is configured");
            }
            for provider in &providers {
                println!(
                    "{:<22} cookies {:<3} username {:<16} password {}",
                    provider.provider,
                    yes_no(!provider.cookies.is_empty()),
                    if provider.username.is_empty() {
                        "-"
                    } else {
                        &provider.username
                    },
                    yes_no(!provider.secret.is_empty())
                );
            }
            Ok(())
        }
        ProviderCommand::Set {
            provider,
            cookies,
            username,
            password_stdin,
            clear_password,
        } => {
            if cookies.is_none() && username.is_none() && !password_stdin && !clear_password {
                return Err(Error::invalid(
                    "nothing to set: give --cookies, --username, --password-stdin or \
                     --clear-password",
                ));
            }
            if password_stdin && clear_password {
                return Err(Error::invalid(
                    "--password-stdin and --clear-password contradict each other",
                ));
            }
            let (was_cookies, was_username, was_secret, was_options) =
                configured(store.providers().get(&provider).await?.as_ref());
            // Cookies are sealed before they are stored, like the password.
            let cookies = match cookies {
                Some(cookies) => Some(Vault::open(&config.paths.secret_key)?.seal(&cookies)?),
                None => Some(was_cookies),
            };
            let secret = if password_stdin {
                let password = secret_from_stdin("password")?;
                Vault::open(&config.paths.secret_key)?.seal(&password)?
            } else if clear_password {
                String::new()
            } else {
                was_secret
            };
            store
                .providers()
                .upsert(&NewProviderConfig {
                    provider: provider.clone(),
                    cookies: cookies.unwrap_or_default(),
                    username: username.unwrap_or(was_username),
                    secret,
                    options: was_options,
                    updated_at: Timestamp::now(),
                })
                .await?;
            println!("set {provider}");
            Ok(())
        }
    };
    store.close().await;
    outcome
}

fn yes_no(yes: bool) -> &'static str {
    if yes { "yes" } else { "no" }
}
