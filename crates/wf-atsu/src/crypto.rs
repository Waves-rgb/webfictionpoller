//! Secret encryption at rest.
//!
//! Tokens live as JSON inside `sync_accounts.secret`, encrypted with
//! AES-256-GCM (the workspace `aes-gcm` crate): a fresh random 96-bit nonce
//! per message, the ciphertext with its 128-bit tag, and the account id bound
//! as associated data so a ciphertext cannot be replayed for another account.
//! The wire format is base64(`nonce || ciphertext`).
//!
//! The key comes from the application as raw secret bytes and is held in a
//! zeroizing [`SecretBox`]; decrypted plaintexts are zeroized by the callers
//! once parsed.

use aes_gcm::Aes256Gcm;
use aes_gcm::aead::{Aead, KeyInit, Payload};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use rand::RngExt;
use secrecy::{ExposeSecret, SecretBox};
use wf_core::{Error, Result};

use crate::PROVIDER;

/// AES-256 key length in bytes.
pub const KEY_LEN: usize = 32;

/// GCM nonce length in bytes (96 bits, the recommended size).
const NONCE_LEN: usize = 12;

/// Encrypts and authenticates atsu.moe secrets with AES-256-GCM.
/// Cheap to clone; every clone zeroizes its own key copy on drop.
#[derive(Clone)]
pub struct SecretCipher {
    key: SecretBox<[u8]>,
}

impl std::fmt::Debug for SecretCipher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretCipher").finish_non_exhaustive()
    }
}

impl SecretCipher {
    /// Takes ownership of a 32-byte key. The key is zeroized when the cipher
    /// (and every clone of the box) is dropped.
    ///
    /// # Errors
    /// [`Error::InvalidInput`] when the key is not exactly 32 bytes.
    pub fn new(key: SecretBox<[u8]>) -> Result<Self> {
        if key.expose_secret().len() != KEY_LEN {
            return Err(Error::invalid(format!(
                "atsu secret key must be {KEY_LEN} bytes, got {}",
                key.expose_secret().len()
            )));
        }
        Ok(Self { key })
    }

    /// Encrypts `plaintext` for one account. Every call uses a fresh random
    /// nonce, so encrypting the same plaintext twice yields different blobs.
    ///
    /// # Errors
    /// [`Error::Storage`] when the AEAD refuses the (never expected) input
    /// lengths.
    pub fn encrypt(&self, account_id: i64, plaintext: &[u8]) -> Result<String> {
        let cipher = self.cipher()?;
        let mut nonce_bytes = [0u8; NONCE_LEN];
        rand::rng().fill(&mut nonce_bytes);
        let nonce = aes_gcm::Nonce::from(nonce_bytes);
        let ciphertext = cipher
            .encrypt(
                &nonce,
                Payload {
                    msg: plaintext,
                    aad: &Self::aad(account_id),
                },
            )
            .map_err(|e| Error::storage(format!("atsu secret encryption failed: {e}")))?;

        let mut blob = Vec::with_capacity(NONCE_LEN + ciphertext.len());
        blob.extend_from_slice(&nonce_bytes);
        blob.extend_from_slice(&ciphertext);
        Ok(B64.encode(blob))
    }

    /// Decrypts a blob produced by [`SecretCipher::encrypt`]. The account id
    /// must match the one used at encryption time.
    ///
    /// # Errors
    /// [`Error::Storage`] when the blob is malformed or fails authentication
    /// (wrong key, corrupted blob, or a ciphertext moved between accounts).
    /// The error message never contains secret material.
    pub fn decrypt(&self, account_id: i64, blob: &str) -> Result<Vec<u8>> {
        let bytes = B64
            .decode(blob.as_bytes())
            .map_err(|e| Error::storage(format!("atsu secret blob is not valid base64: {e}")))?;
        if bytes.len() <= NONCE_LEN {
            return Err(Error::storage("atsu secret blob is truncated"));
        }
        let (nonce_prefix, ciphertext) = bytes.split_at(NONCE_LEN);
        let mut nonce_bytes = [0u8; NONCE_LEN];
        nonce_bytes.copy_from_slice(nonce_prefix);
        let nonce = aes_gcm::Nonce::from(nonce_bytes);
        let cipher = self.cipher()?;
        cipher
            .decrypt(
                &nonce,
                Payload {
                    msg: ciphertext,
                    aad: &Self::aad(account_id),
                },
            )
            .map_err(|_| {
                Error::storage("atsu secret failed authentication (wrong key or moved ciphertext)")
            })
    }

    fn cipher(&self) -> Result<Aes256Gcm> {
        Aes256Gcm::new_from_slice(self.key.expose_secret())
            .map_err(|e| Error::invalid(format!("atsu secret key rejected: {e}")))
    }

    /// Associated data binding the blob to one account row.
    fn aad(account_id: i64) -> Vec<u8> {
        format!("{PROVIDER}:account:{account_id}").into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use secrecy::SecretBox;

    use super::*;

    fn key(byte: u8) -> SecretBox<[u8]> {
        SecretBox::new(vec![byte; 32].into_boxed_slice())
    }

    #[test]
    fn round_trip_and_fresh_nonce() {
        let cipher = SecretCipher::new(key(0x42)).unwrap();
        let blob1 = cipher
            .encrypt(7, b"{\"access_token\":\"atsu_at_x\"}")
            .unwrap();
        let blob2 = cipher
            .encrypt(7, b"{\"access_token\":\"atsu_at_x\"}")
            .unwrap();
        assert_ne!(blob1, blob2, "fresh nonce per message");
        assert_ne!(blob1, "{\"access_token\":\"atsu_at_x\"}");
        assert!(
            !blob1.contains("atsu_at_x"),
            "ciphertext is not base64 plaintext"
        );

        let plain = cipher.decrypt(7, &blob1).unwrap();
        assert_eq!(plain, b"{\"access_token\":\"atsu_at_x\"}");
    }

    #[test]
    fn wrong_key_fails() {
        let cipher = SecretCipher::new(key(0x42)).unwrap();
        let blob = cipher.encrypt(7, b"hunter2").unwrap();
        let other = SecretCipher::new(key(0x43)).unwrap();
        let err = other.decrypt(7, &blob).unwrap_err();
        assert!(err.to_string().contains("authentication"), "{err}");
        // The failure message must not leak the plaintext.
        assert!(!err.to_string().contains("hunter2"));
    }

    #[test]
    fn moved_ciphertext_fails() {
        let cipher = SecretCipher::new(key(0x42)).unwrap();
        let blob = cipher.encrypt(7, b"secret").unwrap();
        let err = cipher.decrypt(8, &blob).unwrap_err();
        assert!(err.to_string().contains("authentication"), "{err}");
    }

    #[test]
    fn wrong_key_length_rejected() {
        assert!(SecretCipher::new(SecretBox::new(vec![1u8; 16].into_boxed_slice())).is_err());
        assert!(SecretCipher::new(SecretBox::new(vec![1u8; 64].into_boxed_slice())).is_err());
    }

    #[test]
    fn corrupted_blob_fails() {
        let cipher = SecretCipher::new(key(0x42)).unwrap();
        let mut blob = cipher.encrypt(7, b"secret").unwrap();
        blob.pop();
        assert!(cipher.decrypt(7, &blob).is_err());
        assert!(cipher.decrypt(7, "not base64!").is_err());
        assert!(cipher.decrypt(7, "AAAA").is_err());
    }
}
