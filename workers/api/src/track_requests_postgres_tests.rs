//! Missing-track request statements on the disposable Actions database
//! (a template copy of the migrated `nntune_ci`, which carries both the
//! app tables and the mirror tables).
use super::*;
use tokio_postgres::{config::Host, Client, Config, NoTls};

/// The CI step's own template copy, never the shared `nntune_ci`.
async fn connect() -> Client {
    let config: Config = std::env::var("NNTUNE_TEST_DATABASE_URL")
        .expect("requires the disposable Actions database")
        .parse()
        .unwrap();
    assert_eq!(config.get_dbname(), Some("nntune_track_requests_ci"));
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
    let joined = create_on(&mut client, OTHER, &song_a, monthly, month, NOW, "req-x")
        .await
        .unwrap();
    assert_eq!(joined, CreateOutcome::Joined("req-a".into()));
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
    assert_eq!(
        create_on(
            &mut client,
            MEMBER,
            &release,
            monthly,
            (NOW + 1, month.1),
            NOW,
            "req-r"
        )
        .await
        .unwrap(),
        CreateOutcome::Created("req-r".into())
    );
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
}
