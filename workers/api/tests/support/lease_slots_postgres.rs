//! Plan concurrency through the production Store acquisition: extra lease
//! slots fill up to the cap, the next start is held, and a released slot
//! is reused at once.
use super::disposable_accounts::{self, Accounts};
use nntune_api::handlers::Store;
use nntune_api::playback::LeaseAcquire;
use nntune_api::worker_entry::{
    lease_slots_for_postgres_test as acquire, session_retry_store_for_postgres_test,
    sole_lease_for_postgres_test as sole,
};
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
        // A stale, wider cap from before the lock: admission must still
        // honour the plan the account holds now (two streams below).
        3,
    )
    .await
    .unwrap()
}

async fn store() -> impl Store {
    session_retry_store_for_postgres_test(disposable_accounts::connect_guarded().await.unwrap())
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
    // Only this test uses the `max` plan; give it two streams and an
    // active subscription for the account.
    raw.execute(
        "UPDATE public.plans SET max_concurrent_streams = 2 WHERE id = 'max'",
        &[],
    )
    .await
    .unwrap();
    raw.execute(
        "INSERT INTO public.subscriptions (user_id,stripe_subscription_id,stripe_customer_id,stripe_subscription_item_id,stripe_price_id,plan_id,status,paid_through_at) VALUES ($1,$1,$1,$1,'synthetic-price','max','active',now() + interval '1 hour')",
        &[&user],
    )
    .await
    .unwrap();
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
    let slots: Vec<(u32, String)> = store()
        .await
        .playback_lease_slots(&user)
        .await
        .unwrap()
        .into_iter()
        .map(|(slot, row)| (slot, row.session_id))
        .collect();
    assert_eq!(slots, [(0, "a".to_string()), (1, "b".to_string())]);
    // One-lease (private) acquisition refuses while an extra slot is live,
    // even with slot 0 free.
    assert!(store()
        .await
        .release_playback_lease(&user, "a", "play-a", 1, now)
        .await
        .unwrap());
    match sole(&raw, &user, "private", "play-p", now).await.unwrap() {
        LeaseAcquire::Held { retry_after_secs } => assert!(retry_after_secs > 0),
        other => panic!("private acquisition must be held, got {other:?}"),
    }
    // Player a restarts in its own lapsed slot 0.
    assert_eq!(
        start(&user, "a", "play-a2", now).await,
        LeaseAcquire::Acquired { epoch: 2 }
    );
    // Production touch reaches the extra slot (slot 0 misses first).
    assert!(store()
        .await
        .touch_playback_lease(&user, "b", "play-b", 1, now, now + 45)
        .await
        .unwrap());
    // Production release ends the extra slot; a touch stamped earlier
    // cannot revive it.
    assert!(store()
        .await
        .release_playback_lease(&user, "b", "play-b", 1, now)
        .await
        .unwrap());
    assert!(!store()
        .await
        .touch_playback_lease(&user, "b", "play-b", 1, now - 1, now + 45)
        .await
        .unwrap());
    assert!(!store()
        .await
        .release_playback_lease(&user, "b", "play-b", 1, now)
        .await
        .unwrap());
    assert_eq!(
        start(&user, "c", "play-c", now).await,
        LeaseAcquire::Acquired { epoch: 2 }
    );
    assert!(store()
        .await
        .touch_playback_lease(&user, "c", "play-c", 2, now + 5, now + 50)
        .await
        .unwrap());
    let expiry: i64 = raw
        .query_one(
            "SELECT expires_at FROM public.playback_lease_slots WHERE user_id = $1 AND slot = 1",
            &[&user],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(expiry, now as i64 + 50);
    // Once a later acquisition counts slot 1 as lapsed, a heartbeat stamped
    // before its lapse cannot revive it beside the new lease.
    assert_eq!(
        start(&user, "e", "play-e", now + 60).await,
        LeaseAcquire::Acquired { epoch: 3 }
    );
    assert!(!store()
        .await
        .touch_playback_lease(&user, "c", "play-c", 2, now + 49, now + 94)
        .await
        .unwrap());
    raw.execute(
        "UPDATE public.plans SET max_concurrent_streams = 1 WHERE id = 'max'",
        &[],
    )
    .await
    .unwrap();
    raw.execute(
        "DELETE FROM public.subscriptions WHERE user_id = $1",
        &[&user],
    )
    .await
    .unwrap();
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
