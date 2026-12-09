//! Disposable PostgreSQL only, invoked by the required Actions migration job.
use super::*;
use tokio_postgres::{Client, Config, NoTls};

const USER: &str = "subsonic-test-owner";
const ID: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";

async fn database() -> Client {
    let client = connect().await;
    client
        .batch_execute(
            "SET search_path = pg_temp;
        CREATE TEMP TABLE users (LIKE public.users INCLUDING ALL);
        CREATE TEMP TABLE sessions (LIKE public.sessions INCLUDING ALL);
        INSERT INTO sessions (id,user_id,created_at,expires_at,rotation_counter,revoked)
        VALUES ('test-session','subsonic-test-owner',100,1000,0,false);",
        )
        .await
        .unwrap();
    // The required migration job has applied/replayed the actual manifest.
    // Clone its columns, checks and indexes; per-session rows stay isolated.
    client
        .batch_execute("CREATE TEMP TABLE subsonic_credentials (LIKE public.subsonic_credentials INCLUDING ALL)")
        .await
        .unwrap();
    client
        .execute(
            "INSERT INTO users (id,email,created_at) VALUES ($1,'owner@example.invalid',100)",
            &[&USER],
        )
        .await
        .unwrap();
    client.execute("INSERT INTO subsonic_credentials (id,user_id,subsonic_username,api_key_hmac,pepper_version)
        VALUES ($1::text::uuid,$2,'generated-client',repeat('a',64),1)", &[&ID,&USER]).await.unwrap();
    client
}

async fn connect() -> Client {
    let config: Config = std::env::var("NNTUNE_TEST_DATABASE_URL")
        .expect("CI disposable database required; never silently skip")
        .parse()
        .unwrap();
    assert!(matches!(
        config.get_dbname(),
        Some("nntune_ci" | "nntune_subsonic_acl_ci")
    ));
    assert!(config.get_hostaddrs().is_empty());
    assert!(
        matches!(config.get_hosts(), [tokio_postgres::config::Host::Tcp(host)]
        if matches!(host.as_str(), "localhost" | "127.0.0.1" | "::1"))
    );
    let (client, connection) = config.connect(NoTls).await.unwrap();
    tokio::spawn(async move {
        connection.await.unwrap();
    });
    client
}

#[tokio::test]
async fn staging_account_projects_only_bounded_email_and_live_role_flags() {
    let mut client = database().await;
    let principal = Principal::postgres_test_fixture(USER, ID, "generated-client");
    let mut budget = ConstructionBudget::new(usize::MAX);
    client
        .batch_execute("UPDATE users SET email = repeat('é',512)")
        .await
        .unwrap();
    let (identity, account) = load_staging_account(&mut budget, &mut client, &principal)
        .await
        .unwrap();
    assert_eq!(identity.username, "generated-client");
    assert_eq!(identity.email, "é".repeat(512));
    assert_eq!(identity.email.len(), ACCOUNT_FIELD_BYTES as usize);
    assert_eq!(account.email, identity.email);
    assert!(!identity.is_admin && !account.is_admin && !account.is_manager);

    client
        .batch_execute("UPDATE users SET role = 'admin'")
        .await
        .unwrap();
    let (identity, account) = load_staging_account(&mut budget, &mut client, &principal)
        .await
        .unwrap();
    assert!(identity.is_admin && account.is_admin && !account.is_manager);

    client
        .batch_execute("UPDATE users SET email = email || 'x'")
        .await
        .unwrap();
    let row = staging_account_row(&client, USER).await.unwrap().unwrap();
    assert_eq!(row.get::<_, Option<&str>>(0), None);
    let charged = budget.charged();
    for change in [
        None,
        Some("UPDATE users SET email = repeat('é',512), deleting_at = now()"),
        // Keep an unrelated live account when the principal's row is absent.
        Some(
            "DELETE FROM users;
             INSERT INTO users (id,email,created_at)
             VALUES ('subsonic-test-other','other@example.invalid',100)",
        ),
    ] {
        if let Some(change) = change {
            client.batch_execute(change).await.unwrap();
        }
        assert_eq!(
            load_staging_account(&mut budget, &mut client, &principal).await,
            Err(StagingRejection::BusyOrCapacity)
        );
        assert_eq!(budget.charged(), charged);
    }
}

#[tokio::test]
async fn staging_credential_projection_charges_bounded_fields() {
    let mut client = database().await;
    client
        .batch_execute(
            "UPDATE users SET id = repeat('é', 64); \
         UPDATE subsonic_credentials SET user_id = repeat('é', 64), auth_mode = 'both', \
         token_secret_encrypted = decode(repeat('00', 528), 'hex'), \
         token_envelope_version = 2, token_payload_format = 1, token_kek_version = 1, \
         token_dek_wrapped_nonce = decode(repeat('00', 12), 'hex'), \
         token_dek_wrapped = decode(repeat('00', 48), 'hex'), \
         token_payload_nonce = decode(repeat('00', 12), 'hex')",
        )
        .await
        .unwrap();
    let mut expected = ConstructionBudget::new(usize::MAX);
    // Prior charge, UUID, owner, username, scope, HMAC and two envelope buffers.
    for capacity in [1, 36, 128, 16, 8, 64, 48, 528] {
        expected.charge(capacity, 1, 1).unwrap();
    }
    let exact = expected.charged();
    let mut budget = ConstructionBudget::new(exact - 1);
    budget.charge(1, 1, 1).unwrap();
    let prior = budget.charged();
    assert!(matches!(
        load_staging_credential(&mut client, &mut budget, None, "generated-client").await,
        Err(AuthError::Unavailable)
    ));
    assert!(budget.charged() > prior);
    let hmac = "a".repeat(64);
    for (version, value) in [(Some(1), hmac.as_str()), (None, "generated-client")] {
        let mut budget = ConstructionBudget::new(exact);
        budget.charge(1, 1, 1).unwrap();
        let selected = load_staging_credential(&mut client, &mut budget, version, value)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(budget.charged(), exact);
        assert_eq!(selected.username, "generated-client");
        assert_eq!(selected.user_id.capacity(), 128);
        assert_eq!(selected.token.unwrap().envelope.ciphertext.capacity(), 528);
    }
    client.batch_execute(
        "UPDATE users SET id = id || 'x'; UPDATE subsonic_credentials SET user_id = user_id || 'x'"
    ).await.unwrap();
    let mut budget = ConstructionBudget::new(exact);
    assert!(matches!(
        load_staging_credential(&mut client, &mut budget, None, "generated-client").await,
        Err(AuthError::Unavailable)
    ));
    assert_eq!(budget.charged(), 0);
}

#[tokio::test]
async fn staging_membership_admits_only_complete_owner_scoped_pages() {
    use super::super::subsonic_membership::read_membership;
    const SHARED: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
    const RECORDING: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
    const TRANSFER: i32 = 7 * 36; // NULL pairs still transfer their release field
    let mut client = database().await;
    client
        .batch_execute(
            "CREATE TEMP TABLE library (user_id text, release_mbid text, recording_mbids text[])",
        )
        .await
        .unwrap();
    let mut expected = ConstructionBudget::new(8 * 1024);
    let empty = read_membership(&mut client, &mut expected, USER, 0, 0, &mut 0)
        .await
        .unwrap();
    assert!(empty.releases.is_empty() && empty.pairs.is_empty());
    client
        .execute(
            "INSERT INTO library VALUES ($1, upper($2), ARRAY[$4, NULL]), (NULL, $3, ARRAY[$4]), \
         ('other', $4, ARRAY[$2]), ($1, repeat('é', 512), '{}')",
            &[&USER, &ID, &SHARED, &RECORDING],
        )
        .await
        .unwrap();
    for (cap, remaining) in [(2, TRANSFER), (3, TRANSFER - 1)] {
        let mut budget = ConstructionBudget::new(8 * 1024);
        let mut fetches = 0;
        assert!(
            read_membership(&mut client, &mut budget, USER, cap, remaining, &mut fetches)
                .await
                .is_err()
        );
        assert_eq!(fetches, 0, "ID fetch started before admission");
    }
    let mut budget = ConstructionBudget::new(8 * 1024);
    let mut fetches = 0;
    let membership = read_membership(&mut client, &mut budget, USER, 3, TRANSFER, &mut fetches)
        .await
        .unwrap();
    assert_eq!(fetches, 2);
    assert_eq!(membership.remaining_text_bytes, 0);
    assert_eq!(membership.releases.as_slice(), [ID, SHARED]);
    assert_eq!(membership.pairs.len(), 2);
    for (pair, release) in membership.pairs.iter().zip([ID, SHARED]) {
        assert_eq!((pair.0.as_str(), pair.1.as_str()), (release, RECORDING));
    }
    // The empty read charges the same SQL strings and no output allocations.
    type Pair = (String, String);
    expected
        .charge(3, size_of::<String>(), align_of::<String>())
        .unwrap();
    expected
        .charge(3, size_of::<Pair>(), align_of::<Pair>())
        .unwrap();
    for _ in 0..2 {
        expected.charge(ID.len(), 1, 1).unwrap();
    }
    let mut short = ConstructionBudget::new(expected.charged() - 1);
    fetches = 0;
    let result = read_membership(&mut client, &mut short, USER, 3, TRANSFER, &mut fetches).await;
    assert!(result.is_err());
    assert_eq!(fetches, 1, "pair fetch started before its output reserve");
    client.batch_execute("UPDATE library SET release_mbid = release_mbid || 'x' WHERE octet_length(release_mbid) = 1024").await.unwrap();
    let mut budget = ConstructionBudget::new(8 * 1024);
    let mut fetches = 0;
    assert!(
        read_membership(&mut client, &mut budget, USER, 3, TRANSFER, &mut fetches)
            .await
            .is_err()
    );
    assert_eq!(fetches, 0, "fetch started before release-width admission");
    client
        .execute(
            "DELETE FROM library WHERE octet_length(release_mbid) > 1024",
            &[],
        )
        .await
        .unwrap();
    // Release preflight passes in both cases. With three pairs, cap 2
    // isolates the pair row bound and cap 3 isolates recording width.
    let over_width = "é".repeat(513);
    for (recording, cap) in [(ID, 2), (over_width.as_str(), 3)] {
        client
            .execute(
                "UPDATE library SET recording_mbids = ARRAY[$2, $3]::text[] WHERE user_id = $1",
                &[&USER, &RECORDING, &recording],
            )
            .await
            .unwrap();
        let mut budget = ConstructionBudget::new(8 * 1024);
        let mut fetches = 0;
        let remaining = TRANSFER + 72;
        let result =
            read_membership(&mut client, &mut budget, USER, cap, remaining, &mut fetches).await;
        assert!(result.is_err(), "expected pair rejection at cap {cap}");
        assert_eq!(fetches, 0, "before pair admission at cap {cap}");
    }
}

#[tokio::test]
async fn exact_lookup_completion_and_reindex_are_committed() {
    let mut client = database().await;
    assert!(lookup(&mut client, Some(2), &"a".repeat(64))
        .await
        .unwrap()
        .is_none());
    assert!(lookup(&mut client, None, "email@example.invalid")
        .await
        .unwrap()
        .is_none());
    let selected = lookup(&mut client, Some(1), &"a".repeat(64))
        .await
        .unwrap()
        .unwrap();
    assert!(mutate(&mut client, &selected, None, 120).await.unwrap());
    let reindex = Reindex {
        pepper_version: 2,
        api_key_hmac: "b".repeat(64),
    };
    assert!(mutate(&mut client, &selected, Some(Some(&reindex)), 121)
        .await
        .unwrap());
    assert!(lookup(&mut client, Some(1), &"a".repeat(64))
        .await
        .unwrap()
        .is_none());
    let current = lookup(&mut client, Some(2), &"b".repeat(64))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(current.user_id, USER);
    let row = client.query_one("SELECT extract(epoch FROM last_used_at)::bigint,attempt_count FROM subsonic_credentials", &[]).await.unwrap();
    assert_eq!(row.get::<_, i64>(0), 121);
    assert_eq!(row.get::<_, i32>(1), 1);
    // The stale reindex can never overwrite a completed concurrent rotation.
    assert!(!mutate(&mut client, &selected, Some(Some(&reindex)), 122)
        .await
        .unwrap());
}

#[tokio::test]
async fn rate_limit_is_persistent_and_clock_regression_never_resets_it() {
    let mut client = database().await;
    let selected = lookup(&mut client, None, "generated-client")
        .await
        .unwrap()
        .unwrap();
    for _ in 0..60 {
        assert!(mutate(&mut client, &selected, None, 120).await.unwrap());
    }
    assert!(!mutate(&mut client, &selected, None, 120).await.unwrap());
    assert!(!mutate(&mut client, &selected, None, 60).await.unwrap());
    assert!(mutate(&mut client, &selected, None, 180).await.unwrap());
    let count: i32 = client
        .query_one("SELECT attempt_count FROM subsonic_credentials", &[])
        .await
        .unwrap()
        .get(0);
    assert_eq!(count, 1);
}

#[tokio::test]
async fn revocation_and_account_deletion_fence_both_mutations() {
    let mut client = database().await;
    let selected = lookup(&mut client, None, "generated-client")
        .await
        .unwrap()
        .unwrap();
    client
        .batch_execute("UPDATE subsonic_credentials SET revoked_at=now()")
        .await
        .unwrap();
    assert!(!mutate(&mut client, &selected, None, 120).await.unwrap());
    assert!(!mutate(&mut client, &selected, Some(None), 120)
        .await
        .unwrap());
    assert!(lookup(&mut client, None, "generated-client")
        .await
        .unwrap()
        .is_none());
    client
        .batch_execute(
            "UPDATE subsonic_credentials SET revoked_at=NULL; UPDATE users SET deleting_at=now()",
        )
        .await
        .unwrap();
    assert!(!mutate(&mut client, &selected, None, 120).await.unwrap());
    assert!(!mutate(&mut client, &selected, Some(None), 120)
        .await
        .unwrap());
    assert!(lookup(&mut client, None, "generated-client")
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn changed_username_owner_or_material_never_completes_a_stale_snapshot() {
    let mut client = database().await;
    let selected = lookup(&mut client, None, "generated-client")
        .await
        .unwrap()
        .unwrap();
    for change in [
        "UPDATE subsonic_credentials SET subsonic_username='different-client'",
        "UPDATE subsonic_credentials SET subsonic_username='generated-client',api_key_hmac=repeat('b',64)",
        "INSERT INTO users(id,email,created_at) VALUES ('other','other@example.invalid',100); UPDATE subsonic_credentials SET api_key_hmac=repeat('a',64),user_id='other'",
    ] {
        client.batch_execute(change).await.unwrap();
        assert!(!mutate(&mut client, &selected, None, 120).await.unwrap());
        assert!(!mutate(&mut client, &selected, Some(None), 120).await.unwrap());
    }
}

#[tokio::test]
async fn token_envelope_decodes_and_every_field_participates_in_cas() {
    let mut client = database().await;
    client.batch_execute("UPDATE subsonic_credentials SET auth_mode='both',
        token_secret_encrypted=decode(repeat('aa',48),'hex'),token_envelope_version=2,
        token_payload_format=1,token_kek_version=1,token_dek_wrapped_nonce=decode(repeat('bb',12),'hex'),
        token_dek_wrapped=decode(repeat('cc',48),'hex'),token_payload_nonce=decode(repeat('dd',12),'hex')").await.unwrap();
    let selected = lookup(&mut client, None, "generated-client")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        selected.token.as_ref().unwrap().envelope.dek_wrapped_nonce,
        [0xbb; 12]
    );
    assert!(mutate(&mut client, &selected, None, 120).await.unwrap());
    assert!(mutate(&mut client, &selected, Some(None), 120)
        .await
        .unwrap());
    for change in [
        "token_secret_encrypted=decode(repeat('ee',48),'hex')",
        "token_kek_version=2",
        "token_dek_wrapped_nonce=decode(repeat('ee',12),'hex')",
        "token_dek_wrapped=decode(repeat('ee',48),'hex')",
        "token_payload_nonce=decode(repeat('ee',12),'hex')",
    ] {
        let current = lookup(&mut client, None, "generated-client")
            .await
            .unwrap()
            .unwrap();
        client
            .batch_execute(&format!("UPDATE subsonic_credentials SET {change}"))
            .await
            .unwrap();
        assert!(!mutate(&mut client, &current, Some(None), 121)
            .await
            .unwrap());
    }
}

#[tokio::test]
async fn failed_commit_does_not_report_success_or_persist_last_used() {
    let mut client = database().await;
    let selected = lookup(&mut client, None, "generated-client")
        .await
        .unwrap()
        .unwrap();
    client
        .batch_execute(
            "CREATE FUNCTION pg_temp.reject_completion() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN RAISE EXCEPTION 'test commit failure'; END $$;
        CREATE CONSTRAINT TRIGGER reject_completion AFTER UPDATE ON subsonic_credentials
        DEFERRABLE INITIALLY DEFERRED FOR EACH ROW WHEN (NEW.last_used_at IS NOT NULL)
        EXECUTE FUNCTION pg_temp.reject_completion()",
        )
        .await
        .unwrap();
    assert!(mutate(&mut client, &selected, Some(None), 120)
        .await
        .is_err());
    let untouched: bool = client
        .query_one("SELECT last_used_at IS NULL FROM subsonic_credentials", &[])
        .await
        .unwrap()
        .get(0);
    assert!(untouched);
}

fn claims() -> crate::session::SessionClaims {
    crate::session::SessionClaims {
        session_id: "test-session".into(),
        user_id: USER.into(),
        created_at: 100,
        issued_at: 100,
        expires_at: 1000,
        rotation_counter: 0,
        dbsc: false,
    }
}

fn prepared(mode: AuthMode) -> crate::subsonic_lifecycle::IssuedCredential {
    crate::subsonic_lifecycle::issue(
        USER,
        "test client",
        mode,
        120,
        &crate::native_rest::Pepper {
            version: 1,
            bytes: &[7; 32],
        },
        1,
        &[8; 32],
    )
    .unwrap()
}

#[tokio::test]
async fn lifecycle_persists_all_modes_and_owner_scoped_sticky_revocation() {
    let mut client = database().await;
    for mode in [AuthMode::ApiKey, AuthMode::Token, AuthMode::Both] {
        let issued = prepared(mode);
        let s = &issued.prepared.record;
        assert!(insert(&mut client, &issued.prepared, &claims())
            .await
            .unwrap());
        let selected = lookup(&mut client, None, &s.username)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(selected.auth_mode, mode);
        assert_eq!(selected.api_key_hmac, s.api_key_hmac);
        assert_eq!(selected.token.is_some(), s.token.is_some());
        let listing = list(&mut client, USER).await.unwrap();
        let row = listing.iter().find(|r| r.id == s.id).unwrap();
        assert_eq!(row.created_at, 120);
        assert_eq!(row.label, "test client");
        let json = serde_json::to_string(row).unwrap();
        assert!(!json.contains(&s.username));
        assert!(!json.contains("hmac") && !json.contains("token_secret"));
        assert_eq!(
            revoke(&mut client, Some(&s.id), "foreign-owner", 121)
                .await
                .unwrap(),
            0
        );
        assert!(lookup(&mut client, None, &s.username)
            .await
            .unwrap()
            .is_some());
        assert_eq!(
            revoke(&mut client, Some(&s.id), USER, 121).await.unwrap(),
            1
        );
        assert_eq!(
            revoke(&mut client, Some(&s.id), USER, 122).await.unwrap(),
            1
        );
        assert!(lookup(&mut client, None, &s.username)
            .await
            .unwrap()
            .is_none());
        let listing = list(&mut client, USER).await.unwrap();
        assert_eq!(
            listing.iter().find(|r| r.id == s.id).unwrap().revoked_at,
            Some(121)
        );
    }
    assert!(list(&mut client, "foreign-owner").await.unwrap().is_empty());
    revoke(&mut client, None, USER, 123).await.unwrap();
    assert!(
        !insert(&mut client, &prepared(AuthMode::Both).prepared, &claims())
            .await
            .unwrap()
    );
    assert!(client
        .query_one("SELECT revoked FROM sessions", &[])
        .await
        .unwrap()
        .get::<_, bool>(0));
    assert!(list(&mut client, USER)
        .await
        .unwrap()
        .iter()
        .all(|r| r.revoked_at.is_some()));
}

#[tokio::test]
async fn lifecycle_active_cap_and_deleting_owner_refuse_issuance() {
    let mut client = database().await;
    client
        .batch_execute("UPDATE sessions SET rotation_counter = 1")
        .await
        .unwrap();
    assert!(
        !insert(&mut client, &prepared(AuthMode::ApiKey).prepared, &claims())
            .await
            .unwrap()
    );
    client
        .batch_execute("UPDATE sessions SET rotation_counter = 0")
        .await
        .unwrap();
    for _ in 1..MAX_ACTIVE_CREDENTIALS {
        assert!(
            insert(&mut client, &prepared(AuthMode::ApiKey).prepared, &claims())
                .await
                .unwrap()
        );
    }
    let extra = prepared(AuthMode::Both);
    assert!(!insert(&mut client, &extra.prepared, &claims())
        .await
        .unwrap());
    assert_eq!(
        list(&mut client, USER).await.unwrap().len(),
        MAX_ACTIVE_CREDENTIALS as usize
    );
    revoke(&mut client, Some(ID), USER, 121).await.unwrap();
    assert!(insert(&mut client, &extra.prepared, &claims())
        .await
        .unwrap());
    client
        .batch_execute("UPDATE users SET deleting_at = now()")
        .await
        .unwrap();
    assert!(
        !insert(&mut client, &prepared(AuthMode::Token).prepared, &claims())
            .await
            .unwrap()
    );
    assert!(list(&mut client, USER).await.unwrap().is_empty());
}

#[tokio::test]
async fn lifecycle_failed_commit_never_reports_issue_or_revoke_success() {
    let mut client = database().await;
    client
        .batch_execute(
            "CREATE FUNCTION pg_temp.reject_lifecycle() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN RAISE EXCEPTION 'test commit failure'; END $$;
        CREATE CONSTRAINT TRIGGER reject_lifecycle AFTER INSERT OR UPDATE ON subsonic_credentials
        DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION pg_temp.reject_lifecycle()",
        )
        .await
        .unwrap();
    let issued = prepared(AuthMode::Both);
    assert!(insert(&mut client, &issued.prepared, &claims())
        .await
        .is_err());
    assert!(lookup(&mut client, None, &issued.prepared.record.username)
        .await
        .unwrap()
        .is_none());
    assert!(revoke(&mut client, Some(ID), USER, 121).await.is_err());
    assert!(lookup(&mut client, None, "generated-client")
        .await
        .unwrap()
        .is_some());
    assert!(list(&mut client, USER)
        .await
        .unwrap()
        .iter()
        .all(|r| r.revoked_at.is_none()));
}

#[tokio::test]
async fn staging_credential_mutations_keep_the_cap_and_fences() {
    let mut client = database().await;
    client
        .batch_execute("UPDATE subsonic_credentials SET attempt_count = 59, attempt_window = 2")
        .await
        .unwrap();
    let selected = lookup(&mut client, None, "generated-client")
        .await
        .unwrap()
        .unwrap();
    assert!(mutate_staging_credential(&mut client, &selected, None, 120)
        .await
        .unwrap());
    assert!(
        !mutate_staging_credential(&mut client, &selected, None, 120)
            .await
            .unwrap()
    );
    let reindex = Reindex {
        pepper_version: 2,
        api_key_hmac: "b".repeat(64),
    };
    assert!(
        mutate_staging_credential(&mut client, &selected, Some(Some(&reindex)), 121)
            .await
            .unwrap()
    );
    assert!(
        !mutate_staging_credential(&mut client, &selected, Some(Some(&reindex)), 122)
            .await
            .unwrap()
    );
    let current = lookup(&mut client, Some(2), &reindex.api_key_hmac)
        .await
        .unwrap()
        .unwrap();
    client
        .batch_execute("UPDATE users SET deleting_at = now()")
        .await
        .unwrap();
    for completion in [None, Some(None)] {
        assert!(
            !mutate_staging_credential(&mut client, &current, completion, 180)
                .await
                .unwrap()
        );
    }
}

#[tokio::test]
async fn staging_session_enforces_admission_before_reindexing() {
    use crate::native_rest::{credential_hmac, Pepper};
    use crate::subsonic_auth::{authenticate_staging, IndexKeyring};
    use nntune_subsonic::auth::Credentials;

    struct NoKeks;
    impl crate::rotation::KekSource for NoKeks {
        fn kek(&self, _: u32) -> Option<&[u8; 32]> {
            panic!("API-key authentication must not open a token envelope")
        }
    }

    let mut client = database().await;
    let issued = prepared(AuthMode::ApiKey);
    let record = &issued.prepared.record;
    assert!(insert(&mut client, &issued.prepared, &claims())
        .await
        .unwrap());
    let credentials = Credentials {
        api_key: Some(issued.api_key.as_ref().unwrap().as_str().to_owned()),
        ..Credentials::default()
    };
    let peppers = IndexKeyring::new(
        Pepper {
            version: 2,
            bytes: &[9; 32],
        },
        Some(Pepper {
            version: 1,
            bytes: &[7; 32],
        }),
    )
    .unwrap();
    let new_hmac = credential_hmac(credentials.api_key.as_deref().unwrap(), &[9; 32]);

    for (count, limit, error) in [
        (59_i32, 0, Some(AuthError::Unavailable)),
        (60, 4096, Some(AuthError::InvalidKey)),
        (59, 4096, None),
    ] {
        client
            .execute(
                "UPDATE subsonic_credentials SET attempt_count = $1, attempt_window = 2 WHERE id = $2::text::uuid",
                &[&count, &record.id],
            )
            .await
            .unwrap();
        let result = authenticate_staging(
            &mut client,
            &credentials,
            &peppers,
            &NoKeks,
            121,
            &mut ConstructionBudget::new(limit),
        )
        .await;
        let row = client
            .query_one(
                "SELECT attempt_count, extract(epoch FROM last_used_at)::bigint, pepper_version, api_key_hmac \
                 FROM subsonic_credentials WHERE id = $1::text::uuid",
                &[&record.id],
            )
            .await
            .unwrap();
        if let Some(error) = error {
            assert_eq!(result.unwrap_err(), error);
            assert_eq!(row.get::<_, i32>(0), count);
            assert_eq!(row.get::<_, Option<i64>>(1), None);
            assert_eq!(row.get::<_, i32>(2), 1);
            assert!(row.get::<_, &str>(3) == record.api_key_hmac.as_deref().unwrap());
        } else {
            let principal = result.unwrap();
            assert_eq!(principal.user_id(), USER);
            assert_eq!(principal.credential_id(), record.id);
            assert_eq!(row.get::<_, i32>(0), 60);
            assert_eq!(row.get::<_, Option<i64>>(1), Some(121));
            assert_eq!(row.get::<_, i32>(2), 2);
            assert!(row.get::<_, &str>(3) == new_hmac.as_str());
        }
    }
}

#[tokio::test]
async fn schema_refuses_partial_extra_and_unscoped_material() {
    let client = database().await;
    for change in [
        "scope='native-rest'",
        "pepper_version=0",
        "api_key_hmac=NULL",
        "auth_mode='token'",
        "token_kek_version=1",
        "token_secret_encrypted=decode('aa','hex')",
        "auth_mode='invalid'",
        "subsonic_username='user@example.invalid'",
    ] {
        assert!(
            client
                .batch_execute(&format!("UPDATE subsonic_credentials SET {change}"))
                .await
                .is_err(),
            "{change}"
        );
    }
}

const APP_ROLE: &str = "nntune_ci_subsonic_app";
const ACL_USER: &str = "subsonic-acl-owner";

fn failed<E>(step: &'static str) -> impl FnOnce(E) -> String {
    move |_| format!("{step} failed")
}

/// Mint, verify (admit and complete), list, /rest stream access and revoke,
/// through the production statements on a client that runs as `APP_ROLE`.
async fn app_role_flow(admin: &Client, app: &mut Client) -> Result<(), String> {
    admin
        .batch_execute(&format!(
            "DELETE FROM public.subsonic_credentials WHERE user_id = '{ACL_USER}';
             DELETE FROM public.sessions WHERE user_id = '{ACL_USER}';
             DELETE FROM public.users WHERE id = '{ACL_USER}';
             INSERT INTO public.users (id,email,created_at) VALUES ('{ACL_USER}','acl@example.invalid',100);
             INSERT INTO public.sessions (id,user_id,created_at,expires_at,rotation_counter,revoked)
             VALUES ('acl-session','{ACL_USER}',100,1000,0,false);"
        ))
        .await
        .unwrap();
    let pepper = crate::native_rest::Pepper {
        version: 1,
        bytes: &[7; 32],
    };
    let issued = crate::subsonic_lifecycle::issue(
        ACL_USER,
        "acl client",
        AuthMode::Both,
        120,
        &pepper,
        1,
        &[8; 32],
    )
    .unwrap();
    let s = &issued.prepared.record;
    let claims = crate::session::SessionClaims {
        session_id: "acl-session".into(),
        user_id: ACL_USER.into(),
        created_at: 100,
        issued_at: 100,
        expires_at: 1000,
        rotation_counter: 0,
        dbsc: false,
    };
    if !insert(&mut *app, &issued.prepared, &claims)
        .await
        .map_err(failed("mint"))?
    {
        return Err("mint refused".into());
    }
    let digest = s.api_key_hmac.as_deref().unwrap();
    lookup(&mut *app, Some(1), digest)
        .await
        .map_err(failed("key lookup"))?
        .ok_or("key not found")?;
    let selected = lookup(&mut *app, None, &s.username)
        .await
        .map_err(failed("lookup"))?
        .ok_or("not found")?;
    if !mutate(&mut *app, &selected, None, 130)
        .await
        .map_err(failed("admit"))?
    {
        return Err("admission refused".into());
    }
    if !mutate(&mut *app, &selected, Some(None), 130)
        .await
        .map_err(failed("complete"))?
    {
        return Err("completion refused".into());
    }
    let listing = list(&mut *app, ACL_USER).await.map_err(failed("list"))?;
    if listing.len() != 1 || listing[0].id != s.id || listing[0].last_used_at != Some(130) {
        return Err("listing mismatch".into());
    }
    let policy = crate::private_listening::PrivateListening::parse(&format!(
        r#"{{"owner_user_id":"{ACL_USER}","invite_ids":[1],"expires_at":9999999999,
        "library_scope":{{"environment_id":"{ID}","library_id":"{ID}"}}}}"#
    ))
    .unwrap();
    crate::private_library::subsonic_access(&*app, ACL_USER, &s.id, ID, &policy)
        .await
        .map_err(failed("stream access"))?;
    if revoke(&mut *app, Some(&s.id), ACL_USER, 140)
        .await
        .map_err(failed("revoke"))?
        != 1
    {
        return Err("revocation missed".into());
    }
    if lookup(&mut *app, None, &s.username)
        .await
        .map_err(failed("revoked lookup"))?
        .is_some()
    {
        return Err("revoked credential still verifies".into());
    }
    Ok(())
}

/// With headless playback on, a grant whose play no lease slot holds any
/// more is a plain miss (404) under the trial ACL, not a denied read (503).
async fn replaced_grant_misses(app: &Client) {
    use crate::private_catalogue_read::PublicationScope;
    use crate::private_playback::{browser::BrowserScope, mint_grant, PrivatePlayback};
    use std::time::{SystemTime, UNIX_EPOCH};
    let secret = [42; 32];
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let play = "private_browser_AAAAAAAAAAAAAAAAAAAAAA";
    let grant = mint_grant(&secret, ACL_USER, ID, play, 1, now + 60, &"a".repeat(64)).unwrap();
    let service = PrivatePlayback {
        policy: None,
        grant_secret: &secret,
    };
    let publication = PublicationScope {
        environment: [0; 16],
        library: [0; 16],
        provider_configuration: [0; 16],
        bucket: "fixture",
    };
    let scope = BrowserScope {
        publication,
        root_version: [0; 16],
    };
    let loaded = service
        .load_for_stream(app, &grant.token, scope, SystemTime::now, false, true)
        .await;
    assert!(matches!(loaded, Ok(None)), "replaced grant must miss");
}

/// The trial app ACL (.github/scripts/staging_trial_selfhost_app_acl.py,
/// rendered by CI) covers every Subsonic statement, and each of its
/// subsonic_credentials column grants is used by at least one of them.
#[tokio::test]
#[ignore = "needs the trial overlay database; its own CI step runs it"]
async fn app_role_grants_are_exactly_what_subsonic_paths_use() {
    let grants = std::env::var("NNTUNE_TEST_APP_GRANTS_SQL")
        .expect("CI renders the app grants; never silently skip");
    assert!(grants.contains("ON TABLE public.subsonic_credentials"));
    let admin = connect().await;
    admin
        .batch_execute(&format!(
            "DO $$ BEGIN IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname = '{APP_ROLE}')
             THEN CREATE ROLE {APP_ROLE} NOLOGIN NOINHERIT; END IF; END $$;
             REVOKE ALL ON public.subsonic_credentials FROM {APP_ROLE};"
        ))
        .await
        .unwrap();
    admin.batch_execute(&grants).await.unwrap();
    let table_level = admin
        .query_one(
            "SELECT count(*) FROM pg_class c, aclexplode(c.relacl) a
             WHERE c.oid = 'public.subsonic_credentials'::regclass AND a.grantee = $1::text::regrole",
            &[&APP_ROLE],
        )
        .await
        .unwrap();
    assert_eq!(
        table_level.get::<_, i64>(0),
        0,
        "no table-wide (DELETE, TRUNCATE...) grant"
    );
    let granted: Vec<(String, String)> = admin
        .query(
            "SELECT a.privilege_type, c.attname::text FROM pg_attribute c, aclexplode(c.attacl) a
             WHERE c.attrelid = 'public.subsonic_credentials'::regclass AND a.grantee = $1::text::regrole
             ORDER BY 1, 2",
            &[&APP_ROLE],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| (row.get(0), row.get(1)))
        .collect();
    assert_eq!(granted.len(), 20 + 16 + 6, "{granted:?}");
    let mut app = connect().await;
    app.batch_execute(&format!("SET ROLE {APP_ROLE}"))
        .await
        .unwrap();
    app_role_flow(&admin, &mut app).await.unwrap();
    replaced_grant_misses(&app).await;
    for (privilege, column) in &granted {
        let on = format!("{privilege} ({column}) ON public.subsonic_credentials");
        admin
            .batch_execute(&format!("REVOKE {on} FROM {APP_ROLE}"))
            .await
            .unwrap();
        let outcome = app_role_flow(&admin, &mut app).await;
        admin
            .batch_execute(&format!("GRANT {on} TO {APP_ROLE}"))
            .await
            .unwrap();
        assert!(
            outcome.is_err_and(|e| e.ends_with("failed")),
            "unused grant: {on}"
        );
    }
    app_role_flow(&admin, &mut app).await.unwrap();
    admin
        .batch_execute(&format!(
            "DELETE FROM public.subsonic_credentials WHERE user_id = '{ACL_USER}';
             DELETE FROM public.sessions WHERE user_id = '{ACL_USER}';
             DELETE FROM public.users WHERE id = '{ACL_USER}';"
        ))
        .await
        .unwrap();
}
