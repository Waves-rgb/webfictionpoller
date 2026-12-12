//! OAuth 2.0 with PKCE against the atsu.moe developer API (report 04 §3.2).
//!
//! Flow: [`start_authorization`] builds the consent URL (S256 challenge +
//! random `state`); the user opens it, atsu.moe redirects back with `code` +
//! `state` (or `error=access_denied`); [`parse_callback`] reads the query and
//! [`complete_authorization`] verifies the state, exchanges the code (usable
//! once, within 5 minutes) and stores the token pair encrypted at rest.
//!
//! At runtime [`TokenHandle`] hands out access tokens, refreshing through the
//! same token endpoint when the ~1 hour lifetime is spent. Refresh rotates
//! the pair (the old access token stops working), so a refresh is guarded by
//! a single mutex: concurrent callers wait on the refresher instead of
//! racing, and a `force_refresh` after a 401 skips the network call when the
//! pair was already rotated after the 401 was observed.
//!
//! Error bodies (`invalid_grant`, `access_denied`, ...) map onto
//! [`wf_core::Error::Unauthenticated`]; the messages carry OAuth error codes
//! only, never token values.

use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64URL;
use rand::distr::{Alphanumeric, SampleString};
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::sync::Mutex;
use url::Url;
use wf_core::time::Timestamp;
use wf_core::{Error, Result};
use wf_store::Store;
use zeroize::Zeroize;

use crate::PROVIDER;
use crate::client::HttpCore;
use crate::config::AtsuConfig;
use crate::crypto::SecretCipher;

/// How long before the documented expiry an access token is treated as spent.
const EXPIRY_SKEW: Duration = Duration::from_secs(60);

/// Length of the PKCE code verifier (RFC 7636 allows 43-128 characters).
const VERIFIER_LEN: usize = 64;

/// Length of the random OAuth `state` nonce.
const STATE_LEN: usize = 32;

// ---------------------------------------------------------------------------
// PKCE and the consent URL
// ---------------------------------------------------------------------------

/// A fresh code verifier and its S256 challenge (RFC 7636).
#[derive(Debug, Clone)]
pub struct PkcePair {
    /// The secret verifier sent with the token exchange. Zeroized on drop.
    pub verifier: SecretString,
    /// `BASE64URL(SHA256(verifier))`, sent on the consent URL.
    pub challenge: String,
}

impl PkcePair {
    /// Generates a fresh verifier/challenge pair.
    #[must_use]
    pub fn generate() -> Self {
        let verifier = Alphanumeric.sample_string(&mut rand::rng(), VERIFIER_LEN);
        let challenge = s256_challenge(&verifier);
        Self {
            verifier: SecretString::from(verifier),
            challenge,
        }
    }
}

/// `BASE64URL(SHA256(verifier))` with no padding (S256 method).
#[must_use]
pub fn s256_challenge(verifier: &str) -> String {
    B64URL.encode(Sha256::digest(verifier.as_bytes()))
}

/// One pending authorization: the consent URL plus the values that must
/// survive until the callback arrives. Keep the whole struct; pass it to
/// [`complete_authorization`].
///
/// The web layer must hold it **server-side**, bound to the session that
/// started the flow (a session store; never a cookie or query parameter the
/// browser carries back). The `state` check is the CSRF protection of the
/// login, and it is void if the browser can supply the expected value.
#[derive(Debug, Clone)]
pub struct AuthorizationStart {
    /// The URL the user must open in a browser.
    pub url: Url,
    /// Random state nonce; echoed by the callback and verified before use.
    pub state: String,
    /// The PKCE pair used for this attempt.
    pub pkce: PkcePair,
}

/// Builds the consent URL: `GET {base}/oauth/authorize?client_id=...&
/// redirect_uri=...&response_type=code&scope=library:read history:read&
/// state=...&code_challenge=...&code_challenge_method=S256`.
///
/// # Errors
/// [`Error::InvalidInput`] when the configured base URL cannot host the
/// consent path.
pub fn start_authorization(config: &AtsuConfig) -> Result<AuthorizationStart> {
    let pkce = PkcePair::generate();
    let state = Alphanumeric.sample_string(&mut rand::rng(), STATE_LEN);
    let mut url = config.authorize_base()?;
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("client_id", &config.client_id);
        q.append_pair("redirect_uri", &config.redirect_uri);
        q.append_pair("response_type", "code");
        q.append_pair("scope", &config.scopes.join(" "));
        q.append_pair("state", &state);
        q.append_pair("code_challenge", &pkce.challenge);
        q.append_pair("code_challenge_method", "S256");
    }
    Ok(AuthorizationStart { url, state, pkce })
}

/// The OAuth redirect query, however the web layer hands it over.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OAuthCallback {
    /// The authorization code, when the user consented.
    pub code: Option<String>,
    /// The state echo, when present.
    pub state: Option<String>,
    /// The OAuth error code (`access_denied`, ...), when denied.
    pub error: Option<String>,
    /// Human-readable error detail from the server.
    pub error_description: Option<String>,
}

impl OAuthCallback {
    /// Parses a query string (a bare `code=...&state=...` or a full URL).
    ///
    /// # Errors
    /// [`Error::Parse`] when a full URL is passed that cannot be parsed.
    pub fn parse(input: &str) -> Result<Self> {
        let query = if let Some(idx) = input.find('?') {
            &input[idx + 1..]
        } else if input.contains("://") {
            return Err(Error::parse("OAuth callback URL has no query string"));
        } else {
            input
        };
        let mut out = Self::default();
        for (k, v) in url::form_urlencoded::parse(query.as_bytes()) {
            match k.as_ref() {
                "code" => out.code = Some(v.into_owned()),
                "state" => out.state = Some(v.into_owned()),
                "error" => out.error = Some(v.into_owned()),
                "error_description" => out.error_description = Some(v.into_owned()),
                _ => {}
            }
        }
        Ok(out)
    }

    /// The typed failure for a denied consent: the OAuth error code plus the
    /// server's description (neither can contain secrets).
    #[must_use]
    pub fn denial(&self) -> Option<Error> {
        self.error.as_ref().map(|err| {
            let detail = self
                .error_description
                .as_deref()
                .unwrap_or("no description given");
            Error::Unauthenticated(format!(
                "atsu.moe authorization was denied: {err} ({detail})"
            ))
        })
    }
}

// ---------------------------------------------------------------------------
// Token wire format and persistence
// ---------------------------------------------------------------------------

/// A token response from `POST /api/oauth/token`. Its `Debug` output never
/// contains a token value.
#[derive(Clone, Serialize, Deserialize)]
pub struct TokenSet {
    /// Bearer access token (`atsu_at_...`); lives about an hour.
    #[serde(default)]
    pub access_token: String,
    /// Always `Bearer` when the server answers successfully.
    #[serde(default)]
    pub token_type: String,
    /// Access-token lifetime in seconds (documented: 3600).
    #[serde(default = "default_expires_in")]
    pub expires_in: u64,
    /// Refresh token (`atsu_rt_...`); rotated on every refresh.
    #[serde(default)]
    pub refresh_token: String,
    /// Granted scopes, space separated.
    #[serde(default)]
    pub scope: String,
}

fn default_expires_in() -> u64 {
    3600
}

impl std::fmt::Debug for TokenSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenSet")
            .field("token_type", &self.token_type)
            .field("expires_in", &self.expires_in)
            .field("scope", &self.scope)
            .finish_non_exhaustive()
    }
}

/// An OAuth error body (`{"error": "invalid_grant", ...}`).
#[derive(Debug, Deserialize)]
struct OAuthErrorBody {
    #[serde(default)]
    error: String,
    #[serde(default)]
    error_description: Option<String>,
}

/// The persisted token pair (encrypted at rest as JSON). Its `Debug` output
/// never contains a token value.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredTokens {
    /// Bearer access token.
    pub access_token: String,
    /// Refresh token; the server rotates it on every refresh.
    pub refresh_token: String,
    /// Granted scopes, space separated.
    pub scope: String,
    /// When this pair was obtained.
    pub obtained_at: Timestamp,
    /// When the access token stops working (obtained + `expires_in`).
    pub expires_at: Timestamp,
}

impl std::fmt::Debug for StoredTokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredTokens")
            .field("scope", &self.scope)
            .field("obtained_at", &self.obtained_at)
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

impl StoredTokens {
    /// Records a fresh wire token set relative to `now`.
    ///
    /// # Errors
    /// Never in practice; the field values come straight from the response.
    pub fn from_set(set: TokenSet, now: Timestamp) -> Result<Self> {
        if set.access_token.trim().is_empty() || set.refresh_token.trim().is_empty() {
            return Err(Error::Parse(
                "atsu.moe token response is missing access or refresh token".to_string(),
            ));
        }
        let expires_at = now.plus(Duration::from_secs(set.expires_in));
        Ok(Self {
            access_token: set.access_token,
            refresh_token: set.refresh_token,
            scope: set.scope,
            obtained_at: now,
            expires_at,
        })
    }

    /// `true` when the access token is expired or inside the refresh skew.
    #[must_use]
    pub fn is_expired(&self, now: Timestamp) -> bool {
        now >= self.expires_at.minus(EXPIRY_SKEW)
    }
}

/// Encrypts and stores a token pair on the account row.
///
/// # Errors
/// Storage failures from the cipher or the store.
pub(crate) async fn persist_tokens(
    store: &Store,
    cipher: &SecretCipher,
    account_id: i64,
    tokens: &StoredTokens,
) -> Result<()> {
    let mut plaintext = serde_json::to_vec(tokens)?;
    let blob = cipher.encrypt(account_id, &plaintext)?;
    plaintext.zeroize();
    store
        .sync()
        .account_set_secret(account_id, &blob, Timestamp::now())
        .await
}

// ---------------------------------------------------------------------------
// Token exchange
// ---------------------------------------------------------------------------

/// `POST {base}/api/oauth/token` with form parameters. Maps 200 to a
/// [`TokenSet`], OAuth error bodies to [`Error::Unauthenticated`] and anything
/// else to [`Error::Status`]. Error messages carry OAuth codes only.
///
/// # Errors
/// As above; transport failures map to [`Error::Network`]/[`Error::Timeout`].
pub(crate) async fn token_request(
    core: &HttpCore,
    config: &AtsuConfig,
    params: &[(String, String)],
) -> Result<TokenSet> {
    let url = config.token_url()?;
    let (status, body) = core.send_post_form(&url, params).await?;
    if status.is_success() {
        let set: TokenSet = serde_json::from_str(body.trim())
            .map_err(|e| Error::parse(format!("atsu.moe token response: {e}")))?;
        return Ok(set);
    }
    if status.as_u16() == 400 || status.as_u16() == 401 {
        let detail = serde_json::from_str::<OAuthErrorBody>(body.trim()).ok();
        let oauth_code = detail
            .as_ref()
            .map_or_else(|| format!("HTTP {status}"), |e| e.error.clone());
        let description = detail.and_then(|e| e.error_description).unwrap_or_default();
        return Err(Error::Unauthenticated(format!(
            "atsu.moe rejected the OAuth request: {oauth_code}{DESCRIPTION_SEP}{description}"
        )));
    }
    Err(Error::Status {
        status: status.as_u16(),
        url: url.to_string(),
    })
}

const DESCRIPTION_SEP: &str = " — ";

/// Exchanges an authorization code for the first token pair.
async fn exchange_code(
    core: &HttpCore,
    config: &AtsuConfig,
    auth_code: &str,
    verifier: &str,
) -> Result<TokenSet> {
    let mut params = vec![
        ("grant_type".to_string(), "authorization_code".to_string()),
        ("client_id".to_string(), config.client_id.clone()),
        ("code".to_string(), auth_code.to_string()),
        ("redirect_uri".to_string(), config.redirect_uri.clone()),
        ("code_verifier".to_string(), verifier.to_string()),
    ];
    if let Some(secret) = &config.client_secret {
        params.push((
            "client_secret".to_string(),
            secret.expose_secret().to_string(),
        ));
    }
    token_request(core, config, &params).await
}

/// Refreshes a token pair. The documented API rotates the pair: use the new
/// refresh token, the old access token stops working.
async fn refresh_pair(
    core: &HttpCore,
    config: &AtsuConfig,
    refresh_token: &str,
) -> Result<TokenSet> {
    let mut params = vec![
        ("grant_type".to_string(), "refresh_token".to_string()),
        ("client_id".to_string(), config.client_id.clone()),
        ("refresh_token".to_string(), refresh_token.to_string()),
    ];
    if let Some(secret) = &config.client_secret {
        params.push((
            "client_secret".to_string(),
            secret.expose_secret().to_string(),
        ));
    }
    token_request(core, config, &params).await
}

// ---------------------------------------------------------------------------
// Entry points
// ---------------------------------------------------------------------------

/// Finishes the OAuth login: validates the callback against the pending
/// [`AuthorizationStart`], exchanges the code and stores the encrypted pair.
/// Marks the account `connected` on success.
///
/// # Errors
/// [`Error::Unauthenticated`] for a denied consent, a state mismatch (possible
/// CSRF) or a rejected exchange (e.g. `invalid_grant`); storage errors
/// propagate.
pub async fn complete_authorization(
    store: &Store,
    config: &AtsuConfig,
    account_id: i64,
    start: &AuthorizationStart,
    callback: &OAuthCallback,
) -> Result<StoredTokens> {
    if let Some(denial) = callback.denial() {
        return Err(denial);
    }
    let Some(auth_code) = callback.code.as_deref() else {
        return Err(Error::invalid(
            "OAuth callback carries neither a code nor an error",
        ));
    };
    let state = callback.state.as_deref().unwrap_or_default();
    if !bool::from(state.as_bytes().ct_eq(start.state.as_bytes())) {
        return Err(Error::Unauthenticated(
            "atsu.moe OAuth state mismatch (possible CSRF); restart the authorization".to_string(),
        ));
    }

    let core = HttpCore::new(config)?;
    let set = exchange_code(
        &core,
        config,
        auth_code,
        start.pkce.verifier.expose_secret(),
    )
    .await?;
    let now = Timestamp::now();
    let stored = StoredTokens::from_set(set, now)?;

    let cipher = SecretCipher::new(config.encryption_key.clone())?;
    persist_tokens(store, &cipher, account_id, &stored).await?;
    store
        .sync()
        .account_set_status(account_id, "connected", None, Some(now), now)
        .await?;
    Ok(stored)
}

/// Hands out access tokens, refreshing and persisting rotated pairs behind a
/// single mutex so concurrent callers never race the rotation.
pub struct TokenHandle {
    core: HttpCore,
    config: AtsuConfig,
    cipher: SecretCipher,
    account_id: i64,
    store: Store,
    cached: Mutex<Option<Arc<StoredTokens>>>,
}

impl std::fmt::Debug for TokenHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenHandle")
            .field("account_id", &self.account_id)
            .finish_non_exhaustive()
    }
}

impl TokenHandle {
    /// Loads and decrypts the account's stored tokens.
    ///
    /// # Errors
    /// [`Error::NotFound`] when the account does not exist,
    /// [`Error::Unauthenticated`] when no tokens are stored yet or the
    /// ciphertext fails authentication, [`Error::Storage`] otherwise.
    pub async fn load(
        store: &Store,
        config: &AtsuConfig,
        account_id: i64,
        cipher: SecretCipher,
        core: HttpCore,
    ) -> Result<Arc<Self>> {
        let account = store
            .sync()
            .account_get(account_id)
            .await?
            .ok_or_else(|| Error::NotFound(format!("sync account {account_id}")))?;
        if account.secret.trim().is_empty() {
            return Err(Error::Unauthenticated(
                "atsu account has no stored tokens; complete the OAuth authorization first"
                    .to_string(),
            ));
        }
        let mut plaintext = cipher.decrypt(account_id, &account.secret)?;
        let parsed: Result<StoredTokens> =
            serde_json::from_slice(&plaintext).map_err(|e| Error::parse(e.to_string()));
        plaintext.zeroize();
        let tokens = parsed?;
        Ok(Arc::new(Self {
            core,
            config: config.clone(),
            cipher,
            account_id,
            store: store.clone(),
            cached: Mutex::new(Some(Arc::new(tokens))),
        }))
    }

    /// The cipher used for this account's blobs (re-use for further reads).
    #[must_use]
    pub fn cipher(&self) -> &SecretCipher {
        &self.cipher
    }

    /// A valid access token, refreshing first when spent. Concurrent callers
    /// wait on one refresher instead of racing.
    ///
    /// # Errors
    /// [`Error::Unauthenticated`] when the refresh is rejected (the account is
    /// then marked `disconnected`); storage and network errors propagate.
    pub async fn access(&self) -> Result<SecretString> {
        {
            let cached = self.cached.lock().await;
            if let Some(tokens) = cached.as_ref()
                && !tokens.is_expired(Timestamp::now())
            {
                return Ok(secret_of(&tokens.access_token));
            }
        }
        let mut guard = self.cached.lock().await;
        // Double check: another caller may have refreshed while we waited.
        if let Some(tokens) = guard.as_ref()
            && !tokens.is_expired(Timestamp::now())
        {
            return Ok(secret_of(&tokens.access_token));
        }
        let next = self.refresh_locked(guard.as_deref()).await?;
        *guard = Some(Arc::new(next.clone()));
        Ok(secret_of(&next.access_token))
    }

    /// Invalidates the cached pair and refreshes exactly once, for the 401
    /// path. When the pair was already rotated after `observed` (a concurrent
    /// caller hit the same 401 first), the fresh pair is reused without a
    /// network call — refresh rotation makes a second refresh fail.
    ///
    /// # Errors
    /// As [`TokenHandle::access`].
    pub async fn force_refresh(&self, observed: Timestamp) -> Result<SecretString> {
        let mut guard = self.cached.lock().await;
        if let Some(tokens) = guard.as_ref()
            && tokens.obtained_at > observed
        {
            return Ok(secret_of(&tokens.access_token));
        }
        let next = self.refresh_locked(guard.as_deref()).await?;
        *guard = Some(Arc::new(next.clone()));
        Ok(secret_of(&next.access_token))
    }

    /// Drops the cached pair (e.g. after the account was disconnected).
    pub async fn invalidate(&self) {
        *self.cached.lock().await = None;
    }

    /// The refresh request, guarded: callers hold the mutex.
    async fn refresh_locked(&self, current: Option<&StoredTokens>) -> Result<StoredTokens> {
        let Some(current) = current else {
            return Err(Error::Unauthenticated(
                "atsu account has no refresh token; re-run the OAuth authorization".to_string(),
            ));
        };
        let now = Timestamp::now();
        let set = match refresh_pair(&self.core, &self.config, &current.refresh_token).await {
            Ok(set) => set,
            // Only a rejection from the token endpoint means the grant is
            // gone (revoked, expired, or the app lost approval): disconnect.
            // A network failure, a timeout or a rate limit is transient: the
            // account keeps its status and the next call retries.
            Err(err @ Error::Unauthenticated(_)) => {
                self.store
                    .sync()
                    .account_set_status(
                        self.account_id,
                        "disconnected",
                        Some(&err.to_string()),
                        None,
                        now,
                    )
                    .await
                    .map_err(|store_err| {
                        Error::storage(format!(
                            "could not mark the account disconnected: {store_err}"
                        ))
                    })?;
                return Err(err);
            }
            Err(err) => return Err(err),
        };
        // Rotation: use the new pair; fall back to the old refresh token only
        // if the server omits one (not expected per report 04 §3.2).
        let refresh_token = if set.refresh_token.trim().is_empty() {
            current.refresh_token.clone()
        } else {
            set.refresh_token.clone()
        };
        let next = StoredTokens {
            access_token: set.access_token,
            refresh_token,
            scope: if set.scope.trim().is_empty() {
                current.scope.clone()
            } else {
                set.scope
            },
            obtained_at: now,
            expires_at: now.plus(Duration::from_secs(set.expires_in)),
        };
        persist_tokens(&self.store, &self.cipher, self.account_id, &next).await?;
        tracing::debug!(
            account = self.account_id,
            provider = PROVIDER,
            "access token refreshed"
        );
        Ok(next)
    }
}

/// Copies a token string into a fresh [`SecretString`].
fn secret_of(value: &str) -> SecretString {
    SecretString::from(value.to_string())
}

#[cfg(test)]
mod tests {
    use secrecy::SecretBox;

    use super::*;

    fn challenge_of(verifier: &str) -> String {
        s256_challenge(verifier)
    }

    #[test]
    fn pkce_s256_matches_rfc7636_vector() {
        // RFC 7636 appendix B.
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(
            challenge_of(verifier),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn pkce_generate_is_url_safe_and_fresh() {
        let a = PkcePair::generate();
        let b = PkcePair::generate();
        assert_ne!(a.challenge, b.challenge);
        assert!(a.verifier.expose_secret().len() >= 43);
        assert!(
            a.challenge
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        );
    }

    #[test]
    fn callback_parse_reads_both_shapes() {
        let cb = OAuthCallback::parse("code=atsu_ac_1&state=st1").unwrap();
        assert_eq!(cb.code.as_deref(), Some("atsu_ac_1"));
        assert_eq!(cb.state.as_deref(), Some("st1"));
        let cb =
            OAuthCallback::parse("https://localhost/cb?error=access_denied&error_description=nope")
                .unwrap();
        assert_eq!(cb.error.as_deref(), Some("access_denied"));
        assert_eq!(cb.error_description.as_deref(), Some("nope"));
        assert!(cb.code.is_none());
        let denial = cb.denial().unwrap();
        assert!(matches!(denial, Error::Unauthenticated(_)), "{denial:?}");
        assert!(OAuthCallback::parse("https://localhost/cb").is_err());
    }

    #[test]
    fn stored_tokens_expiry_skew() {
        let now = Timestamp::from_secs(1_000_000);
        let set = TokenSet {
            access_token: "atsu_at_1".to_string(),
            token_type: "Bearer".to_string(),
            expires_in: 3600,
            refresh_token: "atsu_rt_1".to_string(),
            scope: "library:read history:read".to_string(),
        };
        let stored = StoredTokens::from_set(set, now).unwrap();
        assert_eq!(stored.expires_at, now.plus(Duration::from_secs(3600)));
        assert!(!stored.is_expired(now));
        // Within the 60 s skew the token counts as spent.
        assert!(stored.is_expired(stored.expires_at.minus(Duration::from_secs(1))));
        let empty = TokenSet {
            access_token: String::new(),
            token_type: String::new(),
            expires_in: 0,
            refresh_token: String::new(),
            scope: String::new(),
        };
        assert!(StoredTokens::from_set(empty, now).is_err());
    }

    fn key() -> SecretBox<[u8]> {
        SecretBox::new(vec![9u8; 32].into_boxed_slice())
    }

    #[test]
    fn persist_roundtrip_uses_cipher() {
        // The persistence helper is covered through the store in the oauth
        // integration tests; here only the cipher wiring type-checks.
        let cipher = SecretCipher::new(key()).unwrap();
        let blob = cipher.encrypt(3, b"{}").unwrap();
        assert_eq!(cipher.decrypt(3, &blob).unwrap(), b"{}");
    }

    #[test]
    fn debug_output_never_contains_a_token() {
        let set = TokenSet {
            access_token: "atsu_at_secret".to_string(),
            token_type: "Bearer".to_string(),
            expires_in: 3600,
            refresh_token: "atsu_rt_secret".to_string(),
            scope: "library:read".to_string(),
        };
        let printed = format!("{set:?}");
        assert!(!printed.contains("atsu_at_secret"), "{printed}");
        assert!(!printed.contains("atsu_rt_secret"), "{printed}");
        let stored = StoredTokens::from_set(set, Timestamp::from_secs(1_000)).unwrap();
        let printed = format!("{stored:?}");
        assert!(!printed.contains("atsu_at_secret"), "{printed}");
        assert!(!printed.contains("atsu_rt_secret"), "{printed}");
    }
}
