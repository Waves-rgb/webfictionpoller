//! Bearer API tokens: SHA-256 at rest, deterministic (index-backed) lookup,
//! constant-time confirmation, and first-use upgrade of tokens imported with
//! legacy bcrypt hashes.

use subtle::ConstantTimeEq;
use wf_core::Result;
use wf_core::ids::UserId;
use wf_core::time::Timestamp;
use wf_store::{ApiToken, NewApiToken, Store};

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
/// transparently replaced with a SHA-256 row on first use.
pub async fn verify(
    store: &Store,
    plaintext: &str,
    _config: &WebConfig,
    now: Timestamp,
) -> Result<Option<VerifiedToken>> {
    if plaintext.is_empty() {
        return Ok(None);
    }
    let hash = sha256_hex(plaintext.as_bytes());
    if let Some(row) = store.tokens().by_hash(&hash).await? {
        // The DB found the row by an indexed equality on the hash; confirm in
        // constant time that the stored value is exactly the computed hash.
        let matches = row.token_hash.as_bytes().ct_eq(hash.as_bytes());
        if bool::from(matches) && row_is_live(&row, now) {
            touch_throttled(store, &row, now).await?;
            return Ok(Some(VerifiedToken {
                id: row.id,
                user_id: row.user_id,
                upgraded: false,
            }));
        }
        return Ok(None);
    }

    // Legacy path: imported tokens keep their bcrypt hash (copied verbatim in
    // `legacy_bcrypt`; the importer also mirrors it into `token_hash`, which
    // is why the SHA-256 lookup above misses). Verify each candidate with
    // bcrypt and upgrade the match to a SHA-256 row on first use. The legacy
    // set is tiny and shrinks every time a token is used.
    let legacy = crate::store_ext::legacy_tokens(store).await?;
    for row in legacy {
        let Some(bcrypt_hash) = row
            .legacy_bcrypt
            .as_deref()
            .or(Some(row.token_hash.as_str()))
        else {
            continue;
        };
        if !crate::auth::password::verify_password(plaintext, bcrypt_hash) {
            continue;
        }
        if !row_is_live(&row, now) {
            continue;
        }
        let replacement = NewApiToken {
            user_id: row.user_id,
            token_hash: hash.clone(),
            prefix: row.prefix.clone(),
            label: row.label.clone(),
            device_id: row.device_id.clone(),
            legacy_bcrypt: None,
            expires_at: row.expires_at,
        };
        store.tokens().revoke(row.id, now).await?;
        let new_id = store.tokens().issue(&replacement, now).await?;
        return Ok(Some(VerifiedToken {
            id: new_id,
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
    let new = NewApiToken {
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
