//! Works and sources repository tests.

use super::common::{BASE, test_store, tracked, ts, uniq, work};
use crate::{NewSource, PollOutcome, WorkUpdate};
use wf_core::ids::WorkId;
use wf_core::kinds::{Kind, PublishStatus, SourceHealth};

#[tokio::test]
async fn work_insert_get_roundtrip() {
    let t = test_store().await;
    let mut new = crate::NewWork::comic("Mother of Learning");
    new.author = "nobody103".into();
    new.description = "time loop".into();
    new.started_at = Some(ts(-500));
    new.aliases = vec!["MoL".into()];
    new.tags = vec!["fantasy".into(), "loop".into()];
    new.ext_ids.insert("royalroad".into(), "21220".into());
    new.publish_status = PublishStatus::Ongoing;
    let id = t.store.works().insert(&new, BASE).await.unwrap();

    let got = t.store.works().get(id).await.unwrap().expect("work exists");
    assert_eq!(got.title, "Mother of Learning");
    assert_eq!(got.kind, Kind::Comic);
    assert_eq!(got.author, "nobody103");
    assert_eq!(got.aliases, vec!["MoL".to_owned()]);
    assert_eq!(
        got.ext_ids.get("royalroad").map(String::as_str),
        Some("21220")
    );
    assert_eq!(got.started_at, Some(ts(-500)));
    assert_eq!(got.title_sort, "mother of learning");
    assert!(
        t.store
            .works()
            .get(WorkId(999_999))
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn work_update_metadata_and_cover() {
    let t = test_store().await;
    let id = work(&t.store, "Original Title", Kind::Text).await;

    let update = WorkUpdate {
        title: Some("Renamed".into()),
        started_at: Some(Some(ts(10))),
        aliases: Some(vec!["alt".into()]),
        ..WorkUpdate::default()
    };
    t.store
        .works()
        .update_metadata(id, &update, ts(20))
        .await
        .unwrap();
    let w = t.store.works().get(id).await.unwrap().unwrap();
    assert_eq!(w.title, "Renamed");
    assert_eq!(w.started_at, Some(ts(10)));
    assert_eq!(w.aliases, vec!["alt".to_owned()]);

    // Clearing a nullable field via Some(None).
    let clear = WorkUpdate {
        started_at: Some(None),
        ..WorkUpdate::default()
    };
    t.store
        .works()
        .update_metadata(id, &clear, ts(30))
        .await
        .unwrap();
    assert_eq!(
        t.store.works().get(id).await.unwrap().unwrap().started_at,
        None
    );

    t.store
        .works()
        .set_cover(id, Some("cover-1"), ts(40))
        .await
        .unwrap();
    assert_eq!(
        t.store
            .works()
            .get(id)
            .await
            .unwrap()
            .unwrap()
            .cover_key
            .as_deref(),
        Some("cover-1")
    );
    t.store.works().set_cover(id, None, ts(50)).await.unwrap();
    assert_eq!(
        t.store.works().get(id).await.unwrap().unwrap().cover_key,
        None
    );
}

#[tokio::test]
async fn work_by_ids_preserves_order() {
    let t = test_store().await;
    let a = work(&t.store, "alpha", Kind::Text).await;
    let b = work(&t.store, "beta", Kind::Text).await;
    let c = work(&t.store, "gamma", Kind::Text).await;
    let got = t.store.works().by_ids(&[c, a, c, b]).await.unwrap();
    assert_eq!(
        got.iter().map(|w| w.id).collect::<Vec<_>>(),
        vec![c, a, c, b]
    );
}

#[tokio::test]
async fn work_delete_cascades() {
    let t = test_store().await;
    let (work_id, source_id) = tracked(&t.store, "gone soon", Kind::Text).await;
    super::common::seed_chapters(&t.store, source_id, 3, ts(0), false).await;
    assert_eq!(t.store.works().count().await.unwrap(), 1);
    assert!(t.store.works().delete(work_id).await.unwrap());
    assert_eq!(t.store.works().count().await.unwrap(), 0);
    assert!(t.store.works().get(work_id).await.unwrap().is_none());
    assert!(
        t.store
            .chapters()
            .list_for_source(source_id)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(!t.store.works().delete(work_id).await.unwrap());
}

#[tokio::test]
async fn source_insert_lookup_and_listing() {
    let t = test_store().await;
    let work_id = work(&t.store, "multi-source", Kind::Text).await;
    let mk = |provider: &str, ext: &str, primary: bool, prio: i64| NewSource {
        work_id,
        provider: provider.into(),
        ext_id: ext.into(),
        url: format!("https://example.org/{ext}"),
        title: None,
        author: None,
        description: None,
        cover_url: String::new(),
        kind: Kind::Text,
        publish_status: PublishStatus::Unknown,
        is_primary: primary,
        priority: prio,
        enabled: true,
    };
    let s1 = t
        .store
        .sources()
        .insert(&mk("spacebattles", &uniq("ext1"), true, 0), ts(0))
        .await
        .unwrap();
    let s2 = t
        .store
        .sources()
        .insert(&mk("royalroad", &uniq("ext2"), false, 100), ts(0))
        .await
        .unwrap();

    let listed = t.store.sources().list_for_work(work_id).await.unwrap();
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].id, s1, "primary sorts first");
    assert!(listed[0].is_primary);
    assert!(!listed[1].is_primary);

    let by_ext = t
        .store
        .sources()
        .by_provider_ext("spacebattles", &listed[0].ext_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(by_ext.id, s1);
    assert_eq!(
        t.store.sources().get(s2).await.unwrap().unwrap().work_id,
        work_id
    );
    assert_eq!(t.store.sources().work_of(s2).await.unwrap(), work_id.0);
}

#[tokio::test]
async fn source_set_primary_demotes_others() {
    let t = test_store().await;
    let work_id = work(&t.store, "promote me", Kind::Text).await;
    let mk = |ext: &str, primary: bool| NewSource {
        work_id,
        provider: "p".into(),
        ext_id: ext.into(),
        url: format!("https://example.org/{ext}"),
        title: None,
        author: None,
        description: None,
        cover_url: String::new(),
        kind: Kind::Text,
        publish_status: PublishStatus::Unknown,
        is_primary: primary,
        priority: if primary { 0 } else { 100 },
        enabled: true,
    };
    let a = t
        .store
        .sources()
        .insert(&mk(&uniq("a"), true), ts(0))
        .await
        .unwrap();
    let b = t
        .store
        .sources()
        .insert(&mk(&uniq("b"), false), ts(0))
        .await
        .unwrap();

    t.store.sources().set_primary(b, ts(1)).await.unwrap();
    let listed = t.store.sources().list_for_work(work_id).await.unwrap();
    let primary: Vec<_> = listed.iter().filter(|s| s.is_primary).collect();
    assert_eq!(primary.len(), 1);
    assert_eq!(primary[0].id, b);
    assert_eq!(primary[0].priority, 0);
    let old = listed.iter().find(|s| s.id == a).unwrap();
    assert!(!old.is_primary);
    assert_eq!(old.priority, 100, "demoted back to default priority");
}

fn due_source(work_id: WorkId, ext: &str) -> NewSource {
    NewSource {
        work_id,
        provider: "p".into(),
        ext_id: ext.to_owned(),
        url: format!("https://example.org/{ext}"),
        title: None,
        author: None,
        description: None,
        cover_url: String::new(),
        kind: Kind::Text,
        publish_status: PublishStatus::Unknown,
        is_primary: true,
        priority: 100,
        enabled: true,
    }
}

#[tokio::test]
async fn source_enable_disable_and_due_order() {
    let t = test_store().await;
    let w1 = work(&t.store, "due-w1", Kind::Text).await;
    let w2 = work(&t.store, "due-w2", Kind::Text).await;
    let w3 = work(&t.store, "due-w3", Kind::Text).await;
    let w4 = work(&t.store, "due-w4", Kind::Text).await;
    let s1 = t
        .store
        .sources()
        .insert(&due_source(w1, &uniq("early")), ts(0))
        .await
        .unwrap();
    let s2 = t
        .store
        .sources()
        .insert(&due_source(w2, &uniq("later")), ts(0))
        .await
        .unwrap();
    let s3 = t
        .store
        .sources()
        .insert(&due_source(w3, &uniq("future")), ts(0))
        .await
        .unwrap();
    // Push s3's next poll beyond the horizon.
    t.store
        .sources()
        .record_poll(
            s3,
            &PollOutcome {
                health: SourceHealth::Ok,
                changed: false,
                error: None,
                next_poll_at: ts(500),
                poll_interval_ms: 1_000,
            },
            ts(0),
        )
        .await
        .unwrap();
    let s4 = t
        .store
        .sources()
        .insert(&due_source(w4, &uniq("disabled")), ts(0))
        .await
        .unwrap();
    t.store
        .sources()
        .set_enabled(s4, false, ts(0))
        .await
        .unwrap();
    let disabled = t.store.sources().get(s4).await.unwrap().unwrap();
    assert!(!disabled.enabled);

    let due = t.store.sources().due(ts(0), 10).await.unwrap();
    let due_ids: Vec<_> = due.iter().map(|s| s.id).collect();
    assert_eq!(
        due_ids,
        vec![s1, s2],
        "most overdue first, disabled and future excluded"
    );
    assert!(!due_ids.contains(&s3));

    // A sweep asks for every enabled source, due or not.
    let enabled: Vec<_> = t
        .store
        .sources()
        .list_enabled(10)
        .await
        .unwrap()
        .into_iter()
        .map(|s| s.id)
        .collect();
    assert_eq!(enabled, vec![s1, s2, s3], "disabled sources stay out");
}

#[tokio::test]
async fn source_record_poll_updates_bookkeeping() {
    let t = test_store().await;
    let (_w, source_id) = tracked(&t.store, "polled", Kind::Text).await;

    t.store
        .sources()
        .record_poll(
            source_id,
            &PollOutcome {
                health: SourceHealth::Ok,
                changed: true,
                error: None,
                next_poll_at: ts(15),
                poll_interval_ms: 900_000,
            },
            ts(5),
        )
        .await
        .unwrap();
    let s = t.store.sources().get(source_id).await.unwrap().unwrap();
    assert_eq!(s.health, SourceHealth::Ok);
    assert_eq!(s.last_polled_at, Some(ts(5)));
    assert_eq!(s.last_ok_at, Some(ts(5)));
    assert_eq!(s.last_change_at, Some(ts(5)));
    assert_eq!((s.consecutive_failures, s.consecutive_empty), (0, 0));
    assert_eq!(s.next_poll_at, ts(15));
    assert_eq!(s.poll_interval_ms, 900_000);

    // Empty poll: no change, empty streak increments, ok timestamp advances.
    t.store
        .sources()
        .record_poll(
            source_id,
            &PollOutcome {
                health: SourceHealth::Ok,
                changed: false,
                error: None,
                next_poll_at: ts(30),
                poll_interval_ms: 900_000,
            },
            ts(20),
        )
        .await
        .unwrap();
    let s = t.store.sources().get(source_id).await.unwrap().unwrap();
    assert_eq!(s.last_change_at, Some(ts(5)), "change timestamp unchanged");
    assert_eq!(s.consecutive_empty, 1);

    // Failure: failures streak increments, empty resets, error recorded.
    t.store
        .sources()
        .record_poll(
            source_id,
            &PollOutcome {
                health: SourceHealth::Blocked,
                changed: false,
                error: Some("challenge".into()),
                next_poll_at: ts(60),
                poll_interval_ms: 3_600_000,
            },
            ts(40),
        )
        .await
        .unwrap();
    let s = t.store.sources().get(source_id).await.unwrap().unwrap();
    assert_eq!(s.health, SourceHealth::Blocked);
    assert_eq!(s.last_error, "challenge");
    assert_eq!(s.consecutive_failures, 1);
    assert_eq!(s.consecutive_empty, 0, "empty streak resets on failure");
    assert_eq!(s.last_ok_at, Some(ts(20)));

    // List-state replacement.
    t.store
        .sources()
        .set_list_state(source_id, r#"{"hash":"abc"}"#, ts(45))
        .await
        .unwrap();
    let s = t.store.sources().get(source_id).await.unwrap().unwrap();
    assert_eq!(s.list_state, r#"{"hash":"abc"}"#);

    // Cover-address replacement, as the cover job records it once the image
    // is on hand (the other bookkeeping above stays as it was).
    t.store
        .sources()
        .set_cover_url(source_id, "https://img.test/cover.png", ts(46))
        .await
        .unwrap();
    let s = t.store.sources().get(source_id).await.unwrap().unwrap();
    assert_eq!(s.cover_url, "https://img.test/cover.png");
    assert_eq!(s.list_state, r#"{"hash":"abc"}"#);
    assert_eq!(s.consecutive_failures, 1);
    assert_eq!(s.updated_at, ts(46));
}

#[tokio::test]
async fn search_finds_prefixes_and_substrings() {
    let t = test_store().await;
    let mol = work(&t.store, "Mother of Learning", Kind::Text).await;
    let worm = work(&t.store, "Worm", Kind::Text).await;
    let mut comic = crate::NewWork::comic("Learning to Fly");
    comic.author = "someone".into();
    let comic_id = t.store.works().insert(&comic, BASE).await.unwrap();

    // Full token (FTS on both backends).
    let hits = t.store.works().search("learning", 10).await.unwrap();
    let ids: Vec<_> = hits.iter().map(|w| w.id).collect();
    assert!(ids.contains(&mol), "token match on title");
    assert!(ids.contains(&comic_id), "token match on title");

    // Prefix of a word (FTS prefix query).
    let hits = t.store.works().search("learn", 10).await.unwrap();
    assert!(hits.iter().any(|w| w.id == mol));

    // Substring inside a word falls back to LIKE.
    let hits = t.store.works().search("ther of", 10).await.unwrap();
    assert!(hits.iter().any(|w| w.id == mol), "substring fallback");

    // Author search.
    let hits = t.store.works().search("someone", 10).await.unwrap();
    assert!(hits.iter().any(|w| w.id == comic_id));

    // No results for gibberish.
    assert!(
        t.store
            .works()
            .search("zzzzqqqq", 10)
            .await
            .unwrap()
            .is_empty()
    );

    // SQL metacharacters are inert: they are stripped, so "%worm%" behaves
    // like "worm" (matches Worm, nothing else).
    let hits = t.store.works().search("%worm_%", 10).await.unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].id, worm);
}
