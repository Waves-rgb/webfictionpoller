//! What the admin and compatibility surfaces read: the first-user gate,
//! user and token listings, source removal and failover order, the primary
//! source of many works, legacy ids, and the job overview.

use super::common::{BASE, test_store, tracked, ts, uniq, work};
use wf_core::ids::{SourceId, UserId};
use wf_core::kinds::SourceHealth;

use crate::{ImportSourceState, Kind, NewApiToken, NewJob, NewSource, NewUser, PublishStatus};

#[tokio::test]
async fn only_one_first_user_ever() {
    // A database of its own: this gate is about an instance with no users.
    let dir = tempfile::tempdir().unwrap();
    let fresh = crate::Store::open_sqlite(dir.path().join("first.db"))
        .await
        .unwrap();
    fresh.migrate().await.unwrap();
    let now = ts(0);
    let owner = NewUser {
        username: "owner".to_owned(),
        password_hash: "argon2id$owner".to_owned(),
    };
    let intruder = NewUser {
        username: "intruder".to_owned(),
        password_hash: "argon2id$intruder".to_owned(),
    };
    let first = fresh.users().create_first(&owner, now).await.unwrap();
    assert_eq!(first, Some(UserId(1)));
    // A second setup loses, whatever name it asks for.
    assert!(
        fresh
            .users()
            .create_first(&intruder, now)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(fresh.users().count().await.unwrap(), 1);
    // Ordinary creation is unaffected once the instance is set up.
    fresh.users().create(&intruder, now).await.unwrap();
    assert_eq!(fresh.users().count().await.unwrap(), 2);
    let listed = fresh.users().list().await.unwrap();
    assert_eq!(
        listed
            .iter()
            .map(|u| u.username.as_str())
            .collect::<Vec<_>>(),
        vec!["owner", "intruder"]
    );
    fresh.close().await;
}

#[tokio::test]
async fn legacy_tokens_are_listed_and_upgraded_in_place() {
    let t = test_store().await;
    let owner = NewUser {
        username: uniq("legacy-owner"),
        password_hash: "argon2id$x".to_owned(),
    };
    let user_id = t.store.users().create(&owner, ts(0)).await.unwrap();
    let legacy = NewApiToken {
        user_id,
        token_hash: "$2a$10$notarealhash".to_owned(),
        prefix: "wfp_".to_owned(),
        label: "reader".to_owned(),
        device_id: "ereader".to_owned(),
        legacy_bcrypt: Some("$2a$10$notarealhash".to_owned()),
        expires_at: None,
    };
    let fresh = NewApiToken {
        legacy_bcrypt: None,
        token_hash: "sha256-of-something".to_owned(),
        ..legacy.clone()
    };
    let legacy_id = t.store.tokens().issue(&legacy, ts(0)).await.unwrap();
    let fresh_id = t.store.tokens().issue(&fresh, ts(0)).await.unwrap();

    // Only the token that still carries its bcrypt hash is a legacy one.
    let before = t.store.tokens().list_legacy_active().await.unwrap();
    assert_eq!(
        before.iter().map(|row| row.id).collect::<Vec<_>>(),
        vec![legacy_id]
    );

    // Upgraded in place: same id, label and owner; found by hash from now on.
    assert!(
        t.store
            .tokens()
            .set_hash(legacy_id, "sha256-of-the-plaintext")
            .await
            .unwrap()
    );
    let upgraded = t
        .store
        .tokens()
        .by_hash("sha256-of-the-plaintext")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(upgraded.id, legacy_id);
    assert_eq!(upgraded.label, "reader");
    assert_eq!(upgraded.user_id, user_id);
    assert!(upgraded.legacy_bcrypt.is_none());
    assert!(
        t.store
            .tokens()
            .list_legacy_active()
            .await
            .unwrap()
            .is_empty()
    );
    // A revoked token is nobody's candidate.
    assert!(
        !t.store
            .tokens()
            .set_hash(fresh_id + 1_000, "x")
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn import_setters_restore_bookkeeping_and_stamps() {
    let t = test_store().await;
    let (_, source) = tracked(&t.store, "legacy home", Kind::Text).await;
    let before = t.store.sources().get(source).await.unwrap().unwrap();

    // A legacy source that failed twice, last fine at +1h, last tried +2h,
    // whose chapters were listed before this instance knew it, and whose
    // listing last changed 90 minutes ago.
    assert_eq!(before.list_state, "{}", "a fresh source was never listed");
    assert_eq!(before.last_change_at, None);
    t.store
        .sources()
        .apply_import_state(
            source,
            &ImportSourceState {
                health: SourceHealth::Error,
                last_error: "429 Too Many Requests".to_owned(),
                last_ok_at: Some(ts(3_600)),
                last_polled_at: Some(ts(7_200)),
                consecutive_failures: 2,
                list_state: Some(crate::LIST_STATE_LISTED.to_owned()),
                last_change_at: Some(ts(5_400)),
            },
            ts(7_200),
        )
        .await
        .unwrap();
    let after = t.store.sources().get(source).await.unwrap().unwrap();
    assert_eq!(after.list_state, crate::LIST_STATE_LISTED);
    assert_eq!(after.health, SourceHealth::Error);
    assert_eq!(after.last_error, "429 Too Many Requests");
    assert_eq!(after.last_ok_at, Some(ts(3_600)));
    assert_eq!(after.last_polled_at, Some(ts(7_200)));
    assert_eq!(after.consecutive_failures, 2);
    assert_eq!(after.last_change_at, Some(ts(5_400)));
    // Scheduling is the new instance's business, not the legacy app's.
    assert_eq!(after.next_poll_at, before.next_poll_at);
    assert_eq!(after.enabled, before.enabled);

    // Said again without a change time, the one it has stays.
    t.store
        .sources()
        .apply_import_state(
            source,
            &ImportSourceState {
                health: SourceHealth::Ok,
                last_error: String::new(),
                last_ok_at: Some(ts(3_600)),
                last_polled_at: Some(ts(7_200)),
                consecutive_failures: 0,
                list_state: None,
                last_change_at: None,
            },
            ts(7_200),
        )
        .await
        .unwrap();
    let again = t.store.sources().get(source).await.unwrap().unwrap();
    assert_eq!(again.last_change_at, Some(ts(5_400)));

    // A legacy token's stamps come back exactly.
    let owner = NewUser {
        username: uniq("stamped-owner"),
        password_hash: "argon2id$x".to_owned(),
    };
    let user_id = t.store.users().create(&owner, ts(0)).await.unwrap();
    let hash = uniq("sha256-stamped");
    let id = t
        .store
        .tokens()
        .issue(
            &NewApiToken {
                user_id,
                token_hash: hash.clone(),
                prefix: "wfp_".to_owned(),
                label: "ereader".to_owned(),
                device_id: "kobo".to_owned(),
                legacy_bcrypt: None,
                expires_at: Some(ts(90_000)),
            },
            ts(5),
        )
        .await
        .unwrap();
    t.store
        .tokens()
        .set_stamps(id, Some(ts(500)), Some(ts(600)))
        .await
        .unwrap();
    let token = t.store.tokens().by_hash(&hash).await.unwrap().unwrap();
    assert_eq!(token.last_used_at, Some(ts(500)));
    assert_eq!(token.revoked_at, Some(ts(600)));
    assert_eq!(token.created_at, ts(5));
    assert_eq!(token.expires_at, Some(ts(90_000)));
}

#[tokio::test]
async fn a_source_goes_only_when_another_stays() {
    let t = test_store().await;
    let (work_id, first) = tracked(&t.store, "two homes", Kind::Text).await;
    // The work's only source stays.
    assert!(!t.store.sources().delete(first, ts(1)).await.unwrap());

    let tag = uniq("alt");
    let second = t
        .store
        .sources()
        .insert(
            &NewSource {
                work_id,
                provider: format!("prov-{tag}"),
                ext_id: tag.clone(),
                url: format!("https://alt.example/{tag}"),
                title: None,
                author: None,
                description: None,
                cover_url: String::new(),
                kind: Kind::Text,
                publish_status: PublishStatus::Unknown,
                is_primary: false,
                priority: 100,
                enabled: true,
            },
            ts(1),
        )
        .await
        .unwrap();

    // Removing the primary promotes the one behind it.
    assert!(t.store.sources().delete(first, ts(2)).await.unwrap());
    let left = t.store.sources().list_for_work(work_id).await.unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].id, second);
    assert!(left[0].is_primary, "the remaining source took over");
    // …and now it is the last one, so it stays.
    assert!(!t.store.sources().delete(second, ts(3)).await.unwrap());
    assert!(
        !t.store
            .sources()
            .delete(SourceId(999_999), ts(3))
            .await
            .unwrap(),
        "no such source"
    );
}

#[tokio::test]
async fn failover_order_follows_priority() {
    let t = test_store().await;
    let (work_id, first) = tracked(&t.store, "order", Kind::Text).await;
    let tag = uniq("second");
    let second = t
        .store
        .sources()
        .insert(
            &NewSource {
                work_id,
                provider: format!("prov-{tag}"),
                ext_id: tag.clone(),
                url: format!("https://alt.example/{tag}"),
                title: None,
                author: None,
                description: None,
                cover_url: String::new(),
                kind: Kind::Text,
                publish_status: PublishStatus::Unknown,
                is_primary: false,
                priority: 100,
                enabled: true,
            },
            ts(1),
        )
        .await
        .unwrap();
    t.store
        .sources()
        .set_priority(second, 7, ts(2))
        .await
        .unwrap();
    let rows = t.store.sources().list_for_work(work_id).await.unwrap();
    assert_eq!(rows[0].id, second, "lower priority comes first");
    assert!(!rows[0].is_primary, "…but the primary is unchanged");
    // Priority 0 is the primary.
    t.store
        .sources()
        .set_priority(second, 0, ts(3))
        .await
        .unwrap();
    let rows = t.store.sources().list_for_work(work_id).await.unwrap();
    assert!(rows[0].is_primary && rows[0].id == second);
    assert!(!rows[1].is_primary && rows[1].id == first);
}

#[tokio::test]
async fn primary_sources_of_many_works_in_one_query_and_legacy_ids() {
    let t = test_store().await;
    let (a, _) = tracked(&t.store, "alpha", Kind::Text).await;
    let (b, _) = tracked(&t.store, "beta", Kind::Text).await;
    let bare = work(&t.store, "no source yet", Kind::Text).await;
    let primaries = t.store.sources().primary_of(&[a, b, bare]).await.unwrap();
    assert_eq!(
        primaries.len(),
        2,
        "the work without a source yields nothing"
    );
    assert!(primaries.iter().all(|source| source.is_primary));

    // The legacy index.
    let mut imported = crate::NewWork::comic("Imported comic");
    imported.legacy_kind = Some("comic_series".to_owned());
    imported.legacy_id = Some(4242);
    let id = t.store.works().insert(&imported, BASE).await.unwrap();
    assert_eq!(
        t.store
            .works()
            .by_legacy("comic_series", 4242)
            .await
            .unwrap()
            .map(|found| found.id),
        Some(id)
    );
    assert!(
        t.store
            .works()
            .by_legacy("series", 4242)
            .await
            .unwrap()
            .is_none(),
        "the legacy table is part of the identity"
    );
    assert_eq!(t.store.works().count().await.unwrap(), 4);
}

#[tokio::test]
async fn jobs_can_be_listed_and_counted() {
    let t = test_store().await;
    let other: i64 = t
        .store
        .jobs()
        .counts()
        .await
        .unwrap()
        .into_iter()
        .map(|(_, count)| count)
        .sum();
    let keys = [uniq("a"), uniq("b"), uniq("c")];
    let mut ids = Vec::new();
    for key in &keys {
        ids.push(
            t.store
                .jobs()
                .enqueue(
                    &NewJob {
                        kind: "fetch_content".to_owned(),
                        dedupe_key: Some(key.clone()),
                        payload: serde_json::json!({}),
                        run_at: ts(60),
                        priority: 5,
                        max_attempts: 3,
                    },
                    ts(0),
                )
                .await
                .unwrap(),
        );
    }
    let recent = t.store.jobs().recent(2).await.unwrap();
    assert_eq!(
        recent.iter().map(|job| job.id).collect::<Vec<_>>(),
        [ids[2], ids[1]],
        "newest first"
    );
    let counts = t.store.jobs().counts().await.unwrap();
    let queued = counts
        .iter()
        .find(|(state, _)| state == "queued")
        .map_or(0, |(_, count)| *count);
    assert_eq!(queued, other + 3);

    // Cancelling by dedupe key removes queued jobs only, and says how many.
    let running_key = uniq("running");
    let running = t
        .store
        .jobs()
        .enqueue(
            &NewJob {
                kind: "fetch_content".to_owned(),
                dedupe_key: Some(running_key.clone()),
                payload: serde_json::json!({}),
                run_at: ts(0),
                // First in line, whatever other tests left in the queue.
                priority: -1,
                max_attempts: 3,
            },
            ts(0),
        )
        .await
        .unwrap();
    let claimed = t.store.jobs().claim("w", ts(1)).await.unwrap().unwrap();
    assert_eq!(claimed.id, running);
    let all = [keys[0].clone(), keys[1].clone(), running_key];
    assert_eq!(
        t.store.jobs().cancel_queued(&all).await.unwrap(),
        2,
        "the running job is the worker's to finish"
    );
    assert_eq!(t.store.jobs().cancel_queued(&all).await.unwrap(), 0);
    assert_eq!(t.store.jobs().cancel_queued(&[]).await.unwrap(), 0);
    let mine_queued = t
        .store
        .jobs()
        .recent(500)
        .await
        .unwrap()
        .iter()
        .filter(|job| keys.contains(&job.dedupe_key.clone().unwrap_or_default()))
        .filter(|job| job.state == crate::JobState::Queued)
        .count();
    assert_eq!(mine_queued, 1, "only the last of the three is still queued");
}
