use super::*;
use tokio_postgres::{config::Host, Client, Config, NoTls};

async fn connect() -> Client {
    connect_to("nntune_track_requests_ci").await
}

async fn race_connect() -> Client {
    connect_to("nntune_track_requests_race_ci").await
}

async fn connect_to(dbname: &str) -> Client {
    let mut config: Config = std::env::var("NNTUNE_TEST_DATABASE_URL")
        .expect("requires the disposable Actions database")
        .parse()
        .unwrap();
    assert_eq!(config.get_dbname(), Some("nntune_track_requests_ci"));
    config.dbname(dbname);
    assert!(config.get_hostaddrs().is_empty());
    assert!(matches!(config.get_hosts(), [Host::Tcp(host)]
        if matches!(host.as_str(), "localhost" | "127.0.0.1" | "::1")));
    let (client, connection) = config.connect(NoTls).await.unwrap();
    tokio::spawn(async move { connection.await.unwrap() });
    client
        .batch_execute("SET statement_timeout = '10s'")
        .await
        .unwrap();
    client
}

const ADMIN: &str = "tr-admin";
const MEMBER: &str = "tr-member";
const OTHER: &str = "tr-other";
const DELETING: &str = "tr-deleting";
const RELEASE: &str = "7a1c0e1e-0000-4000-8000-000000000001";
const SONG_A: &str = "7a1c0e1e-0000-4000-8000-0000000000a1";
const SONG_B: &str = "7a1c0e1e-0000-4000-8000-0000000000b1";
const ARTIST: &str = "7a1c0e1e-0000-4000-8000-0000000000ff";
const NOW: u64 = 1_796_212_800;

fn subscriptions(plan: &str, users: &[&str]) -> String {
    users
        .iter()
        .map(|user| {
            format!(
                "INSERT INTO subscriptions (user_id, stripe_subscription_id, stripe_customer_id, \
                   stripe_subscription_item_id, stripe_price_id, plan_id, status, paid_through_at) \
                 VALUES ('{user}', 'sub_{user}', 'cus_{user}', 'si_{user}', 'synthetic-price', \
                   '{plan}', 'active', to_timestamp({}));",
                NOW + 86_400
            )
        })
        .collect()
}

fn target(kind: TargetKind, mbid: &str) -> RequestTarget {
    RequestTarget {
        kind,
        mbid: mbid.to_string(),
        title: "Fixture".to_string(),
        artist_name: Some("Fixture Artist".to_string()),
    }
}

async fn seed(client: &tokio_postgres::Client) {
    client
        .batch_execute(&format!(
            "INSERT INTO users (id, email, created_at) VALUES \
               ('{ADMIN}', 'tr-admin@example.test', 1), ('{MEMBER}', 'tr-member@example.test', 1), \
               ('{OTHER}', 'tr-other@example.test', 1);
             INSERT INTO users (id, email, created_at, deleting_at) VALUES \
               ('{DELETING}', 'tr-deleting@example.test', 1, now());
             UPDATE users SET role = 'admin' WHERE id = '{ADMIN}';
             {subs}
             INSERT INTO mb_artist (mbid, name) VALUES ('{ARTIST}', 'Fixture Artist');
             INSERT INTO mb_release (mbid, artist_mbid, title, year) VALUES \
               ('{RELEASE}', '{ARTIST}', 'Fixture 50% Album', 2001);
             INSERT INTO mb_recording (mbid, release_mbid, title) VALUES \
               ('{SONG_A}', '{RELEASE}', 'Song A'), ('{SONG_B}', '{RELEASE}', 'Song B');
             INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no) VALUES \
               ('{RELEASE}', '{SONG_B}', 1, 2), ('{RELEASE}', '{SONG_A}', 1, 1);",
            subs = subscriptions("plus", &[MEMBER, OTHER]),
        ))
        .await
        .unwrap();
}

async fn supporters_of(client: &Client, user: &str) -> i64 {
    client
        .query_one(
            "SELECT count(*) FROM track_request_supporters WHERE user_id = $1",
            &[&user],
        )
        .await
        .unwrap()
        .get(0)
}

async fn audits(client: &Client) -> i64 {
    client
        .query_one("SELECT count(*) FROM audit_log", &[])
        .await
        .unwrap()
        .get(0)
}

async fn set_b_status(
    client: &mut Client,
    expected: RequestStatus,
    revision: u64,
    status: RequestStatus,
) -> Result<StatusOutcome, StoreError> {
    admin_set_status_on(
        client,
        ADMIN,
        "req-b",
        expected,
        revision,
        status,
        "198.51.100.9",
        NOW,
    )
    .await
}

#[tokio::test]
async fn requests_dedupe_spend_quota_and_fulfil_on_shared_audio() {
    let mut client = connect().await;
    seed(&client).await;
    let month = month_window(NOW);

    let features = plan_features_on(&client).await.unwrap();
    let quota = |plan: &str| {
        features
            .iter()
            .find(|row| row.plan_id == plan)
            .map(|row| (row.enabled, row.monthly_quota))
    };
    assert_eq!(quota("free"), Some((false, None)));
    assert_eq!(quota("plus"), Some((false, Some(5))));
    assert_eq!(quota("pro"), Some((false, Some(15))));
    assert_eq!(quota("max"), Some((false, Some(40))));
    assert!(features.iter().all(|row| row.revision == 0));

    let resolved = resolve_target_on(&client, TargetKind::Recording, SONG_A)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resolved.title, "Song A");
    assert_eq!(resolved.artist_name.as_deref(), Some("Fixture Artist"));
    assert!(resolve_target_on(&client, TargetKind::Release, SONG_A)
        .await
        .unwrap()
        .is_none());
    let hits = search_releases_on(&mut client, "50%").await.unwrap();
    assert_eq!(hits.len(), 1);
    assert!(
        search_releases_on(&mut client, "fixture artist")
            .await
            .unwrap()
            .len()
            == 1
    );
    assert!(search_releases_on(&mut client, "5_%")
        .await
        .unwrap()
        .is_empty());
    let (_, tracks) = release_on(&client, RELEASE).await.unwrap().unwrap();
    assert_eq!(
        tracks
            .iter()
            .map(|t| t.recording_mbid.as_str())
            .collect::<Vec<_>>(),
        [SONG_A, SONG_B]
    );

    let song_a = target(TargetKind::Recording, SONG_A);
    client
        .batch_execute(
            "UPDATE plan_features SET enabled = TRUE, monthly_quota = 2 WHERE plan_id = 'plus'",
        )
        .await
        .unwrap();
    let monthly = Allowance::Monthly {
        plan_id: "plus",
        limit: 2,
    };
    let created = create_on(&mut client, MEMBER, &song_a, monthly, month, NOW, "req-a")
        .await
        .unwrap();
    assert_eq!(created, CreateOutcome::Created("req-a".into()));
    let failed = serde_json::json!({
        "request_id": "req-a", "target": {"kind": "recording", "mbid": SONG_A},
        "origin": "human", "priority": 100, "state": {"state": "failed", "reason": "x"},
        "attempts": 1, "due_at": NOW, "created_at": NOW, "updated_at": NOW, "version": 0,
        "last_error": null,
    });
    let stuck = format!(
        "INSERT INTO fulfilment_jobs (request_id, job, holds_slot) VALUES ('req-a', '{failed}', FALSE);
         INSERT INTO fulfilment_job_requests (request_id, job_id) VALUES ('req-a', 'req-a');"
    );
    client.batch_execute(&stuck).await.unwrap();
    let refused = create_on(&mut client, OTHER, &song_a, monthly, month, NOW, "req-x").await;
    assert_eq!(refused.unwrap(), CreateOutcome::NotFindable);
    assert_eq!(usage_on(&client, OTHER, month).await.unwrap(), 0);
    let states = member_job_states_on(&client, MEMBER).await.unwrap();
    assert_eq!(states.get("req-a").map(String::as_str), Some("failed"));
    assert_eq!(states.len(), 1);
    let others = member_job_states_on(&client, OTHER).await.unwrap();
    assert!(others.is_empty(), "job states stay with their supporters");
    let unstick = "DELETE FROM fulfilment_job_requests WHERE request_id = 'req-a';
                   DELETE FROM fulfilment_jobs WHERE request_id = 'req-a';";
    client.batch_execute(unstick).await.unwrap();
    let joined = create_on(&mut client, OTHER, &song_a, monthly, month, NOW, "req-x")
        .await
        .unwrap();
    assert_eq!(joined, CreateOutcome::Joined("req-a".into()));
    assert_eq!(usage_on(&client, OTHER, month).await.unwrap(), 1);
    assert_eq!(supporters_of_request(&client, "req-a").await, 2);
    let repeat = create_on(&mut client, MEMBER, &song_a, monthly, month, NOW, "req-y")
        .await
        .unwrap();
    assert_eq!(repeat, CreateOutcome::AlreadySupporting("req-a".into()));
    assert_eq!(usage_on(&client, MEMBER, month).await.unwrap(), 1);

    let song_b = target(TargetKind::Recording, SONG_B);
    let release = target(TargetKind::Release, RELEASE);
    assert_eq!(
        create_on(&mut client, MEMBER, &song_b, monthly, month, NOW, "req-b")
            .await
            .unwrap(),
        CreateOutcome::Created("req-b".into())
    );
    assert_eq!(
        create_on(&mut client, MEMBER, &release, monthly, month, NOW, "req-r")
            .await
            .unwrap(),
        CreateOutcome::QuotaExhausted { used: 2, limit: 2 }
    );
    assert_eq!(
        create_on(
            &mut client,
            MEMBER,
            &release,
            Allowance::Monthly {
                plan_id: "max",
                limit: 40
            },
            month,
            NOW,
            "req-r"
        )
        .await
        .unwrap(),
        CreateOutcome::QuotaExhausted { used: 2, limit: 2 }
    );
    let set_quota =
        |n: u32| format!("UPDATE plan_features SET monthly_quota = {n} WHERE plan_id = 'plus'");
    client.batch_execute(&set_quota(3)).await.unwrap();
    assert_eq!(
        create_on(
            &mut client,
            MEMBER,
            &release,
            Allowance::Monthly {
                plan_id: "plus",
                limit: 3,
            },
            month,
            NOW,
            "req-r"
        )
        .await
        .unwrap(),
        CreateOutcome::Created("req-r".into())
    );
    client.batch_execute(&set_quota(2)).await.unwrap();
    assert_eq!(
        create_on(
            &mut client,
            MEMBER,
            &release,
            Allowance::Monthly {
                plan_id: "plus",
                limit: 0
            },
            month,
            NOW,
            "req-z"
        )
        .await
        .unwrap(),
        CreateOutcome::AlreadySupporting("req-r".into())
    );
    assert_eq!(
        create_on(
            &mut client,
            DELETING,
            &song_b,
            Allowance::Unlimited,
            month,
            NOW,
            "req-d"
        )
        .await
        .unwrap(),
        CreateOutcome::AccountDeleting
    );

    let duplicate = client
        .execute(
            &format!(
                "INSERT INTO track_requests (id, target_kind, target_mbid, title, status, created_at) \
                 VALUES ('dup', 'recording', '{SONG_A}', 'x', 'open', 1)"
            ),
            &[],
        )
        .await
        .unwrap_err();
    assert_eq!(duplicate.code(), Some(&SqlState::UNIQUE_VIOLATION));

    let mine = member_requests_on(&client, MEMBER).await.unwrap();
    assert_eq!(mine.len(), 3);
    let a = mine.iter().find(|row| row.id == "req-a").unwrap();
    assert_eq!((a.supporters, a.title.as_str()), (2, "Fixture"));

    assert_eq!(
        admin_set_status_on(
            &mut client,
            MEMBER,
            "req-b",
            RequestStatus::Open,
            0,
            RequestStatus::Declined,
            "198.51.100.9",
            NOW
        )
        .await
        .unwrap(),
        StatusOutcome::ActorNotAdmin
    );
    assert_eq!(
        admin_set_status_on(
            &mut client,
            ADMIN,
            "nope",
            RequestStatus::Open,
            0,
            RequestStatus::Declined,
            "198.51.100.9",
            NOW
        )
        .await
        .unwrap(),
        StatusOutcome::NotFound
    );
    assert_eq!(
        admin_set_status_on(
            &mut client,
            ADMIN,
            "req-b",
            RequestStatus::Fulfilled,
            0,
            RequestStatus::Declined,
            "198.51.100.9",
            NOW
        )
        .await
        .unwrap(),
        StatusOutcome::Stale {
            current: RequestStatus::Open
        }
    );
    assert_eq!(
        admin_set_status_on(
            &mut client,
            ADMIN,
            "req-b",
            RequestStatus::Open,
            0,
            RequestStatus::Declined,
            "198.51.100.9",
            NOW
        )
        .await
        .unwrap(),
        StatusOutcome::Applied {
            previous: RequestStatus::Open
        }
    );
    let audited: i64 = client
        .query_one(
            "SELECT count(*) FROM audit_log WHERE action = $1 AND user_id = $2 \
               AND details->>'request_id' = 'req-b' AND details->>'new' = 'declined'",
            &[&STATUS_CHANGED_AUDIT_ACTION, &ADMIN],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(audited, 1);
    assert_eq!(
        set_b_status(&mut client, RequestStatus::Declined, 0, RequestStatus::Open)
            .await
            .unwrap(),
        StatusOutcome::Stale {
            current: RequestStatus::Declined
        }
    );
    assert_eq!(
        set_b_status(&mut client, RequestStatus::Declined, 1, RequestStatus::Open)
            .await
            .unwrap(),
        StatusOutcome::Applied {
            previous: RequestStatus::Declined
        }
    );
    let before_audits = audits(&client).await;
    assert_eq!(
        set_b_status(&mut client, RequestStatus::Open, 0, RequestStatus::Declined)
            .await
            .unwrap(),
        StatusOutcome::Stale {
            current: RequestStatus::Open
        }
    );
    assert_eq!(audits(&client).await, before_audits);
    assert_eq!(
        set_b_status(&mut client, RequestStatus::Open, 2, RequestStatus::Declined)
            .await
            .unwrap(),
        StatusOutcome::Applied {
            previous: RequestStatus::Open
        }
    );
    assert_eq!(
        create_on(
            &mut client,
            ADMIN,
            &song_b,
            Allowance::Unlimited,
            month,
            NOW,
            "req-b2"
        )
        .await
        .unwrap(),
        CreateOutcome::Created("req-b2".into())
    );
    assert_eq!(
        admin_set_status_on(
            &mut client,
            ADMIN,
            "req-b",
            RequestStatus::Declined,
            3,
            RequestStatus::Open,
            "198.51.100.9",
            NOW
        )
        .await
        .unwrap(),
        StatusOutcome::OpenConflict
    );

    client
        .execute(
            &format!(
                "INSERT INTO library (idempotency_key, job_id, user_id, release_mbid, recording_mbids) \
                 VALUES ('tr-own', 'tr-own', '{OTHER}', NULL, ARRAY[upper('{SONG_B}')])"
            ),
            &[],
        )
        .await
        .unwrap();
    let wanted = [
        (TargetKind::Recording, SONG_A.to_string()),
        (TargetKind::Recording, SONG_B.to_string()),
        (TargetKind::Release, RELEASE.to_string()),
    ];
    let states = target_states_on(&client, MEMBER, &wanted).await.unwrap();
    let state = |mbid: &str| states.iter().find(|s| s.mbid == mbid).unwrap();
    assert!(state(SONG_A).supporting && !state(SONG_A).available);
    assert_eq!(state(SONG_B).request_id.as_deref(), Some("req-b"));
    assert_eq!(state(SONG_B).request_status.as_deref(), Some("declined"));
    assert!(!state(SONG_B).supporting && state(SONG_B).open_request);
    assert!(!state(SONG_B).available);
    let admin_states = target_states_on(&client, ADMIN, &wanted).await.unwrap();
    let a = admin_states.iter().find(|s| s.mbid == SONG_A).unwrap();
    assert_eq!((a.request_id.as_deref(), a.open_request), (None, true));
    let other_states = target_states_on(&client, OTHER, &wanted).await.unwrap();
    assert!(other_states.iter().any(|s| s.mbid == SONG_B && s.available));
    assert_eq!(
        create_on(&mut client, OTHER, &song_b, monthly, month, NOW, "req-o")
            .await
            .unwrap(),
        CreateOutcome::AlreadyAvailable
    );

    assert_eq!(sweep_fulfilled_on(&client, NOW + 5, None).await.unwrap(), 0);
    client
        .execute(
            &format!(
                "INSERT INTO library (idempotency_key, job_id, user_id, release_mbid, recording_mbids) \
                 VALUES ('tr-shared', 'tr-shared', NULL, upper('{RELEASE}'), ARRAY[upper('{SONG_A}')])"
            ),
            &[],
        )
        .await
        .unwrap();
    assert_eq!(
        create_on(
            &mut client,
            MEMBER,
            &song_a,
            monthly,
            month,
            NOW,
            "req-again"
        )
        .await
        .unwrap(),
        CreateOutcome::AlreadyAvailable
    );
    assert_eq!(
        sweep_fulfilled_on(&client, NOW + 5, Some(OTHER))
            .await
            .unwrap(),
        1
    );
    assert_eq!(sweep_fulfilled_on(&client, NOW + 5, None).await.unwrap(), 1);
    let queue = admin_requests_on(&client).await.unwrap();
    let status = |id: &str| {
        queue
            .iter()
            .find(|row| row.id == id)
            .map(|row| (row.status.clone(), row.resolved_at, row.revision))
            .unwrap()
    };
    assert_eq!(status("req-a"), ("fulfilled".into(), Some(NOW + 5), 1));
    assert_eq!(status("req-r"), ("fulfilled".into(), Some(NOW + 5), 1));
    assert_eq!(status("req-b2"), ("open".into(), None, 0));
    assert_eq!(status("req-b").2, 3);
    assert_eq!(queue[0].id, "req-b2", "open rows sort first");

    assert_eq!(
        admin_set_plan_feature_on(
            &mut client,
            ADMIN,
            "gold",
            0,
            true,
            Some(3),
            "198.51.100.9",
            NOW
        )
        .await
        .unwrap(),
        PlanFeatureOutcome::PlanMissing
    );
    assert_eq!(
        admin_set_plan_feature_on(
            &mut client,
            MEMBER,
            "plus",
            0,
            true,
            Some(3),
            "198.51.100.9",
            NOW
        )
        .await
        .unwrap(),
        PlanFeatureOutcome::ActorNotAdmin
    );
    assert_eq!(
        admin_set_plan_feature_on(
            &mut client,
            ADMIN,
            "plus",
            0,
            false,
            Some(3),
            "198.51.100.9",
            NOW
        )
        .await
        .unwrap(),
        PlanFeatureOutcome::Applied {
            previous: Some((true, Some(2)))
        }
    );
    let before_audits = audits(&client).await;
    assert_eq!(
        admin_set_plan_feature_on(
            &mut client,
            ADMIN,
            "plus",
            0,
            true,
            Some(4),
            "198.51.100.9",
            NOW + 1
        )
        .await
        .unwrap(),
        PlanFeatureOutcome::Stale
    );
    assert_eq!(audits(&client).await, before_audits);
    let plus = plan_features_on(&client)
        .await
        .unwrap()
        .into_iter()
        .find(|row| row.plan_id == "plus")
        .unwrap();
    assert_eq!(
        (
            plus.enabled,
            plus.monthly_quota,
            plus.updated_at,
            plus.revision
        ),
        (false, Some(3), NOW, 1)
    );
    let before = supporters_of(&client, MEMBER).await;
    assert_eq!(
        create_on(
            &mut client,
            MEMBER,
            &song_b,
            monthly,
            (NOW + 1, month.1),
            NOW,
            "req-off"
        )
        .await
        .unwrap(),
        CreateOutcome::NotEligible
    );
    assert_eq!(supporters_of(&client, MEMBER).await, before);

    const ERASED: &str = "tr-erased";
    const SONG_W: &str = "7a1c0e1e-0000-4000-8000-0000000000e1";
    client
        .batch_execute(&format!(
            "INSERT INTO users (id, email, created_at, role) \
             VALUES ('{ERASED}', 'tr-erased@example.test', 1, 'admin')"
        ))
        .await
        .unwrap();
    let song_w = target(TargetKind::Recording, SONG_W);
    assert_eq!(
        create_on(
            &mut client,
            ERASED,
            &song_w,
            Allowance::Unlimited,
            month,
            NOW,
            "req-w"
        )
        .await
        .unwrap(),
        CreateOutcome::Created("req-w".into())
    );
    client
        .batch_execute(&format!("DELETE FROM users WHERE id = '{ERASED}'"))
        .await
        .unwrap();
    let orphan = target_states_on(&client, MEMBER, &[(TargetKind::Recording, SONG_W.into())])
        .await
        .unwrap();
    assert!(!orphan[0].open_request && orphan[0].request_id.is_none());
    assert_eq!(
        create_on(
            &mut client,
            ADMIN,
            &song_w,
            Allowance::Unlimited,
            month,
            NOW,
            "req-w2"
        )
        .await
        .unwrap(),
        CreateOutcome::Created("req-w2".into())
    );
    let old: i64 = client
        .query_one(
            "SELECT count(*) FROM track_requests WHERE id = 'req-w'",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(old, 0);

    assert_eq!(
        create_on(
            &mut client,
            MEMBER,
            &song_a,
            Allowance::Unlimited,
            month,
            NOW,
            "req-u"
        )
        .await
        .unwrap(),
        CreateOutcome::NotEligible
    );
    client
        .batch_execute(
            "INSERT INTO users (id, email, created_at) VALUES ('tr-service', 'tr-service@example.test', 1); \
             INSERT INTO service_accounts (user_id, created_at) VALUES ('tr-service', 1);",
        )
        .await
        .unwrap();
    assert_ne!(
        create_on(
            &mut client,
            "tr-service",
            &song_a,
            Allowance::Unlimited,
            month,
            NOW,
            "req-svc"
        )
        .await
        .unwrap(),
        CreateOutcome::NotEligible
    );
    client
        .batch_execute(&format!(
            "UPDATE users SET deleting_at = now() WHERE id = '{ADMIN}'"
        ))
        .await
        .unwrap();
    assert_eq!(
        admin_set_status_on(
            &mut client,
            ADMIN,
            "req-b2",
            RequestStatus::Open,
            0,
            RequestStatus::Declined,
            "198.51.100.9",
            NOW
        )
        .await
        .unwrap(),
        StatusOutcome::ActorNotAdmin
    );
    client
        .batch_execute(&format!(
            "INSERT INTO library (idempotency_key, job_id, user_id, release_mbid, recording_mbids) \
             VALUES ('tr-shared-b', 'tr-shared-b', NULL, NULL, ARRAY['{SONG_B}'])"
        ))
        .await
        .unwrap();
    assert_eq!(
        admin_queue_on(&mut client, ADMIN, NOW + 6).await.unwrap(),
        None
    );
    assert_eq!(
        admin_plan_features_on(&mut client, ADMIN).await.unwrap(),
        None
    );
    assert_eq!(
        member_sweep_on(&mut client, DELETING, NOW + 6)
            .await
            .unwrap(),
        0
    );
    let b2: String = client
        .query_one("SELECT status FROM track_requests WHERE id = 'req-b2'", &[])
        .await
        .unwrap()
        .get(0);
    assert_eq!(b2, "open");

    let used = usage_on(&client, MEMBER, month).await.unwrap();
    client
        .batch_execute(&format!(
            "INSERT INTO track_request_supporters (request_id, user_id, requested_at) \
             VALUES ('req-w2', '{MEMBER}', {})",
            month.1
        ))
        .await
        .unwrap();
    assert_eq!(usage_on(&client, MEMBER, month).await.unwrap(), used);

    client
        .batch_execute(&format!(
            "DELETE FROM library WHERE idempotency_key = 'tr-own'; DELETE FROM users WHERE id = '{OTHER}';"
        ))
        .await
        .unwrap();
    let a = admin_requests_on(&client)
        .await
        .unwrap()
        .into_iter()
        .find(|row| row.id == "req-a")
        .unwrap();
    assert_eq!(a.supporters, 1);

    client
        .batch_execute(&format!(
            "UPDATE users SET deleting_at = NULL WHERE id = '{ADMIN}'"
        ))
        .await
        .unwrap();
    let queue = admin_queue_on(&mut client, ADMIN, NOW + 7)
        .await
        .unwrap()
        .unwrap();
    let b2 = queue.iter().find(|row| row.id == "req-b2").unwrap();
    assert_eq!(
        (b2.status.as_str(), b2.resolved_at),
        ("fulfilled", Some(NOW + 7))
    );
    assert_eq!(
        admin_plan_features_on(&mut client, ADMIN).await.unwrap(),
        Some(plan_features_on(&client).await.unwrap())
    );
    client
        .batch_execute(&format!(
            "UPDATE users SET role = 'member' WHERE id = '{ADMIN}'; \
             UPDATE track_requests SET status = 'open', resolved_at = NULL WHERE id = 'req-b2'"
        ))
        .await
        .unwrap();
    assert_eq!(
        admin_queue_on(&mut client, ADMIN, NOW + 8).await.unwrap(),
        None
    );
    assert_eq!(
        admin_plan_features_on(&mut client, ADMIN).await.unwrap(),
        None
    );
    let b2: String = client
        .query_one("SELECT status FROM track_requests WHERE id = 'req-b2'", &[])
        .await
        .unwrap()
        .get(0);
    assert_eq!(b2, "open");
}

fn spawn_create(
    user: &'static str,
    mbid: &'static str,
    allowance: Allowance,
    new_id: &'static str,
) -> tokio::task::JoinHandle<CreateOutcome> {
    tokio::spawn(async move {
        let mut client = race_connect().await;
        create_on(
            &mut client,
            user,
            &target(TargetKind::Recording, mbid),
            allowance,
            month_window(NOW),
            NOW,
            new_id,
        )
        .await
        .unwrap()
    })
}

async fn hold_then_release(
    hold_sql: &str,
    writers: Vec<(&'static str, &'static str, Allowance, &'static str)>,
) -> Vec<CreateOutcome> {
    let holder = race_connect().await;
    let holder_pid: i32 = holder
        .query_one("SELECT pg_backend_pid()", &[])
        .await
        .unwrap()
        .get(0);
    holder
        .batch_execute(&format!("BEGIN; {hold_sql};"))
        .await
        .unwrap();
    let handles: Vec<_> = writers
        .into_iter()
        .map(|(user, mbid, allowance, id)| spawn_create(user, mbid, allowance, id))
        .collect();
    // A separate connection, one autocommit statement per poll: a
    // transaction's own `pg_stat_activity` snapshot would never refresh.
    let observer = race_connect().await;
    let mut blocked = 0;
    for _ in 0..200 {
        blocked = observer
            .query_one(
                "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() \
                   AND wait_event_type = 'Lock' AND pid <> $1 AND pid <> pg_backend_pid()",
                &[&holder_pid],
            )
            .await
            .unwrap()
            .get::<_, i64>(0);
        if blocked >= handles.len() as i64 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(
        blocked,
        handles.len() as i64,
        "every writer must queue on the holder's lock"
    );
    assert!(handles.iter().all(|handle| !handle.is_finished()));
    holder.batch_execute("COMMIT").await.unwrap();
    let mut outcomes = Vec::new();
    for handle in handles {
        outcomes.push(handle.await.unwrap());
    }
    outcomes.sort_by_key(|outcome| format!("{outcome:?}"));
    outcomes
}

#[tokio::test]
async fn concurrent_spends_serialize_on_user_and_target_locks() {
    const C1: &str = "tr-race-1";
    const C2: &str = "tr-race-2";
    const C3: &str = "tr-race-3";
    const C4: &str = "tr-race-4";
    const C5: &str = "tr-race-5";
    const C6: &str = "tr-race-6";
    const X: &str = "7a1c0e1e-0000-4000-8000-0000000000d1";
    const Y: &str = "7a1c0e1e-0000-4000-8000-0000000000d2";
    const Z: &str = "7a1c0e1e-0000-4000-8000-0000000000d3";
    const D: &str = "7a1c0e1e-0000-4000-8000-0000000000d4";
    const V: &str = "7a1c0e1e-0000-4000-8000-0000000000d5";
    let mut client = race_connect().await;
    client
        .batch_execute(&format!(
            "INSERT INTO users (id, email, created_at) VALUES ('{C1}', 'r1@example.test', 1), \
               ('{C2}', 'r2@example.test', 1), ('{C3}', 'r3@example.test', 1), \
               ('{C4}', 'r4@example.test', 1), ('{C5}', 'r5@example.test', 1), \
               ('{C6}', 'r6@example.test', 1);
             UPDATE plan_features SET enabled = TRUE, monthly_quota = 1 WHERE plan_id = 'pro';
             UPDATE plan_features SET enabled = TRUE, monthly_quota = 0 WHERE plan_id = 'plus';
             {subs}
             UPDATE users SET role = 'admin' WHERE id IN ('{C2}', '{C3}', '{C5}', '{C6}');",
            subs = subscriptions("pro", &[C1, C4]),
        ))
        .await
        .unwrap();
    let pro = Allowance::Monthly {
        plan_id: "pro",
        limit: 1,
    };

    let outcomes = hold_then_release(
        &format!("SELECT 1 FROM users WHERE id = '{C1}' FOR UPDATE"),
        vec![(C1, X, pro, "race-x"), (C1, Y, pro, "race-y")],
    )
    .await;
    assert!(outcomes.contains(&CreateOutcome::QuotaExhausted { used: 1, limit: 1 }));
    assert!(outcomes
        .iter()
        .any(|o| matches!(o, CreateOutcome::Created(id) if id.starts_with("race-"))));

    let outcomes = hold_then_release(
        &format!("SELECT pg_advisory_xact_lock(hashtext('track_request:recording:{Z}'))"),
        vec![
            (C2, Z, Allowance::Unlimited, "race-z2"),
            (C3, Z, Allowance::Unlimited, "race-z3"),
        ],
    )
    .await;
    let created = outcomes
        .iter()
        .find_map(|o| match o {
            CreateOutcome::Created(id) => Some(id.clone()),
            _ => None,
        })
        .expect("one create");
    assert!(outcomes.contains(&CreateOutcome::Joined(created.clone())));
    assert_eq!(supporters_of_request(&client, &created).await, 2);
    let entries: i64 = client
        .query_one(
            &format!(
                "SELECT count(*) FROM track_requests WHERE target_mbid = '{Z}' \
                   AND status = 'open'"
            ),
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(entries, 1);

    let outcomes = hold_then_release(
        &format!(
            "SELECT pg_advisory_xact_lock(hashtext('{C4}')); \
             UPDATE subscriptions SET plan_id = 'plus' WHERE user_id = '{C4}'"
        ),
        vec![(C4, D, pro, "race-d")],
    )
    .await;
    assert_eq!(
        outcomes,
        [CreateOutcome::QuotaExhausted { used: 0, limit: 0 }]
    );

    let first = create_on(
        &mut client,
        C5,
        &target(TargetKind::Recording, V),
        Allowance::Unlimited,
        month_window(NOW),
        NOW,
        "race-v5",
    )
    .await
    .unwrap();
    assert_eq!(first, CreateOutcome::Created("race-v5".into()));
    let outcomes = hold_then_release(
        &format!("DELETE FROM users WHERE id = '{C5}'"),
        vec![(C6, V, Allowance::Unlimited, "race-v6")],
    )
    .await;
    assert_eq!(outcomes, [CreateOutcome::Created("race-v6".into())]);
    let old: i64 = client
        .query_one(
            "SELECT count(*) FROM track_requests WHERE id = 'race-v5'",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(old, 0);

    rate_slot_claim_and_deletion_marker_serialize().await;
    search_shows_every_committed_change_in_order().await;
}

/// The daily refresh ran before these changes, so a search that reads a copy of
/// the labels must add them. Two imports can each change half of a result before
/// either commits. The 24 longer titles fill the page if the short one is lost.
async fn search_shows_every_committed_change_in_order() {
    let id = |n: u32| format!("7a1c0e1e-0000-4000-8000-0000000032{n:02x}");
    let (short, first, second) = (id(0), id(0xa1), id(0xa2));
    let mut client = race_connect().await;
    let longer: String = (1..=24)
        .map(|n| format!("('{}', '{second}', 'Quillwort Hits', 2000),", id(n)))
        .collect();
    client
        .batch_execute(&format!(
            "INSERT INTO mb_artist (mbid, name) VALUES ('{first}', 'Before'), ('{second}', 'Other');
             INSERT INTO mb_release (mbid, artist_mbid, title, year) VALUES {longer} \
               ('{short}', '{first}', 'Quillwort', 2000);
             SELECT mb_refresh_search();"
        ))
        .await
        .unwrap();
    let row =
        |n: u32, title: &str, artist: &str| (id(n), title.to_string(), Some(artist.to_string()));
    let page = |title: &str, artist: &str, ties: std::ops::RangeInclusive<u32>| {
        std::iter::once(row(0, title, artist))
            .chain(ties.map(|n| row(n, "Quillwort Hits", "Other")))
            .take(20)
            .collect::<Vec<_>>()
    };
    let (one, two) = (race_connect().await, race_connect().await);
    for (artist, title, rename_first) in
        [("After", "Quillworts", true), ("Again", "Quillwort", false)]
    {
        let rename =
            format!("BEGIN; UPDATE mb_artist SET name = '{artist}' WHERE mbid = '{first}'");
        let retitle =
            format!("BEGIN; UPDATE mb_release SET title = '{title}' WHERE mbid = '{short}'");
        one.batch_execute(&rename).await.unwrap();
        two.batch_execute(&retitle).await.unwrap();
        let (earlier, later) = if rename_first {
            (&one, &two)
        } else {
            (&two, &one)
        };
        earlier.batch_execute("COMMIT").await.unwrap();
        later.batch_execute("COMMIT").await.unwrap();
        let hits = found(&mut client, "quillwort").await;
        assert_eq!(hits, page(title, artist, 1..=24));
        assert_eq!(found(&mut client, artist).await, hits[..1]);
    }
    assert!(found(&mut client, "before").await.is_empty());

    client
        .batch_execute(&format!(
            "UPDATE mb_release SET artist_mbid = '{second}' WHERE mbid = '{short}';
             DELETE FROM mb_release WHERE mbid = '{}';
             DELETE FROM mb_artist WHERE mbid = '{first}';
             INSERT INTO mb_release (mbid, title) VALUES ('{}', '100% Quillwort_');",
            id(1),
            id(0x30)
        ))
        .await
        .unwrap();
    let moved = page("Quillwort", "Other", 2..=24);
    assert_eq!(found(&mut client, "quillwort").await, moved);
    assert!(found(&mut client, "again").await.is_empty());
    let unnamed = (id(0x30), "100% Quillwort_".to_string(), None);
    assert_eq!(found(&mut client, "0% quillwort_").await, [unnamed]);
}

async fn found(client: &mut Client, query: &str) -> Vec<(String, String, Option<String>)> {
    let hits = search_releases_on(client, query).await.unwrap();
    hits.into_iter()
        .map(|hit| (hit.mbid, hit.title, hit.artist_name))
        .collect()
}

async fn await_lock_waiters(observer: &Client, n: i64) {
    let mut waiting = 0;
    for _ in 0..200 {
        waiting = observer
            .query_one(
                "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() \
                   AND wait_event_type = 'Lock' AND pid <> pg_backend_pid()",
                &[],
            )
            .await
            .unwrap()
            .get::<_, i64>(0);
        if waiting >= n {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(waiting, n, "the contested lock must be exercised");
}

async fn rate_slot_claim_and_deletion_marker_serialize() {
    use crate::worker_entry::reserve_member_rate_limit_on as reserve;
    const R: &str = "tr-race-rate";
    const ACTION: &str = "track_requests.search";
    let budget = || crate::handlers::RateLimitBudget {
        scope_key: R,
        action: ACTION,
        limit: 5,
        window_secs: 60,
    };
    let spawn_claim = move || {
        tokio::spawn(async move {
            let mut client = race_connect().await;
            reserve(&mut client, &budget(), NOW).await.unwrap()
        })
    };
    let observer = race_connect().await;
    observer
        .batch_execute(&format!(
            "INSERT INTO users (id, email, created_at) VALUES ('{R}', 'rate@example.test', 1)"
        ))
        .await
        .unwrap();
    let slots = || async {
        observer
            .query_one(
                "SELECT count(*) FROM auth_rate_limit_slots WHERE scope_key = $1 AND action = $2",
                &[&R, &ACTION],
            )
            .await
            .unwrap()
            .get::<_, i64>(0)
    };
    let mark = format!("UPDATE users SET deleting_at = now() WHERE id = '{R}'");

    let gate = race_connect().await;
    gate.batch_execute("BEGIN; LOCK TABLE auth_rate_limit_slots IN SHARE MODE")
        .await
        .unwrap();
    let claim = spawn_claim();
    await_lock_waiters(&observer, 1).await;
    let marker = race_connect().await;
    marker
        .batch_execute("SET lock_timeout = '300ms'")
        .await
        .unwrap();
    let blocked = marker.batch_execute(&mark).await.unwrap_err();
    assert_eq!(
        blocked.code(),
        Some(&tokio_postgres::error::SqlState::LOCK_NOT_AVAILABLE),
        "the marker must wait for the claim's share lock: {blocked}"
    );
    gate.batch_execute("COMMIT").await.unwrap();
    assert_eq!(claim.await.unwrap(), Some(true));
    assert_eq!(slots().await, 1);

    marker.batch_execute("RESET lock_timeout").await.unwrap();
    marker
        .batch_execute(&format!("BEGIN; {mark}"))
        .await
        .unwrap();
    let claim = spawn_claim();
    await_lock_waiters(&observer, 1).await;
    assert!(!claim.is_finished());
    marker.batch_execute("COMMIT").await.unwrap();
    assert_eq!(claim.await.unwrap(), None);
    assert_eq!(slots().await, 1);

    assert_eq!(spawn_claim().await.unwrap(), None);
    assert_eq!(slots().await, 1);
}

async fn supporters_of_request(client: &Client, id: &str) -> i64 {
    client
        .query_one(
            "SELECT count(*) FROM track_request_supporters WHERE request_id = $1",
            &[&id],
        )
        .await
        .unwrap()
        .get(0)
}

#[tokio::test]
async fn quota_follows_billing_period_refunds_declines_and_serializes() {
    const Q: &str = "rq-member";
    const DAY: u64 = 86_400;
    const OLD: &str = "7a1c0e1e-0000-4000-8000-0000000000e0";
    const X: &str = "7a1c0e1e-0000-4000-8000-0000000000e1";
    const Y: &str = "7a1c0e1e-0000-4000-8000-0000000000e2";
    const W: &str = "7a1c0e1e-0000-4000-8000-0000000000e3";
    const Z: &str = "7a1c0e1e-0000-4000-8000-0000000000e4";
    let mut client = connect_to("nntune_request_quota_ci").await;
    let (start, end) = (NOW - 5 * DAY, NOW + 25 * DAY);
    client
        .batch_execute(&format!(
            "INSERT INTO users (id, email, created_at) VALUES ('{Q}', 'rq@example.test', 1);
             {subs}
             UPDATE subscriptions SET current_period_end = to_timestamp({next}) WHERE user_id = '{Q}';
             UPDATE plan_features SET enabled = TRUE, monthly_quota = 1 WHERE plan_id = 'pro';
             INSERT INTO paid_invoice_history (stripe_invoice_id, user_id, stripe_subscription_id, \
               plan_id, period_start, period_end, amount_cents, currency, paid_at) VALUES \
               ('in_rq_renew', '{Q}', 'sub_{Q}', 'pro', to_timestamp({start}), to_timestamp({end}), \
                 900, 'usd', to_timestamp({start})), \
               ('in_rq_prorate', '{Q}', 'sub_{Q}', 'pro', to_timestamp({prorate}), \
                 to_timestamp({end}), 100, 'usd', to_timestamp({prorate}));
             INSERT INTO track_requests (id, target_kind, target_mbid, title, created_at) VALUES \
               ('rq-old', 'recording', '{OLD}', 'Old', {before});
             INSERT INTO track_request_supporters VALUES ('rq-old', '{Q}', {before});",
            subs = subscriptions("pro", &[Q]),
            prorate = NOW - DAY,
            next = end + 30 * DAY,
            before = start - 1,
        ))
        .await
        .unwrap();
    let window = quota_window_on(&client, Q, NOW).await.unwrap();
    assert_eq!(window, (start, end));
    let gap = quota_window_on(&client, Q, end + DAY).await.unwrap();
    assert_eq!(gap, (end, end + 30 * DAY));
    for (user, at) in [("nobody", NOW), (Q, end + 9 * DAY)] {
        let fallback = quota_window_on(&client, user, at).await.unwrap();
        assert_eq!(fallback, month_window(at));
    }
    assert_eq!(usage_on(&client, Q, window).await.unwrap(), 0);

    const STALE: (u64, u64) = (0, 1);
    let pro = Allowance::Monthly {
        plan_id: "pro",
        limit: 1,
    };
    let spent = CreateOutcome::QuotaExhausted { used: 1, limit: 1 };
    for (mbid, id, outcome) in [
        (X, "rq-x", CreateOutcome::Created("rq-x".into())),
        (Y, "rq-y", spent),
    ] {
        let wanted = target(TargetKind::Recording, mbid);
        let made = create_on(&mut client, Q, &wanted, pro, STALE, NOW, id).await;
        assert_eq!(made.unwrap(), outcome);
    }
    let created = "rq-x";
    assert_eq!(usage_on(&client, Q, window).await.unwrap(), 1);

    let decline = format!(
        "UPDATE track_requests SET status = 'declined', resolved_at = {NOW} WHERE id = '{created}'"
    );
    client.batch_execute(&decline).await.unwrap();
    assert_eq!(usage_on(&client, Q, window).await.unwrap(), 0);
    let wanted = target(TargetKind::Recording, W);
    let retry = create_on(&mut client, Q, &wanted, pro, STALE, NOW, "rq-w").await;
    assert_eq!(retry.unwrap(), CreateOutcome::Created("rq-w".into()));

    client
        .batch_execute("UPDATE plan_features SET monthly_quota = -1 WHERE plan_id = 'pro'")
        .await
        .unwrap();
    let rows = plan_features_on(&client).await.unwrap();
    assert!(rows
        .iter()
        .any(|row| row.plan_id == "pro" && row.monthly_quota == Some(-1)));
    let wanted = target(TargetKind::Recording, X);
    let open = create_on(&mut client, Q, &wanted, pro, STALE, NOW, "rq-x2").await;
    assert_eq!(open.unwrap(), CreateOutcome::Created("rq-x2".into()));
    assert_eq!(usage_on(&client, Q, window).await.unwrap(), 2);
    for bad in [-2, 10_001] {
        let sql = format!("UPDATE plan_features SET monthly_quota = {bad} WHERE plan_id = 'pro'");
        assert!(client.batch_execute(&sql).await.is_err());
    }

    client
        .batch_execute(&format!(
            "INSERT INTO users (id, email, created_at) VALUES ('rq-bot', 'rq-bot@example.test', 1), \
               ('rq-plain', 'rq-plain@example.test', 1);
             INSERT INTO service_accounts (user_id, created_at) VALUES ('rq-bot', 1);"
        ))
        .await
        .unwrap();
    let cap = Allowance::Service { limit: 1 };
    let month = month_window(NOW);
    let ask = |user: &'static str, mbid, id| async move {
        let wanted = target(TargetKind::Recording, mbid);
        let mut db = connect_to("nntune_request_quota_ci").await;
        create_on(&mut db, user, &wanted, cap, month, NOW, id)
            .await
            .unwrap()
    };
    assert_eq!(ask("rq-plain", Y, "rq-p").await, CreateOutcome::NotEligible);
    assert_eq!(
        ask("rq-bot", Y, "rq-b1").await,
        CreateOutcome::Created("rq-b1".into())
    );
    assert_eq!(
        ask("rq-bot", Y, "rq-b2").await,
        CreateOutcome::AlreadySupporting("rq-b1".into())
    );
    assert_eq!(
        ask("rq-bot", Z, "rq-b3").await,
        CreateOutcome::QuotaExhausted { used: 1, limit: 1 }
    );
    client
        .batch_execute(&format!(
            "UPDATE track_requests SET status = 'declined', resolved_at = {NOW} WHERE id = 'rq-b1'"
        ))
        .await
        .unwrap();
    assert_eq!(
        ask("rq-bot", Z, "rq-b4").await,
        CreateOutcome::Created("rq-b4".into())
    );
}

const CONTRACT_DB: &str = "nntune_track_requests_contract_ci";

async fn seed_contract_db(
    client: &Client,
    seed: &crate::track_requests::store_contract::RequestStoreSeed,
) {
    client
        .batch_execute(
            "DELETE FROM fulfilment_job_requests; \
             DELETE FROM fulfilment_jobs; \
             DELETE FROM track_request_supporters; \
             DELETE FROM track_requests; \
             DELETE FROM library WHERE idempotency_key LIKE 'contract-%'; \
             DELETE FROM plan_features; \
             DELETE FROM plans WHERE id LIKE 'tier-%';",
        )
        .await
        .unwrap();
    let mut sql = String::new();
    for plan in &seed.plans {
        sql.push_str(&format!(
            "INSERT INTO plans (id, price_cents, stream_hours_month, max_concurrent_streams) \
             VALUES ('{}', {}, {}, {}) \
             ON CONFLICT (id) DO UPDATE SET \
               price_cents = EXCLUDED.price_cents, \
               stream_hours_month = EXCLUDED.stream_hours_month, \
               max_concurrent_streams = EXCLUDED.max_concurrent_streams;\n",
            plan.id, plan.price_cents, plan.stream_hours_month, plan.max_concurrent_streams
        ));
    }
    for row in &seed.plan_features {
        let quota = row
            .monthly_quota
            .map_or_else(|| "NULL".to_string(), |q| q.to_string());
        sql.push_str(&format!(
            "INSERT INTO plan_features (plan_id, feature, enabled, monthly_quota, updated_at, \
             updated_by, revision) VALUES ('{}', 'track_requests', {}, {}, {}, NULL, {});\n",
            row.plan_id, row.enabled, quota, row.updated_at, row.revision
        ));
    }
    for user in &seed.users {
        let deleting = if user.deleting { "now()" } else { "NULL" };
        sql.push_str(&format!(
            "INSERT INTO users (id, email, created_at, role, deleting_at) \
             VALUES ('{}', '{}@example.test', 1, '{}', {deleting}) \
             ON CONFLICT (id) DO UPDATE SET \
               email = EXCLUDED.email, \
               role = EXCLUDED.role, \
               deleting_at = EXCLUDED.deleting_at;\n",
            user.id, user.id, user.role
        ));
    }
    for req in &seed.requests {
        let artist = req
            .artist_name
            .as_deref()
            .map_or_else(|| "NULL".to_string(), |a| format!("'{a}'"));
        let resolved = req
            .resolved_at
            .map_or_else(|| "NULL".to_string(), |t| t.to_string());
        sql.push_str(&format!(
            "INSERT INTO track_requests (id, target_kind, target_mbid, title, artist_name, \
             status, created_at, resolved_at, revision) VALUES \
             ('{}', '{}', '{}', '{}', {artist}, '{}', {}, {resolved}, {});\n",
            req.id,
            req.kind.as_str(),
            req.mbid,
            req.title,
            req.status,
            req.created_at,
            req.revision
        ));
    }
    for sup in &seed.supporters {
        sql.push_str(&format!(
            "INSERT INTO track_request_supporters (request_id, user_id, requested_at) \
             VALUES ('{}', '{}', {});\n",
            sup.request_id, sup.user_id, sup.requested_at
        ));
    }
    for job in &seed.job_states {
        let req = seed
            .requests
            .iter()
            .find(|r| r.id == job.request_id)
            .expect("job_state must reference a seeded request");
        let payload = serde_json::json!({
            "request_id": job.request_id,
            "target": {"kind": req.kind.as_str(), "mbid": req.mbid},
            "origin": "human",
            "priority": 100,
            "state": {"state": job.state},
            "attempts": 0,
            "due_at": req.created_at,
            "created_at": req.created_at,
            "updated_at": req.created_at,
            "version": 0,
            "last_error": null,
        });
        sql.push_str(&format!(
            "INSERT INTO fulfilment_jobs (request_id, job, holds_slot) \
             VALUES ('{}', '{}', FALSE);\n\
             INSERT INTO fulfilment_job_requests (request_id, job_id) \
             VALUES ('{}', '{}');\n",
            job.request_id, payload, job.request_id, job.request_id
        ));
    }
    for (idx, (kind, mbid)) in seed.shared_audio.iter().enumerate() {
        let (rel, recs) = match kind {
            TargetKind::Release => (format!("'{mbid}'"), "'{}'::text[]".to_string()),
            TargetKind::Recording => ("NULL".to_string(), format!("ARRAY['{mbid}']")),
        };
        sql.push_str(&format!(
            "INSERT INTO library (idempotency_key, job_id, user_id, release_mbid, recording_mbids) \
             VALUES ('contract-shared-{idx}', 'contract-shared-{idx}', NULL, {rel}, {recs});\n"
        ));
    }
    for (idx, (user, kind, mbid)) in seed.own_audio.iter().enumerate() {
        let (rel, recs) = match kind {
            TargetKind::Release => (format!("'{mbid}'"), "'{}'::text[]".to_string()),
            TargetKind::Recording => ("NULL".to_string(), format!("ARRAY['{mbid}']")),
        };
        sql.push_str(&format!(
            "INSERT INTO library (idempotency_key, job_id, user_id, release_mbid, recording_mbids) \
             VALUES ('contract-own-{idx}', 'contract-own-{idx}', '{user}', {rel}, {recs});\n"
        ));
    }
    if !sql.is_empty() {
        client.batch_execute(&sql).await.unwrap();
    }
}

#[tokio::test]
async fn fake_and_postgres_request_stores_obey_the_shared_contract() {
    use crate::track_requests::store_contract::{diff_observations, observe, scenarios};

    let admin = connect_to("postgres").await;
    admin
        .batch_execute(&format!(
            "DROP DATABASE IF EXISTS {CONTRACT_DB} WITH (FORCE)"
        ))
        .await
        .unwrap();
    admin
        .batch_execute(&format!(
            "CREATE DATABASE {CONTRACT_DB} TEMPLATE nntune_track_requests_ci"
        ))
        .await
        .unwrap();

    let mut all_diffs = Vec::new();
    let result = async {
        let client = connect_to(CONTRACT_DB).await;
        let pg_store = crate::worker_entry::unpooled_playback_store_for_postgres_test(|| async {
            Ok(connect_to(CONTRACT_DB).await)
        });
        let mut verify_queue = Vec::new();
        for scenario in scenarios() {
            seed_contract_db(&client, &scenario.seed).await;
            let fake_store = crate::handlers::tests::fake_request_store(&scenario.seed);
            let pg_obs = observe(&pg_store, &scenario.query).await;
            let fake_obs = observe(&fake_store, &scenario.query).await;
            all_diffs.extend(diff_observations(
                scenario.name,
                "fake",
                &fake_obs,
                "postgres",
                &pg_obs,
            ));
            verify_queue.push((scenario.verify, pg_obs, fake_obs));
        }
        assert!(
            all_diffs.is_empty(),
            "FakeStore and Postgres diverged:\n{}",
            all_diffs.join("\n")
        );
        for (verify, pg_obs, fake_obs) in verify_queue {
            verify(&pg_obs);
            verify(&fake_obs);
        }
        let member_scenario = scenarios()
            .into_iter()
            .find(|s| s.name == "member_bounds_ties_and_isolation")
            .unwrap();
        seed_contract_db(&client, &member_scenario.seed).await;
        client
            .batch_execute("UPDATE users SET role = 'admin' WHERE id = 'member-a'")
            .await
            .unwrap();
        let owner_progress = crate::request_fulfilment::owner_progress(&client, "member-a")
            .await
            .unwrap();
        let mut progress_keys: Vec<&str> = owner_progress.keys().map(String::as_str).collect();
        progress_keys.sort();
        assert_eq!(
            progress_keys,
            ["req--0", "req--1", "req-0a", "req-9z", "req-A1"]
        );
        drop(client);
    };

    let outcome = futures_util::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(result)).await;
    let _ = admin
        .batch_execute(&format!(
            "DROP DATABASE IF EXISTS {CONTRACT_DB} WITH (FORCE)"
        ))
        .await;
    match outcome {
        Ok(()) => assert!(
            all_diffs.is_empty(),
            "FakeStore and Postgres diverged:\n{}",
            all_diffs.join("\n")
        ),
        Err(payload) => {
            if !all_diffs.is_empty() {
                eprintln!(
                    "FakeStore vs Postgres divergences:\n{}",
                    all_diffs.join("\n")
                );
            }
            std::panic::resume_unwind(payload);
        }
    }
}
