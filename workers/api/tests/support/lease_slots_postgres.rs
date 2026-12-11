use super::{blocker_observer::observe_blocked, disposable_accounts};
use nntune_api::handlers::Store;
use nntune_api::playback::LeaseAcquire;
use nntune_api::worker_entry::{
    lease_slots_for_postgres_test as acquire, session_retry_store_for_postgres_test,
    sole_lease_for_postgres_test as sole,
};
use std::time::Duration;
use tokio::time::timeout;
use tokio_postgres::Client;

async fn store() -> impl Store {
    session_retry_store_for_postgres_test(disposable_accounts::connect_guarded().await.unwrap())
}

async fn pid(client: &Client) -> i32 {
    client
        .query_one("SELECT pg_backend_pid()", &[])
        .await
        .unwrap()
        .get(0)
}

async fn seed_slot(db: &Client, user: &str, session: &str, play: &str, expires_at: u64) {
    db.execute(
        "INSERT INTO public.playback_lease_slots (user_id,slot,session_id,track_id,play_id,epoch,expires_at,updated_at,continuation_deadline) VALUES ($1,1,$2,'track',$3,1,$4::bigint,0,$4::bigint + 900)",
        &[&user, &session, &play, &(expires_at as i64)],
    )
    .await
    .unwrap();
}

async fn slot_expiry(db: &Client, user: &str) -> i64 {
    db.query_one(
        "SELECT expires_at FROM public.playback_lease_slots WHERE user_id = $1 AND slot = 1",
        &[&user],
    )
    .await
    .unwrap()
    .get(0)
}

#[tokio::test]
async fn extra_slots_hold_the_sole_lease_and_resist_a_queued_heartbeat() {
    let accounts = timeout(
        Duration::from_secs(5),
        disposable_accounts::Accounts::new(2),
    )
    .await
    .unwrap();
    let db = &accounts.observer;
    let raw = disposable_accounts::connect_guarded().await.unwrap();
    let (user, other) = (accounts.id(0).to_string(), accounts.id(1).to_string());
    let now: i64 = db
        .query_one(
            "SELECT extract(epoch from statement_timestamp())::bigint",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    let now = now as u64;
    timeout(Duration::from_secs(20), async {
        seed_slot(&raw, &user, "b", "play-b", now + 45).await;
        match sole(&raw, &user, "private", "play-p", now).await.unwrap() {
            LeaseAcquire::Held { retry_after_secs } => assert_eq!(retry_after_secs, 45),
            other => panic!("one-lease acquisition must be held, got {other:?}"),
        }
        let user = user.as_str();
        let touch = |session, play, now: u64| async move {
            store()
                .await
                .touch_playback_lease(user, session, play, 1, now, now + 45)
                .await
                .unwrap()
        };
        assert!(touch("b", "play-b", now).await);
        assert!(
            !touch("b", "play-x", now).await,
            "another play never matches"
        );
        let release = || async {
            store()
                .await
                .release_playback_lease(user, "b", "play-b", 1, now)
                .await
                .unwrap()
        };
        assert!(release().await);
        assert!(!touch("b", "play-b", now - 1).await);
        assert!(!release().await);
        assert_eq!(
            sole(&raw, user, "private", "play-p", now).await.unwrap(),
            LeaseAcquire::Acquired { epoch: 1 }
        );

        seed_slot(&raw, &other, "c", "play-c", now + 5).await;
        let holder = disposable_accounts::connect_guarded().await.unwrap();
        holder.batch_execute("BEGIN").await.unwrap();
        holder
            .query_one(
                "SELECT id FROM public.users WHERE id = $1 AND deleting_at IS NULL FOR UPDATE",
                &[&other],
            )
            .await
            .unwrap();
        assert_eq!(
            sole(&holder, &other, "private", "play-q", now + 10)
                .await
                .unwrap(),
            LeaseAcquire::Acquired { epoch: 1 }
        );
        let waiter = disposable_accounts::connect_guarded().await.unwrap();
        let (holder_pid, waiter_pid) = (pid(&holder).await, pid(&waiter).await);
        let queued = session_retry_store_for_postgres_test(waiter);
        let heartbeat = queued.touch_playback_lease(&other, "c", "play-c", 1, now + 4, now + 49);
        tokio::pin!(heartbeat);
        observe_blocked(db, holder_pid, waiter_pid, heartbeat.as_mut())
            .await
            .unwrap();
        holder.batch_execute("COMMIT").await.unwrap();
        assert!(!heartbeat.await.unwrap(), "a sealed slot is never revived");
        assert_eq!(slot_expiry(&raw, &other).await, 0);
    })
    .await
    .unwrap();
    accounts.cleanup().await;
    let left: i64 = disposable_accounts::connect()
        .await
        .query_one(
            "SELECT count(*) FROM public.playback_lease_slots WHERE user_id IN ($1, $2)",
            &[&user, &other],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(left, 0, "slot rows cascade with the user");
}

async fn start(user: &str, session: &str, play: &str, now: u64) -> LeaseAcquire {
    acquire(
        disposable_accounts::connect_guarded().await.unwrap(),
        user,
        session,
        "track",
        play,
        now,
        false,
        3,
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn plan_cap_fills_slots_holds_the_next_and_reuses_a_released_slot() {
    let accounts = timeout(
        Duration::from_secs(5),
        disposable_accounts::Accounts::new(1),
    )
    .await
    .unwrap();
    let raw = disposable_accounts::connect_guarded().await.unwrap();
    let user = accounts.id(0).to_string();
    let now: i64 = raw
        .query_one(
            "SELECT extract(epoch from statement_timestamp())::bigint",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    let now = now as u64;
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
    let user = user.as_str();
    assert_eq!(
        start(user, "a", "play-a", now).await,
        LeaseAcquire::Acquired { epoch: 1 }
    );
    assert_eq!(
        start(user, "b", "play-b", now).await,
        LeaseAcquire::Acquired { epoch: 1 }
    );
    match start(user, "c", "play-c", now).await {
        LeaseAcquire::Held { retry_after_secs } => assert!(retry_after_secs > 0),
        other => panic!("third start must be held, got {other:?}"),
    }
    let slots: Vec<(u32, String)> = store()
        .await
        .playback_lease_slots(user)
        .await
        .unwrap()
        .into_iter()
        .map(|(slot, row)| (slot, row.session_id))
        .collect();
    assert_eq!(slots, [(0, "a".to_string()), (1, "b".to_string())]);
    let sole_start = acquire(
        disposable_accounts::connect_guarded().await.unwrap(),
        user,
        "a",
        "track",
        "play-a1",
        now,
        false,
        1,
    );
    match sole_start.await.unwrap() {
        LeaseAcquire::Held { retry_after_secs } => assert!(retry_after_secs > 0),
        other => panic!("a one-stream start must be held, got {other:?}"),
    }
    let set_cap = |cap: i32| {
        let raw = &raw;
        async move {
            raw.execute(
                "UPDATE public.plans SET max_concurrent_streams = $1 WHERE id = 'max'",
                &[&cap],
            )
            .await
            .unwrap();
        }
    };
    set_cap(1).await;
    let downgraded = acquire(
        disposable_accounts::connect_guarded().await.unwrap(),
        user,
        "a",
        "track",
        "play-a1",
        now,
        true,
        2,
    );
    match downgraded.await.unwrap() {
        LeaseAcquire::Held { retry_after_secs } => assert!(retry_after_secs > 0),
        other => panic!("a downgraded start must be held, got {other:?}"),
    }
    set_cap(2).await;
    assert!(store()
        .await
        .release_playback_lease(user, "b", "play-b", 1, now)
        .await
        .unwrap());
    assert_eq!(
        start(user, "c", "play-c", now).await,
        LeaseAcquire::Acquired { epoch: 2 }
    );
    let touch = |stamp: u64| async move {
        store()
            .await
            .touch_playback_lease(user, "c", "play-c", 2, stamp, stamp + 45)
            .await
            .unwrap()
    };
    assert!(touch(now + 5).await);
    let expiry: i64 = raw
        .query_one(
            "SELECT expires_at FROM public.playback_lease_slots WHERE user_id = $1 AND slot = 1",
            &[&user],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(expiry, now as i64 + 50, "the heartbeat extended slot 1");
    assert_eq!(
        start(user, "e", "play-e", now + 60).await,
        LeaseAcquire::Acquired { epoch: 2 }
    );
    assert!(!touch(now + 49).await);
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
}
