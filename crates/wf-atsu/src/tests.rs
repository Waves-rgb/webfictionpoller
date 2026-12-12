//! The wiremock test suite. Every test proves one behaviour against a local
//! mock server; nothing touches the network. Token and cookie values appear
//! only inside assertions whose failure messages never print them.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use secrecy::{ExposeSecret, SecretBox, SecretString};
use serde_json::{Value, json};
use tempfile::TempDir;
use url::Url;
use wf_core::Error;
use wf_core::events::EventKind;
use wf_core::time::Timestamp;
use wf_store::{
    Chapter, LibraryRow, NewChapter, NewSource, NewSyncAccount, NewSyncLink, NewWork,
    ProgressOrigin,
};
use wf_store::{Kind, LibraryStatus, PublishStatus, Store};
use wiremock::matchers::{body_partial_json, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::PROVIDER;
use crate::churn::check_build_version_once;
use crate::client::{AtsuApi, HttpCore, RemoteIdentity};
use crate::config::{AtsuConfig, SyncDirection};
use crate::crypto::SecretCipher;
use crate::oauth::{
    OAuthCallback, StoredTokens, TokenHandle, TokenSet, complete_authorization, persist_tokens,
    start_authorization,
};
use crate::rich::{ProgressWriteRow, RichClient};
use crate::sync::{Conflict, ConflictKind, SyncReport, Winner, run_account};

// ---------------------------------------------------------------------------
// harness
// ---------------------------------------------------------------------------

/// A fixed 32-byte test key.
fn key32() -> SecretBox<[u8]> {
    SecretBox::new(vec![0x5Au8; 32].into_boxed_slice())
}

/// A different 32-byte test key (wrong-key cases).
fn second_key() -> SecretBox<[u8]> {
    SecretBox::new(vec![0x21u8; 32].into_boxed_slice())
}

/// A config pointed at a local mock server.
fn config_at(base: &str) -> AtsuConfig {
    AtsuConfig::new("test-client", "http://127.0.0.1:9/callback", key32())
        .unwrap()
        .with_base_url(Url::parse(base).unwrap())
}

/// An isolated, migrated store.
async fn test_store() -> (TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open_sqlite(dir.path().join("test.db"))
        .await
        .unwrap();
    store.migrate().await.unwrap();
    (dir, store)
}

/// Creates a sync account row and returns its id.
async fn make_account(store: &Store, mode: &str) -> i64 {
    store
        .sync()
        .account_create(
            &NewSyncAccount {
                provider: PROVIDER.to_string(),
                mode: mode.to_string(),
                label: "test".to_string(),
                secret: String::new(),
                status: "disconnected".to_string(),
                options: json!({}),
            },
            Timestamp::now(),
        )
        .await
        .unwrap()
}

/// A wire token set with the given tokens.
fn token_set(access: &str, refresh: &str, expires_in: u64) -> TokenSet {
    TokenSet {
        access_token: access.to_string(),
        token_type: "Bearer".to_string(),
        expires_in,
        refresh_token: refresh.to_string(),
        scope: "library:read history:read".to_string(),
    }
}

/// Stores a token pair for an account (encrypted, bound to the account id).
async fn seed_tokens(store: &Store, cipher: &SecretCipher, account_id: i64, expired: bool) {
    let now = Timestamp::now();
    let tokens = if expired {
        StoredTokens {
            access_token: "atsu_at_old".to_string(),
            refresh_token: "atsu_rt_old".to_string(),
            scope: "library:read history:read".to_string(),
            obtained_at: now.minus(Duration::from_secs(7200)),
            expires_at: now.minus(Duration::from_secs(3600)),
        }
    } else {
        StoredTokens {
            access_token: "atsu_at_valid".to_string(),
            refresh_token: "atsu_rt_valid".to_string(),
            scope: "library:read history:read".to_string(),
            obtained_at: now,
            expires_at: now.plus(Duration::from_secs(7200)),
        }
    };
    persist_tokens(store, cipher, account_id, &tokens)
        .await
        .unwrap();
}

/// A tracked work with an atsu source; returns (`work_id`, `source_id`).
async fn seed_work(
    store: &Store,
    title: &str,
    author: &str,
    ext_ids: Value,
    source_ext: &str,
) -> (i64, i64) {
    let work_id = store
        .works()
        .insert(
            &NewWork {
                kind: Kind::Comic,
                title: title.to_string(),
                title_sort: None,
                author: author.to_string(),
                description: String::new(),
                cover_key: None,
                publish_status: PublishStatus::Unknown,
                started_at: None,
                aliases: Vec::new(),
                tags: Vec::new(),
                ext_ids: serde_json::from_value(ext_ids).unwrap(),
                legacy_kind: None,
                legacy_id: None,
            },
            Timestamp::now(),
        )
        .await
        .unwrap();
    let source_id = store
        .sources()
        .insert(
            &NewSource {
                work_id,
                provider: PROVIDER.to_string(),
                ext_id: source_ext.to_string(),
                url: format!("https://atsu.moe/manga/{source_ext}"),
                title: Some(title.to_string()),
                author: Some(author.to_string()),
                description: None,
                cover_url: String::new(),
                kind: Kind::Comic,
                publish_status: PublishStatus::Unknown,
                is_primary: true,
                priority: 100,
                enabled: true,
            },
            Timestamp::now(),
        )
        .await
        .unwrap();
    (work_id.0, source_id.0)
}

/// Adds chapters `ch1..chN` in order to a source.
async fn seed_chapters(
    store: &Store,
    source_id: i64,
    count: usize,
    page_count: i64,
) -> Vec<Chapter> {
    let rows: Vec<NewChapter> = (1..=count)
        .map(|i| NewChapter {
            ch_key: format!("ch{i}"),
            url: None,
            title: Some(format!("Chapter {i}")),
            ch_number: Some(f64::from(u32::try_from(i).unwrap_or(1))),
            volume: None,
            published_at: None,
            word_count: None,
            page_count: Some(page_count),
            ord: i64::try_from(i).unwrap() - 1,
            extras: json!({"source": format!("scan-src-{source_id}")}),
            first_seen_at: Timestamp::now(),
            is_backlog: false,
        })
        .collect();
    store
        .chapters()
        .upsert_batch(source_id.into(), &rows, Timestamp::now())
        .await
        .unwrap();
    store
        .chapters()
        .list_for_source(source_id.into())
        .await
        .unwrap()
}

/// Marks one chapter read locally at `at`.
async fn mark_read(store: &Store, chapter: &Chapter, at: Timestamp) {
    store
        .progress()
        .set_progress(&[chapter.id], 1.0, Some(at), ProgressOrigin::Local, at)
        .await
        .unwrap();
}

/// A single-page `hasMore: false` list response body.
fn list_page(entries: &Value) -> ResponseTemplate {
    ResponseTemplate::new(200)
        .set_body_json(json!({ "data": entries, "page": 1, "hasMore": false }))
}

fn token_response(access: &str, refresh: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(token_set(access, refresh, 3600))
}

async fn requests_matching(server: &MockServer, p: &str) -> usize {
    server
        .received_requests()
        .await
        .unwrap_or_default()
        .iter()
        .filter(|r| r.url.path() == p)
        .count()
}

fn identity_body(anilist: Option<&str>, mal: Option<&str>, title: &str, author: &str) -> Value {
    json!({
        "mangaPage": {
            "id": "whatever",
            "title": title,
            "anilistId": anilist,
            "malId": mal,
            "authors": [{"name": author}]
        }
    })
}

/// Fixed timestamps (epoch seconds) used across the sync tests. Anchored at
/// `2026-12-11T00:00Z` (the repo-wide test anchor) so `T_REMOTE_NEWER` stays
/// in the past of any clock running this suite on/after that date.
const T_LOCAL: i64 = 1_796_947_200;
const T_REMOTE_NEWER: i64 = T_LOCAL + 3_600;
const T_REMOTE_OLDER: i64 = T_LOCAL - 86_400 * 10;

fn rfc(seconds: i64) -> String {
    Timestamp::from_secs(seconds).to_rfc3339()
}

fn pretty(report: &SyncReport) -> String {
    serde_json::to_string_pretty(report).unwrap()
}

/// Debug-prints a report without ever including secrets (reports are plain
/// counters and timestamps).
macro_rules! show {
    ($report:expr) => {
        pretty(&$report)
    };
}

// ---------------------------------------------------------------------------
// oauth: PKCE flow
// ---------------------------------------------------------------------------

#[tokio::test]
async fn full_pkce_flow_succeeds() {
    let server = MockServer::start().await;
    let config = config_at(&server.uri());
    let (dir, store) = test_store().await;
    let account_id = make_account(&store, "official").await;

    let start = start_authorization(&config).unwrap();
    assert_eq!(start.url.path(), "/oauth/authorize");
    let params: BTreeMap<String, String> = start.url.query_pairs().into_owned().collect();
    assert_eq!(
        params.get("client_id").map(String::as_str),
        Some("test-client")
    );
    assert_eq!(
        params.get("redirect_uri").map(String::as_str),
        Some("http://127.0.0.1:9/callback")
    );
    assert_eq!(
        params.get("response_type").map(String::as_str),
        Some("code")
    );
    assert_eq!(
        params.get("scope").map(String::as_str),
        Some("library:read history:read")
    );
    assert_eq!(
        params.get("code_challenge_method").map(String::as_str),
        Some("S256")
    );
    assert_eq!(
        params.get("code_challenge").map(String::as_str),
        Some(crate::oauth::s256_challenge(start.pkce.verifier.expose_secret()).as_str()),
        "code_challenge does not match S256(verifier)"
    );
    assert_eq!(
        params.get("state").map(String::as_str),
        Some(start.state.as_str())
    );

    Mock::given(method("POST"))
        .and(path("/api/oauth/token"))
        .respond_with(token_response("atsu_at_flow", "atsu_rt_flow"))
        .mount(&server)
        .await;

    let callback_raw = format!("http://127.0.0.1:9/callback?code=CB&state={}", start.state);
    let callback = OAuthCallback::parse(&callback_raw).unwrap();
    let stored = complete_authorization(&store, &config, account_id, &start, &callback)
        .await
        .unwrap();

    assert!(
        stored.access_token == "atsu_at_flow",
        "unexpected access token value"
    );
    assert!(
        stored.refresh_token == "atsu_rt_flow",
        "unexpected refresh token value"
    );
    assert!(
        stored.expires_at > Timestamp::now().plus(Duration::from_secs(3500)),
        "expires_in ~1h was not honoured"
    );

    // Persisted encrypted: the account row carries no plaintext.
    let account = store.sync().account_get(account_id).await.unwrap().unwrap();
    assert_eq!(account.status, "connected");
    assert!(
        !account.secret.contains("atsu_at_flow") && !account.secret.contains("atsu_rt_flow"),
        "token stored in plaintext"
    );
    let cipher = SecretCipher::new(config.encryption_key.clone()).unwrap();
    let round: StoredTokens =
        serde_json::from_slice(&cipher.decrypt(account_id, &account.secret).unwrap()).unwrap();
    assert!(
        round.refresh_token == "atsu_rt_flow",
        "round trip lost the refresh token"
    );

    // The exchange sent the code and the verifier, bound to the client id.
    let sent = server
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .find(|r| r.url.path() == "/api/oauth/token")
        .unwrap();
    let body = String::from_utf8(sent.body).unwrap();
    assert!(
        body.contains("grant_type=authorization_code"),
        "form: {body:?}"
    );
    assert!(body.contains("client_id=test-client"), "form: {body:?}");
    assert!(body.contains("code=CB"), "form: {body:?}");
    assert!(
        body.contains(&format!(
            "code_verifier={}",
            start.pkce.verifier.expose_secret()
        )),
        "code_verifier missing from the exchange"
    );
    drop(dir);
}

#[tokio::test]
async fn denied_authorization_is_a_typed_error() {
    let (dir, store) = test_store().await;
    let server = MockServer::start().await;
    let config = config_at(&server.uri());
    let account_id = make_account(&store, "official").await;

    let start = start_authorization(&config).unwrap();
    let callback = OAuthCallback {
        code: None,
        state: Some(start.state.clone()),
        error: Some("access_denied".to_string()),
        error_description: Some("the user declined".to_string()),
    };
    let err = complete_authorization(&store, &config, account_id, &start, &callback)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Unauthenticated(_)), "{err}");
    assert!(err.to_string().contains("access_denied"));
    // Nothing was stored; the account is still disconnected.
    let account = store.sync().account_get(account_id).await.unwrap().unwrap();
    assert_eq!(account.status, "disconnected");
    assert!(account.secret.is_empty());
    drop(dir);
}

#[tokio::test]
async fn invalid_grant_is_a_typed_error() {
    let (dir, store) = test_store().await;
    let server = MockServer::start().await;
    let config = config_at(&server.uri());
    let account_id = make_account(&store, "official").await;

    Mock::given(method("POST"))
        .and(path("/api/oauth/token"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({
            "error": "invalid_grant",
            "error_description": "code expired"
        })))
        .mount(&server)
        .await;

    let start = start_authorization(&config).unwrap();
    let callback =
        OAuthCallback::parse(&format!("http://x/cb?code=CB&state={}", start.state)).unwrap();
    let err = complete_authorization(&store, &config, account_id, &start, &callback)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Unauthenticated(_)), "{err}");
    assert!(err.to_string().contains("invalid_grant"));
    let account = store.sync().account_get(account_id).await.unwrap().unwrap();
    assert!(
        account.secret.is_empty(),
        "no tokens must be stored on failure"
    );
    drop(dir);
}

#[tokio::test]
async fn state_mismatch_is_rejected() {
    let (dir, store) = test_store().await;
    let server = MockServer::start().await;
    let config = config_at(&server.uri());
    let account_id = make_account(&store, "official").await;
    let start = start_authorization(&config).unwrap();
    let callback = OAuthCallback::parse("http://x/cb?code=CB&state=tampered").unwrap();
    let err = complete_authorization(&store, &config, account_id, &start, &callback)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Unauthenticated(_)), "{err}");
    drop(dir);
}

// ---------------------------------------------------------------------------
// oauth: refresh rotation and single-flight
// ---------------------------------------------------------------------------

#[tokio::test]
async fn refresh_rotates_and_concurrent_refreshers_share_one_request() {
    let (dir, store) = test_store().await;
    let server = MockServer::start().await;
    let config = config_at(&server.uri());
    let account_id = make_account(&store, "official").await;
    let cipher = SecretCipher::new(config.encryption_key.clone()).unwrap();
    seed_tokens(&store, &cipher, account_id, true).await; // expired pair

    Mock::given(method("POST"))
        .and(path("/api/oauth/token"))
        .respond_with(token_response("atsu_at_rotated", "atsu_rt_rotated"))
        .mount(&server)
        .await;

    let core = HttpCore::new(&config).unwrap();
    let handle = TokenHandle::load(&store, &config, account_id, cipher, core)
        .await
        .unwrap();

    let h1 = Arc::clone(&handle);
    let h2 = Arc::clone(&handle);
    let (a, b) = tokio::join!(h1.access(), h2.access());
    let tok_a = a.unwrap().expose_secret().to_string();
    let tok_b = b.unwrap().expose_secret().to_string();
    assert!(tok_a == "atsu_at_rotated", "unexpected access token value");
    assert!(
        tok_a == tok_b,
        "concurrent callers received different tokens"
    );

    // Exactly one token request hit the server despite two concurrent callers.
    assert_eq!(requests_matching(&server, "/api/oauth/token").await, 1);

    // The stored pair rotated to the new refresh token.
    let account = store.sync().account_get(account_id).await.unwrap().unwrap();
    let cipher = SecretCipher::new(config.encryption_key.clone()).unwrap();
    let round: StoredTokens =
        serde_json::from_slice(&cipher.decrypt(account_id, &account.secret).unwrap()).unwrap();
    assert!(
        round.refresh_token == "atsu_rt_rotated",
        "rotation did not replace the stored refresh token"
    );
    assert!(
        round.access_token == "atsu_at_rotated",
        "rotation lost the access token"
    );

    // A third caller after rotation gets the cached pair with no extra call.
    let third = handle.access().await.unwrap();
    assert!(
        third.expose_secret() == tok_a.as_str(),
        "cache miss after refresh"
    );
    assert_eq!(requests_matching(&server, "/api/oauth/token").await, 1);
    drop(dir);
}

#[tokio::test]
async fn rejected_refresh_disconnects_the_account() {
    let (dir, store) = test_store().await;
    let server = MockServer::start().await;
    let config = config_at(&server.uri());
    let account_id = make_account(&store, "official").await;
    let cipher = SecretCipher::new(config.encryption_key.clone()).unwrap();
    seed_tokens(&store, &cipher, account_id, true).await;

    Mock::given(method("POST"))
        .and(path("/api/oauth/token"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({
            "error": "invalid_grant",
            "error_description": "token revoked"
        })))
        .mount(&server)
        .await;

    let core = HttpCore::new(&config).unwrap();
    let handle = TokenHandle::load(&store, &config, account_id, cipher, core)
        .await
        .unwrap();
    let err = handle.access().await.unwrap_err();
    assert!(matches!(err, Error::Unauthenticated(_)), "{err}");
    let account = store.sync().account_get(account_id).await.unwrap().unwrap();
    assert_eq!(account.status, "disconnected");
    assert!(account.last_error.contains("invalid_grant"));
    drop(dir);
}

#[tokio::test]
async fn a_transient_refresh_failure_does_not_disconnect_the_account() {
    let (dir, store) = test_store().await;
    let server = MockServer::start().await;
    let config = config_at(&server.uri());
    let account_id = make_account(&store, "official").await;
    let cipher = SecretCipher::new(config.encryption_key.clone()).unwrap();
    seed_tokens(&store, &cipher, account_id, true).await;
    store
        .sync()
        .account_set_status(account_id, "connected", None, None, Timestamp::now())
        .await
        .unwrap();

    // The token endpoint is down for a moment: that is not a lost grant.
    Mock::given(method("POST"))
        .and(path("/api/oauth/token"))
        .respond_with(ResponseTemplate::new(503).set_body_string("maintenance"))
        .mount(&server)
        .await;

    let core = HttpCore::new(&config).unwrap();
    let handle = TokenHandle::load(&store, &config, account_id, cipher, core)
        .await
        .unwrap();
    let err = handle.access().await.unwrap_err();
    assert!(matches!(err, Error::Status { status: 503, .. }), "{err}");
    let account = store.sync().account_get(account_id).await.unwrap().unwrap();
    assert_eq!(
        account.status, "connected",
        "a network failure must not read as a dead grant"
    );
    assert!(account.last_error.is_empty());
    drop(dir);
}

// ---------------------------------------------------------------------------
// official client behaviour
// ---------------------------------------------------------------------------

#[tokio::test]
async fn unauthorized_causes_one_refresh_then_one_retry_then_unauthenticated() {
    let (dir, store) = test_store().await;
    let server = MockServer::start().await;
    let config = config_at(&server.uri());
    let account_id = make_account(&store, "official").await;
    let cipher = SecretCipher::new(config.encryption_key.clone()).unwrap();
    seed_tokens(&store, &cipher, account_id, false).await; // valid locally, rejected remotely

    Mock::given(method("GET"))
        .and(path("/api/v1/me/library"))
        .respond_with(ResponseTemplate::new(401).set_body_string("Unauthorized"))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/oauth/token"))
        .respond_with(token_response("atsu_at_second", "atsu_rt_second"))
        .mount(&server)
        .await;

    let core = HttpCore::new(&config).unwrap();
    let handle = TokenHandle::load(&store, &config, account_id, cipher, core.clone())
        .await
        .unwrap();
    let api = AtsuApi::new(core, &config, handle).unwrap();

    let err = api.library().await.unwrap_err();
    assert!(matches!(err, Error::Unauthenticated(_)), "{err}");
    // One refresh, two library attempts (initial + retry), never a third.
    assert_eq!(requests_matching(&server, "/api/oauth/token").await, 1);
    assert_eq!(requests_matching(&server, "/api/v1/me/library").await, 2);
    drop(dir);
}

#[tokio::test]
async fn rate_limit_pauses_the_client_until_retry_after_passes() {
    let (dir, store) = test_store().await;
    let server = MockServer::start().await;
    let config = config_at(&server.uri());
    let account_id = make_account(&store, "official").await;
    let cipher = SecretCipher::new(config.encryption_key.clone()).unwrap();
    seed_tokens(&store, &cipher, account_id, false).await;

    Mock::given(method("GET"))
        .and(path("/api/v1/me"))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("retry-after", "1")
                .set_body_string("slow down"),
        )
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/me"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {"id": "u1", "username": "reader", "url": "https://atsu.moe/u/reader"}
        })))
        .mount(&server)
        .await;

    let core = HttpCore::new(&config).unwrap();
    let handle = TokenHandle::load(&store, &config, account_id, cipher, core.clone())
        .await
        .unwrap();
    let api = AtsuApi::new(core, &config, handle).unwrap();

    let err = api.me().await.unwrap_err();
    let Error::RateLimited { retry_after } = err else {
        panic!("expected RateLimited, got {err:?}");
    };
    assert_eq!(retry_after, Some(Duration::from_secs(1)));

    // During the pause a second call is refused without touching the wire.
    let err2 = api.me().await.unwrap_err();
    assert!(matches!(err2, Error::RateLimited { .. }), "{err2:?}");
    assert_eq!(requests_matching(&server, "/api/v1/me").await, 1);

    // After the pause expires the request goes through.
    tokio::time::sleep(Duration::from_millis(1050)).await;
    let me = api.me().await.unwrap();
    assert_eq!(me.username, "reader");
    assert_eq!(requests_matching(&server, "/api/v1/me").await, 2);
    drop(dir);
}

#[tokio::test]
async fn other_statuses_map_to_typed_errors() {
    let (dir, store) = test_store().await;
    let server = MockServer::start().await;
    let config = config_at(&server.uri());
    let account_id = make_account(&store, "official").await;
    let cipher = SecretCipher::new(config.encryption_key.clone()).unwrap();
    seed_tokens(&store, &cipher, account_id, false).await;

    Mock::given(method("GET"))
        .and(path("/api/v1/me/library"))
        .respond_with(ResponseTemplate::new(503).set_body_string("nope"))
        .mount(&server)
        .await;

    let core = HttpCore::new(&config).unwrap();
    let handle = TokenHandle::load(&store, &config, account_id, cipher, core.clone())
        .await
        .unwrap();
    let api = AtsuApi::new(core, &config, handle).unwrap();
    let err = api.library().await.unwrap_err();
    assert!(matches!(err, Error::Status { status: 503, .. }), "{err}");
    drop(dir);
}

#[tokio::test]
async fn a_refreshed_token_is_used_for_the_retry() {
    let (dir, store) = test_store().await;
    let server = MockServer::start().await;
    let config = config_at(&server.uri());
    let account_id = make_account(&store, "official").await;
    let cipher = SecretCipher::new(config.encryption_key.clone()).unwrap();
    seed_tokens(&store, &cipher, account_id, false).await;

    // The stored token was rotated away on the site; the refreshed one works.
    let page = json!([
        {"series": {"id": "a1", "title": "A"}, "status": "Reading", "addedAt": rfc(T_LOCAL)}
    ]);
    Mock::given(method("GET"))
        .and(path("/api/v1/me/library"))
        .and(header("authorization", "Bearer atsu_at_valid"))
        .respond_with(ResponseTemplate::new(401).set_body_string("Unauthorized"))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/me/library"))
        .and(header("authorization", "Bearer atsu_at_second"))
        .respond_with(list_page(&page))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/oauth/token"))
        .respond_with(token_response("atsu_at_second", "atsu_rt_second"))
        .mount(&server)
        .await;

    let core = HttpCore::new(&config).unwrap();
    let handle = TokenHandle::load(&store, &config, account_id, cipher, core.clone())
        .await
        .unwrap();
    let api = AtsuApi::new(core, &config, handle).unwrap();

    let library = api.library().await.unwrap();
    assert_eq!(library.len(), 1, "the retry must carry the refreshed token");
    assert_eq!(requests_matching(&server, "/api/oauth/token").await, 1);
    assert_eq!(requests_matching(&server, "/api/v1/me/library").await, 2);
    drop(dir);
}

#[tokio::test]
async fn a_rate_limit_without_retry_after_still_pauses_the_client() {
    let (dir, store) = test_store().await;
    let server = MockServer::start().await;
    let config = config_at(&server.uri());
    let account_id = make_account(&store, "official").await;
    let cipher = SecretCipher::new(config.encryption_key.clone()).unwrap();
    seed_tokens(&store, &cipher, account_id, false).await;

    Mock::given(method("GET"))
        .and(path("/api/v1/me"))
        .respond_with(ResponseTemplate::new(429).set_body_string("slow down"))
        .mount(&server)
        .await;

    let core = HttpCore::new(&config).unwrap();
    let handle = TokenHandle::load(&store, &config, account_id, cipher, core.clone())
        .await
        .unwrap();
    let api = AtsuApi::new(core, &config, handle).unwrap();

    let err = api.me().await.unwrap_err();
    let Error::RateLimited { retry_after } = err else {
        panic!("expected RateLimited, got {err:?}");
    };
    assert_eq!(retry_after, Some(Duration::from_secs(60)));
    // Refused again without a second wire request.
    assert!(matches!(
        api.me().await.unwrap_err(),
        Error::RateLimited { .. }
    ));
    assert_eq!(requests_matching(&server, "/api/v1/me").await, 1);
    drop(dir);
}

// ---------------------------------------------------------------------------
// crypto at the store boundary
// ---------------------------------------------------------------------------

#[tokio::test]
async fn tokens_survive_the_store_round_trip_and_wrong_key_or_move_fails() {
    let (dir, store) = test_store().await;
    let server = MockServer::start().await;
    let config = config_at(&server.uri());
    let account_id = make_account(&store, "official").await;
    let cipher = SecretCipher::new(config.encryption_key.clone()).unwrap();
    seed_tokens(&store, &cipher, account_id, false).await;

    let account = store.sync().account_get(account_id).await.unwrap().unwrap();
    assert!(
        !account.secret.contains("atsu_at_valid") && !account.secret.contains("atsu_rt_valid"),
        "stored secret is plaintext"
    );

    // A handle built with the right key reads the pair back.
    let core = HttpCore::new(&config).unwrap();
    let handle = TokenHandle::load(&store, &config, account_id, cipher.clone(), core)
        .await
        .unwrap();
    let token = handle.access().await.unwrap();
    assert!(
        token.expose_secret() == "atsu_at_valid",
        "unexpected token value"
    );

    // A wrong key cannot decrypt the stored blob.
    let wrong = SecretCipher::new(second_key()).unwrap();
    let err = wrong.decrypt(account_id, &account.secret).unwrap_err();
    assert!(err.to_string().contains("authentication"), "{err}");

    // A blob moved to another account id fails authentication.
    let other_account = make_account(&store, "official").await;
    let err = cipher.decrypt(other_account, &account.secret).unwrap_err();
    assert!(err.to_string().contains("authentication"), "{err}");

    // Loading with a wrong-key cipher refuses the whole handle.
    let bad_config = AtsuConfig::new("c", "http://x/cb", second_key())
        .unwrap()
        .with_base_url(Url::parse(&server.uri()).unwrap());
    let core = HttpCore::new(&bad_config).unwrap();
    let err = TokenHandle::load(&store, &bad_config, account_id, wrong, core)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Storage(_)), "{err}");
    drop(dir);
}

// ---------------------------------------------------------------------------
// sync: linking
// ---------------------------------------------------------------------------

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn linking_tries_ids_then_title_author_then_gives_up() {
    let (dir, store) = test_store().await;
    let server = MockServer::start().await;
    let config = config_at(&server.uri());
    let account_id = make_account(&store, "official").await;

    // Local library: ids match, title+author match, and an unmatched work.
    let (w1, _s1) = seed_work(
        &store,
        "An Unrelated Title",
        "Different Author",
        json!({"anilist": "98263"}),
        "placeholder-a",
    )
    .await;
    store
        .library()
        .track(w1.into(), LibraryStatus::Reading, Timestamp::now())
        .await
        .unwrap();
    let (w2, _s2) = seed_work(
        &store,
        "Second Story",
        "Author Two",
        json!({}),
        "placeholder-b",
    )
    .await;
    store
        .library()
        .track(w2.into(), LibraryStatus::PlanToRead, Timestamp::now())
        .await
        .unwrap();
    let (w3, _s3) = seed_work(&store, "Third Tale", "Nobody", json!({}), "placeholder-c").await;
    store
        .library()
        .track(w3.into(), LibraryStatus::OnHold, Timestamp::now())
        .await
        .unwrap();

    Mock::given(method("POST"))
        .and(path("/api/oauth/token"))
        .respond_with(token_response("atsu_at_link", "atsu_rt_link"))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/me/library"))
        .respond_with(list_page(&json!([
            {"series": {"id": "aaa01", "title": "Completely Different Remote Name"}, "status": "Reading", "addedAt": rfc(T_LOCAL)},
            {"series": {"id": "bbb02", "title": "Second Story"}, "status": "OnHold", "addedAt": rfc(T_LOCAL)},
            {"series": {"id": "ccc03", "title": "Third Tale"}, "status": "Dropped", "addedAt": rfc(T_LOCAL)}
        ])))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/me/history"))
        .respond_with(list_page(&json!([])))
        .mount(&server)
        .await;

    // aaa01: ids only (title differs on purpose); bbb02: no ids, title+author;
    // ccc03: title matches but the author differs, so linking gives up.
    Mock::given(method("GET"))
        .and(path("/api/manga/page"))
        .and(query_param("id", "aaa01"))
        .respond_with(ResponseTemplate::new(200).set_body_json(identity_body(
            Some("98263"),
            Some("100035"),
            "Remote Name For aaa01",
            "Whomever",
        )))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/manga/page"))
        .and(query_param("id", "bbb02"))
        .respond_with(ResponseTemplate::new(200).set_body_json(identity_body(
            None,
            None,
            "Second Story",
            "Author Two",
        )))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/manga/page"))
        .and(query_param("id", "ccc03"))
        .respond_with(ResponseTemplate::new(200).set_body_json(identity_body(
            None,
            None,
            "Third Tale",
            "Somebody Else",
        )))
        .mount(&server)
        .await;

    seed_tokens(
        &store,
        &SecretCipher::new(config.encryption_key.clone()).unwrap(),
        account_id,
        false,
    )
    .await;
    let report = run_account(&store, &config, account_id).await.unwrap();

    assert_eq!(report.linked, 2, "report: {}", show!(report));
    assert_eq!(report.unlinked.len(), 1);
    assert_eq!(report.unlinked[0].ext_id, "ccc03");

    let links = store.sync().links_for_account(account_id).await.unwrap();
    assert_eq!(links.len(), 2);
    let by_ext = |ext: &str| links.iter().find(|l| l.ext_id == ext).unwrap();
    assert_eq!(
        by_ext("aaa01").work_id.0,
        w1,
        "AniList id must win for aaa01"
    );
    assert_eq!(
        by_ext("bbb02").work_id.0,
        w2,
        "title+author must win for bbb02"
    );
    drop(dir);
}

#[tokio::test]
async fn existing_links_and_local_sources_resolve_without_identity_lookups() {
    let (dir, store) = test_store().await;
    let server = MockServer::start().await;
    let config = config_at(&server.uri());
    let account_id = make_account(&store, "official").await;

    let (w1, _s1) = seed_work(&store, "Local By Source", "Auth", json!({}), "s1id").await;
    store
        .library()
        .track(w1.into(), LibraryStatus::Reading, Timestamp::now())
        .await
        .unwrap();
    let (w2, _s2) = seed_work(&store, "Local By Link", "Auth", json!({}), "s2id-other").await;
    store
        .library()
        .track(w2.into(), LibraryStatus::Reading, Timestamp::now())
        .await
        .unwrap();
    store
        .sync()
        .link(&NewSyncLink {
            account_id,
            work_id: w2.into(),
            ext_id: "s2id".to_string(),
            remote_status: None,
            remote_updated_at: None,
            last_seen_at: None,
            dirty: false,
        })
        .await
        .unwrap();

    Mock::given(method("POST"))
        .and(path("/api/oauth/token"))
        .respond_with(token_response("atsu_at_pre", "atsu_rt_pre"))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/me/library"))
        .respond_with(list_page(&json!([
            {"series": {"id": "s1id", "title": "Whatever"}, "status": "Reading", "addedAt": rfc(T_LOCAL)},
            {"series": {"id": "s2id", "title": "Whatever"}, "status": "Reading", "addedAt": rfc(T_LOCAL)}
        ])))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/me/history"))
        .respond_with(list_page(&json!([])))
        .mount(&server)
        .await;
    // No /api/manga/page mocks: linking must succeed without identity blocks.

    seed_tokens(
        &store,
        &SecretCipher::new(config.encryption_key.clone()).unwrap(),
        account_id,
        false,
    )
    .await;
    let report = run_account(&store, &config, account_id).await.unwrap();
    assert_eq!(report.linked, 1, "source-id match links: {}", show!(report));
    assert_eq!(
        report.refreshed,
        1,
        "existing link refreshed: {}",
        show!(report)
    );
    assert!(report.unlinked.is_empty(), "report: {}", show!(report));
    let links = store.sync().links_for_account(account_id).await.unwrap();
    assert_eq!(links.len(), 2);
    let by_ext = |ext: &str| links.iter().find(|l| l.ext_id == ext).unwrap();
    assert_eq!(by_ext("s1id").work_id.0, w1);
    assert_eq!(by_ext("s2id").work_id.0, w2);
    drop(dir);
}

// ---------------------------------------------------------------------------
// sync: merging
// ---------------------------------------------------------------------------

fn at(seconds: i64) -> Timestamp {
    Timestamp::from_secs(seconds)
}

async fn chapters_of(store: &Store, ext: &str) -> Vec<Chapter> {
    let source = store
        .sources()
        .by_provider_ext(PROVIDER, ext)
        .await
        .unwrap()
        .expect("the series has a local atsu.moe source");
    store.chapters().list_for_source(source.id).await.unwrap()
}

fn conflict_of(report: &SyncReport, kind: ConflictKind, winner: Winner) -> Option<&Conflict> {
    report
        .conflicts
        .iter()
        .find(|c| c.kind == kind && c.winner == winner)
}

async fn links_of(store: &Store, account_id: i64) -> Vec<wf_store::SyncLink> {
    store.sync().links_for_account(account_id).await.unwrap()
}

/// Sets up the official sync with one series (`lww01`): locally chapters
/// ch1..ch3 exist, read through ch2 at `T_LOCAL`; the remote library row
/// carries `library_status`, bookmarked at `added_at`, and the remote history
/// reports `chapter_key` (number `chapter_number`) read at `read_at`.
#[allow(clippy::too_many_arguments)]
async fn lww_setup(
    library_status: &str,
    added_at: i64,
    chapter_key: &str,
    chapter_number: f64,
    read_at: i64,
    completed: bool,
) -> (
    MockServer,
    TempDir,
    Store,
    AtsuConfig,
    i64,
    i64,
    Vec<Chapter>,
) {
    let server = MockServer::start().await;
    let (dir, store) = test_store().await;
    let config = config_at(&server.uri());
    let account_id = make_account(&store, "official").await;
    let (work_id, source_id) = seed_work(
        &store,
        "LWW Work",
        "LWW Author",
        json!({"anilist": "1"}),
        "lww01",
    )
    .await;
    store
        .library()
        .track(work_id.into(), LibraryStatus::Reading, at(T_LOCAL))
        .await
        .unwrap();
    let chapters = seed_chapters(&store, source_id, 3, 20).await;
    mark_read(&store, &chapters[0], at(T_LOCAL)).await;
    mark_read(&store, &chapters[1], at(T_LOCAL)).await;

    Mock::given(method("POST"))
        .and(path("/api/oauth/token"))
        .respond_with(token_response("atsu_at_lww", "atsu_rt_lww"))
        .mount(&server)
        .await;
    mount_lists(
        &server,
        json!([
            {"series": {"id": "lww01", "title": "LWW Work"}, "status": library_status, "addedAt": rfc(added_at)}
        ]),
        json!([
            {
                "series": {"id": "lww01", "title": "LWW Work"},
                "chapter": {"id": chapter_key, "title": "Chapter", "number": chapter_number},
                "completed": completed,
                "readAt": rfc(read_at)
            }
        ]),
    )
    .await;
    Mock::given(method("GET"))
        .and(path("/api/manga/page"))
        .and(query_param("id", "lww01"))
        .respond_with(ResponseTemplate::new(200).set_body_json(identity_body(
            Some("1"),
            None,
            "LWW Work",
            "LWW Author",
        )))
        .mount(&server)
        .await;
    seed_tokens(
        &store,
        &SecretCipher::new(config.encryption_key.clone()).unwrap(),
        account_id,
        false,
    )
    .await;
    (server, dir, store, config, account_id, work_id, chapters)
}

/// Mounts one library page and one history page.
async fn mount_lists(server: &MockServer, library: Value, history: Value) {
    Mock::given(method("GET"))
        .and(path("/api/v1/me/library"))
        .respond_with(list_page(&library))
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/me/history"))
        .respond_with(list_page(&history))
        .mount(server)
        .await;
}

#[tokio::test]
async fn remote_ahead_is_recorded_once_and_a_quiet_round_reports_nothing() {
    let (server, dir, store, config, account_id, work_id, chapters) =
        lww_setup("Reading", T_LOCAL, "ch3", 3.0, T_REMOTE_NEWER, true).await;
    let report = run_account(&store, &config, account_id).await.unwrap();

    assert_eq!(report.progress_applied, 1, "report: {}", show!(report));
    let conflict = conflict_of(&report, ConflictKind::Progress, Winner::Remote)
        .expect("the applied reading must be reported once");
    assert_eq!(conflict.remote_at, Some(at(T_REMOTE_NEWER)));
    assert!(
        conflict.detail.contains("read through chapter ch3"),
        "{}",
        conflict.detail
    );

    // Chapters already read keep when and where they were first read; the
    // new one takes atsu.moe's reading time, not the time of this sync.
    let after = chapters_of(&store, "lww01").await;
    assert_eq!(after[0].read_at, Some(at(T_LOCAL)));
    assert_eq!(after[0].progress_origin, Some(ProgressOrigin::Local));
    assert_eq!(after[1].read_at, Some(at(T_LOCAL)));
    assert_eq!(after[1].progress_origin, Some(ProgressOrigin::Local));
    assert_eq!(after[2].read_at, Some(at(T_REMOTE_NEWER)));
    assert_eq!(after[2].progress_origin, Some(ProgressOrigin::Atsu));
    let row: LibraryRow = store.library().get(work_id.into()).await.unwrap().unwrap();
    assert_eq!(row.last_read_at, Some(at(T_REMOTE_NEWER)));
    assert_eq!(row.read_count, 3);
    assert_eq!(row.unread_count, 0);
    assert_eq!(row.current_chapter_id, Some(chapters[2].id));
    assert!((row.current_progress - 1.0).abs() < 1e-9);

    // Nothing moved on either side: the next round applies nothing, reports
    // nothing, leaves the link clean, and asks the site nothing new.
    let again = run_account(&store, &config, account_id).await.unwrap();
    assert_eq!(again.progress_applied, 0, "report: {}", show!(again));
    assert_eq!(again.status_applied, 0, "report: {}", show!(again));
    assert!(again.conflicts.is_empty(), "report: {}", show!(again));
    let links = links_of(&store, account_id).await;
    assert_eq!(links.len(), 1);
    assert!(!links[0].dirty, "nothing is waiting to be pushed");
    assert_eq!(links[0].remote_status.as_deref(), Some("Reading"));
    let after2 = chapters_of(&store, "lww01").await;
    for (before, now) in after.iter().zip(&after2) {
        assert_eq!(
            (before.read_at, before.progress_at, before.progress_origin),
            (now.read_at, now.progress_at, now.progress_origin),
            "chapter {} was rewritten by a quiet round",
            now.ch_key
        );
    }
    // Linked through its local source, the series was never asked about.
    assert_eq!(requests_matching(&server, "/api/manga/page").await, 0);
    drop(dir);
}

#[tokio::test]
async fn unfinished_remote_chapter_is_opened_never_marked_read() {
    let (_server, dir, store, config, account_id, work_id, chapters) =
        lww_setup("Reading", T_LOCAL, "ch3", 3.0, T_REMOTE_NEWER, false).await;
    let report = run_account(&store, &config, account_id).await.unwrap();

    assert_eq!(report.progress_applied, 1, "report: {}", show!(report));
    let conflict = conflict_of(&report, ConflictKind::Progress, Winner::Remote)
        .expect("the opened chapter must be reported once");
    assert!(
        conflict.detail.contains("started chapter ch3"),
        "{}",
        conflict.detail
    );

    // atsu.moe is inside chapter 3: it stays unread here, and the
    // continue-reading position moves onto it.
    let after = chapters_of(&store, "lww01").await;
    assert_eq!(after[2].read_at, None, "an unfinished chapter is not read");
    assert!(after[2].progress.abs() < 1e-9);
    assert_eq!(after[2].progress_origin, Some(ProgressOrigin::Atsu));
    let row: LibraryRow = store.library().get(work_id.into()).await.unwrap().unwrap();
    assert_eq!(row.read_count, 2);
    assert_eq!(row.unread_count, 1);
    assert_eq!(row.current_chapter_id, Some(chapters[2].id));
    assert!(row.current_progress.abs() < 1e-9);

    // And the next round does not report it again.
    let again = run_account(&store, &config, account_id).await.unwrap();
    assert_eq!(again.progress_applied, 0, "report: {}", show!(again));
    assert!(again.conflicts.is_empty(), "report: {}", show!(again));
    drop(dir);
}

#[tokio::test]
async fn the_position_moves_forward_to_atsu_and_never_back() {
    let (_server, dir, store, config, account_id, work_id, chapters) =
        lww_setup("Reading", T_LOCAL, "ch2", 2.0, T_REMOTE_NEWER, true).await;
    // The owner is already inside chapter 3 here and skipped chapter 2.
    store
        .progress()
        .set_progress(
            &[chapters[2].id],
            0.4,
            None,
            ProgressOrigin::Local,
            at(T_LOCAL),
        )
        .await
        .unwrap();
    store
        .progress()
        .mark_unread(chapters[1].id, at(T_LOCAL))
        .await
        .unwrap();

    let report = run_account(&store, &config, account_id).await.unwrap();

    // atsu.moe read the skipped chapter 2 later than anything done here: it
    // is filled in, read at atsu.moe's time.
    let after = chapters_of(&store, "lww01").await;
    assert_eq!(after[1].read_at, Some(at(T_REMOTE_NEWER)));
    assert_eq!(report.progress_applied, 1, "report: {}", show!(report));
    // The position stays where the owner is: chapter 3 at 40 %.
    let row: LibraryRow = store.library().get(work_id.into()).await.unwrap().unwrap();
    assert_eq!(row.current_chapter_id, Some(chapters[2].id));
    assert!(
        (row.current_progress - 0.4).abs() < 1e-9,
        "{}",
        row.current_progress
    );
    assert_eq!(after[2].read_at, None);
    drop(dir);
}

#[tokio::test]
async fn a_chapter_skipped_here_is_not_read_by_an_older_remote_read() {
    let (_server, dir, store, config, account_id, _work_id, chapters) =
        lww_setup("Reading", T_LOCAL, "ch2", 2.0, T_REMOTE_OLDER, true).await;
    // The owner skipped chapter 2 here and read on; that was after the
    // atsu.moe reading happened.
    store
        .progress()
        .mark_unread(chapters[1].id, at(T_LOCAL))
        .await
        .unwrap();
    mark_read(&store, &chapters[2], at(T_LOCAL)).await;

    let report = run_account(&store, &config, account_id).await.unwrap();

    let after = chapters_of(&store, "lww01").await;
    assert_eq!(after[1].read_at, None, "a deliberate skip is kept");
    assert_eq!(report.progress_applied, 0, "report: {}", show!(report));
    assert!(report.conflicts.is_empty(), "report: {}", show!(report));
    drop(dir);
}

#[tokio::test]
async fn local_ahead_is_reported_once_and_only_when_pushing() {
    let (server, dir, store, config, account_id, _work_id, chapters) =
        lww_setup("Reading", T_LOCAL, "ch2", 2.0, T_REMOTE_OLDER, true).await;

    // Pull only, and both sides sit on chapter 2: nothing is outstanding.
    let pull = run_account(&store, &config, account_id).await.unwrap();
    assert!(pull.conflicts.is_empty(), "report: {}", show!(pull));
    assert!(!links_of(&store, account_id).await[0].dirty);

    // The owner reads on here. With pushing asked for, that reading cannot
    // reach atsu.moe: it is said once, and then carried by the link.
    mark_read(&store, &chapters[2], Timestamp::now()).await;
    let pushing = config.clone().with_direction(SyncDirection::Both);
    let report = run_account(&store, &pushing, account_id).await.unwrap();
    let conflict = conflict_of(&report, ConflictKind::Progress, Winner::Local)
        .expect("unpushable local reading must be reported");
    assert_eq!(
        conflict.local_at,
        chapters_of(&store, "lww01").await[2].read_at
    );
    assert!(
        report.notes.iter().any(|n| n.contains("no write scopes")),
        "report: {}",
        show!(report)
    );
    assert!(links_of(&store, account_id).await[0].dirty);
    assert_eq!(report.pushed, 0);

    let again = run_account(&store, &pushing, account_id).await.unwrap();
    assert!(again.conflicts.is_empty(), "report: {}", show!(again));
    assert!(links_of(&store, account_id).await[0].dirty, "still waiting");
    assert_eq!(
        requests_matching(&server, "/api/read/syncProgress").await,
        0
    );
    drop(dir);
}

#[tokio::test]
async fn remote_status_changes_arrive_and_local_changes_stand() {
    let (server, dir, store, config, account_id, work_id, _chapters) =
        lww_setup("Reading", T_REMOTE_OLDER, "ch3", 3.0, T_REMOTE_OLDER, true).await;

    // Both sides say Reading.
    let first = run_account(&store, &config, account_id).await.unwrap();
    assert_eq!(first.status_applied, 0, "report: {}", show!(first));
    assert!(conflict_of(&first, ConflictKind::Status, Winner::Remote).is_none());

    // The owner drops the series on atsu.moe. The bookmark date does not
    // move; only the status did.
    server.reset().await;
    mount_lists(
        &server,
        json!([
            {"series": {"id": "lww01", "title": "LWW Work"}, "status": "Dropped", "addedAt": rfc(T_REMOTE_OLDER)}
        ]),
        json!([
            {
                "series": {"id": "lww01", "title": "LWW Work"},
                "chapter": {"id": "ch3", "title": "Chapter", "number": 3},
                "completed": true,
                "readAt": rfc(T_REMOTE_OLDER)
            }
        ]),
    )
    .await;
    let dropped = run_account(&store, &config, account_id).await.unwrap();
    let row: LibraryRow = store.library().get(work_id.into()).await.unwrap().unwrap();
    assert_eq!(
        row.status,
        LibraryStatus::Dropped,
        "report: {}",
        show!(dropped)
    );
    assert_eq!(dropped.status_applied, 1);
    assert!(conflict_of(&dropped, ConflictKind::Status, Winner::Remote).is_some());

    // Unchanged on both sides: quiet.
    let quiet = run_account(&store, &config, account_id).await.unwrap();
    assert!(quiet.conflicts.is_empty(), "report: {}", show!(quiet));

    // The owner picks it up again here, after atsu.moe's state was seen.
    // That decision stands, and pulling only makes it no one's conflict.
    store
        .library()
        .set_status(work_id.into(), LibraryStatus::CaughtUp, Timestamp::now())
        .await
        .unwrap();
    let resumed = run_account(&store, &config, account_id).await.unwrap();
    let row: LibraryRow = store.library().get(work_id.into()).await.unwrap().unwrap();
    assert_eq!(row.status, LibraryStatus::CaughtUp);
    assert!(
        resumed
            .conflicts
            .iter()
            .all(|c| c.kind != ConflictKind::Status),
        "report: {}",
        show!(resumed)
    );
    drop(dir);
}

#[tokio::test]
async fn a_first_status_is_taken_only_from_a_newer_bookmark() {
    // The bookmark predates the last local change: the local status stands
    // and the difference is reported once.
    let (_server, dir, store, config, account_id, work_id, _chapters) = lww_setup(
        "Completed",
        T_REMOTE_OLDER,
        "ch3",
        3.0,
        T_REMOTE_OLDER,
        true,
    )
    .await;
    let report = run_account(&store, &config, account_id).await.unwrap();
    let row: LibraryRow = store.library().get(work_id.into()).await.unwrap().unwrap();
    assert_eq!(
        row.status,
        LibraryStatus::Reading,
        "report: {}",
        show!(report)
    );
    assert_eq!(report.status_applied, 0);
    assert!(conflict_of(&report, ConflictKind::Status, Winner::Local).is_some());

    // The same difference is no news next round.
    let again = run_account(&store, &config, account_id).await.unwrap();
    assert!(again.conflicts.is_empty(), "report: {}", show!(again));
    drop(dir);
}

#[tokio::test]
async fn an_unknown_remote_status_leaves_the_local_status_alone() {
    let (_server, dir, store, config, account_id, work_id, _chapters) =
        lww_setup("Paused", T_REMOTE_NEWER, "ch3", 3.0, T_REMOTE_NEWER, true).await;
    let report = run_account(&store, &config, account_id).await.unwrap();
    let row: LibraryRow = store.library().get(work_id.into()).await.unwrap().unwrap();
    assert_eq!(row.status, LibraryStatus::Reading, "never guess a status");
    assert_eq!(report.status_applied, 0);
    assert!(
        report.notes.iter().any(|n| n.contains("does not know")),
        "report: {}",
        show!(report)
    );
    drop(dir);
}

// ---------------------------------------------------------------------------
// sync: linking costs
// ---------------------------------------------------------------------------

/// Mounts an identity block that matches nothing in the local library.
async fn mount_unmatched_identity(server: &MockServer) {
    Mock::given(method("GET"))
        .and(path("/api/manga/page"))
        .respond_with(ResponseTemplate::new(200).set_body_json(identity_body(
            None,
            None,
            "Nothing Here",
            "Nobody",
        )))
        .mount(server)
        .await;
}

#[tokio::test]
async fn linked_series_cost_no_identity_lookup_and_unlinked_ones_are_cached() {
    let (dir, store) = test_store().await;
    let server = MockServer::start().await;
    let config = config_at(&server.uri());
    let account_id = make_account(&store, "official").await;
    let (_w, _s) = seed_work(&store, "Local By Source", "Auth", json!({}), "s1id").await;

    mount_lists(
        &server,
        json!([
            {"series": {"id": "s1id", "title": "Whatever"}, "status": "Reading", "addedAt": rfc(T_LOCAL)},
            {"series": {"id": "u1", "title": "Unlinked One"}, "status": "Reading", "addedAt": rfc(T_LOCAL)},
            {"series": {"id": "u2", "title": "Unlinked Two"}, "status": "Reading", "addedAt": rfc(T_LOCAL)}
        ]),
        json!([]),
    )
    .await;
    mount_unmatched_identity(&server).await;
    seed_tokens(
        &store,
        &SecretCipher::new(config.encryption_key.clone()).unwrap(),
        account_id,
        false,
    )
    .await;

    // Round one: one lookup per unlinked series, none for the linked one.
    let first = run_account(&store, &config, account_id).await.unwrap();
    assert_eq!(first.linked, 1, "report: {}", show!(first));
    assert_eq!(first.identities_fetched, 2, "report: {}", show!(first));
    assert_eq!(first.unlinked.len(), 2);
    assert_eq!(first.unlinked[0].title, "Unlinked One");
    assert_eq!(requests_matching(&server, "/api/manga/page").await, 2);

    // Round two: the blocks are cached, so the site is asked nothing.
    let second = run_account(&store, &config, account_id).await.unwrap();
    assert_eq!(second.refreshed, 1, "report: {}", show!(second));
    assert_eq!(second.identities_fetched, 0, "report: {}", show!(second));
    assert_eq!(second.unlinked.len(), 2);
    assert_eq!(requests_matching(&server, "/api/manga/page").await, 2);
    let account = store.sync().account_get(account_id).await.unwrap().unwrap();
    let cached = &account.options["identityCache"]["series"];
    assert!(cached.get("u1").is_some() && cached.get("u2").is_some());
    assert!(
        cached.get("s1id").is_none(),
        "a linked series is never looked up"
    );
    drop(dir);
}

#[tokio::test]
async fn identity_lookups_stop_at_the_rate_limit_and_finish_next_round() {
    let (dir, store) = test_store().await;
    let server = MockServer::start().await;
    let config = config_at(&server.uri());
    let account_id = make_account(&store, "official").await;

    // 35 series, none of which the local library holds.
    let ids: Vec<String> = (0..35).map(|i| format!("x{i:02}")).collect();
    let library: Vec<Value> = ids
        .iter()
        .map(|id| json!({"series": {"id": id, "title": "Unheld"}, "status": "Reading", "addedAt": rfc(T_LOCAL)}))
        .collect();
    mount_lists(&server, json!(library), json!([])).await;
    mount_unmatched_identity(&server).await;
    seed_tokens(
        &store,
        &SecretCipher::new(config.encryption_key.clone()).unwrap(),
        account_id,
        false,
    )
    .await;

    // The documented ceiling is 30 requests a minute. Two go to the lists;
    // the 29th lookup is refused without touching the wire, and the round
    // ends cleanly with the rest carried over.
    let first = run_account(&store, &config, account_id).await.unwrap();
    assert_eq!(first.identities_fetched, 28, "report: {}", show!(first));
    assert_eq!(first.identities_deferred, 7, "report: {}", show!(first));
    assert_eq!(first.unlinked.len(), 35, "deferred series are still named");
    assert_eq!(
        first
            .unlinked
            .iter()
            .filter(|s| s.reason.contains("request limit"))
            .count(),
        7
    );
    assert!(first.notes.iter().any(|n| n.contains("request limit")));
    assert_eq!(requests_matching(&server, "/api/manga/page").await, 28);
    let account = store.sync().account_get(account_id).await.unwrap().unwrap();
    assert_eq!(account.status, "connected", "a rate limit is not a failure");

    // Next round, with a fresh budget: the seven never asked for go first.
    let second = run_account(&store, &config, account_id).await.unwrap();
    assert_eq!(second.identities_fetched, 7, "report: {}", show!(second));
    assert_eq!(second.identities_deferred, 0);
    assert!(
        second
            .unlinked
            .iter()
            .all(|s| !s.reason.contains("request limit"))
    );
    assert_eq!(requests_matching(&server, "/api/manga/page").await, 35);
    drop(dir);
}

// ---------------------------------------------------------------------------
// churn watch
// ---------------------------------------------------------------------------

#[tokio::test]
async fn build_version_change_raises_needs_attention() {
    let (dir, store) = test_store().await;
    let server = MockServer::start().await;
    let config = config_at(&server.uri());
    let account_id = make_account(&store, "official").await;

    Mock::given(method("GET"))
        .and(path("/api"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "ok": true,
            "upSince": "2026-12-10T15:09:46.584Z",
            "deploymentSlot": "blue",
            "buildVersion": "1796914546"
        })))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "ok": true,
            "upSince": "2026-12-11T09:00:00.000Z",
            "deploymentSlot": "green",
            "buildVersion": "1797000000"
        })))
        .mount(&server)
        .await;

    // First check: baseline only, status untouched.
    let change = check_build_version_once(&store, &config, account_id)
        .await
        .unwrap();
    assert!(change.is_none());
    let account = store.sync().account_get(account_id).await.unwrap().unwrap();
    assert_eq!(account.status, "disconnected");

    // Second check after the deploy: needs attention + an event.
    let change = check_build_version_once(&store, &config, account_id)
        .await
        .unwrap()
        .expect("a buildVersion change must be reported");
    assert_eq!(change.from, "1796914546");
    assert_eq!(change.to, "1797000000");
    let account = store.sync().account_get(account_id).await.unwrap().unwrap();
    assert_eq!(account.status, "needs_attention");
    assert!(account.last_error.contains("buildVersion"));
    let events = store.events().after(0, 10).await.unwrap();
    assert!(
        events.iter().any(|e| e.kind == EventKind::SyncChanged
            && e.data["reason"] == "build_version_changed"
            && e.data["from"] == "1796914546"
            && e.data["to"] == "1797000000"),
        "events: {events:?}"
    );

    // No change on the third check.
    let change = check_build_version_once(&store, &config, account_id)
        .await
        .unwrap();
    assert!(change.is_none());
    drop(dir);
}

#[tokio::test]
async fn churn_watch_task_starts_and_stops() {
    let (dir, store) = test_store().await;
    let server = MockServer::start().await;
    let config = config_at(&server.uri());
    let account_id = make_account(&store, "official").await;
    Mock::given(method("GET"))
        .and(path("/api"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "ok": true, "buildVersion": "v-static", "deploymentSlot": "blue"
        })))
        .mount(&server)
        .await;
    let watch = crate::churn::start_churn_watch(
        store.clone(),
        config,
        account_id,
        Duration::from_millis(30),
    )
    .unwrap();
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(!watch.is_finished());
    assert!(!watch.is_finished());
    watch.shutdown().await;
    drop(dir);
}

// ---------------------------------------------------------------------------
// rich path (unofficial)
// ---------------------------------------------------------------------------

/// The recorded anonymous `allChapters` fixture (242 rows, progress null).
fn recorded_all_chapters() -> String {
    std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../wf-engines/fixtures/atsu/all_chapters.body"),
    )
    .unwrap()
}

#[tokio::test]
async fn cookie_path_parses_the_recorded_rpc_bodies() {
    let (dir, _store) = test_store().await;
    let server = MockServer::start().await;
    let config = config_at(&server.uri());

    let recorded = recorded_all_chapters();
    Mock::given(method("GET"))
        .and(path("/api/manga/allChapters"))
        .and(query_param("mangaId", "2VgNt"))
        .respond_with(ResponseTemplate::new(200).set_body_string(recorded.clone()))
        .mount(&server)
        .await;
    // The recorded payload has `"progress": null` on every row (anonymous);
    // a logged-in session uses the same row shape with a progress object.
    let with_progress = {
        let mut value: Value = serde_json::from_str(&recorded).unwrap();
        value["chapters"][0].as_object_mut().unwrap().insert(
            "progress".to_string(),
            json!({
                "page": 23, "pages": 24, "frac": 1.0, "ts": 1_794_666_326_000_i64,
                "strip": false, "nextChapterId": "prIIkU"
            }),
        );
        value.to_string()
    };
    Mock::given(method("GET"))
        .and(path("/api/manga/allChapters"))
        .and(query_param("mangaId", "other"))
        .respond_with(ResponseTemplate::new(200).set_body_string(with_progress))
        .mount(&server)
        .await;

    let core = HttpCore::new(&config).unwrap();
    let rich = RichClient::new(
        core,
        &config,
        SecretString::from("__Host-session=cookie-value"),
    )
    .unwrap();

    // The recorded body parses in full: 242 rows, every progress null.
    let rows = rich.all_chapters("2VgNt").await.unwrap();
    assert_eq!(rows.len(), 242);
    assert!(rows.iter().all(|r| r.progress.is_none()));
    assert_eq!(rows[0].id, "06pJXe");
    assert_eq!(
        rows[0].scanlation_manga_id.as_deref(),
        Some("cmrsjj6s100002eqvm319u8nr")
    );

    // A session row with progress parses the per-chapter position.
    let rows = rich.all_chapters("other").await.unwrap();
    let progress = rows[0].progress.clone().unwrap();
    assert_eq!(progress.page, 23);
    assert_eq!(progress.pages, 24);
    assert!(progress.is_complete());
    assert_eq!(
        progress.ts.map(|t| t.0),
        Some(Timestamp::from_millis(1_794_666_326_000))
    );
    assert_eq!(progress.next_chapter_id.as_deref(), Some("prIIkU"));

    // The write-back posts the documented batch shape.
    Mock::given(method("POST"))
        .and(path("/api/read/syncProgress"))
        .and(body_partial_json(json!({
            "progress": [{"mangaScanlationId": "scan-1", "mangaId": "2VgNt", "chapterId": "ch1", "page": 19, "pages": 20, "frac": 1.0, "strip": false}]
        })))
        .respond_with(ResponseTemplate::new(200).set_body_string("{}"))
        .mount(&server)
        .await;
    let rows = vec![ProgressWriteRow {
        manga_scanlation_id: "scan-1".to_string(),
        manga_id: "2VgNt".to_string(),
        chapter_id: "ch1".to_string(),
        page: 19,
        pages: 20,
        frac: 1.0,
        ts: 1_794_666_326_000,
        strip: false,
    }];
    rich.write_progress(&rows).await.unwrap();
    drop(dir);
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn rich_run_pulls_progress_ratings_and_pushes_when_enabled() {
    let (dir, store) = test_store().await;
    let server = MockServer::start().await;
    let config = AtsuConfig::new("c", "http://x/cb", key32())
        .unwrap()
        .with_base_url(Url::parse(&server.uri()).unwrap())
        .with_session_cookie(SecretString::from("__Host-session=cookie-value"))
        .with_direction(SyncDirection::Both)
        .with_write_back(true);
    let account_id = make_account(&store, "rich").await;

    let (work_id, source_id) =
        seed_work(&store, "Rich Work", "Rich Author", json!({}), "rich01").await;
    store
        .library()
        .track(
            work_id.into(),
            LibraryStatus::Reading,
            Timestamp::from_secs(T_LOCAL),
        )
        .await
        .unwrap();
    let chapters = seed_chapters(&store, source_id, 3, 20).await;
    // Local: chapter 2 was read just now (the site has nothing on it yet, so
    // it must be pushed); chapters 1 and 3 were never opened here.
    mark_read(&store, &chapters[1], Timestamp::now()).await;

    // The bookmark stamp must be newer than the local row's latest update
    // (chapter 2 was marked read "now" by the setup).
    let newer_stamp = Timestamp::now().plus(Duration::from_secs(3600));
    Mock::given(method("GET"))
        .and(path("/api/user/bookmarksPage"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "items": [
                {"mangaId": "rich01", "rating": 9, "bookmarkStatus": "Reading",
                 "updatedAt": rfc(newer_stamp.as_secs()), "manga": {"id": "rich01", "title": "Rich Work"}}
            ]
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/manga/page"))
        .and(query_param("id", "rich01"))
        .respond_with(ResponseTemplate::new(200).set_body_json(identity_body(
            None,
            None,
            "Rich Work",
            "Rich Author",
        )))
        .mount(&server)
        .await;
    // Remote per-chapter progress: ch1 read at T_REMOTE_NEWER (newer than the
    // local stamp); ch2/ch3 have no progress on the site yet.
    Mock::given(method("GET"))
        .and(path("/api/manga/allChapters"))
        .and(query_param("mangaId", "rich01"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "chapters": [
                {"id": "ch1", "scanlationMangaId": "scan-a", "title": "Chapter 1", "number": 1,
                 "createdAt": 1, "index": 0, "pageCount": 20,
                 "progress": {"page": 19, "pages": 20, "frac": 1.0, "ts": T_REMOTE_NEWER * 1000, "strip": false}},
                {"id": "ch2", "scanlationMangaId": "scan-a", "title": "Chapter 2", "number": 2,
                 "createdAt": 1, "index": 1, "pageCount": 20, "progress": null},
                {"id": "ch3", "scanlationMangaId": "scan-a", "title": "Chapter 3", "number": 3,
                 "createdAt": 1, "index": 2, "pageCount": 20, "progress": null}
            ]
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/read/syncProgress"))
        .respond_with(ResponseTemplate::new(200).set_body_string("{}"))
        .mount(&server)
        .await;

    let report = run_account(&store, &config, account_id).await.unwrap();
    assert_eq!(report.mode, "rich");
    assert_eq!(report.remote_library, 1, "report: {}", show!(report));
    assert_eq!(report.progress_applied, 1, "report: {}", show!(report));
    assert_eq!(report.ratings_applied, 1, "report: {}", show!(report));
    assert_eq!(report.pushed, 1, "report: {}", show!(report));

    // ch1 became read at the remote timestamp, with atsu origin.
    let source = store
        .sources()
        .by_provider_ext(PROVIDER, "rich01")
        .await
        .unwrap()
        .unwrap();
    let after = store.chapters().list_for_source(source.id).await.unwrap();
    assert_eq!(after[0].read_at, Some(Timestamp::from_secs(T_REMOTE_NEWER)));
    assert_eq!(after[0].progress_origin, Some(ProgressOrigin::Atsu));
    // ch2's newer local state was pushed, not overwritten.
    assert!(
        after[1].read_at.map(Timestamp::as_secs).unwrap() >= T_LOCAL,
        "chapter 2 local state must survive"
    );
    assert_eq!(after[1].progress_origin, Some(ProgressOrigin::Local));

    // The position stays on chapter 2, read here more recently than
    // anything read on atsu.moe.
    let row: LibraryRow = store.library().get(work_id.into()).await.unwrap().unwrap();
    assert_eq!(row.current_chapter_id, Some(chapters[1].id));
    // Two differences were decided: the rating and the pulled position.
    assert_eq!(report.conflicts.len(), 2, "report: {}", show!(report));
    let links = store.sync().links_for_account(account_id).await.unwrap();
    assert_eq!(links.len(), 1);
    assert!(!links[0].dirty, "the push left nothing waiting");

    // The pushed row is chapter 2 with the site's completion shape.
    let posts: Vec<wiremock::Request> = server
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .filter(|r| r.url.path() == "/api/read/syncProgress")
        .collect();
    assert_eq!(posts.len(), 1);
    let body: Value = serde_json::from_slice(&posts[0].body).unwrap();
    let row = &body["progress"][0];
    assert_eq!(row["mangaId"], "rich01");
    assert_eq!(row["chapterId"], "ch2");
    assert_eq!(row["mangaScanlationId"], format!("scan-src-{source_id}"));
    assert_eq!(row["page"], 19);
    assert_eq!(row["pages"], 20);
    assert_eq!(row["frac"], 1.0);
    assert!(row["ts"].as_i64().unwrap() > T_LOCAL * 1000);
    // The session cookie rode along on every request (never logged anywhere).
    for request in server.received_requests().await.unwrap() {
        let cookie = request
            .headers
            .get("cookie")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        assert_eq!(cookie, "__Host-session=cookie-value");
    }
    drop(dir);
}

#[tokio::test]
async fn rich_mode_without_cookie_fails_cleanly() {
    let (dir, store) = test_store().await;
    let config = AtsuConfig::new("c", "http://x/cb", key32()).unwrap();
    let account_id = make_account(&store, "rich").await;
    let err = run_account(&store, &config, account_id).await.unwrap_err();
    assert!(matches!(err, Error::InvalidInput(_)), "{err}");
    drop(dir);
}

#[tokio::test]
async fn unknown_account_is_not_found() {
    let (dir, store) = test_store().await;
    let config = AtsuConfig::new("c", "http://x/cb", key32()).unwrap();
    let err = run_account(&store, &config, 9999).await.unwrap_err();
    assert!(matches!(err, Error::NotFound(_)), "{err}");
    drop(dir);
}

// ---------------------------------------------------------------------------
// wire shapes and events
// ---------------------------------------------------------------------------

#[test]
fn wire_payloads_deserialize_the_documented_shapes() {
    // Library row (report 04 §3.2).
    let entry: crate::client::LibraryEntry = serde_json::from_value(json!({
        "series": {"id": "2VgNt", "title": "Witch Hat Atelier", "englishTitle": null, "url": "/manga/2VgNt"},
        "status": "ReReading",
        "addedAt": "2026-12-10T15:09:46.584Z"
    }))
    .unwrap();
    assert_eq!(entry.series.id, "2VgNt");
    assert_eq!(entry.status, "ReReading");
    assert_eq!(
        entry.added_at.map(|t| t.0),
        Timestamp::parse_rfc3339("2026-12-10T15:09:46.584Z").ok()
    );
    // History row.
    let entry: crate::client::HistoryEntry = serde_json::from_value(json!({
        "series": {"id": "2VgNt", "title": "Witch Hat Atelier"},
        "chapter": {"id": "Vvfgs", "title": "Chapter 130", "number": 130},
        "completed": false,
        "readAt": "2026-12-11T01:02:03Z"
    }))
    .unwrap();
    assert_eq!(entry.chapter.id, "Vvfgs");
    assert!(!entry.completed);
    // Identity block (recorded manga page fields).
    let identity: RemoteIdentity = serde_json::from_value(json!({
        "id": "2VgNt", "title": "Witch Hat Atelier", "anilistId": "98263", "malId": "100035",
        "authors": [{"name": "Kamome Shirahama"}, {"name": "Kamome Shirahama"}]
    }))
    .unwrap();
    assert_eq!(identity.anilist_id.as_deref(), Some("98263"));
    assert_eq!(identity.primary_author(), Some("Kamome Shirahama"));
}

#[tokio::test]
async fn sync_event_appended_with_summary() {
    let (dir, store) = test_store().await;
    let server = MockServer::start().await;
    let config = config_at(&server.uri());
    let account_id = make_account(&store, "official").await;
    Mock::given(method("POST"))
        .and(path("/api/oauth/token"))
        .respond_with(token_response("atsu_at_ev", "atsu_rt_ev"))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/me/library"))
        .respond_with(list_page(&json!([])))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/me/history"))
        .respond_with(list_page(&json!([])))
        .mount(&server)
        .await;
    seed_tokens(
        &store,
        &SecretCipher::new(config.encryption_key.clone()).unwrap(),
        account_id,
        false,
    )
    .await;
    let report = run_account(&store, &config, account_id).await.unwrap();
    assert_eq!(report.remote_library, 0);
    let events = store.events().after(0, 10).await.unwrap();
    assert!(
        events.iter().any(|e| e.kind == EventKind::SyncChanged
            && e.data["account_id"] == account_id
            && e.data["mode"] == "official"),
        "events: {events:?}"
    );
    let account = store.sync().account_get(account_id).await.unwrap().unwrap();
    assert_eq!(account.status, "connected");
    assert!(account.last_sync_at.is_some());
    drop(dir);
}
