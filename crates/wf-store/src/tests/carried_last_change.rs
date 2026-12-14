//! Migration 0005: a source carried in by an earlier `import` is given the
//! arrival of its newest chapter as the last change of its listing, and its
//! next poll goes back to the scheduler, which placed it by the wrong
//! dormancy.

use super::common::{seed_chapters_with_prefix, test_store, tracked, ts};
use crate::{ImportSourceState, Store};
use wf_core::ids::SourceId;
use wf_core::kinds::{Kind, SourceHealth};
use wf_core::time::Timestamp;

/// Runs the migration's statement on the store, the way a start-up would.
async fn apply(store: &Store) {
    let sqlite = include_str!("../../../../migrations/sqlite/0005_carried_last_change.sql");
    let postgres = include_str!("../../../../migrations/postgres/0005_carried_last_change.sql");
    match store {
        Store::Sqlite(pool) => {
            sqlx::raw_sql(sqlite).execute(pool).await.unwrap();
        }
        Store::Postgres(pool) => {
            sqlx::raw_sql(postgres).execute(pool).await.unwrap();
        }
    }
}

/// Puts a source on a schedule: its next poll (in micros from the epoch) and
/// how many polls it has failed in a row. Written per backend, as a statement
/// handed to the driver must be: Postgres numbers its parameters.
async fn schedule(store: &Store, source: SourceId, next_poll_at: i64, failures: i64) {
    match store {
        Store::Sqlite(pool) => {
            sqlx::query(
                "UPDATE sources SET next_poll_at = ?, consecutive_failures = ? WHERE id = ?",
            )
            .bind(next_poll_at)
            .bind(failures)
            .bind(source.0)
            .execute(pool)
            .await
            .unwrap();
        }
        Store::Postgres(pool) => {
            sqlx::query(
                "UPDATE sources SET next_poll_at = $1, consecutive_failures = $2 WHERE id = $3",
            )
            .bind(next_poll_at)
            .bind(failures)
            .bind(source.0)
            .execute(pool)
            .await
            .unwrap();
        }
    }
}

async fn source(store: &Store, source: SourceId) -> crate::Source {
    store.sources().get(source).await.unwrap().unwrap()
}

#[tokio::test]
async fn carried_sources_get_the_arrival_of_their_newest_chapter() {
    let t = test_store().await;
    let store = &t.store;
    let (_active_work, active) = tracked(store, "updated yesterday", Kind::Text).await;
    let (_quiet_work, quiet) = tracked(store, "quiet for months", Kind::Text).await;
    let (_bare_work, bare) = tracked(store, "no chapters", Kind::Text).await;
    let (_known_work, known) = tracked(store, "has a change time", Kind::Text).await;
    let (_failing_work, failing) = tracked(store, "failing", Kind::Text).await;
    seed_chapters_with_prefix(store, active, "a", 0, 2, ts(60), true).await;
    seed_chapters_with_prefix(store, active, "b", 2, 1, ts(7_200), true).await;
    seed_chapters_with_prefix(store, quiet, "q", 0, 2, ts(200_000), true).await;
    seed_chapters_with_prefix(store, failing, "f", 0, 1, ts(500), true).await;
    // Four hours out, as the wrong dormancy had placed them.
    schedule(store, active, ts(4 * 60).as_micros(), 0).await;
    schedule(store, failing, ts(6 * 60).as_micros(), 3).await;
    store
        .sources()
        .apply_import_state(
            known,
            &ImportSourceState {
                health: SourceHealth::Ok,
                last_error: String::new(),
                last_ok_at: None,
                last_polled_at: None,
                consecutive_failures: 0,
                list_state: None,
                last_change_at: Some(ts(30)),
            },
            ts(0),
        )
        .await
        .unwrap();

    apply(store).await;

    let after = source(store, active).await;
    assert_eq!(
        after.last_change_at,
        Some(ts(7_200)),
        "the newest chapter's arrival, not the oldest's"
    );
    assert_eq!(
        after.next_poll_at,
        Timestamp::UNIX_EPOCH,
        "its next poll goes back to the scheduler"
    );
    assert_eq!(source(store, quiet).await.last_change_at, Some(ts(200_000)));
    assert_eq!(source(store, bare).await.last_change_at, None);
    assert_eq!(
        source(store, known).await.last_change_at,
        Some(ts(30)),
        "a change time the source already had is kept"
    );
    let after = source(store, failing).await;
    assert_eq!(after.last_change_at, Some(ts(500)));
    assert_eq!(
        after.next_poll_at,
        ts(6 * 60),
        "a failing source keeps the wait its failures earned"
    );

    // Applied again (a re-run, a restore): nothing moves. In particular the
    // schedule is not handed back a second time.
    schedule(store, active, ts(9 * 60).as_micros(), 0).await;
    apply(store).await;
    let after = source(store, active).await;
    assert_eq!(after.last_change_at, Some(ts(7_200)));
    assert_eq!(after.next_poll_at, ts(9 * 60));
}
