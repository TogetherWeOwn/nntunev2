//! Missing-track request statements on the disposable Actions database
//! (a template copy of the migrated `nntune_ci`, which carries both the
//! app tables and the mirror tables).
use super::*;
use tokio_postgres::{config::Host, Client, Config, NoTls};

/// The CI step's own template copy, never the shared `nntune_ci`.
async fn connect() -> Client {
    connect_to("nntune_track_requests_ci").await
}

/// The race test's separate template copy, so it never shares state with
/// the lifecycle test.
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
    // `hostaddr` overrides the host as the TCP destination: refuse it.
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

/// An entitled live subscription on `plan` for each user (the spend
/// transaction resolves the plan from it).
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

/// An admin status write to `req-b` from `expected` at `revision`.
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

    // Seeded paid-tier defaults; the reserved free plan has no row.
    let features = plan_features_on(&client).await.unwrap();
    let quota = |plan: &str| {
        features
            .iter()
            .find(|row| row.plan_id == plan)
            .map(|row| (row.enabled, row.monthly_quota))
    };
    assert_eq!(quota("free"), Some((false, None)));
    // Seeded disabled: the flag alone opens nothing to members.
    assert_eq!(quota("plus"), Some((false, Some(5))));
    assert_eq!(quota("pro"), Some((false, Some(15))));
    assert_eq!(quota("max"), Some((false, Some(40))));
    // Seeds and the absent free row read revision 0.
    assert!(features.iter().all(|row| row.revision == 0));

    // Mirror resolution copies CC0 text server-side.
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

    // First ask creates; a second member joins; a repeat is free.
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
    // A failed fetch is not joined or charged; once it is gone, joining works.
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
    // The joiner is charged like any request and counted as a requester.
    assert_eq!(usage_on(&client, OTHER, month).await.unwrap(), 1);
    assert_eq!(supporters_of_request(&client, "req-a").await, 2);
    let repeat = create_on(&mut client, MEMBER, &song_a, monthly, month, NOW, "req-y")
        .await
        .unwrap();
    assert_eq!(repeat, CreateOutcome::AlreadySupporting("req-a".into()));
    assert_eq!(usage_on(&client, MEMBER, month).await.unwrap(), 1);

    // Quota: a second request fits, the third is refused and writes
    // nothing; admins are unlimited; last month's rows do not count.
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
    // A stale handler allowance (another tier, a larger limit) does not
    // govern: the transaction resolves the live plan (plus) and its row.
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

    // The partial unique index is the dedupe backstop.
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

    // Admin status: members cannot write; decline audits; reopening a
    // declined row while another open row exists conflicts.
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
    // A stale expected status writes and audits nothing.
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
    // Revisions: a tab that saw req-b open before another admin declined
    // and reopened it cannot decline it again, though the status reads
    // `open` once more. The refusal writes and audits nothing.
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
    // A fresh ask after the decline opens a new row (admin: unlimited).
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

    // States: newest/open request per target, supporting flag, and own
    // audio counts as available for its owner only.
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
    // MEMBER sees only their own (declined) request, plus the fact that
    // someone else's open request is joinable; never its id.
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

    // Own audio does not fulfil; shared audio does, on the next sweep.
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
    // Playable audio answers before any repeat, even while the request
    // the caller supports is still open (not yet swept).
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
    // A member read sweeps only that member's requests (OTHER: req-a).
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
    // The sweep's status change bumps the revision too.
    assert_eq!(status("req-a"), ("fulfilled".into(), Some(NOW + 5), 1));
    assert_eq!(status("req-r"), ("fulfilled".into(), Some(NOW + 5), 1));
    assert_eq!(status("req-b2"), ("open".into(), None, 0));
    // Decline (1), reopen (2), decline (3); the refused reopen leaves it.
    assert_eq!(status("req-b").2, 3);
    assert_eq!(queue[0].id, "req-b2", "open rows sort first");

    // Plan features: unknown plans refuse, writes audit old-to-new.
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
    // A tab that still shows the tier on (revision 0) cannot re-enable it
    // with a quota edit; the refusal writes and audits nothing.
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
    // A spend under the now-disabled tier is refused in the transaction,
    // whatever the handler read, and writes no supporter row.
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

    // Erasing a request's only supporter retires its open row on the next
    // ask: the asker starts a fresh request and never sees the old id.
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

    // Allowances are re-checked in the transaction: a non-admin presenting
    // the unlimited allowance (demoted after the handler read) is refused,
    // and a deletion-fenced admin writes nothing.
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
    // A service account may present it: it has no cap and no plan.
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
    // The admin queue sweep is gated the same way: with SONG_B now
    // shared, a fenced admin's sweep writes nothing and req-b2 stays open.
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
    // A deletion-fenced member's read sweeps nothing either.
    assert!(!member_sweep_on(&mut client, DELETING, NOW + 6)
        .await
        .unwrap());
    let b2: String = client
        .query_one("SELECT status FROM track_requests WHERE id = 'req-b2'", &[])
        .await
        .unwrap()
        .get(0);
    assert_eq!(b2, "open");

    // The month window is half-open: a row at the next month's first
    // second does not count against this month.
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

    // Account deletion cascades the member's supporter rows only.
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

    // The admin reads recheck the actor in the transaction that serves
    // them: the unfenced admin's queue arrives already swept, and once
    // demoted neither read returns anything or sweeps.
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

/// Spawn one `create_on` on its own race-database connection.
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

/// Run `hold_sql` in an open transaction, start `writers`, wait until a
/// separate autocommit observer sees every writer waiting on a lock in
/// this test's own database (so the contested lock is always exercised),
/// then commit and collect the outcomes, sorted.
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

    // Two targets compete for one member's last unit: the user-row lock
    // makes the second spend see the first.
    let outcomes = hold_then_release(
        &format!("SELECT 1 FROM users WHERE id = '{C1}' FOR UPDATE"),
        vec![(C1, X, pro, "race-x"), (C1, Y, pro, "race-y")],
    )
    .await;
    assert!(outcomes.contains(&CreateOutcome::QuotaExhausted { used: 1, limit: 1 }));
    assert!(outcomes
        .iter()
        .any(|o| matches!(o, CreateOutcome::Created(id) if id.starts_with("race-"))));

    // Two members ask for one target at once: the target lock makes the
    // second join the first's open row.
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
    // One pool entry for the target; usage counts supporter rows, so each
    // asker was charged one unit.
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

    // A billing reconcile downgrading Pro to Plus holds the per-user lock:
    // the spend waits, then resolves Plus (quota 0), not the handler's Pro.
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

    // An erasure deleting a request's only supporter races a join: the
    // join waits on the supporter row, then starts a fresh request.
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

    // Kept in this test: CI pins this module's test inventory.
    rate_slot_claim_and_deletion_marker_serialize().await;
}

/// Poll from a separate autocommit connection until `n` other backends
/// in this database wait on a lock.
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

/// The production member rate reservation and a deletion marker
/// serialize on the user row (ADR 0002 rule 3), in both orders. Without
/// the reservation's `FOR SHARE`, the marker would land under an
/// in-flight claim, and a claim would read past a pending marker.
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

    // An in-flight claim (held after its user-row lock, at the slot
    // table) holds off the deletion marker until the slot commits.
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

    // A pending marker makes the claim wait; once it commits, the claim
    // sees the fence and writes no slot.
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

    // With the marker already committed, a claim writes nothing either.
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

/// REQ-QUOTA: the window is the paid billing period (calendar month
/// without one), declined requests refund their unit and -1 is unlimited.
/// Spends racing for the last unit: `concurrent_spends_serialize_on_user_and_target_locks`.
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
    // The renewal invoice anchors the window, not the later proration; a
    // renewal gap runs to the subscription's next end; a member without a
    // paid period, or lapsed past grace, falls back to the calendar month.
    let window = quota_window_on(&client, Q, NOW).await.unwrap();
    assert_eq!(window, (start, end));
    let gap = quota_window_on(&client, Q, end + DAY).await.unwrap();
    assert_eq!(gap, (end, end + 30 * DAY));
    for (user, at) in [("nobody", NOW), (Q, end + 9 * DAY)] {
        let fallback = quota_window_on(&client, user, at).await.unwrap();
        assert_eq!(fallback, month_window(at));
    }
    // The request made before the period starts is not counted.
    assert_eq!(usage_on(&client, Q, window).await.unwrap(), 0);

    // `create_on` re-reads the billing window itself under the lock.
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

    // Declining the open request refunds the unit; reopening charges it.
    let decline = format!(
        "UPDATE track_requests SET status = 'declined', resolved_at = {NOW} WHERE id = '{created}'"
    );
    client.batch_execute(&decline).await.unwrap();
    assert_eq!(usage_on(&client, Q, window).await.unwrap(), 0);
    let wanted = target(TargetKind::Recording, W);
    let retry = create_on(&mut client, Q, &wanted, pro, STALE, NOW, "rq-w").await;
    assert_eq!(retry.unwrap(), CreateOutcome::Created("rq-w".into()));

    // -1 is unlimited: the spent member may request again.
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
    // The CHECK admits -1 to 10000 only.
    for bad in [-2, 10_001] {
        let sql = format!("UPDATE plan_features SET monthly_quota = {bad} WHERE plan_id = 'pro'");
        assert!(client.batch_execute(&sql).await.is_err());
    }

    // A service account spends from its own cap in the calendar month, and
    // only a `service_accounts` row may use it.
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
