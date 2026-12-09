use super::*;
use crate::{
    private_library::{
        art_releases, page, shared_has_release, shared_page, stage_admission, subsonic_access,
        Admission,
    },
    worker_entry::playback_store_for_postgres_test,
};
use nntune_ingest::catalogue_publication::{stage, PublicationError::Refused, PublishedObject};
use tokio_postgres::{Client, NoTls};

mod publication_fixture {
    include!("private_library_publication.rs");
}
mod publication_locks {
    include!("private_trial_publication_locks.rs");
}

mod playlist_membership {
    include!("private_library_playlist_membership.rs");
}

mod service_key {
    include!("private_library_service_key.rs");
}

mod shared_browse {
    include!("private_library_browse.rs");
}

const DB: &str = "postgresql://postgres:ci-throwaway@127.0.0.1:5432/nntune_private_library_ci";
const ISSUER: &str = "catalogue-owner";
const RECIPIENT: &str = "library-invitee";
const OTHER_MEMBER: &str = "library-unrelated";
const JOB: &str = "catalogue-new";
const MBID: &str = "ab310000-0000-4000-8000-000000000000";
const OTHER_RELEASE: &str = "ab310000-0000-4000-8000-000000000001";

async fn connect() -> Client {
    connect_fixture(DB).await
}

async fn connect_fixture(db: &str) -> Client {
    assert!(
        std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
            && std::env::var("RUNNER_ENVIRONMENT").as_deref() == Ok("github-hosted")
            && std::env::var("NNTUNE_TEST_DATABASE_URL").as_deref() == Ok(db),
        "disposable hosted Library fixture required"
    );
    let (client, connection) = tokio_postgres::connect(db, NoTls).await.unwrap();
    tokio::spawn(async move { connection.await.unwrap() });
    client
        .batch_execute("SET statement_timeout = '5s'; SET lock_timeout = '3s'")
        .await
        .unwrap();
    client
}

#[tokio::test]
async fn publishes_and_admits_only_the_fresh_canonical_track() {
    let mut writer = connect().await;
    let fixture = publication_fixture::PublicationFixture::load(&writer, JOB).await;
    let libraries = playlist_membership::create_empty_libraries(&writer).await;
    let source = fixture.source();
    let mut h = harness();
    h.config.private_listening = Some(fixture.policy(ISSUER));
    let policy = h.config.private_listening.as_ref().unwrap();
    let store = playback_store_for_postgres_test(|| async { Ok(connect().await) });
    let ctx = Ctx {
        cfg: &h.config,
        store: &store,
        mailer: &h.mailer,
        dialer: &h.dialer,
        dns: &h.dns,
        stripe: &h.stripe,
        now: NOW,
        source_ip: h.ctx().source_ip,
    };
    let session = async |user| Request {
        method: "GET".into(),
        path: "/api/library".into(),
        cookie: Some(cookie_of(&ctx.start_session(user).await.unwrap())),
        origin: None,
        authorization: None,
        stripe_signature: None,
        body: Vec::new(),
    };
    let request = session(RECIPIENT).await;
    let owner = session(ISSUER).await;
    let unrelated = session(OTHER_MEMBER).await;
    let outsider = session("catalogue-other").await;
    let owner_id = ctx.authenticate(&owner, false).await.unwrap().0.session_id;
    let outsider_id = ctx.authenticate(&outsider, false).await.unwrap().0.session_id;
    let revoked = session(ISSUER).await;
    let revoked_id = ctx.authenticate(&revoked, false).await.unwrap().0.session_id;
    store.revoke_session(&revoked_id).await.unwrap();
    for (id, signed_user, allowed) in [
        (&owner_id, ISSUER, true),
        (&outsider_id, "catalogue-other", false),
        (&outsider_id, ISSUER, false),
        (&revoked_id, ISSUER, false),
    ] {
        let access = store
            .session_with_private_access(id, signed_user, policy)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&access.record.id, id);
        assert_eq!(access.allowed.unwrap(), allowed);
    }
    assert!(store
        .session_with_private_access("missing-session", ISSUER, policy)
        .await
        .unwrap()
        .is_none());
    assert_eq!(catalogue_caller(&ctx, &owner, None).await.unwrap(), ISSUER);
    let tracks = Request {
        path: "/v1/tracks?limit=1".into(),
        ..outsider.clone()
    };
    assert_eq!(handle(&ctx, &tracks).await.status, 403);
    let playback_preflight = async |req: &Request, correct_binding: bool| {
        let (claims, _) = ctx.authenticate(req, false).await.unwrap();
        let binding = session_binding(&claims);
        let (record, access) = store
            .session_with_browser_play_access(&claims.session_id, &claims.user_id, policy)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(record.id, claims.session_id);
        // The combined read answers like the separate one.
        assert_eq!(
            access,
            store.browser_play_access(&claims.user_id, policy).await
        );
        browser_play_binding(
            &ctx,
            &claims,
            correct_binding.then_some(binding.as_str()),
            access,
        )
        .await
    };
    for (user, access) in [
        (RECIPIENT, BrowserPlayAccess::Allowed),
        (ISSUER, BrowserPlayAccess::Allowed),
        ("catalogue-other", BrowserPlayAccess::Denied),
    ] {
        assert_eq!(store.browser_play_access(user, policy).await, Some(access));
    }
    assert!(playback_preflight(&request, true).await.is_ok());
    assert_eq!(
        playback_preflight(&outsider, true)
            .await
            .unwrap_err()
            .status,
        403
    );
    assert_eq!(
        playback_preflight(&outsider, false)
            .await
            .unwrap_err()
            .status,
        412
    );
    writer
        .execute(
            "UPDATE users SET deleting_at = now() WHERE id = $1",
            &[&RECIPIENT],
        )
        .await
        .unwrap();
    assert_eq!(
        store.browser_play_access(RECIPIENT, policy).await,
        Some(BrowserPlayAccess::Deleting)
    );
    for correct_binding in [true, false] {
        assert_eq!(
            playback_preflight(&request, correct_binding)
                .await
                .unwrap_err()
                .status,
            409
        );
    }
    writer
        .execute(
            "UPDATE users SET deleting_at = NULL WHERE id = $1",
            &[&RECIPIENT],
        )
        .await
        .unwrap();
    for path in ["/api/library", "/v1/library"] {
        let for_path = |req: &Request| Request {
            path: path.into(),
            ..req.clone()
        };
        assert!(ids(handle(&ctx, &for_path(&request)).await).is_empty());
        assert_eq!(handle(&ctx, &for_path(&outsider)).await.status, 403);
    }
    let occurrence = fixture.occurrence(JOB, ISSUER, MBID);
    let mut tx = writer.transaction().await.unwrap();
    assert_eq!(
        stage(
            &mut tx,
            &occurrence,
            &PublishedObject {
                page_versions: &["mismatched-pin"],
                ..source
            }
        )
        .await,
        Err(Refused)
    );
    tx.commit().await.unwrap();
    assert!(ids(handle(&ctx, &request).await).is_empty());

    let mut tx = writer.transaction().await.unwrap();
    let track = stage(&mut tx, &occurrence, &source).await.unwrap();
    let admission = Admission {
        issuer: ISSUER,
        recipient: RECIPIENT,
        invite_id: 901,
        track_id: &track,
        job_id: JOB,
        plaintext_sha256: source.plaintext_sha256,
    };
    for (config, attempt) in [
        (None, admission),
        (
            Some(policy),
            Admission {
                issuer: OTHER_MEMBER,
                ..admission
            },
        ),
        (
            Some(policy),
            Admission {
                recipient: OTHER_MEMBER,
                ..admission
            },
        ),
        (
            Some(policy),
            Admission {
                plaintext_sha256: &[0; 32],
                ..admission
            },
        ),
    ] {
        assert!(!stage_admission(&tx, config, attempt).await.unwrap());
    }
    assert!(page(&tx, RECIPIENT, policy, None, None)
        .await
        .unwrap()
        .is_some_and(|entries| entries.is_empty()));
    for (role, expected) in [("member", false), ("admin", true)] {
        tx.execute(
            "UPDATE users SET role = $1 WHERE id = $2",
            &[&role, &ISSUER],
        )
        .await
        .unwrap();
        assert_eq!(
            stage_admission(&tx, Some(policy), admission).await.unwrap(),
            expected
        );
    }
    assert!(ids(handle(&ctx, &request).await).is_empty());
    tx.commit().await.unwrap();
    playlist_membership::assert_no_memberships(&writer).await;

    let mut tx = writer.transaction().await.unwrap();
    assert_eq!(stage(&mut tx, &occurrence, &source).await.unwrap(), track);
    assert!(stage_admission(&tx, Some(policy), admission).await.unwrap());
    tx.commit().await.unwrap();
    playlist_membership::assert_no_memberships(&writer).await;
    assert_eq!(ids(handle(&ctx, &request).await), [track.clone()]);
    assert!(!ids(handle(&ctx, &owner).await).contains(&track));
    assert_ne!(track, MBID);
    assert!(ids(handle(&ctx, &unrelated).await).is_empty());
    assert_eq!(
        art_releases(&writer, RECIPIENT, policy).await.unwrap(),
        [MBID]
    );
    assert!(art_releases(&writer, OTHER_MEMBER, policy)
        .await
        .unwrap()
        .is_empty());
    let credential: String = writer
        .query_one(
            "INSERT INTO public.subsonic_credentials
          (user_id, subsonic_username, api_key_hmac, pepper_version)
          VALUES ($1, 'fixture-apikey', repeat('a', 64), 1) RETURNING id::text",
            &[&RECIPIENT],
        )
        .await
        .unwrap()
        .get(0);
    assert!(
        subsonic_access(&writer, RECIPIENT, &credential, &track, policy)
            .await
            .unwrap()
    );
    assert!(
        !subsonic_access(&writer, OTHER_MEMBER, &credential, &track, policy)
            .await
            .unwrap()
    );
    use crate::private_catalogue_read::{lookup_scoped, PublicationScope};
    use crate::private_playback::{browser::BrowserScope, PrivatePlayback};
    use crate::subsonic_auth::Principal;
    use std::time::{Duration, SystemTime};

    writer
        .execute(
            "UPDATE public.tracks SET duration_ms = 60000 WHERE id = $1::text::uuid",
            &[&track],
        )
        .await
        .unwrap();
    let scope = BrowserScope {
        publication: PublicationScope {
            environment: source.intent.identities[0],
            library: source.intent.identities[1],
            provider_configuration: source.intent.identities[4],
            bucket: source.locator.bucket(),
        },
        root_version: source.root_version_id,
    };
    let storage_deadline = SystemTime::now() + Duration::from_secs(120);
    assert!(
        writer
            .query_one(
                include_str!("private_catalogue_attach.sql"),
                &[&track, &storage_deadline]
            )
            .await
            .unwrap()
            .get::<_, bool>(0),
        "attach the committed publication before exercising playback"
    );
    writer
        .execute(
            "DELETE FROM public.private_library_admissions WHERE track_id = $1::text::uuid",
            &[&track],
        )
        .await
        .unwrap();
    assert!(ids(handle(&ctx, &owner).await).contains(&track));
    for member in [&request, &unrelated] {
        assert!(!ids(handle(&ctx, member).await).contains(&track));
    }
    let tx = writer.transaction().await.unwrap();
    assert!(stage_admission(&tx, Some(policy), admission).await.unwrap());
    tx.commit().await.unwrap();
    assert!(
        lookup_scoped(&writer, &track, scope.publication, None, None)
            .await
            .unwrap()
            .is_some(),
        "the fixture must resolve the attached publication"
    );
    // The shared catalogue needs no admission: the owner and the invitee list and play it alike,
    // and a caller outside the cohort gets nothing.
    for user in [ISSUER, RECIPIENT] {
        let entries = shared_page(&writer, user, policy, scope, None, 50)
            .await
            .unwrap()
            .unwrap();
        assert!(entries.iter().any(|e| e.id == track));
        assert!(
            shared_has_release(&writer, user, policy, scope, &[MBID.to_owned()])
                .await
                .unwrap()
        );
    }
    assert!(shared_page(&writer, "catalogue-other", policy, scope, None, 50)
        .await
        .unwrap()
        .is_none());
    assert!(
        !shared_has_release(&writer, "catalogue-other", policy, scope, &[MBID.to_owned()])
            .await
            .unwrap()
    );
    assert!(
        !shared_has_release(&writer, ISSUER, policy, scope, &[OTHER_RELEASE.to_owned()])
            .await
            .unwrap()
    );
    // This test is close to the default test stack, so the browse fixture gets its own thread.
    std::thread::scope(|threads| {
        std::thread::Builder::new()
            .stack_size(8 << 20)
            .spawn_scoped(threads, || {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap()
                    .block_on(shared_browse::exercise(
                        policy,
                        scope,
                        (ISSUER, "catalogue-other", &track),
                    ))
            })
            .unwrap()
            .join()
            .unwrap()
    });
    let service = PrivatePlayback {
        policy: Some(policy),
        grant_secret: &[42; 32],
    };
    let principal = Principal::postgres_test_fixture(RECIPIENT, &credential, "fixture-apikey");
    let receipt = service
        .open_subsonic(
            &mut writer,
            &principal,
            &track,
            false,
            scope,
            SystemTime::now,
        )
        .await
        .unwrap()
        .expect("admitted credential issues a private receipt");
    let grant = receipt.relay().grant.token.as_str();
    let lease = &receipt.relay().lease;
    let resumed = service
        .open_subsonic(
            &mut writer,
            &principal,
            &track,
            true,
            scope,
            SystemTime::now,
        )
        .await
        .unwrap()
        .expect("ranged retry shares the admitted play");
    assert_eq!(&resumed.relay().lease, lease);
    let route = format!("{track}/{}/{}", lease.session_id, lease.play_id);
    let (browser, _) = ctx.authenticate(&request, false).await.unwrap();
    assert!(service
        .load_browser(&writer, &browser, &route, scope, SystemTime::now)
        .await
        .unwrap()
        .is_none());
    let load = async |enabled| {
        service
            .load_for_stream(&writer, grant, scope, SystemTime::now, enabled, false)
            .await
            .unwrap()
    };
    assert!(load(false).await.is_none());
    assert_eq!(&load(true).await.unwrap().relay().lease, lease);

    let other: String = writer.query_one(
        "INSERT INTO public.subsonic_credentials (user_id, subsonic_username, api_key_hmac, pepper_version)
         VALUES ($1, 'fixture-other-key', repeat('b', 64), 1) RETURNING id::text", &[&RECIPIENT],
    ).await.unwrap().get(0);
    let change_credential = async |id: &str| {
        writer.execute(
        "UPDATE public.playback_leases SET browser_receipt = jsonb_set(browser_receipt, '{subsonic_credential}', to_jsonb($2::text)) WHERE user_id = $1",
        &[&RECIPIENT, &id],
    ).await.unwrap()
    };
    assert_eq!(change_credential(&other).await, 1);
    assert!(load(true).await.is_none());
    assert_eq!(change_credential(&credential).await, 1);
    assert!(load(true).await.is_some());
    writer
        .execute(
            "UPDATE public.subsonic_credentials SET revoked_at = now() WHERE id = $1::text::uuid",
            &[&credential],
        )
        .await
        .unwrap();
    assert!(
        !subsonic_access(&writer, RECIPIENT, &credential, &track, policy)
            .await
            .unwrap()
    );
    assert!(load(true).await.is_none());
    service_key::exercise(
        &mut writer,
        &service,
        scope,
        (RECIPIENT, OTHER_MEMBER),
        (&track, MBID),
    )
    .await;
    let playlist =
        playlist_membership::exercise(&mut writer, &ctx, &request, &unrelated, &track, libraries)
            .await;
    writer
        .execute(
            "INSERT INTO public.library (job_id, user_id, idempotency_key)
         SELECT job, $1, job FROM (
           SELECT 'legacy-' || lpad(num::text, 2, '0') AS job FROM generate_series(1, 50) num
         ) fixtures",
            &[&RECIPIENT],
        )
        .await
        .unwrap();
    let merged = ids(handle(&ctx, &request).await);
    let legacy_ids: Vec<_> = (1..=50).rev().map(|i| format!("legacy-{i:02}")).collect();
    assert_eq!(merged.len(), 50);
    assert_eq!(merged[0], track);
    assert_eq!(merged[1..], legacy_ids[..49]);

    let mut tx = writer.transaction().await.unwrap();
    let mut admitted = vec![track.clone()];
    for position in 100..150 {
        let mut next = fixture.occurrence(JOB, ISSUER, MBID);
        next.track.track_no = position;
        let id = stage(&mut tx, &next, &source).await.unwrap();
        assert!(stage_admission(
            &tx,
            Some(policy),
            Admission {
                track_id: &id,
                ..admission
            }
        )
        .await
        .unwrap());
        admitted.push(id);
    }
    tx.commit().await.unwrap();
    admitted.sort_unstable();
    writer
        .batch_execute("ALTER TABLE public.library RENAME TO legacy_fixture")
        .await
        .unwrap();
    let full = ids(handle(&ctx, &request).await);
    assert_eq!(full, admitted[..50]);
    writer
        .batch_execute("ALTER TABLE public.legacy_fixture RENAME TO library")
        .await
        .unwrap();
    verify_replacement(&mut writer, &ctx, &unrelated, &fixture, &track).await;
    writer
        .execute(
            "UPDATE public.invite_codes SET revoked_at = 3 WHERE id = 901",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(handle(&ctx, &request).await.status, 403);
    assert_eq!(
        store.browser_play_access(RECIPIENT, policy).await,
        Some(BrowserPlayAccess::Denied)
    );
    assert!(art_releases(&writer, RECIPIENT, policy).await.unwrap().is_empty());
    assert!(page(&writer, RECIPIENT, policy, None, None)
        .await
        .unwrap()
        .is_none());
    playlist_membership::assert_denied(
        private_playlists::route(
            &ctx,
            &Request {
                origin: Some(ORIGIN.into()),
                ..request.clone()
            },
            &mut writer,
            private_playlists::Command::Append(&playlist, track.clone()),
        )
        .await,
    );
    writer
        .execute(
            "UPDATE public.invite_codes SET revoked_at = NULL WHERE id = 901",
            &[],
        )
        .await
        .unwrap();
    writer
        .batch_execute("DROP TABLE public.private_library_admissions")
        .await
        .unwrap();
    assert_eq!(handle(&ctx, &request).await.status, 500);
    let mut legacy = harness();
    let mut policy = fixture.policy(ISSUER);
    policy.library_scope = None;
    legacy.config.private_listening = Some(policy);
    let legacy_ctx = Ctx {
        cfg: &legacy.config,
        ..ctx
    };
    assert_eq!(ids(handle(&legacy_ctx, &request).await), legacy_ids);
}

async fn verify_replacement(
    writer: &mut Client,
    ctx: &Ctx<'_, impl Store + SingleUseStore, impl Mailer, impl Dialer, impl AsyncDns>,
    request: &Request,
    original: &publication_fixture::PublicationFixture,
    track: &str,
) {
    const COMPANION_JOB: &str = "catalogue-library-companion";
    const REPLACEMENT_JOB: &str = "catalogue-library-replacement";
    writer
        .execute(
            "INSERT INTO public.ingest_jobs (id, user_id, idempotency_key, accepted_at, status)
             VALUES ($1, $3, $1, 1, 'done'), ($2, $3, $2, 1, 'done')",
            &[&COMPANION_JOB, &REPLACEMENT_JOB, &ISSUER],
        )
        .await
        .unwrap();
    let policy = ctx.cfg.private_listening.as_ref();
    let admission = Admission {
        issuer: ISSUER,
        recipient: OTHER_MEMBER,
        invite_id: 902,
        track_id: track,
        job_id: JOB,
        plaintext_sha256: original.source().plaintext_sha256,
    };
    let mut companion = original.occurrence(COMPANION_JOB, ISSUER, MBID);
    companion.track.track_no = 150;
    companion.track.title = "Synthetic companion";
    let mut tx = writer.transaction().await.unwrap();
    // Give the pre-existing canonical row a duration to preserve across replacement.
    const STORED_DURATION_MS: i32 = 14_000;
    assert_eq!(
        tx.execute(
            "UPDATE public.tracks SET duration_ms = $2 WHERE id = $1::text::uuid",
            &[&track, &STORED_DURATION_MS],
        )
        .await
        .unwrap(),
        1
    );
    let companion_id = stage(&mut tx, &companion, &original.source())
        .await
        .unwrap();
    assert!(stage_admission(&tx, policy, admission).await.unwrap());
    assert!(stage_admission(
        &tx,
        policy,
        Admission {
            track_id: &companion_id,
            job_id: COMPANION_JOB,
            ..admission
        },
    )
    .await
    .unwrap());
    tx.commit().await.unwrap();

    let listing = async || entries(handle(ctx, request).await);
    let [companion_row, original_row]: [serde_json::Value; 2] = listing().await.try_into().unwrap();
    assert_eq!(companion_row["id"], companion_id);
    assert_eq!(original_row["id"], track);
    assert_eq!(original_row["title"], "Fresh synthetic track");
    assert_eq!(original_row["duration_ms"], STORED_DURATION_MS);

    let replacement = publication_fixture::PublicationFixture::load_replacement(writer).await;
    let source = replacement.source();
    let mut next = replacement.occurrence(REPLACEMENT_JOB, ISSUER, MBID);
    next.track.title = "Replacement match title";
    let mut tx = writer.transaction().await.unwrap();
    assert_eq!(stage(&mut tx, &next, &source).await.unwrap(), track);
    assert!(stage_admission(
        &tx,
        policy,
        Admission {
            job_id: REPLACEMENT_JOB,
            plaintext_sha256: source.plaintext_sha256,
            ..admission
        },
    )
    .await
    .unwrap());
    assert_eq!(
        listing().await,
        [companion_row.clone(), original_row.clone()]
    );
    tx.commit().await.unwrap();

    // Library order reflects the new admission sequence. The canonical row is stable.
    assert_eq!(listing().await, [original_row, companion_row]);
}

fn ids(response: Response) -> Vec<String> {
    entries(response)
        .iter()
        .map(|entry| entry["id"].as_str().unwrap().to_owned())
        .collect()
}

fn entries(response: Response) -> Vec<serde_json::Value> {
    assert_eq!(response.status, 200);
    serde_json::from_str(&response.body).unwrap()
}
