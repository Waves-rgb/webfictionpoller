//! Password hashing: argon2id for new hashes; legacy bcrypt hashes are
//! verified and transparently upgraded on login.

use argon2::password_hash::{PasswordHasher, PasswordVerifier};
use argon2::Argon2;
use wf_core::{Error, Result};

/// Hashes a password with argon2id (default parameters, random salt) into a
/// PHC string.
pub fn hash_password(password: &str) -> Result<String> {
    let hashed = Argon2::default()
        .hash_password(password.as_bytes())
        .map_err(|e| Error::Other(format!("argon2 hash: {e}")))?;
    Ok(hashed.to_string())
}

/// `true` when the stored hash is a legacy bcrypt string (`$2a$`, `$2b$`,
/// `$2y$` prefix).
#[must_use]
pub fn is_legacy_bcrypt(hash: &str) -> bool {
    hash.starts_with("$2a$") || hash.starts_with("$2b$") || hash.starts_with("$2y$")
}

/// Verifies `password` against a PHC string (argon2id) or a legacy bcrypt
/// hash. Unknown hash formats verify as failures.
pub fn verify_password(password: &str, hash: &str) -> bool {
    if is_legacy_bcrypt(hash) {
        return bcrypt::verify(password, hash).unwrap_or(false);
    }
    if hash.starts_with("$argon2") {
        return Argon2::default()
            .verify_password(password.as_bytes(), hash)
            .is_ok();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argon2_roundtrip() {
        let hash = hash_password("correct horse").unwrap();
        assert!(hash.starts_with("$argon2id$"));
        assert!(verify_password("correct horse", &hash));
        assert!(!verify_password("wrong", &hash));
    }

    #[test]
    fn legacy_bcrypt_detected_and_verified() {
        let hash = bcrypt::hash("legacy-password", 4).unwrap();
        assert!(is_legacy_bcrypt(&hash));
        assert!(verify_password("legacy-password", &hash));
        assert!(!is_legacy_bcrypt(&hash_password("x").unwrap()));
    }

    #[test]
    fn unknown_format_fails() {
        assert!(!verify_password("x", "not-a-hash"));
    }
}
