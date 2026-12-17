//! CRUD modules (users, sessions, tokens, providers, sync) and the
//! pages/covers/blobs repositories, plus concurrent-writer robustness.

use std::sync::Arc;

use super::common::{seed_chapters, test_store, tracked, ts};
use crate::{
    NewApiToken, NewBlob, NewCover, NewPage, NewProviderConfig, NewSession, NewSyncAccount,
    NewSyncLink, PageState,
};
use wf_core::kinds::Kind;

#[tokio::test]
async fn users_sessions_and_tokens() {
    let t = test_store().await;
    assert_eq!(t.store.users().count().await.unwrap(), 0);

    let user = crate::NewUser {
        username: "admin".into(),
        password_hash: "argon2id$...".into(),
    };
    let uid = t.store.users().create(&user, ts(0)).await.unwrap();
    assert_eq!(t.store.users().count().await.unwrap(), 1);

    let by_name = t.store.users().by_name("admin").await.unwrap().unwrap();
    assert_eq!(by_name.id, uid);
    assert!(t.store.users().by_name("nope").await.unwrap().is_none());

    t.store.users().touch_login(uid, ts(1)).await.unwrap();
    assert_eq!(
        t.store
            .users()
            .get(uid)
            .await
            .unwrap()
            .unwrap()
            .last_login_at,
        Some(ts(1))
    );

    t.store
        .users()
        .set_password(uid, "argon2id$new")
        .await
        .unwrap();
    assert_eq!(
        t.store
            .users()
            .get(uid)
            .await
            .unwrap()
            .unwrap()
            .password_hash,
        "argon2id$new"
    );

    // Sessions.
    let session = NewSession {
        token_hash: "session-hash-1".into(),
        user_id: uid,
        csrf_token: "csrf-1".into(),
        data: serde_json::json!({"k": "v"}),
        created_at: ts(0),
        expires_at: ts(60),
        last_seen_at: ts(0),
    };
    t.store.sessions().put(&session).await.unwrap();
    let got = t
        .store
        .sessions()
        .get("session-hash-1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got.user_id, uid);
    assert_eq!(got.data["k"], "v");
    t.store
        .sessions()
        .touch("session-hash-1", ts(2), ts(70))
        .await
        .unwrap();
    let got = t
        .store
        .sessions()
        .get("session-hash-1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got.last_seen_at, ts(2));
    assert_eq!(got.expires_at, ts(70));

    // Expired sessions are prunable.
    let mut expiring = session.clone();
    expiring.token_hash = "session-hash-2".into();
    expiring.expires_at = ts(1);
    t.store.sessions().put(&expiring).await.unwrap();
    assert_eq!(t.store.sessions().delete_expired(ts(30)).await.unwrap(), 1);
    assert!(
        t.store
            .sessions()
            .get("session-hash-2")
            .await
            .unwrap()
            .is_none()
    );
    assert!(t.store.sessions().delete("session-hash-1").await.unwrap());

    // Tokens.
    let token = NewApiToken {
        user_id: uid,
        token_hash: "sha256hex".into(),
        prefix: "wfp_".into(),
        label: "phone".into(),
        device_id: "dev-1".into(),
        legacy_bcrypt: None,
        expires_at: None,
    };
    let tid = t.store.tokens().issue(&token, ts(0)).await.unwrap();
    let got = t
        .store
        .tokens()
        .by_hash("sha256hex")
        .await
        .unwrap()
        .unwrap();
    assert_eq!((got.id, got.user_id), (tid, uid));
    assert_eq!(t.store.tokens().list_for_user(uid).await.unwrap().len(), 1);
    t.store.tokens().touch_used(tid, ts(3)).await.unwrap();
    assert_eq!(
        t.store
            .tokens()
            .by_hash("sha256hex")
            .await
            .unwrap()
            .unwrap()
            .last_used_at,
        Some(ts(3))
    );
    assert!(t.store.tokens().revoke(tid, ts(4)).await.unwrap());
    assert!(
        t.store
            .tokens()
            .list_for_user(uid)
            .await
            .unwrap()
            .is_empty(),
        "revoked filtered"
    );
    let revoked = t
        .store
        .tokens()
        .by_hash("sha256hex")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(revoked.revoked_at, Some(ts(4)));

    // Legacy bcrypt hashes import verbatim.
    let mut legacy = token.clone();
    legacy.token_hash = "$2y$10$legacy".into();
    legacy.legacy_bcrypt = Some("$2y$10$legacy".into());
    let _ltid = t.store.tokens().issue(&legacy, ts(5)).await.unwrap();
    let got = t
        .store
        .tokens()
        .by_hash("$2y$10$legacy")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got.legacy_bcrypt.as_deref(), Some("$2y$10$legacy"));
}

#[tokio::test]
async fn provider_configs_crud() {
    let t = test_store().await;
    let cfg = NewProviderConfig {
        provider: "spacebattles".into(),
        cookies: "cf_clearance=abc".into(),
        username: "reader".into(),
        secret: "enc:aes-gcm".into(),
        options: serde_json::json!({"login_tested": true}),
        updated_at: ts(0),
    };
    t.store.providers().upsert(&cfg).await.unwrap();
    let got = t
        .store
        .providers()
        .get("spacebattles")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got.cookies, "cf_clearance=abc");
    assert_eq!(got.options["login_tested"], true);

    let mut updated = cfg.clone();
    updated.cookies = "cf_clearance=def".into();
    updated.updated_at = ts(1);
    t.store.providers().upsert(&updated).await.unwrap();
    assert_eq!(t.store.providers().list().await.unwrap().len(), 1);
    assert_eq!(
        t.store
            .providers()
            .get("spacebattles")
            .await
            .unwrap()
            .unwrap()
            .cookies,
        "cf_clearance=def"
    );
    assert!(t.store.providers().delete("spacebattles").await.unwrap());
    assert!(
        t.store
            .providers()
            .get("spacebattles")
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn sync_accounts_and_links() {
    let t = test_store().await;
    let (work_id, _src) = tracked(&t.store, "atsu target", Kind::Comic).await;
    let account = NewSyncAccount {
        provider: "atsu".into(),
        mode: "official".into(),
        label: "main".into(),
        secret: "enc:oauth-tokens".into(),
        status: "connected".into(),
        options: serde_json::json!({"write_back": false}),
    };
    let aid = t
        .store
        .sync()
        .account_create(&account, ts(0))
        .await
        .unwrap();

    let link = NewSyncLink {
        account_id: aid,
        work_id,
        ext_id: "atsu-123".into(),
        remote_status: Some("reading".into()),
        remote_updated_at: Some(ts(0)),
        last_seen_at: Some(ts(0)),
        dirty: false,
    };
    t.store.sync().link(&link).await.unwrap();
    let links = t.store.sync().links_for_account(aid).await.unwrap();
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].ext_id, "atsu-123");
    assert_eq!(
        t.store.sync().links_for_work(work_id).await.unwrap().len(),
        1
    );

    t.store
        .sync()
        .link_set_dirty(links[0].id, true)
        .await
        .unwrap();
    let links = t.store.sync().links_for_work(work_id).await.unwrap();
    assert!(links[0].dirty);
    t.store
        .sync()
        .link_set_remote(links[0].id, Some("reading"), Some(ts(5)), ts(5))
        .await
        .unwrap();
    let links = t.store.sync().links_for_work(work_id).await.unwrap();
    assert!(!links[0].dirty, "remote write clears dirtiness");
    assert_eq!(links[0].remote_updated_at, Some(ts(5)));

    t.store
        .sync()
        .account_set_status(aid, "error", Some("rate limited"), None, ts(6))
        .await
        .unwrap();
    let acc = t.store.sync().account_get(aid).await.unwrap().unwrap();
    assert_eq!(acc.status, "error");
    assert_eq!(acc.last_error, "rate limited");
    t.store
        .sync()
        .account_set_secret(aid, "enc:refreshed", ts(7))
        .await
        .unwrap();
    assert_eq!(
        t.store
            .sync()
            .account_get(aid)
            .await
            .unwrap()
            .unwrap()
            .secret,
        "enc:refreshed"
    );

    let options = serde_json::json!({"write_back": true, "identityCache": {"series": {}}});
    t.store
        .sync()
        .account_set_options(aid, &options, ts(8))
        .await
        .unwrap();
    assert_eq!(
        t.store
            .sync()
            .account_get(aid)
            .await
            .unwrap()
            .unwrap()
            .options,
        options
    );

    assert!(t.store.sync().unlink(aid, work_id).await.unwrap());
    assert!(!t.store.sync().unlink(aid, work_id).await.unwrap());
    assert!(t.store.sync().account_delete(aid).await.unwrap());
    assert!(t.store.sync().accounts().await.unwrap().is_empty());
}

#[tokio::test]
async fn pages_covers_and_blobs() {
    let t = test_store().await;
    let (_w, source_id) = tracked(&t.store, "comic pages", Kind::Comic).await;
    seed_chapters(&t.store, source_id, 2, ts(0), false).await;
    let chapters = t.store.chapters().list_for_source(source_id).await.unwrap();
    let ch = chapters[0].id;

    for i in 0..3i64 {
        let page = NewPage {
            chapter_id: ch,
            page_index: i,
            url: format!("https://cdn.example.org/{i}.jpg"),
            src: serde_json::json!({"hash": i}),
            blob_key: None,
            width: None,
            height: None,
            content_type: "image/jpeg".into(),
            state: PageState::Pending,
            fetched_at: None,
        };
        t.store.pages().upsert(&page).await.unwrap();
    }
    assert_eq!(t.store.pages().list(ch).await.unwrap().len(), 3);

    // Storing a blob stamps state and keeps previously probed dimensions.
    let mut with_dims = NewPage {
        chapter_id: ch,
        page_index: 0,
        url: "https://cdn.example.org/0.jpg".into(),
        src: serde_json::json!({"hash": 0}),
        blob_key: None,
        width: Some(800),
        height: Some(1200),
        content_type: "image/jpeg".into(),
        state: PageState::Ready,
        fetched_at: Some(ts(1)),
    };
    t.store.pages().upsert(&with_dims).await.unwrap();
    let fetched = t.store.pages().get(ch, 0).await.unwrap().unwrap();
    assert_eq!((fetched.width, fetched.height), (Some(800), Some(1200)));

    with_dims.width = Some(0); // zero dims keep stored values
    with_dims.height = None;
    t.store.pages().upsert(&with_dims).await.unwrap();
    let fetched = t.store.pages().get(ch, 0).await.unwrap().unwrap();
    assert_eq!(
        (fetched.width, fetched.height),
        (Some(800), Some(1200)),
        "dims preserved"
    );

    t.store
        .pages()
        .set_blob(ch, 1, "blob-page-1", ts(2))
        .await
        .unwrap();
    let p1 = t.store.pages().get(ch, 1).await.unwrap().unwrap();
    assert_eq!(p1.blob_key.as_deref(), Some("blob-page-1"));
    assert_eq!(p1.state, PageState::Ready);
    assert_eq!(t.store.pages().delete_for_chapter(ch).await.unwrap(), 3);
    assert!(t.store.pages().list(ch).await.unwrap().is_empty());

    // Covers.
    let cover = NewCover {
        key: "cover-hash-1".into(),
        work_id: None,
        url: "https://cdn.example.org/cover.jpg".into(),
        blob_key: "blob-cover-1".into(),
        content_type: "image/jpeg".into(),
        width: Some(400),
        height: Some(600),
        fetched_at: Some(ts(0)),
    };
    t.store.covers().put(&cover).await.unwrap();
    let work_id = super::common::work(&t.store, "cover owner", Kind::Text).await;
    let mut attached = cover.clone();
    attached.work_id = Some(work_id);
    t.store.covers().put(&attached).await.unwrap();
    assert_eq!(
        t.store.covers().list_for_work(work_id).await.unwrap().len(),
        1
    );
    t.store
        .works()
        .set_cover(work_id, Some("cover-hash-1"), ts(1))
        .await
        .unwrap();
    assert!(
        t.store
            .covers()
            .get("cover-hash-1")
            .await
            .unwrap()
            .is_some()
    );
    assert!(t.store.covers().delete("cover-hash-1").await.unwrap());

    // Blobs.
    let blob = NewBlob {
        key: "blob-page-1".into(),
        kind: "comic-page".into(),
        size: 42_000,
        content_type: "image/jpeg".into(),
        created_at: ts(0),
        last_access_at: None,
    };
    t.store.blobs().put(&blob).await.unwrap();
    assert_eq!(
        t.store
            .blobs()
            .get("blob-page-1")
            .await
            .unwrap()
            .unwrap()
            .size,
        42_000
    );
    t.store.blobs().touch("blob-page-1", ts(1)).await.unwrap();
    assert_eq!(
        t.store
            .blobs()
            .get("blob-page-1")
            .await
            .unwrap()
            .unwrap()
            .last_access_at,
        Some(ts(1))
    );

    // The orphan query: blob-page-1 is referenced by no page any more.
    let orphans = t.store.blobs().orphans(ts(1), 10).await.unwrap();
    assert!(orphans.iter().any(|b| b.key == "blob-page-1"));
    assert!(t.store.blobs().delete("blob-page-1").await.unwrap());
    assert!(t.store.blobs().get("blob-page-1").await.unwrap().is_none());
}

#[tokio::test]
async fn concurrent_writers_never_hit_lock_errors() {
    let t = test_store().await;
    let (work_id, source_id) = tracked(&t.store, "hammered", Kind::Text).await;
    seed_chapters(&t.store, source_id, 60, ts(0), false).await;
    let rows = t.store.chapters().list_for_source(source_id).await.unwrap();

    let store = Arc::new(t.store.clone());
    let mut handles = Vec::new();
    for worker in 0..4 {
        let store = Arc::clone(&store);
        let chunk: Vec<_> = rows
            .iter()
            .skip(worker * 15)
            .take(15)
            .map(|c| c.id)
            .collect();
        handles.push(tokio::spawn(async move {
            for id in chunk {
                store.progress().mark_read(id, ts(1)).await.unwrap();
                store.progress().mark_unread(id, ts(2)).await.unwrap();
            }
        }));
    }
    for h in handles {
        h.await.unwrap();
    }
    let lib = t.store.library().get(work_id).await.unwrap().unwrap();
    assert_eq!(
        (lib.unread_count, lib.read_count),
        (60, 0),
        "all workers toggled everything back to unread"
    );
}

#[tokio::test]
async fn other_sessions_end_and_a_revoked_token_comes_back() {
    let t = test_store().await;
    let uid = t
        .store
        .users()
        .create(
            &crate::NewUser {
                username: "admin".into(),
                password_hash: "argon2id$...".into(),
            },
            ts(0),
        )
        .await
        .unwrap();
    let other = t
        .store
        .users()
        .create(
            &crate::NewUser {
                username: "second".into(),
                password_hash: "argon2id$...".into(),
            },
            ts(0),
        )
        .await
        .unwrap();
    let session = |token_hash: &str, user_id| NewSession {
        token_hash: token_hash.into(),
        user_id,
        csrf_token: "csrf".into(),
        data: serde_json::json!({}),
        created_at: ts(0),
        expires_at: ts(60),
        last_seen_at: ts(0),
    };
    for hash in ["asking", "other-browser"] {
        t.store.sessions().put(&session(hash, uid)).await.unwrap();
    }
    t.store
        .sessions()
        .put(&session("someone-else", other))
        .await
        .unwrap();

    // The one asking stays; the account's others go; nobody else's does.
    assert_eq!(
        t.store
            .sessions()
            .delete_others(uid, Some("asking"))
            .await
            .unwrap(),
        1
    );
    assert!(t.store.sessions().get("asking").await.unwrap().is_some());
    assert!(
        t.store
            .sessions()
            .get("other-browser")
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        t.store
            .sessions()
            .get("someone-else")
            .await
            .unwrap()
            .is_some()
    );

    // With none kept, every one of the account's goes.
    assert_eq!(
        t.store.sessions().delete_others(uid, None).await.unwrap(),
        1
    );
    assert!(t.store.sessions().get("asking").await.unwrap().is_none());
    assert!(
        t.store
            .sessions()
            .get("someone-else")
            .await
            .unwrap()
            .is_some()
    );
    assert_eq!(
        t.store.sessions().delete_others(uid, None).await.unwrap(),
        0
    );

    // A token that was revoked comes back for its own user, once.
    let tid = t
        .store
        .tokens()
        .issue(
            &NewApiToken {
                user_id: uid,
                token_hash: "sha256hex".into(),
                prefix: "wfp_".into(),
                label: "phone".into(),
                device_id: "dev-1".into(),
                legacy_bcrypt: None,
                expires_at: None,
            },
            ts(0),
        )
        .await
        .unwrap();
    assert!(
        !t.store.tokens().restore(tid, uid).await.unwrap(),
        "not revoked yet"
    );
    assert!(t.store.tokens().revoke(tid, ts(5)).await.unwrap());
    assert_eq!(
        t.store
            .tokens()
            .by_hash("sha256hex")
            .await
            .unwrap()
            .unwrap()
            .revoked_at,
        Some(ts(5)),
        "the row stays, marked"
    );
    assert!(
        !t.store.tokens().restore(tid, other).await.unwrap(),
        "not theirs"
    );
    assert_eq!(
        t.store
            .tokens()
            .by_hash("sha256hex")
            .await
            .unwrap()
            .unwrap()
            .revoked_at,
        Some(ts(5)),
        "and is still marked"
    );
    assert!(t.store.tokens().restore(tid, uid).await.unwrap());
    let back = t
        .store
        .tokens()
        .by_hash("sha256hex")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(back.id, tid);
    assert_eq!(back.revoked_at, None);
    assert_eq!(t.store.tokens().list_for_user(uid).await.unwrap().len(), 1);
    assert!(!t.store.tokens().restore(tid, uid).await.unwrap(), "once");
}
