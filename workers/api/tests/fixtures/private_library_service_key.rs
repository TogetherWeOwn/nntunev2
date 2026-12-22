// MUSIC-P1: a service account's `stream:read` key plays only the private
// tracks the owner admitted to it, in up to its service plan's streams.
use std::time::{SystemTime, UNIX_EPOCH};

use tokio_postgres::Client;

use crate::private_catalogue_read::{lookup_scoped, resolve, PublicationPins};
use crate::private_library::{service_tracks, ServiceTrackQuery};
use crate::private_playback::{
    browser::{BrowserScope, ServiceOpen},
    PrivatePlayback,
};

const BOT_KEY: &str = "ntc-service-fixture";
const OTHER_KEY: &str = "ntc-other-fixture";
const NEXT_KEY: &str = "ntc-next-fixture";

pub(super) async fn exercise(
    writer: &mut Client,
    service: &PrivatePlayback<'_>,
    scope: BrowserScope<'_>,
    (bot, other): (&str, &str),
    (track, recording): (&str, &str),
) {
    let now = i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
    .unwrap();
    for (id, user) in [(BOT_KEY, bot), (OTHER_KEY, other), (NEXT_KEY, bot)] {
        writer
            .execute(
                "INSERT INTO public.native_rest_credentials (id, user_id, key_prefix, key_hmac,
                 pepper_version, scopes, created_at, expires_at, created_from_ip)
                 VALUES ($1, $2, 'ntk_fixture', $1, 1, ARRAY['stream:read'], $3, $4, '192.0.2.1')",
                &[&id, &user, &now, &(now + 3600)],
            )
            .await
            .unwrap();
    }
    let open = async |writer: &mut Client, user, key, track, session, renewal| {
        service
            .open_service_key(
                writer,
                user,
                key,
                track,
                session,
                renewal,
                scope,
                SystemTime::now,
            )
            .await
            .unwrap()
    };
    let opened = |outcome| match outcome {
        ServiceOpen::Opened(receipt) => receipt,
        _ => panic!("expected an opened service play"),
    };
    assert!(matches!(
        open(writer, bot, BOT_KEY, track, "guild-1", false).await,
        ServiceOpen::NotService
    ));
    for user in [bot, other] {
        writer
            .execute(
                "INSERT INTO public.service_accounts (user_id, created_at) VALUES ($1, $2)",
                &[&user, &now],
            )
            .await
            .unwrap();
    }
    assert!(matches!(
        open(writer, bot, BOT_KEY, track, "guild-1", true).await,
        ServiceOpen::Renewal
    ));
    let catalogue = async |db: &Client, user, key, recordings, cursor, limit| {
        service_tracks(
            db,
            user,
            key,
            service.policy.unwrap(),
            scope,
            ServiceTrackQuery {
                recordings,
                cursor,
                limit,
            },
        )
        .await
        .unwrap()
    };
    let page = catalogue(writer, bot, BOT_KEY, None, None, None).await;
    assert_eq!(page.len(), 1);
    assert_eq!(page[0].0, track);
    assert_eq!(page[0].1.recording_mbid, recording);
    let wanted = [recording];
    assert_eq!(
        catalogue(writer, bot, BOT_KEY, Some(&wanted[..]), None, Some(1)).await,
        page
    );
    let cursor = crate::catalogue::TrackCursor::after(&page[0].1).unwrap();
    assert!(
        catalogue(writer, bot, BOT_KEY, None, Some(&cursor), Some(1))
            .await
            .is_empty()
    );
    assert!(catalogue(writer, other, OTHER_KEY, None, None, None)
        .await
        .is_empty());
    assert!(catalogue(writer, bot, OTHER_KEY, None, None, None)
        .await
        .is_empty());
    // A member-owned namespace is never served to a service key. Owners are
    // immutable, so stage one in a rolled-back transaction with triggers off.
    writer
        .batch_execute("BEGIN; SET LOCAL session_replication_role = replica")
        .await
        .unwrap();
    let owned = writer
        .execute(
            "UPDATE public.storage_library_namespaces n SET owner_id = $2
             FROM public.catalogue_s3_sources s
             JOIN public.storage_validated_digest_winners w ON w.object_id = s.object_id
             WHERE s.track_id = $1::text::uuid AND (n.id, n.environment_id) = (w.library_id, w.environment_id)",
            &[&track, &other],
        )
        .await
        .unwrap();
    let served = catalogue(writer, bot, BOT_KEY, None, None, None).await;
    writer.batch_execute("ROLLBACK").await.unwrap();
    assert_eq!(owned, 1);
    assert!(served.is_empty());
    let unadmitted_recording = "00000000-0000-4000-8000-000000000001";
    let unadmitted: String = writer
        .query_one(
            "INSERT INTO public.tracks (release_id, mbid, title, medium_no, track_no, duration_ms)
             SELECT release_id, $2::text::uuid, 'Unadmitted synthetic track', 1, 299, 1000
             FROM public.tracks WHERE id = $1::text::uuid RETURNING id::text",
            &[&track, &unadmitted_recording],
        )
        .await
        .unwrap()
        .get(0);
    // A start pipelines its lease sweeps with the admission checks; a refusal
    // must roll every one of them back.
    let leases = async |writer: &Client| -> Vec<String> {
        writer
            .query(
                "SELECT format('%s %s %s %s %s', user_id, slot, play_id, epoch, expires_at) FROM (
                 SELECT user_id, 0 AS slot, play_id, epoch, expires_at FROM public.playback_leases
                 UNION ALL SELECT user_id, slot, play_id, epoch, expires_at FROM public.playback_lease_slots) l
                 WHERE user_id = ANY ($1) ORDER BY 1",
                &[&vec![bot, other]],
            )
            .await
            .unwrap()
            .iter()
            .map(|row| row.get(0))
            .collect()
    };
    // A live play holds slot 0, so the service key's streams start in the extra slots.
    writer
        .execute(
            "INSERT INTO public.playback_leases (user_id, session_id, track_id, play_id, epoch, expires_at, updated_at)
             VALUES ($1, 'browser-tab', $2, 'held-play', 1, $3, $4)",
            &[&bot, &track, &(now + 3600), &now],
        )
        .await
        .unwrap();
    // Lapse slot 0 so a committed seal would show as expiry 0.
    let held: i64 = writer
        .query_one(
            "UPDATE public.playback_leases l SET expires_at = 1 FROM public.playback_leases o
             WHERE l.user_id = $1 AND o.user_id = l.user_id RETURNING o.expires_at",
            &[&bot],
        )
        .await
        .unwrap()
        .get(0);
    let before = leases(writer).await;
    // Another member's grant, a real unadmitted track and a borrowed key refuse.
    for (user, key, track) in [
        (other, OTHER_KEY, recording),
        (bot, BOT_KEY, &unadmitted),
        (bot, BOT_KEY, unadmitted_recording),
        (bot, BOT_KEY, "00000000-0000-4000-8000-000000000000"),
        (bot, OTHER_KEY, recording),
    ] {
        assert!(matches!(
            open(writer, user, key, track, "guild-1", false).await,
            ServiceOpen::Refused
        ));
    }
    assert_eq!(leases(writer).await, before);
    writer
        .execute(
            "DELETE FROM public.tracks WHERE id = $1::text::uuid",
            &[&unadmitted],
        )
        .await
        .unwrap();
    writer
        .execute(
            "UPDATE public.playback_leases SET expires_at = $2 WHERE user_id = $1",
            &[&bot, &held],
        )
        .await
        .unwrap();
    // Slot 0 still holds the live play: two more fill the plan's 3.
    let first = opened(open(writer, bot, BOT_KEY, track, "guild-1", false).await);
    let second = opened(open(writer, bot, BOT_KEY, recording, "guild-2", false).await);
    assert_eq!(second.relay().lease.track_id, track);
    assert_eq!(second.relay().public_track_id(), recording);
    assert!(matches!(
        open(writer, bot, BOT_KEY, track, "guild-3", false).await,
        ServiceOpen::Held { max_streams: 3, .. }
    ));
    let slots: Vec<(i32, String)> = writer
        .query(
            "SELECT slot, play_id FROM public.playback_lease_slots WHERE user_id = $1 ORDER BY slot",
            &[&bot],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| (row.get(0), row.get(1)))
        .collect();
    assert_eq!(
        slots,
        [
            (1, first.relay().lease.play_id.clone()),
            (2, second.relay().lease.play_id.clone())
        ]
    );
    let load = async |writer: &Client, grant: &str, headless| {
        service
            .load_for_stream(writer, grant, scope, SystemTime::now, headless)
            .await
            .unwrap()
    };
    // The production resolver authorizes against the receipt's own extra
    // slot while slot 0 holds the browser play.
    let (music, row) = lookup_scoped(&*writer, track, scope.publication, None, None)
        .await
        .unwrap()
        .unwrap();
    let pins = PublicationPins {
        environment: scope.publication.environment,
        library: scope.publication.library,
        accepted_seq: row.get("accepted_seq"),
        provider_configuration: scope.publication.provider_configuration,
        bucket: scope.publication.bucket,
        version: music.locator.binding().storage_pin().unwrap(),
    };
    let resolved = resolve(
        writer,
        second.relay(),
        &pins,
        service.grant_secret,
        SystemTime::now,
    );
    assert!(
        resolved.await.unwrap().is_some(),
        "an extra-slot grant resolves"
    );
    let aliased = load(writer, &second.relay().grant.token, true)
        .await
        .unwrap();
    assert_eq!(aliased.relay().public_track_id(), recording);
    assert_eq!(aliased.relay().lease.track_id, track);
    let grant = first.relay().grant.token.clone();
    assert!(load(writer, &grant, false).await.is_none(), "headless off");
    let loaded = load(writer, &grant, true).await.unwrap();
    assert_eq!(loaded.relay().lease, first.relay().lease);
    // The same session replaces its own slot; the old grant stops resolving.
    let replaced = opened(open(writer, bot, BOT_KEY, track, "guild-1", false).await);
    assert_eq!(replaced.relay().lease.epoch, first.relay().lease.epoch + 1);
    assert!(load(writer, &grant, true).await.is_none());
    let grant = replaced.relay().grant.token.clone();
    assert!(load(writer, &grant, true).await.is_some());
    // Every read re-checks the key.
    writer
        .execute(
            "UPDATE public.native_rest_credentials SET revoked_at = $2 WHERE id = $1",
            &[&BOT_KEY, &now],
        )
        .await
        .unwrap();
    assert!(load(writer, &grant, true).await.is_none());
    assert!(catalogue(writer, bot, BOT_KEY, None, None, None)
        .await
        .is_empty());
    // The revoked key's streams are freed for its replacement at once.
    for session in ["guild-3", "guild-4"] {
        opened(open(writer, bot, NEXT_KEY, track, session, false).await);
    }
    // With slot 0 free, the receipt is written to `playback_leases`.
    writer
        .execute(
            "UPDATE public.playback_leases SET expires_at = 0 WHERE user_id = $1",
            &[&bot],
        )
        .await
        .unwrap();
    let zero = opened(open(writer, bot, NEXT_KEY, track, "guild-5", false).await);
    let grant = zero.relay().grant.token.clone();
    assert_eq!(
        load(writer, &grant, true).await.unwrap().relay().lease,
        zero.relay().lease
    );
    // A start waits on an uncommitted cap cut and is held under the new cap.
    writer
        .execute(
            "UPDATE public.playback_lease_slots SET expires_at = 0 WHERE user_id = $1 AND slot = 2",
            &[&bot],
        )
        .await
        .unwrap();
    let mut owner = super::connect().await;
    let cut = owner.transaction().await.unwrap();
    let lowered =
        "UPDATE public.service_accounts SET max_concurrent_streams = 2 WHERE user_id = $1";
    cut.execute(lowered, &[&bot]).await.unwrap();
    let (start, committed) = tokio::join!(
        open(writer, bot, NEXT_KEY, track, "guild-6", false),
        async {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            cut.commit().await
        }
    );
    committed.unwrap();
    assert!(matches!(start, ServiceOpen::Held { max_streams: 2, .. }));
    // Deletion holds the users-row fence, then cascades to the plan row. A
    // start queued on the fence holds no plan lock, so neither side deadlocks.
    let gone = "service-deleted-fixture";
    writer
        .execute(
            "WITH u AS (INSERT INTO public.users (id, email, created_at)
             VALUES ($1, 'service-deleted@example.invalid', $2) RETURNING id)
             INSERT INTO public.service_accounts (user_id, created_at) SELECT id, $2 FROM u",
            &[&gone, &now],
        )
        .await
        .unwrap();
    let deletion = owner.transaction().await.unwrap();
    let fence = "SELECT id FROM public.users WHERE id = $1 FOR UPDATE";
    deletion.query_one(fence, &[&gone]).await.unwrap();
    let (start, deleted) = tokio::join!(
        open(writer, gone, NEXT_KEY, track, "guild-7", false),
        async {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            let removed = "DELETE FROM public.users WHERE id = $1";
            deletion.execute(removed, &[&gone]).await?;
            deletion.commit().await
        }
    );
    deleted.unwrap();
    assert!(matches!(start, ServiceOpen::Refused));
}
