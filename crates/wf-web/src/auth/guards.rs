//! In-memory guards around the expensive password checks: what a request
//! that presents the wrong credentials may cost, and how often.
//!
//! Every password check here is deliberately slow (argon2id for accounts,
//! bcrypt for tokens imported from the legacy app). That protects stored
//! hashes and penalises guessing — but only if a caller cannot turn it into
//! a bill the server pays on demand:
//!
//! - [`LegacyGate`] bounds how often the legacy-bcrypt token path runs at
//!   all. On a SHA-256 miss it would otherwise compare a made-up token
//!   against every imported hash, unauthenticated, on every request.
//! - [`LoginThrottle`] (in the parent module) locks an account and address
//!   after repeated failures; [`BasicAuth`] routes OPDS guesses through it
//!   and remembers a verified credential briefly, so a reader page asking
//!   for fifty images does not pay fifty password checks.
//! - [`TimingEqualiser`] makes "no such user" cost what "wrong password"
//!   costs, so account names cannot be told apart by the clock.
//!
//! All of this state is per process and bounded; a restart clears it, which
//! for a self-hosted instance is the right trade.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use sha2::Digest as _;
use wf_core::Result;
use wf_core::ids::UserId;
use wf_core::time::Timestamp;
use wf_store::Store;

use super::{LoginThrottle, Throttle};
use crate::config::WebConfig;

/// The guards one instance keeps: what a bad credential may cost, and how
/// often.
#[derive(Debug, Default)]
pub struct AuthGuards {
    /// Slows repeated failures per `(account, address)`.
    pub throttle: LoginThrottle,
    /// Bounds the legacy-bcrypt token path.
    pub legacy_tokens: LegacyGate,
    /// Remembers verified Basic credentials.
    pub basic: BasicAuth,
    /// Equalises the cost of "no such user".
    pub burn: TimingEqualiser,
}

/// How many entries a guard keeps before it drops what has gone stale.
const MAX_TRACKED: usize = 10_000;

/// The slot, or its remaining content when a panic poisoned it: a guard
/// fails open rather than locking everybody out.
fn lock<T>(slot: &Mutex<T>) -> MutexGuard<'_, T> {
    slot.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A password check a request pays for without learning anything: a
/// verification of a known-wrong password against the hash of a random one.
#[derive(Debug, Default)]
pub struct TimingEqualiser {
    hash: OnceLock<String>,
}

impl TimingEqualiser {
    /// Pays for one password check. The hash is built on first use, so an
    /// instance that never sees a bad login never builds it.
    pub fn burn(&self) {
        let hash = self.hash.get_or_init(|| {
            let secret = crate::util::random_session_token();
            super::password::hash_password(&secret).unwrap_or_default()
        });
        if !hash.is_empty() {
            let _ = super::password::verify_password("not the password", hash);
        }
    }
}

/// A sliding-window limit: at most `limit` events per `window`.
#[derive(Debug, Default)]
struct Window {
    times: Mutex<Vec<Instant>>,
}

impl Window {
    /// Records an event, or says how long until one would be admitted.
    fn admit(&self, limit: usize, window: Duration) -> std::result::Result<(), Duration> {
        let mut times = lock(&self.times);
        times.retain(|at| at.elapsed() < window);
        if times.len() >= limit {
            return Err(window.saturating_sub(times[0].elapsed()));
        }
        times.push(Instant::now());
        Ok(())
    }
}

/// Bounds the legacy-bcrypt token path: per address, and overall.
///
/// A token imported from the legacy app is stored as a bcrypt hash, which
/// cannot be looked up by value: a presented token that misses the SHA-256
/// index has to be compared against each of them, at roughly the cost of a
/// password check. Without a bound, any anonymous caller could order that
/// work by the request. Legitimate use is rare by construction — an
/// imported token goes through this once and is upgraded to SHA-256.
#[derive(Debug, Default)]
pub struct LegacyGate {
    global: Window,
    peers: Mutex<HashMap<String, std::sync::Arc<Window>>>,
}

/// Legacy-path attempts one address may make per minute.
const LEGACY_PER_PEER: usize = 5;
/// Legacy-path attempts overall per minute: far above what a library of
/// clients needs for their one-time upgrade.
const LEGACY_GLOBAL: usize = 60;
const LEGACY_WINDOW: Duration = Duration::from_secs(60);

impl LegacyGate {
    /// Admits one legacy-path attempt from `address`; `Err(wait)` says when
    /// to come back.
    pub fn admit(&self, address: &str) -> std::result::Result<(), Duration> {
        self.global.admit(LEGACY_GLOBAL, LEGACY_WINDOW)?;
        let peer = {
            let mut peers = lock(&self.peers);
            if peers.len() >= MAX_TRACKED {
                peers.clear();
            }
            std::sync::Arc::clone(peers.entry(address.to_owned()).or_default())
        };
        peer.admit(LEGACY_PER_PEER, LEGACY_WINDOW)
    }
}

/// Whether a presented token has the shape the legacy app issued (and this
/// one still issues): the prefix and 64 lowercase hex digits. Nothing else
/// can match an imported hash, so nothing else reaches the slow path.
#[must_use]
pub fn looks_like_a_token(token: &str, prefix: &str) -> bool {
    token.strip_prefix(prefix).is_some_and(|body| {
        body.len() == 64
            && body
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

/// Verified HTTP Basic credentials, remembered for a minute.
///
/// A reader page can ask for dozens of images and each one carries the same
/// credentials; checking the password again for each would cost seconds of
/// CPU per chapter. The cache is keyed by a hash of the credentials, so the
/// password itself is never held.
#[derive(Debug, Default)]
pub struct BasicAuth {
    verified: Mutex<HashMap<String, (UserId, Instant)>>,
}

/// How long a verified credential is remembered.
const BASIC_TTL: Duration = Duration::from_secs(60);

impl AuthGuards {
    /// Verifies a username/password pair presented over HTTP Basic: through
    /// the login throttle, remembered for a minute once right. `None` when
    /// it is wrong, when the account does not exist, or when the
    /// `(account, address)` pair is locked out; `Err` only when the store
    /// failed.
    pub async fn verify_basic(
        &self,
        store: &Store,
        config: &WebConfig,
        username: &str,
        password: &str,
        address: &str,
        now: Timestamp,
    ) -> Result<Option<UserId>> {
        let key = credential_key(username, password);
        let remembered = {
            let mut verified = lock(&self.basic.verified);
            let hit = verified.get(&key).copied();
            if verified.len() >= MAX_TRACKED {
                verified.retain(|_, (_, at)| at.elapsed() < BASIC_TTL);
                if verified.len() >= MAX_TRACKED {
                    verified.clear();
                }
            }
            hit
        };
        if let Some((user_id, at)) = remembered
            && at.elapsed() < BASIC_TTL
        {
            return Ok(Some(user_id));
        }

        if let Throttle::Locked(seconds) = self.throttle.check(username, address, now) {
            tracing::debug!(seconds, "OPDS Basic auth locked out");
            return Ok(None);
        }
        let Some(user) = store.users().by_name(username).await? else {
            self.burn.burn();
            self.throttle.record_failure(username, address, config, now);
            return Ok(None);
        };
        if !super::password::verify_password(password, &user.password_hash) {
            self.throttle.record_failure(username, address, config, now);
            return Ok(None);
        }
        self.throttle.clear(username, address);
        lock(&self.basic.verified).insert(key, (user.id, Instant::now()));
        let _ = store.users().touch_login(user.id, now).await;
        Ok(Some(user.id))
    }
}

/// The cache key of a credential pair.
fn credential_key(username: &str, password: &str) -> String {
    let mut digest = sha2::Sha256::new();
    digest.update(username.as_bytes());
    digest.update(b"\0");
    digest.update(password.as_bytes());
    let mut key = String::with_capacity(64);
    for byte in digest.finalize() {
        use std::fmt::Write as _;
        let _ = write!(key, "{byte:02x}");
    }
    key
}
