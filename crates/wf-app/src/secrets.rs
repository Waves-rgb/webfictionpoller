//! The vault: the one key that opens what is kept sealed at rest.
//!
//! The legacy app kept a 32-byte key in a file (`SECRET_KEY_PATH`, mode
//! 0600 under a 0700 directory), generated it on first start, and sealed a
//! provider password as `hex(nonce ‖ ciphertext ‖ tag)`: AES-256-GCM with a
//! fresh 12-byte nonce and no associated data (`internal/crypto/vault.go`).
//! The importer carries those strings over untouched, so the same key file
//! is what opens them here; new secrets are sealed the same way, so a
//! database stays readable by either version for as long as a rollback is
//! possible.
//!
//! The key reaches no log, error or `Debug` line, and is zeroized when the
//! last clone of the vault is dropped.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use rand::RngExt;
use secrecy::{ExposeSecret, SecretBox, SecretString};
use sha2::{Digest, Sha256};
use wf_core::{Error, Result};
use zeroize::Zeroize;

/// The key length in bytes: what the key file holds.
pub const KEY_LEN: usize = 32;

/// The GCM nonce length in bytes.
const NONCE_LEN: usize = 12;

const HEX: &[u8; 16] = b"0123456789abcdef";

/// Seals and opens secrets with the deployment's key.
#[derive(Clone)]
pub struct Vault {
    key: SecretBox<[u8]>,
    key_file: PathBuf,
}

impl std::fmt::Debug for Vault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The key itself is never written out.
        f.debug_struct("Vault")
            .field("key_file", &self.key_file)
            .finish_non_exhaustive()
    }
}

impl Vault {
    /// Opens the vault over the key file at `path`, generating the key the
    /// first time.
    ///
    /// # Errors
    /// [`Error::InvalidInput`] when the file exists and is not a key: the
    /// legacy app overwrote such a file, and every secret sealed with the
    /// old key was lost with it, so this refuses instead. I/O errors
    /// propagate.
    pub fn open(path: &Path) -> Result<Self> {
        let key = match fs::read(path) {
            Ok(bytes) if bytes.len() == KEY_LEN => bytes,
            Ok(mut bytes) => {
                let found = bytes.len();
                bytes.zeroize();
                return Err(Error::invalid(format!(
                    "{} holds {found} bytes, not a {KEY_LEN}-byte key: move it aside if a new key \
                     is wanted, keeping in mind that nothing sealed with it will open again",
                    path.display()
                )));
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => generate(path)?,
            Err(err) => return Err(Error::Io(format!("{}: {err}", path.display()))),
        };
        let vault = Self {
            key: SecretBox::new(key.into_boxed_slice()),
            key_file: path.to_path_buf(),
        };
        if readable_by_others(path) {
            tracing::warn!(
                key_file = %path.display(),
                "the secret key is readable beyond its owner; chmod 600 is due"
            );
        }
        Ok(vault)
    }

    /// Where the key is kept.
    #[must_use]
    pub fn key_file(&self) -> &Path {
        &self.key_file
    }

    /// Seals `plaintext` in the legacy format. An empty secret seals to an
    /// empty string, as it did before.
    ///
    /// # Errors
    /// [`Error::Storage`] in the never-expected case the cipher refuses.
    pub fn seal(&self, plaintext: &str) -> Result<String> {
        if plaintext.is_empty() {
            return Ok(String::new());
        }
        let cipher = self.cipher()?;
        let mut nonce = [0u8; NONCE_LEN];
        rand::rng().fill(&mut nonce);
        let sealed = cipher
            .encrypt(
                &Nonce::from(nonce),
                Payload {
                    msg: plaintext.as_bytes(),
                    aad: &[],
                },
            )
            .map_err(|_| Error::storage("sealing a secret failed"))?;
        let mut blob = Vec::with_capacity(NONCE_LEN + sealed.len());
        blob.extend_from_slice(&nonce);
        blob.extend_from_slice(&sealed);
        Ok(hex_encode(&blob))
    }

    /// Opens a secret sealed by [`Vault::seal`] or by the legacy app, and
    /// hands it back as a secret string.
    ///
    /// # Errors
    /// [`Error::InvalidInput`] when the string is not a sealed secret, is
    /// too short to hold a nonce, or does not open: it was sealed with
    /// another key, or is damaged. The message never carries key or
    /// plaintext.
    pub fn unseal(&self, sealed: &str) -> Result<SecretString> {
        if sealed.is_empty() {
            return Ok(SecretString::from(String::new()));
        }
        let blob = hex_decode(sealed)?;
        if blob.len() <= NONCE_LEN {
            return Err(Error::invalid(
                "a sealed secret is too short to hold a nonce and a tag",
            ));
        }
        let (nonce, ciphertext) = blob.split_at(NONCE_LEN);
        let mut nonce_bytes = [0u8; NONCE_LEN];
        nonce_bytes.copy_from_slice(nonce);
        let plain = self
            .cipher()?
            .decrypt(
                &Nonce::from(nonce_bytes),
                Payload {
                    msg: ciphertext,
                    aad: &[],
                },
            )
            .map_err(|_| {
                Error::invalid(
                    "a sealed secret did not open: it was sealed with another key, or is damaged",
                )
            })?;
        match String::from_utf8(plain) {
            Ok(text) => Ok(SecretString::from(text)),
            Err(err) => {
                let mut bytes = err.into_bytes();
                bytes.zeroize();
                Err(Error::Parse("a sealed secret is not UTF-8 text".to_owned()))
            }
        }
    }

    /// A 32-byte key for another purpose, derived from this one. Sealing two
    /// kinds of secret with one raw key would let a blob of one kind be
    /// offered to the other; derivation keeps them apart without a second
    /// key file to back up.
    ///
    /// # Errors
    /// Never with this crate's hasher; the result type keeps call sites
    /// uniform.
    pub fn derive(&self, purpose: &str) -> Result<SecretBox<[u8]>> {
        let mut hasher = Sha256::new();
        hasher.update(b"webfictionpoller/v1\x00");
        hasher.update(purpose.as_bytes());
        hasher.update(b"\x00");
        hasher.update(self.key.expose_secret());
        Ok(SecretBox::new(
            hasher.finalize().to_vec().into_boxed_slice(),
        ))
    }

    fn cipher(&self) -> Result<Aes256Gcm> {
        Aes256Gcm::new_from_slice(self.key.expose_secret())
            .map_err(|_| Error::invalid("the secret key is not 32 bytes"))
    }
}

/// Writes a fresh key to `path` and returns it. The file is created beside
/// its place with mode 0600 and renamed into position, so a reader never
/// sees a half-written key and a crash leaves no key at all rather than a
/// short one.
fn generate(path: &Path) -> Result<Vec<u8>> {
    let mut key = vec![0u8; KEY_LEN];
    rand::rng().fill(key.as_mut_slice());
    if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        set_private_dir(&mut builder);
        builder
            .create(dir)
            .map_err(|err| Error::Io(format!("{}: {err}", dir.display())))?;
    }
    let mut staging = path.as_os_str().to_os_string();
    staging.push(format!(".{}.tmp", std::process::id()));
    let staging = PathBuf::from(staging);
    let write = (|| -> std::io::Result<()> {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        set_private_file(&mut options);
        let mut file = options.open(&staging)?;
        file.write_all(&key)?;
        file.sync_all()
    })();
    if let Err(err) = write {
        let _ = fs::remove_file(&staging);
        return Err(Error::Io(format!(
            "writing the secret key {}: {err}",
            staging.display()
        )));
    }
    if let Err(err) = fs::rename(&staging, path) {
        let _ = fs::remove_file(&staging);
        return Err(Error::Io(format!(
            "putting the secret key at {}: {err}",
            path.display()
        )));
    }
    tracing::info!(key_file = %path.display(), "generated a new secret key");
    Ok(key)
}

/// Whether a file lets anyone but its owner read it.
#[cfg(unix)]
fn readable_by_others(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    fs::metadata(path).is_ok_and(|meta| meta.permissions().mode() & 0o077 != 0)
}

#[cfg(not(unix))]
fn readable_by_others(_path: &Path) -> bool {
    false
}

#[cfg(unix)]
fn set_private_dir(builder: &mut fs::DirBuilder) {
    use std::os::unix::fs::DirBuilderExt as _;
    builder.mode(0o700);
}

#[cfg(not(unix))]
fn set_private_dir(_builder: &mut fs::DirBuilder) {}

#[cfg(unix)]
fn set_private_file(options: &mut fs::OpenOptions) {
    use std::os::unix::fs::OpenOptionsExt as _;
    options.mode(0o600);
}

#[cfg(not(unix))]
fn set_private_file(_options: &mut fs::OpenOptions) {}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(HEX[usize::from(byte >> 4)] as char);
        out.push(HEX[usize::from(byte & 0x0f)] as char);
    }
    out
}

/// The value of one hex digit.
fn hex_value(digit: u8) -> Result<u8> {
    match digit {
        b'0'..=b'9' => Ok(digit - b'0'),
        b'a'..=b'f' => Ok(digit - b'a' + 10),
        b'A'..=b'F' => Ok(digit - b'A' + 10),
        _ => Err(Error::invalid("a sealed secret is not valid hex")),
    }
}

/// Decodes hex as the legacy `encoding/hex` did: either case, no whitespace.
fn hex_decode(text: &str) -> Result<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return Err(Error::invalid("a sealed secret is not valid hex"));
    }
    text.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| Ok(hex_value(pair[0])? << 4 | hex_value(pair[1])?))
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("wfp-vault-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn seals_and_opens_in_the_legacy_shape() {
        let dir = scratch("roundtrip");
        let vault = Vault::open(&dir.join("nested/secret.key")).expect("vault");
        let sealed = vault.seal("hunter2").expect("sealed");
        assert_eq!(sealed.len(), (NONCE_LEN + "hunter2".len() + 16) * 2);
        assert!(sealed.chars().all(|c| c.is_ascii_hexdigit()), "{sealed}");
        assert_eq!(
            vault.unseal(&sealed).expect("opened").expose_secret(),
            "hunter2"
        );
        // The same secret seals differently every time: a fresh nonce.
        assert_ne!(vault.seal("hunter2").unwrap(), sealed);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_empty_secret_is_an_empty_string() {
        let vault = Vault::open(&scratch("empty").join("secret.key")).unwrap();
        assert_eq!(vault.seal("").unwrap(), "");
        assert_eq!(vault.unseal("").unwrap().expose_secret(), "");
    }

    /// Sealed by the legacy Go program for this test: key `00..1f`, nonce
    /// `a0..ab`, `aes.NewCipher(key)` + `cipher.NewGCM` +
    /// `aead.Seal(nonce, nonce, []byte("correct horse"), nil)`, hex-encoded.
    #[test]
    fn opens_what_the_legacy_program_sealed() {
        let dir = scratch("legacy");
        let path = dir.join("secret.key");
        fs::create_dir_all(&dir).unwrap();
        let key: Vec<u8> = (0u8..=31).collect();
        fs::write(&path, &key).unwrap();
        let vault = Vault::open(&path).unwrap();
        let sealed = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/legacy-sealed.txt"),
        )
        .unwrap();
        let sealed = sealed.trim();
        assert_eq!(
            vault.unseal(sealed).unwrap().expose_secret(),
            "correct horse"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn another_key_or_a_damaged_blob_does_not_open() {
        let dir = scratch("wrong-key");
        let first = Vault::open(&dir.join("one.key")).unwrap();
        let sealed = first.seal("hunter2").unwrap();
        let second = Vault::open(&dir.join("two.key")).unwrap();
        let err = second.unseal(&sealed).unwrap_err().to_string();
        assert!(err.contains("another key"), "{err}");
        assert!(!err.contains("hunter2"), "{err}");

        let mut damaged = sealed.clone();
        let last = damaged.pop().unwrap_or_default();
        damaged.push(if last == '0' { '1' } else { '0' });
        assert!(first.unseal(&damaged).is_err());

        assert!(first.unseal("zz").is_err(), "not hex");
        assert!(first.unseal("abc").is_err(), "odd length");
        assert!(
            first.unseal("aabbccddeeff00112233").is_err(),
            "no room for a tag"
        );
    }

    #[test]
    fn a_key_file_is_generated_once_and_kept_private() {
        let dir = scratch("generate");
        let path = dir.join("deep/inside/secret.key");
        let first = Vault::open(&path).unwrap();
        assert_eq!(fs::read(&path).unwrap().len(), KEY_LEN);
        let second = Vault::open(&path).unwrap();
        let sealed = first.seal("hunter2").unwrap();
        assert_eq!(second.unseal(&sealed).unwrap().expose_secret(), "hunter2");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(
                fs::metadata(path.parent().unwrap())
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_malformed_key_file_is_refused_and_left_alone() {
        let dir = scratch("malformed");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("secret.key");
        fs::write(&path, b"too short").unwrap();
        let err = Vault::open(&path).unwrap_err().to_string();
        assert!(err.contains("9 bytes"), "{err}");
        assert_eq!(fs::read(&path).unwrap(), b"too short");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn derived_keys_are_stable_distinct_and_32_bytes() {
        let dir = scratch("derive");
        let vault = Vault::open(&dir.join("secret.key")).unwrap();
        let again = Vault::open(&dir.join("secret.key")).unwrap();
        let tokens = vault.derive("atsu tokens").unwrap();
        let other = vault.derive("something else").unwrap();
        assert_eq!(tokens.expose_secret().len(), 32);
        assert_eq!(
            tokens.expose_secret(),
            again.derive("atsu tokens").unwrap().expose_secret()
        );
        assert_ne!(tokens.expose_secret(), other.expose_secret());
        assert_ne!(tokens.expose_secret(), vault.key.expose_secret());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_debug_line_never_shows_the_key() {
        let dir = scratch("debug");
        let vault = Vault::open(&dir.join("secret.key")).unwrap();
        let line = format!("{vault:?}");
        assert!(line.contains("secret.key"), "{line}");
        // Neither the first bytes in hex nor the whole key as decimal
        // digits is anywhere in the line.
        let key = vault.key.expose_secret();
        assert!(!line.contains(&hex_encode(&key[..4])), "{line}");
        let digits: String = key.iter().map(u8::to_string).collect();
        assert!(!line.contains(&digits), "{line}");
        let _ = fs::remove_dir_all(&dir);
    }
}
