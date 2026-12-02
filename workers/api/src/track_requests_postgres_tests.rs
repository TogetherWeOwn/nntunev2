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
             INSERT INTO mb_artist (mbid, name) VALUES ('{ARTIST}', 'Fixture Artist');
             INSERT INTO mb_release (mbid, artist_mbid, title, year) VALUES \
               ('{RELEASE}', '{ARTIST}', 'Fixture 50% Album', 2001);
             INSERT INTO mb_recording (mbid, release_mbid, title) VALUES \
               ('{SONG_A}', '{RELEASE}', 'Song A'), ('{SONG_B}', '{RELEASE}', 'Song B');
             INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no) VALUES \
               ('{RELEASE}', '{SONG_B}', 1, 2), ('{RELEASE}', '{SONG_A}', 1, 1);"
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
    assert_eq!(quota("plus"), Some((true, Some(5))));
    assert_eq!(quota("pro"), Some((true, Some(15))));
    assert_eq!(quota("max"), Some((true, Some(40))));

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
        .batch_execute("UPDATE plan_features SET monthly_quota = 2 WHERE plan_id = 'plus'")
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
            .map(|row| (row.status.clone(), row.resolved_at))
            .unwrap()
    };
    assert_eq!(status("req-a"), ("fulfilled".into(), Some(NOW + 5)));
    assert_eq!(status("req-r"), ("fulfilled".into(), Some(NOW + 5)));
    assert_eq!(status("req-b2"), ("open".into(), None));
    assert_eq!(queue[0].id, "req-b2", "open rows sort first");

    // Plan features: unknown plans refuse, writes audit old-to-new.
    assert_eq!(
        admin_set_plan_feature_on(
            &mut client,
            ADMIN,
            "gold",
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
    let plus = plan_features_on(&client)
        .await
        .unwrap()
        .into_iter()
        .find(|row| row.plan_id == "plus")
        .unwrap();
    assert_eq!(
        (plus.enabled, plus.monthly_quota, plus.updated_at),
        (false, Some(3), NOW)
    );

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
            RequestStatus::Declined,
            "198.51.100.9",
            NOW
        )
        .await
        .unwrap(),
        StatusOutcome::ActorNotAdmin
    );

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
}

/// Spawn one `create_on` on its own connection.
fn spawn_create(
    user: &'static str,
    mbid: &'static str,
    allowance: Allowance,
    new_id: &'static str,
) -> tokio::task::JoinHandle<CreateOutcome> {
    tokio::spawn(async move {
        let mut client = connect().await;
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

/// Hold `lock_sql` in an open transaction, start two creates that must
/// queue behind it, then release it and collect both outcomes.
async fn race(
    lock_sql: &str,
    first: (&'static str, &'static str, Allowance, &'static str),
    second: (&'static str, &'static str, Allowance, &'static str),
) -> Vec<CreateOutcome> {
    let holder = connect().await;
    holder
        .batch_execute(&format!("BEGIN; {lock_sql};"))
        .await
        .unwrap();
    let a = spawn_create(first.0, first.1, first.2, first.3);
    let b = spawn_create(second.0, second.1, second.2, second.3);
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert!(
        !a.is_finished() && !b.is_finished(),
        "creates must queue on the lock"
    );
    holder.batch_execute("COMMIT").await.unwrap();
    let mut outcomes = vec![a.await.unwrap(), b.await.unwrap()];
    outcomes.sort_by_key(|outcome| format!("{outcome:?}"));
    outcomes
}

#[tokio::test]
async fn concurrent_spends_serialize_on_user_and_target_locks() {
    const C1: &str = "tr-race-1";
    const C2: &str = "tr-race-2";
    const C3: &str = "tr-race-3";
    const X: &str = "7a1c0e1e-0000-4000-8000-0000000000d1";
    const Y: &str = "7a1c0e1e-0000-4000-8000-0000000000d2";
    const Z: &str = "7a1c0e1e-0000-4000-8000-0000000000d3";
    let client = connect().await;
    client
        .batch_execute(&format!(
            "INSERT INTO users (id, email, created_at) VALUES ('{C1}', 'r1@example.test', 1), \
               ('{C2}', 'r2@example.test', 1), ('{C3}', 'r3@example.test', 1);
             UPDATE plan_features SET monthly_quota = 1 WHERE plan_id = 'pro';
             UPDATE users SET role = 'admin' WHERE id IN ('{C2}', '{C3}');"
        ))
        .await
        .unwrap();
    let pro = Allowance::Monthly {
        plan_id: "pro",
        limit: 1,
    };

    // Two targets compete for one member's last unit: the user-row lock
    // makes the second spend see the first.
    let outcomes = race(
        &format!("SELECT 1 FROM users WHERE id = '{C1}' FOR UPDATE"),
        (C1, X, pro, "race-x"),
        (C1, Y, pro, "race-y"),
    )
    .await;
    assert_eq!(outcomes.len(), 2);
    assert!(outcomes.contains(&CreateOutcome::QuotaExhausted { used: 1, limit: 1 }));
    assert!(outcomes
        .iter()
        .any(|o| matches!(o, CreateOutcome::Created(id) if id.starts_with("race-"))));

    // Two members ask for one target at once: the target lock makes the
    // second join the first's open row.
    let lock = format!("SELECT pg_advisory_xact_lock(hashtext('track_request:recording:{Z}'))");
    let outcomes = race(
        &lock,
        (C2, Z, Allowance::Unlimited, "race-z2"),
        (C3, Z, Allowance::Unlimited, "race-z3"),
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
    let supporters: i64 = client
        .query_one(
            "SELECT count(*) FROM track_request_supporters WHERE request_id = $1",
            &[&created],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(supporters, 2);
}
