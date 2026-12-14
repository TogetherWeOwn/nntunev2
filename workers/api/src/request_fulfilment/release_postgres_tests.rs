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

    // Both discs open with "Intro": the first disc's recording cannot fill the second.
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
    assert_eq!(check(DOUBLE, &same_title).await, None);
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
    use super::service_admission::{hold, release_held};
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
        hold(&tx, &track(n), ticket).await.unwrap();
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
        release_held(writer, Some(&policy), owner, &tickets)
            .await
            .unwrap()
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
async fn an_owner_album_completes_each_waiting_request_once_and_never_for_the_wrong_edition() {
    use super::manual_album::complete_waiting;
    use super::{FulfilmentStore, Origin, PgFulfilmentStore, State};

    let database = "nntune_manual_album_ci";
    let mirror = mirror_on(database).await;
    let explicit = mirror.release_tracklist(EXPLICIT).await.unwrap();
    let positions: Vec<_> = explicit
        .iter()
        .map(|t| (t.disc, t.track, &t.recording[t.recording.len() - 3..]))
        .collect();
    assert_eq!(positions, [(1, 1, "f11"), (1, 2, "f12")]);
    assert_eq!(
        (explicit[0].album.as_str(), explicit[0].artist.as_str()),
        ("Edition", "Controlled Artist")
    );
    let clean = mirror.release_tracklist(CLEAN).await.unwrap();
    assert!(mirror
        .release_tracklist("c0c0c0c0-0000-4000-8000-0000000000ff")
        .await
        .unwrap()
        .is_empty());

    let client = super::postgres_tests::connect_to(database).await;
    let id = |n: &str| format!("c0c0c0c0-0000-4000-8000-000000000{n}");
    client
        .batch_execute(&format!(
            "INSERT INTO users (id, email, created_at) VALUES
               ('ma-a', 'ma-a@example.test', 1), ('ma-b', 'ma-b@example.test', 1);
             INSERT INTO track_requests (id, target_kind, target_mbid, title, created_at) VALUES
               ('ma-album', 'release', '{EXPLICIT}', 'Edition', 1),
               ('ma-song', 'recording', '{song}', 'Word', 1),
               ('ma-single', 'release', '{SINGLE}', 'One', 1);
             INSERT INTO track_request_supporters VALUES
               ('ma-album', 'ma-a', 1), ('ma-album', 'ma-b', 2), ('ma-song', 'ma-b', 1),
               ('ma-single', 'ma-a', 1);",
            song = id("f11"),
        ))
        .await
        .unwrap();
    let store = PgFulfilmentStore::new(client);
    let job = super::postgres_tests::job;
    for (request, kind, mbid) in [
        ("ma-album", "release", EXPLICIT.to_owned()),
        ("ma-song", "recording", id("f11")),
        ("ma-single", "release", SINGLE.to_owned()),
    ] {
        assert!(store
            .insert(&job(request, kind, &mbid, Origin::Human))
            .await
            .unwrap());
        // Neither source could supply it, so the request waits for its album.
        let waiting = FulfilmentJob {
            state: State::Failed {
                reason: "not_on_source".into(),
            },
            ..job(request, kind, &mbid, Origin::Human)
        };
        assert!(store.save(&waiting, 0).await.unwrap());
    }
    let pg = super::postgres_tests::connect_to(database).await;
    let status = async |request: &str| -> String {
        let sql = "SELECT status FROM track_requests WHERE id = $1";
        pg.query_one(sql, &[&request]).await.unwrap().get(0)
    };
    let notices = async || -> i64 {
        let sql = "SELECT count(*) FROM track_request_notices WHERE request_id LIKE 'ma-%'";
        pg.query_one(sql, &[]).await.unwrap().get(0)
    };

    // The clean edition cannot unlock the explicit album or the explicit song.
    let unlocked = complete_waiting(&store, CLEAN, &clean, 100).await.unwrap();
    assert!(unlocked.is_empty());
    assert_eq!(status("ma-album").await, "open");
    assert_eq!(status("ma-song").await, "open");

    // The right album completes both delayed requests on their original ids.
    let completed = complete_waiting(&store, EXPLICIT, &explicit, 200)
        .await
        .unwrap();
    assert_eq!(completed, ["ma-album", "ma-song"]);
    assert_eq!(status("ma-album").await, "fulfilled");
    assert_eq!(status("ma-song").await, "fulfilled");
    assert_eq!(
        status("ma-single").await,
        "open",
        "another album's request keeps waiting"
    );
    assert_eq!(notices().await, 3, "every supporter hears once");

    // Uploading and completing the album again changes nothing.
    let again = complete_waiting(&store, EXPLICIT, &explicit, 300)
        .await
        .unwrap();
    assert!(again.is_empty());
    assert_eq!(notices().await, 3);
    let resolved = "SELECT resolved_at FROM track_requests WHERE id = 'ma-album'";
    assert_eq!(
        pg.query_one(resolved, &[])
            .await
            .unwrap()
            .get::<_, Option<i64>>(0),
        Some(200)
    );
}
