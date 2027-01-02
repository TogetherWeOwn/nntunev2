//! Both mirror layouts, read by the Worker's own readers from one packed synthetic mirror
//! (`tests/fixtures/compact_mirror_parity.sql`).

use super::*;
use crate::track_requests::{release_on, resolve_target_on, search_releases_on, TargetKind};
use nntune_popular_feed::plan::{Candidate, History, Skip};
use tokio_postgres::{config::Host, Client, Config, NoTls};

const MEMBER: &str = "parity-member";
const COMPILATION: &str = "c0000000-0000-0000-0000-000000000009";
const COUNTED: &str = "c0000000-0000-0000-0000-00000000000a";
const CHOSEN: &str = "c0000000-0000-0000-0000-00000000000b";
const RELEASES: [&str; 10] = [
    "00000000-0000-0000-0000-000000000001",
    "00000000-0000-0000-0000-000000000002",
    "00000000-0000-0000-0000-000000000003",
    "80000000-0000-0000-0000-000000000004",
    "ffff0000-0000-0000-0000-000000000005",
    "00000000-0000-0000-0000-000000000006",
    "00000000-0000-0000-0000-000000000007",
    "d0000000-0000-0000-0000-000000000001",
    "0ff00000-0000-0000-0000-000000000000",
    COMPILATION,
];
const RECORDINGS: [&str; 9] = [
    "10000000-0000-0000-0000-000000000001",
    "10000000-0000-0000-0000-000000000002",
    "10000000-0000-0000-0000-000000000003",
    "10000000-0000-0000-0000-000000000004",
    "10000000-0000-0000-0000-000000000006",
    "10000000-0000-0000-0000-000000000007",
    "10000000-0000-0000-0000-000000000008",
    "ffff0000-0000-0000-0000-000000000005",
    "0ff00000-0000-0000-0000-000000000000",
];
const LIBRARY: &str = "
    CREATE TEMP TABLE library (LIKE public.library INCLUDING DEFAULTS);
    INSERT INTO library (idempotency_key, job_id, user_id, release_mbid, recording_mbids)
    SELECT job, job, owner, release, recordings FROM (VALUES
        ('job-1', 'parity-member', '00000000-0000-0000-0000-000000000001',
         ARRAY['10000000-0000-0000-0000-000000000001', '10000000-0000-0000-0000-000000000002']),
        ('job-2', 'parity-member', '00000000-0000-0000-0000-000000000002',
         ARRAY['10000000-0000-0000-0000-000000000001', '10000000-0000-0000-0000-000000000002']),
        ('job-3', 'parity-member', '00000000-0000-0000-0000-000000000003',
         ARRAY['10000000-0000-0000-0000-000000000001']),
        ('job-4', 'parity-member', '80000000-0000-0000-0000-000000000004',
         ARRAY['10000000-0000-0000-0000-000000000003', '10000000-0000-0000-0000-000000000002']),
        ('job-5', 'parity-member', 'FFFF0000-0000-0000-0000-000000000005',
         ARRAY['FFFF0000-0000-0000-0000-000000000005']),
        ('job-6', 'parity-member', '0ff00000-0000-0000-0000-000000000000',
         ARRAY['10000000-0000-0000-0000-000000000004', '0ff00000-0000-0000-0000-000000000000']),
        ('job-7', 'parity-member', NULL, ARRAY['10000000-0000-0000-0000-000000000004']),
        ('job-8', NULL, '00000000-0000-0000-0000-000000000007',
         ARRAY['10000000-0000-0000-0000-000000000006', '10000000-0000-0000-0000-000000000001']),
        ('job-9', 'parity-member', 'c0000000-0000-0000-0000-000000000009',
         ARRAY['10000000-0000-0000-0000-000000000006', '10000000-0000-0000-0000-000000000007'])
    ) AS row(job, owner, release, recordings);
    INSERT INTO library (idempotency_key, job_id, user_id, release_mbid, recording_mbids)
    SELECT 'job-0', 'job-0', 'parity-member', '00000000-0000-0000-0000-000000000006',
           array_agg('b0000000-0000-0000-0000-' || lpad(n::text, 12, '0'))
    FROM generate_series(1, 48) n;";

async fn connect(var: &str, name: &str, setup: &str) -> Client {
    let url = std::env::var(var).expect("prepare_migrated_stores.sh builds the packed mirror");
    let config: Config = url.parse().unwrap();
    assert_eq!(config.get_dbname(), Some(name));
    assert!(config.get_hostaddrs().is_empty());
    assert!(matches!(config.get_hosts(), [Host::Tcp(host)] if host == "127.0.0.1"));
    let (client, connection) = config.connect(NoTls).await.unwrap();
    tokio::spawn(async move { connection.await.unwrap() });
    client.batch_execute(setup).await.unwrap();
    client
}

async fn app() -> Client {
    connect("NNTUNE_TEST_APP_DATABASE_URL", "nntune_app_ci", LIBRARY).await
}

async fn mirror(setup: &str) -> Client {
    let var = "NNTUNE_TEST_COMPACT_MIRROR_DATABASE_URL";
    connect(var, "ts-nntunev2-parity-db", setup).await
}

fn store() -> PgStore {
    let mut store = test_connect_store(
        || async { Ok(app().await) },
        crate::postgres::AppClientSlot::unpooled(),
    );
    store.mirror_binding = MirrorBinding::Configured;
    store.test_mirror = Some(CatalogueTestMirror {
        client: Default::default(),
        connect: Some(Box::new(|| {
            Box::pin(async { Ok(mirror("SET ROLE compact_reader").await) })
        })),
        playback: None,
        attempts: Default::default(),
        preflight_hook: Default::default(),
    });
    store
}

fn charted(isrc: &str) -> Candidate {
    Candidate {
        entry: nntune_popular_feed::Entry {
            position: 1,
            artist: "a".into(),
            title: "t".into(),
            isrc: Some(isrc.into()),
            recording_mbid: None,
            release_mbid: None,
            artist_mbids: Vec::new(),
            track_ref: None,
        },
        charts: 1,
    }
}

/// Every reader that has a packed statement, each answer beside its name.
async fn read_all(store: &PgStore) -> Vec<(String, String)> {
    let mut read = Vec::new();
    macro_rules! note {
        ($name:expr, $value:expr) => {
            read.push(($name.to_string(), format!("{:?}", $value)))
        };
    }
    note!("library", store.catalogue_library(MEMBER).await.unwrap());
    note!("artists", store.catalogue_artists(MEMBER).await.unwrap());
    note!("releases", store.catalogue_releases(MEMBER).await.unwrap());
    note!("tracks", store.catalogue_tracks(MEMBER).await.unwrap());
    let (mut cursor, mut walked) = (None, Vec::new());
    loop {
        let page = store
            .catalogue_tracks_page(MEMBER, cursor.as_ref(), 11)
            .await
            .unwrap();
        walked.extend(page.rows.iter().map(crate::catalogue::TrackCursor::after));
        note!("page", page);
        cursor = page.next;
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(walked.len(), 60, "every member occurrence");
    assert!(walked.windows(2).all(|pair| pair[0] < pair[1]), "no repeat");

    let ids = RELEASES.map(str::to_owned);
    let mut art = catalogue_art::mirror_releases(store, &ids).await;
    art.sort_by(|a, b| a.release_mbid.cmp(&b.release_mbid));
    assert_eq!(art.len(), 9, "every known release");
    note!("art", art);
    let mut mirror = store.connect_mirror().await.unwrap();
    for id in RELEASES {
        note!(id, store.catalogue_release(id).await.unwrap());
        note!(id, release_on(&mirror, id).await.unwrap());
        let target = resolve_target_on(&mirror, TargetKind::Release, id, None).await;
        note!(id, target.unwrap());
    }
    for id in RELEASES {
        note!(id, store.catalogue_release_tracks(id).await.unwrap());
    }
    for id in RECORDINGS {
        note!(id, store.mb_duration_for(Some(id)).await.unwrap());
        let target = resolve_target_on(&mirror, TargetKind::Recording, id, None)
            .await
            .unwrap();
        if id == RECORDINGS[0] {
            assert_eq!(
                target.as_ref().map(|target| target.title.as_str()),
                Some("Track")
            );
        }
        note!(id, target);
    }
    for medium_no in [None, Some(2), Some(3)] {
        let place = medium_no.map(|medium_no| crate::member_playlists::Place {
            medium_no,
            track_no: 1,
        });
        let target = crate::track_requests::resolve_selection_on(
            &mirror,
            TargetKind::Recording,
            RECORDINGS[0],
            Some(RELEASES[1]),
            place,
        )
        .await
        .unwrap();
        assert_eq!(target.is_some(), medium_no != Some(3));
        if let Some(target) = &target {
            assert_eq!(target.place, place);
            assert_eq!(target.unique_place, None);
        }
        note!("repeated recording", target);
    }
    let repeated = store
        .track_request_target(
            TargetKind::Recording,
            "10000000-0000-0000-0000-000000000009",
            None,
            None,
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(repeated.artist_name.as_deref(), Some("Performer"));
    for query in [
        "album",
        "REISSUE",
        "Performer",
        "100%_é",
        "%",
        "same name",
        "bulk",
        "été",
        "a",
        "absent",
    ] {
        let hits = search_releases_on(&mut mirror, query).await.unwrap();
        note!(query, hits);
    }
    for query in ["向日葵", "北極星"] {
        let hits = search_releases_on(&mut mirror, query).await.unwrap();
        assert_eq!(hits.len(), 20, "{query}");
        assert_eq!(hits[0].title, "向日葵", "{query}");
        note!(query, hits);
    }
    let app = PgClient::new(app().await);
    let history = crate::popular_feed_history::PgHistory::new(app, mirror);
    for (isrc, expected) in [
        ("USABC2400001", None),
        ("USABC2400002", Some(Skip::Catalogued)),
        ("GBXYZ9900003", None),
        ("GBXYZ9900004", None),
    ] {
        let skip = history.check(&charted(isrc)).await.unwrap();
        assert_eq!(skip, expected, "{isrc}");
    }
    read
}

/// The performer of each compilation track, of two recordings whose own release names none,
/// then the list that library entries take a compilation's performers from.
async fn performers(store: &PgStore) -> Vec<Option<String>> {
    let tracks = store.catalogue_release_tracks(COMPILATION).await.unwrap();
    let mut names: Vec<_> = tracks.into_iter().map(|track| track.artist_name).collect();
    let mirror = store.connect_mirror().await.unwrap();
    for id in [
        "10000000-0000-0000-0000-000000000006",
        "10000000-0000-0000-0000-000000000008",
    ] {
        let target = resolve_target_on(&mirror, TargetKind::Recording, id, None).await;
        names.push(target.unwrap().and_then(|target| target.artist_name));
    }
    let art = catalogue_art::mirror_releases(store, &[COMPILATION.to_owned()]).await;
    let [release] = art.as_slice() else {
        panic!("one compilation: {art:?}")
    };
    names.push(release.performers.clone());
    names
}

/// The one performer that every recording around the old limit of 200 credits is given.
async fn counted(store: &PgStore) -> String {
    let tracks = store.catalogue_release_tracks(COUNTED).await.unwrap();
    assert_eq!(tracks.len(), 12, "four credit counts in three row orders");
    let name = tracks[0].artist_name.clone().unwrap();
    for track in tracks {
        assert_eq!(track.artist_name.as_ref(), Some(&name), "{}", track.title);
    }
    name
}

/// Two release groups are needed, then the earlier year wins a tie, then the lower artist ID.
async fn assert_choice(store: &PgStore) {
    let tracks = store.catalogue_release_tracks(CHOSEN).await.unwrap();
    let chosen: Vec<_> = tracks
        .iter()
        .map(|track| (track.title.as_str(), track.artist_name.as_deref().unwrap()))
        .collect();
    assert_eq!(
        chosen,
        [
            ("Single groups", "Various Artists"),
            ("Earlier", "More"),
            ("Lower ID", "Fewer"),
        ]
    );
}

#[tokio::test]
async fn layouts_answer_alike_and_dropping_the_marker_rolls_back() {
    let owner = mirror("").await;
    let store = store();
    let rows = read_all(&store).await;
    let row_performers = performers(&store).await;
    let mut inferred = Vec::new();
    for recording in RECORDINGS {
        inferred.push(store.mirror_credit(recording).await.unwrap());
    }
    let performer = crate::catalogue_credit::Credit::single(
        Some("a0000000-0000-0000-0000-000000000001"),
        Some("Performer"),
    );
    assert_eq!(inferred[0], Some(performer.clone()));
    assert_eq!(inferred[1], None); // Two distinct artists.
    assert_eq!(inferred[4], Some(performer.clone())); // Also on a Various Artists release.
    assert_eq!(inferred[5], None); // Various Artists alone.
    assert_choice(&store).await;
    assert_eq!(counted(&store).await, "More");
    assert!(rows.iter().any(|(_, value)| value.contains("Red Bar")));

    for expected in ["First pressing", "Printed version", "Track (radio edit)"] {
        assert!(rows.iter().any(|(_, value)| value.contains(expected)));
    }

    // A reader still on the row layout now fails instead of agreeing by accident.
    owner
        .batch_execute(
            "CREATE TABLE mb_pruned.mb_cutover_active (singleton boolean PRIMARY KEY);
             GRANT USAGE ON SCHEMA mb_pruned TO compact_reader;
             GRANT SELECT ON ALL TABLES IN SCHEMA mb_pruned TO compact_reader;
             REVOKE SELECT ON mb_artist, mb_release, mb_recording, mb_track, mb_recording_isrc,
                 mb_recording_display_title FROM compact_reader",
        )
        .await
        .unwrap();
    for (recording, expected) in RECORDINGS.into_iter().zip(&inferred) {
        assert_eq!(&store.mirror_credit(recording).await.unwrap(), expected);
    }
    let packed = read_all(&store).await;
    let packed_performers = performers(&store).await;
    assert_choice(&store).await;
    assert_eq!(counted(&store).await, "More");
    // Past 200 matches the row search ranks only some of them, so compare with a ranking of them all.
    let mut packed_mirror = store.connect_mirror().await.unwrap();
    let hits = search_releases_on(&mut packed_mirror, "encore")
        .await
        .unwrap();
    let first_page: Vec<_> = hits
        .into_iter()
        .map(|hit| (hit.mbid, hit.artist_name))
        .collect();
    let ranked = owner
        .query(
            "SELECT r.mbid::text, a.name FROM mb_release r LEFT JOIN mb_artist a ON a.mbid = r.artist_mbid
             WHERE r.title ILIKE '%encore%' OR a.name ILIKE '%encore%'
             ORDER BY length(r.title), r.title, r.mbid LIMIT 20",
            &[],
        )
        .await
        .unwrap();
    let ranked: Vec<(String, Option<String>)> =
        ranked.iter().map(|row| (row.get(0), row.get(1))).collect();
    assert_eq!(ranked.len(), 20);
    assert_eq!(first_page, ranked);
    for (packed, rows) in packed.iter().zip(&rows) {
        assert_eq!(packed, rows);
    }
    assert_eq!(packed.len(), rows.len());

    // Replay writes a changed release here. One moved credit turns every answer, and undoing it turns them back.
    owner
        .batch_execute(
            "INSERT INTO mb_pruned.delta_release (mbid, artist_mbid, title, year, deleted)
             VALUES ('80000000-0000-0000-0000-000000000004',
                     'a0000000-0000-0000-0000-000000000001', 'Live 100%_Été', 2010, false);
             INSERT INTO mb_pruned.delta_release (mbid, artist_mbid, title, year, deleted)
             SELECT r.mbid, 'a1000000-0000-0000-0000-000000000004', r.title, r.year, false
             FROM mb_track t JOIN mb_recording rec ON rec.mbid = t.recording_mbid
             JOIN mb_release r ON r.mbid = t.release_mbid
             WHERE rec.mbid::text LIKE 'f0000000-%' AND r.mbid::text LIKE 'e%'
               AND right(r.mbid::text, 12)::integer = split_part(rec.title, ' ', 1)::integer",
        )
        .await
        .unwrap();
    assert_eq!(counted(&store).await, "Fewer");
    // The live release now agrees with the album and changes its own song's artist.
    for recording in [RECORDINGS[1], RECORDINGS[2]] {
        assert_eq!(
            store.mirror_credit(recording).await.unwrap(),
            Some(performer.clone())
        );
    }
    owner
        .batch_execute("DELETE FROM mb_pruned.delta_release")
        .await
        .unwrap();
    assert_eq!(counted(&store).await, "More");

    for i in [1, 2] {
        assert_eq!(
            store.mirror_credit(RECORDINGS[i]).await.unwrap(),
            inferred[i]
        );
    }

    // A compilation alone is insufficient, but a separate single still counts.
    owner
        .batch_execute(
            "INSERT INTO mb_release_group_info (release_group_mbid, secondary_types)
             VALUES ('90000000-0000-0000-0000-000000000001', 1)",
        )
        .await
        .unwrap();
    assert_eq!(store.mirror_credit(RECORDINGS[0]).await.unwrap(), None);
    assert_eq!(
        store.mirror_credit(RECORDINGS[4]).await.unwrap(),
        Some(performer)
    );
    owner
        .batch_execute(
            "DELETE FROM mb_release_group_info
             WHERE release_group_mbid = '90000000-0000-0000-0000-000000000001'",
        )
        .await
        .unwrap();

    // A real permission error must survive while the marker is present, even
    // when the ordinary statement would succeed.
    let list = store.connect_mirror().await.unwrap();
    let denied = list
        .query_mirror("SELECT 1", "SELECT 1 FROM mb_artist", &[])
        .await
        .unwrap_err();
    assert_eq!(
        denied.code(),
        Some(&tokio_postgres::error::SqlState::INSUFFICIENT_PRIVILEGE)
    );
    assert!(list.compact_mirror());

    // Hold separate packed readers for multi-row, optional, and transactional reads.
    let reader = store.connect_mirror().await.unwrap();
    let mut search = store.connect_mirror().await.unwrap();
    assert!(reader.compact_mirror() && search.compact_mirror());
    let release = release_on(&reader, RELEASES[0]).await.unwrap().unwrap();
    let hits = search_releases_on(&mut search, "album").await.unwrap();
    let mut tracks = store.connect_mirror().await.unwrap();
    let mut detail = store.connect_mirror().await.unwrap();
    assert!(tracks.compact_mirror() && detail.compact_mirror());
    owner
        .batch_execute(
            "REFRESH MATERIALIZED VIEW mb_search_album;
             REFRESH MATERIALIZED VIEW mb_search_track;
             INSERT INTO mb_pruned.delta_recording_display_title VALUES
                 ('10000000-0000-0000-0000-000000000001', 'Packed only', false)",
        )
        .await
        .unwrap();
    let target = resolve_target_on(&tracks, TargetKind::Recording, RECORDINGS[0], None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(target.title, "Packed only");
    let library = store.catalogue_library(MEMBER).await.unwrap();
    assert!(format!("{library:?}").contains("Packed only"));

    owner
        .batch_execute(
            "GRANT SELECT ON ALL TABLES IN SCHEMA public TO compact_reader;
             REVOKE ALL ON SCHEMA mb_pruned FROM compact_reader;
             DELETE FROM mb_pruned.delta_recording_display_title
                 WHERE recording_mbid = '10000000-0000-0000-0000-000000000001';
             DROP TABLE mb_pruned.mb_cutover_active",
        )
        .await
        .unwrap();
    // Each stale client must abandon its failed snapshot before probing the
    // marker. A probe inside the transaction would fail with 25P02.
    let query = crate::catalogue_search::parse_search_query("q=Red&type=track").unwrap();
    let found = tracks
        .mirror_snapshot(async |tx| crate::catalogue_search::search_mirror(tx, &query, None).await)
        .await
        .unwrap();
    assert!(found.tracks.iter().any(|hit| hit.title == "Red Bar"));
    assert!(!tracks.compact_mirror());
    let page = detail
        .mirror_snapshot(async |tx| {
            tx.set_local_no_compiling().await.map_err(|_| StoreError)?;
            crate::catalogue_detail::read(
                tx,
                crate::catalogue_detail::Kind::ReleaseGroup,
                RELEASES[0],
                None,
            )
            .await
            .map_err(|_| StoreError)
        })
        .await
        .unwrap();
    assert!(page.is_some());
    assert!(!detail.compact_mirror());

    let rows_after = list
        .query_mirror("SELECT 1", "SELECT 1 FROM mb_pruned.mb_cutover_active", &[])
        .await
        .unwrap();
    assert_eq!(rows_after.len(), 1);
    assert!(!list.compact_mirror());
    assert_eq!(
        release_on(&reader, RELEASES[0]).await.unwrap(),
        Some(release)
    );
    assert_eq!(
        search_releases_on(&mut search, "album").await.unwrap(),
        hits
    );
    assert!(!reader.compact_mirror() && !search.compact_mirror());
    assert_eq!(read_all(&store).await, rows);
    assert_eq!(performers(&store).await, row_performers);
    assert_eq!(counted(&store).await, "More");

    assert_eq!(packed_performers, row_performers);
    let named = |names: [Option<&str>; 5]| names.map(|name| name.map(str::to_owned)).to_vec();
    let (performer, various) = (Some("Performer"), Some("Various Artists"));
    let listed = r#"[["10000000-0000-0000-0000-000000000006", "a0000000-0000-0000-0000-000000000001", "Performer"]]"#;
    assert_eq!(
        row_performers,
        named([performer, various, performer, performer, Some(listed)])
    );
}
