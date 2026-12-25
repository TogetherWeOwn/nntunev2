//! The delivered disc and track list against the expected one, on controlled
//! releases: a single, an EP, a double album with a repeated title, and a
//! clean and an explicit edition of one album.

use nntune_music_source::{FileId, Isrc, JobFile};

use super::{AlbumMatch, FulfilmentJob, Mirror, PgMirror};

const SINGLE: &str = "c0c0c0c0-0000-4000-8000-0000000000b1";
const EP: &str = "c0c0c0c0-0000-4000-8000-0000000000e1";
const DOUBLE: &str = "c0c0c0c0-0000-4000-8000-0000000000d1";
const EXPLICIT: &str = "c0c0c0c0-0000-4000-8000-0000000000f1";
const CLEAN: &str = "c0c0c0c0-0000-4000-8000-0000000000f3";

async fn mirror() -> PgMirror<tokio_postgres::Client> {
    mirror_on("nntune_fulfilment_ci").await
}

async fn mirror_on(database: &str) -> PgMirror<tokio_postgres::Client> {
    let client = super::postgres_tests::connect_to(database).await;
    let id = |n: &str| format!("c0c0c0c0-0000-4000-8000-000000000{n}");
    let mut sql = format!(
        "INSERT INTO mb_artist (mbid, name) VALUES ('{}', 'Controlled Artist') ON CONFLICT DO NOTHING;
         INSERT INTO mb_release_group (mbid, name) VALUES ('{b}', 'One'), ('{e}', 'Four'),
           ('{d}', 'Two Sides'), ('{g}', 'Edition') ON CONFLICT DO NOTHING;
         INSERT INTO mb_release (mbid, artist_mbid, title, release_group_mbid, year) VALUES
           ('{SINGLE}', '{a}', 'One', '{b}', 2024), ('{EP}', '{a}', 'Four', '{e}', 2024),
           ('{DOUBLE}', '{a}', 'Two Sides', '{d}', 2024),
           ('{EXPLICIT}', '{a}', 'Edition', '{g}', 2024), ('{CLEAN}', '{a}', 'Edition', '{g}', 2024)
         ON CONFLICT DO NOTHING;",
        id("0a1"),
        a = id("0a1"),
        b = id("0b2"),
        e = id("0e2"),
        d = id("0d2"),
        g = id("0f2"),
    );
    // (release, disc, track, recording, title, isrc)
    let tracks = [
        (SINGLE, 1, 1, "b11", "One", "QZC0C2400001"),
        (EP, 1, 1, "e11", "First", "QZC0C2400011"),
        (EP, 1, 2, "e12", "Second", "QZC0C2400012"),
        (EP, 1, 3, "e13", "Third", "QZC0C2400013"),
        (EP, 1, 4, "e14", "Fourth", "QZC0C2400014"),
        (DOUBLE, 1, 1, "d11", "Intro", "QZC0C2400021"),
        (DOUBLE, 1, 2, "d12", "Side A", "QZC0C2400022"),
        (DOUBLE, 2, 1, "d21", "Intro", "QZC0C2400023"),
        (DOUBLE, 2, 2, "d22", "Side B", "QZC0C2400024"),
        (EXPLICIT, 1, 1, "f11", "Word", "QZC0C2400031"),
        (EXPLICIT, 1, 2, "f12", "Shared", "QZC0C2400033"),
        (CLEAN, 1, 1, "f31", "Word", "QZC0C2400032"),
        (CLEAN, 1, 2, "f12", "Shared", "QZC0C2400033"),
    ];
    for (release, disc, track, recording, title, isrc) in tracks {
        let recording = id(recording);
        sql += &format!(
            "INSERT INTO mb_recording (mbid, release_mbid, title, duration_ms)
               VALUES ('{recording}', '{release}', '{title}', 200000) ON CONFLICT DO NOTHING;
             INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no)
               VALUES ('{release}', '{recording}', {disc}, {track}) ON CONFLICT DO NOTHING;
             INSERT INTO mb_recording_isrc (recording_mbid, isrc)
               VALUES ('{recording}', '{isrc}') ON CONFLICT DO NOTHING;"
        );
    }
    client.batch_execute(&sql).await.unwrap();
    PgMirror::new(client)
}

fn at(disc: u32, track: u32, isrc: &str) -> JobFile {
    JobFile {
        file_id: FileId::parse(&format!("{disc:02}-{track:02}.flac")).unwrap(),
        isrc: Some(Isrc::parse(isrc).unwrap()),
        upc: None,
        disc_number: Some(disc),
        track_number: Some(track),
        duration_ms: Some(200_000),
        bytes: Some(1024),
        sha256: None,
    }
}

fn whole(release: &str, positions: &[(u32, u32)], same_edition: bool) -> Option<AlbumMatch> {
    Some(AlbumMatch {
        release_mbid: release.into(),
        positions: positions.to_vec(),
        same_edition,
    })
}

#[tokio::test]
async fn every_expected_position_must_arrive_as_its_own_recording_and_edition() {
    let mirror = mirror().await;
    let check = async |release: &str, files: &[JobFile]| {
        mirror.album_files_match(release, files).await.unwrap()
    };

    // A one-track single is complete when its only track arrives.
    let single = [at(1, 1, "QZC0C2400001")];
    assert_eq!(check(SINGLE, &single).await, whole(SINGLE, &[(1, 1)], true));
    assert_eq!(check(SINGLE, &[]).await, None);

    // An EP missing one position is refused even though every file is valid.
    let ep = [1, 2, 3, 4].map(|n| at(1, n, &format!("QZC0C24000{}", 10 + n)));
    let four = [(1, 1), (1, 2), (1, 3), (1, 4)];
    assert_eq!(check(EP, &ep).await, whole(EP, &four, true));
    let gap = [ep[0].clone(), ep[1].clone(), ep[3].clone()];
    assert_eq!(check(EP, &gap).await, None);

    // Both discs open with "Intro". A code naming the first disc's recording on
    // the second settles nothing, so the positions nominate the files, and only
    // each file's samples can fill its position.
    let sides = [
        at(1, 1, "QZC0C2400021"),
        at(1, 2, "QZC0C2400022"),
        at(2, 1, "QZC0C2400023"),
        at(2, 2, "QZC0C2400024"),
    ];
    let both = [(1, 1), (1, 2), (2, 1), (2, 2)];
    assert_eq!(check(DOUBLE, &sides).await, whole(DOUBLE, &both, true));
    let mut same_title = sides.clone();
    same_title[2] = at(2, 1, "QZC0C2400021");
    assert_eq!(check(DOUBLE, &same_title).await, whole(DOUBLE, &both, true));
    let mut one_disc = sides.clone();
    one_disc[2] = at(1, 3, "QZC0C2400023");
    one_disc[3] = at(1, 4, "QZC0C2400024");
    assert_eq!(check(DOUBLE, &one_disc).await, None);

    // A clean edition is never filled from the explicit one.
    let explicit = [at(1, 1, "QZC0C2400031"), at(1, 2, "QZC0C2400033")];
    let clean = [at(1, 1, "QZC0C2400032"), at(1, 2, "QZC0C2400033")];
    let two = [(1, 1), (1, 2)];
    assert_eq!(check(CLEAN, &clean).await, whole(CLEAN, &two, true));
    // The explicit delivery is recognised as the explicit edition, never as
    // the clean one: a release request fails it and a clean recording is absent.
    assert_eq!(check(CLEAN, &explicit).await, whole(EXPLICIT, &two, false));
    assert_eq!(check(EXPLICIT, &clean).await, whole(CLEAN, &two, false));
}

#[tokio::test]
async fn new_tracks_stay_held_until_the_whole_release_is_released_in_one_step() {
    use super::service_admission::release_held;
    use crate::private_listening::PrivateListening;
    use crate::track_requests::published_recording_on;

    let client = super::postgres_tests::connect_to("nntune_release_hold_ci").await;
    let mut writer = super::postgres_tests::connect_to("nntune_release_hold_ci").await;
    let (owner, bot) = ("hold-owner", "hold-bot");
    let rec = |n: u8| format!("c0c0c0c0-0000-4000-8000-0000000001{n:02}");
    let track = |n: u8| format!("c0c0c0c0-0000-4000-8000-0000000002{n:02}");
    client
        .batch_execute(&format!(
            "{schema}
             CREATE TABLE public.catalogue_s3_sources (track_id UUID PRIMARY KEY, source_job_id TEXT,
               accepted_seq BIGINT NOT NULL, object_id UUID NOT NULL);
             INSERT INTO users (id, email, created_at, role, invite_code_hash) VALUES
               ('{owner}', 'hold-owner@example.test', 1, 'admin', NULL),
               ('{bot}', 'hold-bot@example.test', 1, 'member', 'h-hold');
             INSERT INTO service_accounts (user_id, created_at) VALUES ('{bot}', 1);
             INSERT INTO invite_codes (id, code_hash, used, created_at, issued_by, kind, email,
                 expires_at, redeemed_by, redeemed_at)
               VALUES (801, 'h-hold', TRUE, 1, '{owner}', 'admin', 'hold-bot@example.test', 100, '{bot}', 2);
             INSERT INTO tracks (id, mbid, release_id, title, medium_no, track_no) VALUES
               ('{t1}', '{r1}', '{EP}', 'First', 1, 1), ('{t2}', '{r2}', '{EP}', 'Second', 1, 2),
               ('{t3}', '{r3}', '{EP}', 'Third', 1, 3);
             -- The first track was already playable before this request.
             INSERT INTO catalogue_s3_sources VALUES ('{t1}', 'earlier', 5, gen_random_uuid());
             INSERT INTO track_requests (id, target_kind, target_mbid, title, created_at)
               VALUES ('hold-request', 'recording', '{r2}', 'Second', 1);
             INSERT INTO track_request_supporters VALUES ('hold-request', '{bot}', 1);",
            schema = include_str!("../private_library_schema.sql"),
            t1 = track(1),
            t2 = track(2),
            t3 = track(3),
            r1 = rec(1),
            r2 = rec(2),
            r3 = rec(3),
        ))
        .await
        .unwrap();
    let mut publish = async |n: u8, ticket: &str, seq: i64| {
        let tx = writer.transaction().await.unwrap();
        tx.execute(
            "INSERT INTO catalogue_s3_sources VALUES ($1::text::uuid, $2, $3, gen_random_uuid())
             ON CONFLICT (track_id) DO NOTHING",
            &[&track(n), &ticket, &seq],
        )
        .await
        .unwrap();
        // As a publication from before staged imports held it.
        tx.execute(
            "UPDATE catalogue_s3_sources SET accepted_seq = -accepted_seq
             WHERE track_id = $1::text::uuid AND source_job_id = $2 AND accepted_seq > 0",
            &[&track(n), &ticket],
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
    };
    let playable = async |n: u8| published_recording_on(&client, &rec(n)).await.unwrap();
    let admitted = "SELECT count(*) FROM private_library_admissions";
    let admitted = async || {
        client
            .query_one(admitted, &[])
            .await
            .unwrap()
            .get::<_, i64>(0)
    };

    // Publication stops after the second track: nothing new is playable.
    publish(1, "t-1", 6).await;
    publish(2, "t-2", 7).await;
    publish(2, "t-2", 7).await;
    assert!(
        playable(1).await,
        "a previously playable track stays playable"
    );
    assert!(!playable(2).await && !playable(3).await);
    assert_eq!(admitted().await, 0);

    // The replay publishes the rest, then one step makes the release playable.
    publish(3, "t-3", 8).await;
    assert!(!playable(2).await && !playable(3).await);
    let policy = PrivateListening::parse(&format!(
        r#"{{"owner_user_id":"{owner}","invite_ids":[801],"expires_at":4000000000}}"#
    ))
    .unwrap();
    let tickets = ["earlier", "t-1", "t-2", "t-3"].map(String::from);
    let release = async |writer: &mut tokio_postgres::Client| {
        release_held(writer, Some(&policy), owner, &tickets, async |_| Ok(true))
            .await
            .unwrap()
            .expect("unchanged placement")
    };
    assert_eq!(release(&mut writer).await, 2);
    assert!(playable(1).await && playable(2).await && playable(3).await);
    assert_eq!(admitted().await, 1, "the member who asked is admitted");
    let seqs =
        "SELECT string_agg(accepted_seq::text, ',' ORDER BY track_id) FROM catalogue_s3_sources";
    let seqs = client
        .query_one(seqs, &[])
        .await
        .unwrap()
        .get::<_, String>(0);
    assert_eq!(
        seqs, "5,7,8",
        "the earlier source and its order are untouched"
    );
    assert_eq!(
        release(&mut writer).await,
        0,
        "releasing again changes nothing"
    );
}

#[tokio::test]
async fn an_owner_album_fulfils_each_served_request_once_and_never_for_the_wrong_edition() {
    use super::manual_album::{settle, Settled};
    use super::settle::album_targets;
    use super::{FulfilmentStore, Origin, PgFulfilmentStore, State};

    let database = "nntune_manual_album_ci";
    let mirror = mirror_on(database).await;
    let album = async |release: &str| {
        let target = super::Target {
            kind: super::TargetKind::Release,
            mbid: release.to_owned(),
        };
        let listing = mirror.tracklist(&target).await.unwrap().unwrap();
        album_targets(release, &listing)
    };
    let (explicit, clean) = (album(EXPLICIT).await, album(CLEAN).await);

    let client = super::postgres_tests::connect_to(database).await;
    let word = "c0c0c0c0-0000-4000-8000-000000000f11";
    client
        .batch_execute(&format!(
            "INSERT INTO users (id, email, created_at, role) VALUES
               ('ma-owner', 'ma-owner@example.test', 1, 'admin'),
               ('ma-member', 'ma-member@example.test', 1, 'member');
             INSERT INTO track_requests (id, target_kind, target_mbid, title, created_at) VALUES
               ('ma-album', 'release', '{EXPLICIT}', 'Edition', 1),
               ('ma-word', 'recording', '{word}', 'Word', 2),
               ('ma-clean', 'release', '{CLEAN}', 'Edition', 3),
               ('ma-single', 'release', '{SINGLE}', 'One', 4);
             INSERT INTO track_request_supporters VALUES
               ('ma-album', 'ma-owner', 1), ('ma-album', 'ma-member', 2), ('ma-word', 'ma-owner', 2),
               ('ma-clean', 'ma-owner', 3), ('ma-single', 'ma-owner', 4);"
        ))
        .await
        .unwrap();
    let job = super::postgres_tests::job;
    {
        let store = PgFulfilmentStore::new(super::postgres_tests::connect_to(database).await);
        // Every request but the word waits as not on the source; the word has no job yet.
        for (request, kind, mbid) in [
            ("ma-album", "release", EXPLICIT),
            ("ma-clean", "release", CLEAN),
            ("ma-single", "release", SINGLE),
        ] {
            assert!(store
                .insert(&job(request, kind, mbid, Origin::Human))
                .await
                .unwrap());
            let waiting = FulfilmentJob {
                state: State::Failed {
                    reason: "not_on_source".into(),
                },
                ..job(request, kind, mbid, Origin::Human)
            };
            assert!(store.save(&waiting, 0).await.unwrap());
        }
    }
    let pg = super::postgres_tests::connect_to(database).await;
    let row = async |request: &str| -> (String, i64) {
        let sql = "SELECT r.status, (SELECT count(*) FROM track_request_notices n
                     WHERE n.request_id = r.id) FROM track_requests r WHERE r.id = $1";
        let row = pg.query_one(sql, &[&request]).await.unwrap();
        (row.get(0), row.get(1))
    };
    let named = |ids: &[(&str, &str)]| -> Vec<(String, String)> {
        ids.iter()
            .map(|(id, title)| (id.to_string(), title.to_string()))
            .collect()
    };

    // Owner only: the clean edition fulfils its own request and nothing of the explicit one.
    let owner_only = PgFulfilmentStore::for_owner(client, "ma-owner".into());
    let settled = settle(&owner_only, &clean, 100).await.unwrap();
    let only_clean = Settled {
        fulfilled: named(&[("ma-clean", "Edition")]),
        ..Settled::default()
    };
    assert_eq!(settled, only_clean);
    assert_eq!(row("ma-album").await, ("open".into(), 0));
    assert_eq!(row("ma-word").await, ("open".into(), 0));

    // The owner reopens the delivered clean request; publishing the album again leaves it open.
    use crate::track_requests::{admin_set_status_on, RequestStatus, StatusOutcome};
    let (fulfilled, open) = (RequestStatus::Fulfilled, RequestStatus::Open);
    let mut admin = super::postgres_tests::connect_to(database).await;
    let reopened = admin_set_status_on(
        &mut admin,
        "ma-owner",
        "ma-clean",
        fulfilled,
        1,
        open,
        "198.51.100.9",
        110,
    );
    assert_eq!(
        reopened.await.unwrap(),
        StatusOutcome::Applied {
            previous: fulfilled
        }
    );
    let still_open = Settled {
        open: named(&[("ma-clean", "Edition")]),
        reopened: named(&[("ma-clean", "Edition")]),
        ..Settled::default()
    };
    assert_eq!(settle(&owner_only, &clean, 120).await.unwrap(), still_open);
    assert_eq!(row("ma-clean").await, ("open".into(), 1));

    // The explicit album fulfils the owner's word before its first job, and the
    // request a member joined stays open, named as open, while members are not served.
    let held_back = Settled {
        fulfilled: named(&[("ma-word", "Word")]),
        open: named(&[("ma-album", "Edition")]),
        ..Settled::default()
    };
    assert_eq!(
        settle(&owner_only, &explicit, 200).await.unwrap(),
        held_back
    );
    assert_eq!(row("ma-word").await, ("fulfilled".into(), 1));
    assert_eq!(row("ma-album").await, ("open".into(), 0));
    let again = settle(&owner_only, &explicit, 250).await.unwrap();
    assert_eq!(again.fulfilled, Vec::new());
    assert_eq!(again.open, named(&[("ma-album", "Edition")]));

    // The cron's sweep leaves it open, and notifies nobody, while members are not served.
    let none = Vec::<String>::new();
    assert_eq!(owner_only.fulfil_playable(260).await.unwrap(), none);
    assert_eq!(row("ma-album").await, ("open".into(), 0));

    // Once members are served, the next cron fulfils it once with no upload or
    // completion, and both supporters hear. Later crons and completions change nothing.
    let paid = PgFulfilmentStore::new(super::postgres_tests::connect_to(database).await);
    assert_eq!(paid.fulfil_playable(300).await.unwrap(), ["ma-album"]);
    assert_eq!(row("ma-album").await, ("fulfilled".into(), 2));
    assert_eq!(paid.fulfil_playable(350).await.unwrap(), none);
    assert_eq!(
        settle(&paid, &explicit, 400).await.unwrap(),
        Settled::default()
    );
    assert_eq!(row("ma-album").await, ("fulfilled".into(), 2));
    assert_eq!(row("ma-word").await, ("fulfilled".into(), 1));
    assert_eq!(
        row("ma-single").await,
        ("open".into(), 0),
        "another album's request keeps waiting"
    );
    let resolved = "SELECT resolved_at FROM track_requests WHERE id = 'ma-album'";
    let resolved: Option<i64> = pg.query_one(resolved, &[]).await.unwrap().get(0);
    assert_eq!(resolved, Some(300));

    // One completion with every outcome: the owner's own request is fulfilled, one
    // only a member supports waits for members, and the reopened delivery stays
    // reopened. Once members are served, the waiting one is fulfilled once and the
    // shared delivery the owner reopened stays open; nobody reopened hears again.
    let (shared, clean_word) = (
        "c0c0c0c0-0000-4000-8000-000000000f12",
        "c0c0c0c0-0000-4000-8000-000000000f31",
    );
    pg.batch_execute(&format!(
        "INSERT INTO track_requests (id, target_kind, target_mbid, title, created_at) VALUES
           ('ma-late', 'recording', '{shared}', 'Shared', 5),
           ('ma-mine', 'recording', '{clean_word}', 'Word', 6);
         INSERT INTO track_request_supporters VALUES ('ma-late', 'ma-member', 5), ('ma-mine', 'ma-owner', 6);"
    ))
    .await
    .unwrap();
    let mixed = Settled {
        fulfilled: named(&[("ma-mine", "Word")]),
        open: named(&[("ma-clean", "Edition"), ("ma-late", "Shared")]),
        reopened: named(&[("ma-clean", "Edition")]),
    };
    assert_eq!(settle(&owner_only, &clean, 500).await.unwrap(), mixed);
    let reopened = admin_set_status_on(
        &mut admin,
        "ma-owner",
        "ma-album",
        fulfilled,
        1,
        open,
        "198.51.100.9",
        550,
    );
    assert_eq!(
        reopened.await.unwrap(),
        StatusOutcome::Applied {
            previous: fulfilled
        }
    );
    let served = Settled {
        fulfilled: named(&[("ma-late", "Shared")]),
        open: named(&[("ma-album", "Edition")]),
        reopened: named(&[("ma-album", "Edition")]),
    };
    assert_eq!(settle(&paid, &explicit, 600).await.unwrap(), served);
    let only_reopened = Settled {
        open: named(&[("ma-clean", "Edition")]),
        reopened: named(&[("ma-clean", "Edition")]),
        ..Settled::default()
    };
    assert_eq!(settle(&paid, &clean, 700).await.unwrap(), only_reopened);
    assert_eq!(paid.fulfil_playable(750).await.unwrap(), none);
    for (request, status, notices) in [
        ("ma-album", "open", 2),
        ("ma-clean", "open", 1),
        ("ma-late", "fulfilled", 1),
        ("ma-mine", "fulfilled", 1),
    ] {
        assert_eq!(row(request).await, (status.into(), notices), "{request}");
    }
}

/// The mirror writer's gate (`containers/mb-import/tests/placement_fixture.sql`)
/// and the claim ledger the coordinator keeps beside it, opened. A claim is
/// bound to the app transaction and the start and incarnation of its primary.
const PLACEMENT_GATE: &str = "
    DROP TABLE IF EXISTS public.nntune_placement_claims_v1, public.nntune_placement_gate_v1;
    CREATE TABLE public.nntune_placement_gate_v1 (
      singleton boolean PRIMARY KEY CHECK (singleton), installed boolean NOT NULL,
      offline boolean NOT NULL, in_flight bigint NOT NULL CHECK (in_flight >= 0),
      writer uuid, operation text, CHECK ((writer IS NULL) = (operation IS NULL)));
    INSERT INTO public.nntune_placement_gate_v1 VALUES (true, true, false, 0);
    CREATE TABLE public.nntune_placement_claims_v1 (
      claim uuid PRIMARY KEY, publisher text NOT NULL, app_xid xid8,
      app_started_us bigint, app_incarnation text,
      created_at timestamptz NOT NULL DEFAULT clock_timestamp(), retired_at timestamptz);";

const PUBLISHER: &str = "c0c0c0c000004000800000000000e4e1";

/// What the Operator grants the API's login on the gate's primary.
const COORDINATOR_GRANTS: &str =
    include_str!("../../../../containers/mb-import/placement_coordinator_grants.sql");

#[tokio::test]
async fn a_publication_claim_holds_the_mirror_writer_until_its_own_transaction_has_ended() {
    use super::placement_gate::{Claim, Gate};
    use crate::postgres::PgClient;
    use tokio_postgres::SimpleQueryMessage;

    let mirror = super::postgres_tests::connect_to("nntune_fulfilment_ci").await;
    mirror.batch_execute(PLACEMENT_GATE).await.unwrap();
    let (_, rights) = COORDINATOR_GRANTS.split_once("-- rights:begin\n").unwrap();
    let (rights, _) = rights.split_once("-- rights:end\n").unwrap();
    let rights = rights.replace(":\"login\"", "placement_fixture_login");
    mirror
        .batch_execute(&format!(
            "DO $$ BEGIN CREATE ROLE placement_fixture_login NOLOGIN;
             EXCEPTION WHEN duplicate_object THEN NULL; END $$; {rights}"
        ))
        .await
        .unwrap();
    let gate_on = async || {
        let coordinator = super::postgres_tests::connect_to("nntune_fulfilment_ci").await;
        coordinator
            .batch_execute("SET SESSION AUTHORIZATION placement_fixture_login")
            .await
            .unwrap();
        Gate::new(PgClient::new(coordinator), PUBLISHER.into())
    };
    let (mut gate, mut lost) = (gate_on().await, gate_on().await);
    let mut app = super::postgres_tests::connect_to("nntune_release_hold_ci").await;
    let mut other = super::postgres_tests::connect_to("nntune_release_hold_ci").await;
    let history = super::postgres_tests::connect_to("nntune_release_hold_ci").await;
    // The receipt table is migration 0123's.
    history
        .batch_execute("TRUNCATE public.nntune_publication_receipts_v1")
        .await
        .unwrap();
    app.batch_execute("SET synchronous_commit = off")
        .await
        .unwrap();
    // Only a primary started under an incarnation can vouch for an abort.
    let verifiable = "SELECT current_setting('cluster_name') ~ '^[0-9a-f]{32}$'";
    let verifiable: bool = app.query_one(verifiable, &[]).await.unwrap().get(0);
    let held = i64::from(!verifiable);
    let id = |n: u8| format!("c0c0c0c0-0000-4000-8000-0000000003{n:02}");
    // As a publication names it: 32 hex digits.
    let claim = |n: u8| Claim::new(id(n).replace('-', ""));
    let bound = async |n: u8| {
        let sql =
            "SELECT app_xid::text FROM nntune_placement_claims_v1 WHERE claim = $1::text::uuid";
        mirror
            .query_one(sql, &[&id(n)])
            .await
            .unwrap()
            .get::<_, String>(0)
    };
    let receipts = async |n: u8| {
        let sql = "SELECT publisher, app_xid::text FROM nntune_publication_receipts_v1
                    WHERE claim = $1::text::uuid";
        let rows = history.query(sql, &[&id(n)]).await.unwrap();
        let rows = rows
            .iter()
            .map(|r| (r.get::<_, String>(0), r.get::<_, String>(1)));
        rows.collect::<Vec<_>>()
    };
    let counted = async || {
        let sql = "SELECT in_flight, (SELECT count(*) FROM nntune_placement_claims_v1
                     WHERE retired_at IS NULL) FROM nntune_placement_gate_v1";
        let row = mirror.query_one(sql, &[]).await.unwrap();
        (row.get::<_, i64>(0), row.get::<_, i64>(1))
    };
    let set = async |sql: &str| mirror.batch_execute(sql).await.unwrap();
    let backdate =
        "UPDATE nntune_placement_claims_v1 SET created_at = created_at - interval '2 minutes'";
    // The writer's own guard: it changes a placement only with nothing counted.
    let writer_may_change = async || {
        let sql = "SELECT 1 FROM nntune_placement_gate_v1 WHERE singleton AND in_flight = 0";
        mirror.query_opt(sql, &[]).await.unwrap().is_some()
    };

    // Uninstalled, offline or held by a writer, nothing is counted in.
    for closed in [
        "UPDATE nntune_placement_gate_v1 SET installed = false",
        "UPDATE nntune_placement_gate_v1 SET offline = true",
        "UPDATE nntune_placement_gate_v1 SET writer = gen_random_uuid(), operation = 'packet:1'",
    ] {
        set(&format!("BEGIN; {closed}; COMMIT")).await;
        assert!(!gate.claim(&claim(1)).await, "{closed}");
        assert_eq!(counted().await, (0, 0));
        set(
            "UPDATE nntune_placement_gate_v1 SET installed = true, offline = false,
               writer = NULL, operation = NULL",
        )
        .await;
    }

    // A committed publication holds the writer through its commit, even past
    // a minute, and is counted out once. Its final read is the gate's primary.
    assert!(gate.claim(&claim(1)).await);
    let tx = app.transaction().await.unwrap();
    gate.bind(&claim(1), &tx).await.unwrap();
    assert!(
        receipts(1).await.is_empty(),
        "it commits with the publication"
    );
    let primary = "SELECT (extract(epoch FROM pg_postmaster_start_time()) * 1000000)::bigint,
                     current_setting('cluster_name'), current_setting('synchronous_commit')";
    let primary = tx.query_one(primary, &[]).await.unwrap();
    let binding = "SELECT app_started_us, app_incarnation FROM nntune_placement_claims_v1
                    WHERE claim = $1::text::uuid";
    let binding = mirror.query_one(binding, &[&id(1)]).await.unwrap();
    assert_eq!(
        (binding.get::<_, i64>(0), binding.get::<_, String>(1)),
        (primary.get(0), primary.get(1))
    );
    assert_eq!(
        primary.get::<_, String>(2),
        "on",
        "a lost commit reissues its number"
    );
    let single = super::Target {
        kind: super::TargetKind::Release,
        mbid: SINGLE.into(),
    };
    let listed = mirror_on("nntune_fulfilment_ci")
        .await
        .tracklist(&single)
        .await;
    let read = gate.mirror().await.unwrap().tracklist(&single).await;
    assert!(listed.as_ref().unwrap().is_some() && read.unwrap() == listed.unwrap());
    set(&format!(
        "{backdate}; UPDATE nntune_placement_gate_v1 SET writer = gen_random_uuid(),
                   operation = 'packet:2'"
    ))
    .await;
    assert!(
        !gate.claim(&claim(2)).await,
        "a waiting writer admits no new claim"
    );
    lost.settle(&mut other, &claim(9)).await;
    assert_eq!(counted().await, (1, 1), "still running, so still counted");
    assert!(!writer_may_change().await);
    tx.commit().await.unwrap();
    assert_eq!(receipts(1).await, [(PUBLISHER.to_owned(), bound(1).await)]);
    gate.settle(&mut app, &claim(1)).await;
    gate.settle(&mut app, &claim(1)).await;
    assert_eq!(counted().await, (0, 0));
    assert!(writer_may_change().await);
    set("UPDATE nntune_placement_gate_v1 SET writer = NULL, operation = NULL").await;

    // A process lost before its final read leaves an unbound claim. Another
    // counts it out only after a minute, and then it can never publish.
    assert!(gate.claim(&claim(4)).await);
    lost.settle(&mut other, &claim(9)).await;
    assert_eq!(counted().await, (1, 1));
    set(backdate).await;
    lost.settle(&mut other, &claim(9)).await;
    assert_eq!(counted().await, (0, 0));
    let tx = app.transaction().await.unwrap();
    assert!(gate.bind(&claim(4), &tx).await.is_err());
    drop(tx);
    let retired = "SELECT count(*) FROM nntune_placement_claims_v1 WHERE retired_at IS NOT NULL";
    let retired = mirror
        .query_one(retired, &[])
        .await
        .unwrap()
        .get::<_, i64>(0);
    assert_eq!(retired, 2);

    // A restored app primary reuses transaction numbers, so only the claim's
    // exact receipt proves its commit. Committed without it or not yet
    // reached, a claim stays counted.
    let xid_of = async |sql: &str| {
        let messages = history.simple_query(sql).await.unwrap();
        let mut rows = messages.iter().filter_map(|m| match m {
            SimpleQueryMessage::Row(row) => row.get(0).map(str::to_owned),
            _ => None,
        });
        rows.next().unwrap()
    };
    let receipt = |n: u8, publisher: &str| {
        let claim = id(n);
        format!(
            "INSERT INTO nntune_publication_receipts_v1 (claim, publisher)
               VALUES ('{claim}', '{publisher}')"
        )
    };
    let committed = async |sql: String| {
        xid_of(&format!(
            "WITH r AS ({sql} RETURNING app_xid) SELECT app_xid::text FROM r"
        ))
        .await
    };
    let unrelated = xid_of("SELECT pg_current_xact_id()::text").await;
    let rolled_back = format!(
        "BEGIN; SAVEPOINT r; {}; ROLLBACK TO SAVEPOINT r; SELECT pg_current_xact_id()::text; COMMIT",
        receipt(13, PUBLISHER)
    );
    let future = unrelated.parse::<u64>().unwrap() + 1_000_000;
    let aborted = xid_of("BEGIN; SELECT pg_current_xact_id()::text; ROLLBACK").await;
    for (n, xid, case) in [
        (10, unrelated, "committed with no receipt"),
        (11, bound(1).await, "committed with another claim's receipt"),
        (
            12,
            committed(receipt(12, &"0".repeat(32))).await,
            "receipt of another publisher",
        ),
        (
            13,
            xid_of(&rolled_back).await,
            "receipt rolled back, transaction committed",
        ),
        (17, future.to_string(), "past what the primary remembers"),
        (18, aborted, "aborted, bound without its primary"),
    ] {
        assert!(gate.claim(&claim(n)).await);
        set(&format!(
            "UPDATE nntune_placement_claims_v1 SET app_xid = '{xid}' WHERE claim = '{}'",
            id(n)
        ))
        .await;
        lost.settle(&mut other, &claim(n)).await;
        assert_eq!(bound(n).await, xid);
        let open = "SELECT count(*) FROM nntune_placement_claims_v1 WHERE claim = $1::text::uuid
                      AND retired_at IS NULL";
        let open = mirror
            .query_one(open, &[&id(n)])
            .await
            .unwrap()
            .get::<_, i64>(0);
        assert_eq!(open, 1, "{case}");
    }
    assert_eq!(counted().await, (6, 6));

    // Aborted, yet a receipt names the claim: even its own settlement keeps it.
    assert!(gate.claim(&claim(15)).await);
    let tx = app.transaction().await.unwrap();
    gate.bind(&claim(15), &tx).await.unwrap();
    tx.rollback().await.unwrap();
    committed(receipt(15, PUBLISHER)).await;
    gate.settle(&mut app, &claim(15)).await;
    assert_eq!(counted().await, (7, 7));

    // A scheduled tick has no claim of its own. It still settles a proven
    // publication after the grace period, even when no new release arrives.
    assert!(gate.claim(&claim(25)).await);
    let tx = app.transaction().await.unwrap();
    gate.bind(&claim(25), &tx).await.unwrap();
    tx.commit().await.unwrap();
    lost.settle_claims(&mut other, None).await;
    assert_eq!(counted().await, (8, 8));
    set(backdate).await;
    lost.settle_claims(&mut other, None).await;
    lost.settle_claims(&mut other, None).await;
    assert_eq!(counted().await, (7, 7));
    assert_eq!(
        receipts(25).await,
        [(PUBLISHER.to_owned(), bound(25).await)]
    );

    // A lost publisher's committed claim with its exact receipt is counted out
    // by the next settlement after a minute, and only that one.
    assert!(gate.claim(&claim(14)).await);
    let tx = app.transaction().await.unwrap();
    gate.bind(&claim(14), &tx).await.unwrap();
    tx.commit().await.unwrap();
    lost.settle(&mut other, &claim(9)).await;
    assert_eq!(counted().await, (8, 8));
    set(backdate).await;
    lost.settle(&mut other, &claim(9)).await;
    assert_eq!(counted().await, (7, 7));
    assert_eq!(
        receipts(14).await,
        [(PUBLISHER.to_owned(), bound(14).await)]
    );
    assert!(!writer_may_change().await);

    // An abort leaves nothing and a restored primary reissues its numbers, so
    // an aborted claim is counted out, by its own settlement or after a minute
    // by another's, only on the primary start and incarnation it was bound
    // under. Without an incarnation it stays counted.
    for n in [3, 16] {
        assert!(gate.claim(&claim(n)).await);
        let tx = app.transaction().await.unwrap();
        gate.bind(&claim(n), &tx).await.unwrap();
        tx.rollback().await.unwrap();
        assert!(receipts(n).await.is_empty());
    }
    gate.settle(&mut app, &claim(3)).await;
    assert_eq!(counted().await, (8 + held, 8 + held));
    lost.settle(&mut other, &claim(9)).await;
    assert_eq!(counted().await, (8 + held, 8 + held));
    set(backdate).await;
    lost.settle(&mut other, &claim(9)).await;
    assert_eq!(counted().await, (7 + 2 * held, 7 + 2 * held));
    for (n, elsewhere) in [
        (19, "app_started_us = app_started_us - 1"),
        (20, "app_incarnation = md5(app_incarnation)"),
    ] {
        assert!(gate.claim(&claim(n)).await);
        let tx = app.transaction().await.unwrap();
        gate.bind(&claim(n), &tx).await.unwrap();
        tx.rollback().await.unwrap();
        set(&format!(
            "UPDATE nntune_placement_claims_v1 SET {elsewhere} WHERE claim = '{}'",
            id(n)
        ))
        .await;
        gate.settle(&mut app, &claim(n)).await;
    }
    assert_eq!(counted().await, (9 + 2 * held, 9 + 2 * held));

    // Without the gate, nothing is counted in and so nothing publishes.
    set("DROP TABLE nntune_placement_claims_v1, nntune_placement_gate_v1").await;
    assert!(!gate.claim(&claim(5)).await);
}
