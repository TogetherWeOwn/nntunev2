//! Plan concurrency through the production Store acquisition: extra lease
//! slots fill up to the cap, the next start is held, and a released slot
//! is reused at once.
use super::disposable_accounts::{self, Accounts};
use nntune_api::playback::{self, LeaseAcquire};
use nntune_api::worker_entry::lease_slots_for_postgres_test as acquire;
use std::time::Duration;
use tokio::time::timeout;

async fn start(user: &str, session: &str, play: &str, now: u64) -> LeaseAcquire {
    acquire(
        disposable_accounts::connect_guarded().await.unwrap(),
        user,
        session,
        "track",
        play,
        now,
        false,
        2,
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn plan_cap_fills_slots_holds_the_next_and_reuses_a_released_slot() {
    let accounts = timeout(Duration::from_secs(5), Accounts::new(1))
        .await
        .unwrap();
    let db = &accounts.observer;
    // Production statements are unqualified, so run them on a connection
    // with the default search path (the observer pins `pg_temp`).
    let raw = disposable_accounts::connect_guarded().await.unwrap();
    let user = accounts.id(0).to_string();
    let now: i64 = db
        .query_one(
            "SELECT extract(epoch from statement_timestamp())::bigint",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    let now = now as u64;
    assert_eq!(
        start(&user, "a", "play-a", now).await,
        LeaseAcquire::Acquired { epoch: 1 }
    );
    assert_eq!(
        start(&user, "b", "play-b", now).await,
        LeaseAcquire::Acquired { epoch: 1 }
    );
    match start(&user, "c", "play-c", now).await {
        LeaseAcquire::Held { retry_after_secs } => assert!(retry_after_secs > 0),
        other => panic!("third start must be held, got {other:?}"),
    }
    let slots: Vec<(i32, String)> = raw
        .query(playback::playback_lease_slots_select_statement(), &[&user])
        .await
        .unwrap()
        .iter()
        .map(|row| (row.get("slot"), row.get("session_id")))
        .collect();
    assert_eq!(slots, [(0, "a".to_string()), (1, "b".to_string())]);
    // Release the extra slot; a stale touch stamped earlier cannot revive it.
    let released = raw
        .query(
            playback::playback_lease_slot_release_statement(),
            &[&user, &"b", &"play-b", &1i64, &(now as i64)],
        )
        .await
        .unwrap();
    assert_eq!(released.len(), 1);
    let touched = raw
        .query(
            playback::playback_lease_slot_touch_statement(),
            &[
                &user,
                &"b",
                &"play-b",
                &1i64,
                &(now as i64 + 45),
                &(now as i64 - 1),
            ],
        )
        .await
        .unwrap();
    assert!(touched.is_empty());
    assert_eq!(
        start(&user, "c", "play-c", now).await,
        LeaseAcquire::Acquired { epoch: 2 }
    );
    let touched = raw
        .query(
            playback::playback_lease_slot_touch_statement(),
            &[
                &user,
                &"c",
                &"play-c",
                &2i64,
                &(now as i64 + 50),
                &(now as i64 + 5),
            ],
        )
        .await
        .unwrap();
    assert_eq!(touched.len(), 1);
    accounts.cleanup().await;
    let left: i64 = disposable_accounts::connect()
        .await
        .query_one(
            "SELECT count(*) FROM public.playback_lease_slots WHERE user_id = $1",
            &[&user],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(left, 0, "slot rows cascade with the user");
}
