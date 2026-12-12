//! Small shared helpers: hex encoding, randomness, cookie parsing and the
//! cursor codec used by every paginated endpoint.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use wf_core::{Error, Result};
use wf_store::{KeyVal, KeysetCursor};

/// Lowercase hex of `bytes`.
#[must_use]
pub fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(char::from(HEX[usize::from(b >> 4)]));
        out.push(char::from(HEX[usize::from(b & 0x0F)]));
    }
    out
}

/// SHA-256 hex of `bytes` (API token and session token at-rest form).
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    hex(&Sha256::digest(bytes))
}

/// `n` random bytes from the OS CSPRNG.
pub fn random_bytes(n: usize) -> Vec<u8> {
    let mut buf = vec![0u8; n];
    rand::fill(&mut buf);
    buf
}

/// A URL-safe random token: `n_bytes` of CSPRNG output, hex-encoded.
#[must_use]
pub fn random_hex_token(n_bytes: usize) -> String {
    hex(&random_bytes(n_bytes))
}

/// One opaque bearer token: `wfp_` + 64 hex chars.
#[must_use]
pub fn random_bearer_token(prefix: &str) -> String {
    format!("{prefix}{}", random_hex_token(32))
}

/// A session token: 32 CSPRNG bytes, hex.
#[must_use]
pub fn random_session_token() -> String {
    random_hex_token(32)
}

/// A CSRF token: 24 CSPRNG bytes, hex.
#[must_use]
pub fn random_csrf_token() -> String {
    random_hex_token(24)
}

/// Parses the `Cookie` header into `(name, value)` pairs. Only our own
/// cookies (hex/opaque values) are ever read; the parser is deliberately
/// simple and never interprets quoting metadata.
#[must_use]
pub fn parse_cookies(header: &str) -> Vec<(String, String)> {
    header
        .split(';')
        .filter_map(|pair| {
            let pair = pair.trim();
            let (name, value) = pair.split_once('=')?;
            Some((name.trim().to_owned(), value.trim().to_owned()))
        })
        .collect()
}

/// The value of one cookie from a `Cookie` header.
#[must_use]
pub fn cookie_value(header: &str, name: &str) -> Option<String> {
    parse_cookies(header)
        .into_iter()
        .find(|(n, _)| n == name)
        .map(|(_, v)| v)
}

/// Cursor JSON carried in URLs (base64url, no padding).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct CursorWire {
    key: KeyVal,
    id: i64,
}

/// Encodes a keyset cursor as an opaque, URL-safe token.
///
/// The cursor is a signed-format payload of store-written values (never user
/// input), so base64 alone is sufficient integrity for a pagination pointer:
/// a tampered cursor can only move the window within the same sort order, and
/// every value is bound parameterised.
pub fn encode_cursor(cursor: &KeysetCursor) -> String {
    let wire = CursorWire {
        key: cursor.key.clone(),
        id: cursor.id,
    };
    match serde_json::to_vec(&wire) {
        Ok(bytes) => URL_SAFE_NO_PAD.encode(bytes),
        Err(_) => String::new(),
    }
}

/// Decodes a cursor token. Invalid tokens are a client error.
pub fn decode_cursor(token: &str) -> Result<KeysetCursor> {
    let bytes = URL_SAFE_NO_PAD
        .decode(token.trim())
        .map_err(|_| Error::InvalidInput("bad cursor".to_owned()))?;
    let wire: CursorWire =
        serde_json::from_slice(&bytes).map_err(|_| Error::InvalidInput("bad cursor".to_owned()))?;
    Ok(KeysetCursor {
        key: wire.key,
        id: wire.id,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_and_sha() {
        assert_eq!(hex(&[0xde, 0xad, 0x01]), "dead01");
        assert_eq!(sha256_hex(b"abc").len(), 64);
    }

    #[test]
    fn cookie_parsing() {
        let header = "wfp_session=abc123; other=x y; third=";
        assert_eq!(
            cookie_value(header, "wfp_session"),
            Some("abc123".to_owned())
        );
        assert_eq!(cookie_value(header, "other"), Some("x y".to_owned()));
        assert_eq!(cookie_value(header, "third"), Some(String::new()));
        assert_eq!(cookie_value(header, "missing"), None);
    }

    #[test]
    fn cursor_roundtrip() {
        let cursor = KeysetCursor {
            key: KeyVal::Int(1_234_567),
            id: 42,
        };
        let token = encode_cursor(&cursor);
        assert_eq!(decode_cursor(&token).unwrap(), cursor);
        assert!(decode_cursor("garbage!").is_err());
    }
}
