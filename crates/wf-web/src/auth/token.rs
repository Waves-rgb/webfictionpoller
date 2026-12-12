//! Bearer API tokens: SHA-256 at rest, deterministic (index-backed) lookup,
//! constant-time confirmation, and first-use upgrade of tokens imported with
//! legacy bcrypt hashes.

use subtle::ConstantTimeEq;
use wf_core::Result;
use wf_core::ids::UserId;
use wf_core::time::Timestamp;
use wf_store::{ApiToken, Store};

use super::guards::{AuthGuards, looks_like_a_token};

use crate::config::WebConfig;
use crate::util::sha256_hex;

/// One authenticated bearer token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedToken {
    /// Token row id.
    pub id: i64,
    /// Owning user.
    pub user_id: UserId,
    /// `true` when this call upgraded an imported bcrypt token to SHA-256.
    /// The plaintext never changes, so clients notice nothing; this is
    /// surfaced for logging and metrics only.
    pub upgraded: bool,
}

/// Verifies a plaintext bearer token. Tokens expire per
/// [`WebConfig::token_lifetime`]; revoked tokens never verify. An imported
/// legacy token (bcrypt hash at rest) is verified by bcrypt comparison and
/// transparently replaced with its SHA-256 on first use, in place.
pub async fn verify(
    store: &Store,
    plaintext: &str,
    config: &WebConfig,
    guards: &AuthGuards,
    address: &str,
    now: Timestamp,
) -> Result<Option<VerifiedToken>> {
    let hash = sha256_hex(plaintext.as_bytes());
    if let Some(row) = store.tokens().by_hash(&hash).await? {
        // Found by an indexed equality on the hash; say it in constant time
        // too, so the answer never depends on a short-circuiting compare.
        if bool::from(row.token_hash.as_bytes().ct_eq(hash.as_bytes())) && row_is_live(&row, now) {
            touch_throttled(store, &row, now).await?;
            return Ok(Some(VerifiedToken {
                id: row.id,
                user_id: row.user_id,
                upgraded: false,
            }));
        }
        return Ok(None);
    }

    // Legacy path. Imported tokens keep the bcrypt hash the legacy app
    // stored, which cannot be looked up by value: each live one has to be
    // compared against. Only a token of the issued shape can match, and
    // the gate keeps an anonymous caller from ordering that work.
    if !looks_like_a_token(plaintext, &config.token_prefix) {
        return Ok(None);
    }
    let legacy = store.tokens().list_legacy_active().await?;
    if legacy.is_empty() {
        return Ok(None);
    }
    if let Err(wait) = guards.legacy_tokens.admit(address) {
        // Not a verdict on the token: ask the client to try again later.
        return Err(wf_core::Error::RateLimited {
            retry_after: Some(wait),
        });
    }
    for row in &legacy {
        if !row_is_live(row, now) {
            continue;
        }
        let Some(bcrypt_hash) = row.legacy_bcrypt.as_deref() else {
            continue;
        };
        if !crate::auth::password::verify_password(plaintext, bcrypt_hash) {
            continue;
        }
        // Upgraded in place: the same row, id and label, now found by hash.
        store.tokens().set_hash(row.id, &hash).await?;
        touch_throttled(store, row, now).await?;
        tracing::info!(token = row.id, "legacy token upgraded to SHA-256");
        return Ok(Some(VerifiedToken {
            id: row.id,
            user_id: row.user_id,
            upgraded: true,
        }));
    }
    Ok(None)
}

/// Issues a fresh token and returns the plaintext (shown once) together with
/// its row id.
pub async fn issue(
    store: &Store,
    user_id: UserId,
    label: &str,
    device_id: &str,
    config: &WebConfig,
    now: Timestamp,
) -> Result<(String, i64)> {
    let plaintext = crate::util::random_bearer_token(&config.token_prefix);
    let new = wf_store::NewApiToken {
        user_id,
        token_hash: sha256_hex(plaintext.as_bytes()),
        prefix: config.token_prefix.clone(),
        label: label.to_owned(),
        device_id: device_id.to_owned(),
        legacy_bcrypt: None,
        expires_at: config.token_lifetime.map(|lifetime| now.plus(lifetime)),
    };
    let id = store.tokens().issue(&new, now).await?;
    Ok((plaintext, id))
}

fn row_is_live(row: &ApiToken, now: Timestamp) -> bool {
    row.revoked_at.is_none() && row.expires_at.is_none_or(|expires| expires > now)
}

/// Stamps `last_used_at`, throttled to one write per minute per token (the
/// legacy app did the same to protect SQLite's single connection).
async fn touch_throttled(store: &Store, row: &ApiToken, now: Timestamp) -> Result<()> {
    let due = row
        .last_used_at
        .is_none_or(|last| now.diff_micros(last) >= 60 * 1_000_000);
    if due {
        store.tokens().touch_used(row.id, now).await?;
    }
    Ok(())
}

/// Revokes a token for a user (scoped: users only revoke their own).
/// Returns `Ok(false)` when the token does not exist or belongs to someone
/// else — both must be indistinguishable to the caller.
pub async fn revoke_own(store: &Store, user_id: UserId, id: i64, now: Timestamp) -> Result<bool> {
    let rows = store.tokens().list_for_user(user_id).await?;
    if let Some(row) = rows.iter().find(|row| row.id == id) {
        return store.tokens().revoke(row.id, now).await;
    }
    Ok(false)
}
