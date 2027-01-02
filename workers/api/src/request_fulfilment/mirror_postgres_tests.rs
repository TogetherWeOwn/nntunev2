use nntune_music_source::{
    FetchJob, FetchKind, FileId, Isrc, JobFile, JobId, JobState, MatchBasis, MatchOutcome,
    ReviewReason, SourceId,
};
use tokio_postgres::Client;

use super::fixtures::track;
use super::memory::{FakeIngest, MemorySource, MemoryStore};
use super::placement::{Claim, Code};
use super::{
    run_tick, FulfilmentDeps, FulfilmentSettings, FulfilmentStore, Mirror, PgMirror, State, Target,
    TargetHints, TargetKind, POLL_SECS,
};

const ARTIST: &str = "a1a1a1a1-0000-4000-8000-000000000001";
const RELEASE: &str = "a1a1a1a1-0000-4000-8000-000000000002";
const REC: &str = "a1a1a1a1-0000-4000-8000-000000000003";
const OTHER: &str = "a1a1a1a1-0000-4000-8000-000000000004";
const ISRC: &str = "USAAA8700001";

async fn mirror() -> PgMirror<tokio_postgres::Client> {
    let client = super::postgres_tests::connect().await;
    client
        .batch_execute(&format!(
            "INSERT INTO mb_artist (mbid, name) VALUES ('{ARTIST}', 'Fixture N'' Roses');
             INSERT INTO mb_release (mbid, artist_mbid, title) VALUES \
               ('{RELEASE}', '{ARTIST}', 'Fixture Album');
             INSERT INTO mb_recording (mbid, release_mbid, title, duration_ms) VALUES \
               ('{REC}', '{RELEASE}', 'Sweet  Fixture o\u{2019} Mine', 356000), \
               ('{OTHER}', '{RELEASE}', 'Another Fixture', 100000);
             INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no) VALUES \
               ('{RELEASE}', '{REC}', 1, 1), ('{RELEASE}', '{OTHER}', 1, 2);
             INSERT INTO mb_recording_isrc (recording_mbid, isrc) VALUES ('{REC}', '{ISRC}'), ('{OTHER}', 'USAAA8700002');"
        ))
        .await
        .unwrap();
    PgMirror::new(client)
}

fn target(kind: TargetKind, mbid: &str) -> Target {
    Target {
        kind,
        mbid: mbid.into(),
    }
}

#[tokio::test]
async fn mirror_hints_and_evidence_confirm_the_requested_recording() {
    let mirror = mirror().await;
    let hints = |kind, mbid| {
        let target = target(kind, mbid);
        let mirror = &mirror;
        async move { mirror.target_hints(&target).await.unwrap() }
    };
    let upper = REC.to_ascii_uppercase();
    let rec = hints(TargetKind::Recording, &upper).await;
    assert_eq!(
        rec,
        Some(TargetHints {
            isrcs: vec![ISRC.into()],
            barcodes: vec![],
            artist: Some("Fixture N' Roses".into()),
            title: "Sweet  Fixture o\u{2019} Mine".into(),
        })
    );
    let rel = hints(TargetKind::Release, RELEASE).await.unwrap();
    assert_eq!((rel.title.as_str(), rel.isrcs.len()), ("Fixture Album", 2));
    assert_eq!(hints(TargetKind::Release, REC).await, None);
    assert_eq!(hints(TargetKind::Recording, "not-an-mbid").await, None);

    let recording = |basis| MatchOutcome::RecordingMatch {
        recording_mbid: REC.into(),
        basis,
    };
    let mut by_isrc = track("s-1", 1);
    (by_isrc.isrc, by_isrc.duration_ms) = (Some(Isrc::parse(ISRC).unwrap()), Some(358_000));
    assert_eq!(
        mirror.match_track(&by_isrc).await.unwrap(),
        recording(MatchBasis::Isrc)
    );

    let mut by_text = track("s-2", 1);
    by_text.isrc = None;
    by_text.artist = "fixture n\u{2019} roses".into();
    by_text.title = "Sweet Fixture O' Mine".into();
    by_text.duration_ms = Some(356_500);
    let text = mirror.match_track(&by_text).await.unwrap();
    assert_eq!(text, recording(MatchBasis::ArtistTitleLength));

    let mut unknown = track("s-3", 1);
    unknown.isrc = Some(Isrc::parse("USAAA8799999").unwrap());
    unknown.artist = "50%_\\".into();
    let none = MatchOutcome::NeedsReview {
        reasons: vec![ReviewReason::NoCandidate],
    };
    assert_eq!(mirror.match_track(&unknown).await.unwrap(), none);
    let rec = target(TargetKind::Recording, REC);
    assert!(mirror.target_carries(&rec, &by_isrc).await.unwrap());
    let other = target(TargetKind::Recording, OTHER);
    assert!(!mirror.target_carries(&other, &by_isrc).await.unwrap());
    by_isrc.duration_ms = Some(370_000);
    assert!(!mirror.target_carries(&rec, &by_isrc).await.unwrap());
    by_isrc.duration_ms = Some(358_000);
    by_isrc.album = Some("Fixture Album".into());
    let release = target(TargetKind::Release, RELEASE);
    assert!(matches!(mirror.album_at(&release, &by_isrc).await.unwrap(),
        Some(MatchOutcome::Match { release_mbid, recording_mbid, .. })
            if release_mbid == RELEASE && recording_mbid == REC
    ));
    use super::worker_tests::file;
    let matches = async |files: &[JobFile]| mirror.album_files_match(RELEASE, files).await.unwrap();
    let (mut first, mut second) = (file("f1", 1), file("f2", 2));
    first.isrc = Some(Isrc::parse(ISRC).unwrap());
    assert_eq!(matches(&[first.clone()]).await, None);
    // Codes that settle only some tracks leave the positions to nominate the
    // files; each file's samples still decide its position.
    let by_position = matches(&[first.clone(), second.clone()]).await;
    assert_eq!(
        by_position.map(|a| (a.positions, a.same_edition)),
        Some((vec![(1, 1), (1, 2)], true))
    );
    second.isrc = Some(Isrc::parse("USAAA8700002").unwrap());
    let album = matches(&[first.clone(), second.clone()]).await.unwrap();
    assert_eq!(
        (
            album.release_mbid.as_str(),
            album.positions,
            album.same_edition
        ),
        (RELEASE, vec![(1, 1), (1, 2)], true)
    );
    let mut extra = file("f3", 3);
    extra.isrc = Some(Isrc::parse("USAAA8700003").unwrap());
    let album = matches(&[first.clone(), second.clone(), extra])
        .await
        .unwrap();
    assert_eq!(
        album.positions,
        vec![(1, 1), (1, 2)],
        "extra files are not tracks"
    );
    let duplicate = JobFile {
        file_id: FileId::parse("duplicate").unwrap(),
        ..second.clone()
    };
    assert_eq!(
        matches(&[first.clone(), second.clone(), duplicate]).await,
        None,
        "a repeated file leaves the edition unresolved"
    );
    second.track_number = first.track_number;
    assert_eq!(matches(&[first, second]).await, None);
}

#[tokio::test]
async fn an_album_matches_a_sibling_edition_of_the_release_group() {
    const GROUP: &str = "f6f6f6f6-0000-4000-8000-000000000001";
    const PHYSICAL: &str = "f6f6f6f6-0000-4000-8000-000000000002";
    const DIGITAL: &str = "f6f6f6f6-0000-4000-8000-000000000003";
    const SONG: &str = "f6f6f6f6-0000-4000-8000-000000000004";
    const ARTIST: &str = "f6f6f6f6-0000-4000-8000-000000000006";
    const NO_ISRC: &str = "f6f6f6f6-0000-4000-8000-000000000005";
    const DIGITAL_ISRC: &str = "USCCC8700001";
    let client = super::postgres_tests::connect().await;
    client
        .batch_execute(&format!(
        "INSERT INTO mb_artist (mbid, name) VALUES ('{ARTIST}', 'Fixture Two');
             INSERT INTO mb_release_group (mbid, name) VALUES ('{GROUP}', 'Short n\u{2019} Sweet');
             INSERT INTO mb_release (mbid, artist_mbid, title, release_group_mbid) VALUES \
               ('{PHYSICAL}', '{ARTIST}', 'Short n\u{2019} Sweet', '{GROUP}'), \
               ('{DIGITAL}', '{ARTIST}', 'Short n\u{2019} Sweet', '{GROUP}');
             INSERT INTO mb_recording (mbid, release_mbid, title, duration_ms) VALUES \
               ('{SONG}', '{DIGITAL}', 'Song', 200000), ('{NO_ISRC}', '{PHYSICAL}', 'Song', 200000);
             INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no) VALUES \
               ('{PHYSICAL}', '{NO_ISRC}', 1, 1), ('{DIGITAL}', '{SONG}', 1, 1);
             INSERT INTO mb_recording_isrc (recording_mbid, isrc) VALUES ('{SONG}', '{DIGITAL_ISRC}');"
    ))
        .await
        .unwrap();
    let mirror = PgMirror::new(client);
    let mut source = track("s-9", 1);
    (source.isrc, source.disc_number, source.track_number) =
        (Some(Isrc::parse(DIGITAL_ISRC).unwrap()), Some(1), Some(1));
    source.album = Some("Short n' Sweet".into());
    let release = target(TargetKind::Release, PHYSICAL);
    assert!(matches!(mirror.album_at(&release, &source).await.unwrap(),
        Some(MatchOutcome::Match { release_mbid, .. }) if release_mbid == PHYSICAL));

    use super::worker_tests::file;
    let mut only = file("f1", 1);
    only.isrc = Some(Isrc::parse(DIGITAL_ISRC).unwrap());
    let album = mirror
        .album_files_match(PHYSICAL, &[only])
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (
            album.release_mbid.as_str(),
            album.positions,
            album.same_edition
        ),
        (DIGITAL, vec![(1, 1)], false),
        "other recordings make another edition"
    );
}

const TWIN: [&str; 5] = [
    "b2b2b2b2-0000-4000-8000-000000000001",
    "b2b2b2b2-0000-4000-8000-000000000002",
    "b2b2b2b2-0000-4000-8000-000000000003",
    "b2b2b2b2-0000-4000-8000-000000000004",
    "b2b2b2b2-0000-4000-8000-000000000005",
];
const VARIOUS: &str = "89ad4ac3-39f7-470e-963a-56509c546377";
const SHARED_ISRC: &str = "USBBB8700001";

async fn various(client: &tokio_postgres::Client) {
    let sql = format!(
        "INSERT INTO mb_artist (mbid, name) VALUES ('{VARIOUS}', 'Various Artists') \
         ON CONFLICT DO NOTHING"
    );
    for _ in 0..10 {
        match client.batch_execute(&sql).await {
            Err(e)
                if e.code()
                    == Some(&tokio_postgres::error::SqlState::T_R_SERIALIZATION_FAILURE) => {}
            done => return done.unwrap(),
        }
    }
    panic!("the Various Artists row stayed contended");
}

#[tokio::test]
async fn mirror_evidence_keeps_ambiguity_visible() {
    let client = super::postgres_tests::connect().await;
    various(&client).await;
    let [artist, release, one, two, comp] = TWIN;
    let earlier: Vec<_> = (1..=20)
        .map(|n| format!("('{two}', 'AAAAA00000{n:02}')"))
        .collect();
    client
        .batch_execute(&format!(
            "INSERT INTO mb_artist (mbid, name) VALUES ('{artist}', 'Twin Fixture');
             INSERT INTO mb_release (mbid, artist_mbid, title) VALUES \
               ('{release}', '{artist}', 'Twin Album'), ('{comp}', '{VARIOUS}', 'Comp');
             INSERT INTO mb_recording (mbid, release_mbid, title, duration_ms) VALUES \
               ('{one}', '{release}', 'Same Song', 200000), \
               ('{two}', '{release}', E'\\tSame Song', 200500);
             INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no) VALUES \
               ('{release}', '{one}', 1, 1), ('{release}', '{two}', 1, 2), ('{comp}', '{one}', 1, 1);
             INSERT INTO mb_recording_isrc (recording_mbid, isrc) VALUES \
               ('{one}', '{SHARED_ISRC}'), ('{two}', '{SHARED_ISRC}'), {};",
            earlier.join(", ")
        ))
        .await
        .unwrap();
    let mirror = PgMirror::new(client);
    let review = |r| MatchOutcome::NeedsReview { reasons: vec![r] };

    let mut text = track("s-4", 1);
    (text.isrc, text.artist, text.title) = (None, "Twin Fixture".into(), "Same Song".into());
    text.duration_ms = Some(200_000);
    let got = mirror.match_track(&text).await.unwrap();
    assert_eq!(
        got,
        review(ReviewReason::ArtistTitleAmbiguous),
        "the tab title is kept"
    );

    let mut by_isrc = track("s-5", 1);
    (by_isrc.isrc, by_isrc.artist) = (Some(Isrc::parse(SHARED_ISRC).unwrap()), "Nobody".into());
    by_isrc.duration_ms = Some(200_000);
    let got = mirror.match_track(&by_isrc).await.unwrap();
    assert_eq!(
        got,
        review(ReviewReason::IsrcAmbiguous),
        "the 21st ISRC still counts"
    );

    text.artist = "Various Artists".into();
    let got = mirror.match_track(&text).await.unwrap();
    assert_eq!(
        got,
        review(ReviewReason::NoCandidate),
        "a compilation credit is no evidence"
    );
}

const C: &str = "c3c3c3c3-0000-4000-8000-0000000000";

#[tokio::test]
async fn mirror_text_evidence_never_confirms_past_what_it_saw() {
    let client = super::postgres_tests::connect().await;
    various(&client).await;
    client
        .batch_execute(&format!(
            "INSERT INTO mb_artist (mbid, name) VALUES ('{C}01', 'Credit Fixture'), \
               ('{C}02', 'Other Performer'), ('{C}03', 'Fixture N'' Credit'), \
               ('{C}04', 'Prolific Fixture'), ('{C}05', 'Fixture North-Star'), \
               ('{C}06', 'Fixture NorthXStar'), ('{C}07', '\u{a0}Credit Fixture');
             INSERT INTO mb_release (mbid, artist_mbid, title) VALUES \
               ('{C}10', '{C}01', 'Album'), ('{C}11', '{VARIOUS}', 'Comp'), \
               ('{C}12', '{C}02', 'Theirs'), ('{C}13', '{C}03', 'Lone'), \
               ('00000000-0000-4000-8000-0000000000e1', '{C}04', 'First'), \
               ('{C}14', '{C}05', 'North'), ('{C}15', '{C}06', 'NorthX'), ('{C}16', '{C}07', 'Spaced');
             INSERT INTO mb_release (mbid, artist_mbid, title) \
               SELECT md5('prolific' || i)::uuid, '{C}04', 'More' FROM generate_series(1, 1000) i;
             INSERT INTO mb_recording (mbid, release_mbid, title, duration_ms) VALUES \
               ('{C}20', '{C}11', 'Credit Song', 200000), ('{C}21', '{C}10', 'Credit Song', 200400), \
               ('{C}22', '{C}10', 'Rock ''n'' Roll', 180000), \
               ('{C}23', '{C}10', 'Rock \u{2bc}n\u{2bc} Roll', 180300), \
               ('{C}24', '{C}12', 'Borrowed Song', 150000), ('{C}25', '{C}13', 'Lone Song', 150000), \
               ('{C}26', '00000000-0000-4000-8000-0000000000e1', 'Only Song', 120000), \
               ('{C}27', '{C}15', 'Star Song', 160000), ('{C}28', '{C}10', 'Spaced Song', 210000), \
               ('{C}29', '{C}16', 'Spaced Song', 210300), ('{C}30', '{C}11', 'Guest Song', 170000);
             INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no) VALUES \
               ('{C}10', '{C}20', 1, 1), ('{C}11', '{C}20', 1, 1), ('{C}10', '{C}21', 1, 2), \
               ('{C}10', '{C}22', 1, 3), ('{C}10', '{C}23', 1, 4), ('{C}10', '{C}24', 1, 5), \
               ('{C}12', '{C}24', 1, 1), ('{C}13', '{C}25', 1, 1), \
               ('00000000-0000-4000-8000-0000000000e1', '{C}26', 1, 1), \
               ('{C}14', '{C}27', 1, 1), ('{C}15', '{C}27', 1, 1), ('{C}10', '{C}28', 1, 6), \
               ('{C}16', '{C}29', 1, 1), ('{C}10', '{C}30', 1, 7), ('{C}11', '{C}30', 1, 2);"
        ))
        .await
        .unwrap();
    let mirror = PgMirror::new(client);
    let outcome = |artist: &str, title: &str, ms: u32| {
        let mut t = track("s-6", 1);
        (t.isrc, t.artist, t.title) = (None, artist.into(), title.into());
        t.duration_ms = Some(ms);
        let mirror = &mirror;
        async move { mirror.match_track(&t).await.unwrap() }
    };
    let ambiguous = MatchOutcome::NeedsReview {
        reasons: vec![ReviewReason::ArtistTitleAmbiguous],
    };
    for (artist, title, ms, why) in [
        (
            "Credit Fixture",
            "Credit Song",
            200_000,
            "the compilation-homed take is seen",
        ),
        (
            "Credit Fixture",
            "Rock 'n' Roll",
            180_000,
            "the U+02BC twin is seen",
        ),
        (
            "Credit Fixture",
            "Borrowed Song",
            150_000,
            "another artist's recording",
        ),
        (
            "Prolific Fixture",
            "Only Song",
            120_000,
            "past the release bound",
        ),
        (
            "Fixture North-Star",
            "Star Song",
            160_000,
            "homed on a wildcard-only artist",
        ),
        (
            "Credit Fixture",
            "Spaced Song",
            210_000,
            "the no-break-space credit is seen",
        ),
        (
            "Credit Fixture",
            "Guest Song",
            170_000,
            "a lone compilation-homed guest",
        ),
    ] {
        assert_eq!(outcome(artist, title, ms).await, ambiguous, "{why}");
    }
    let lone = MatchOutcome::RecordingMatch {
        recording_mbid: format!("{C}25"),
        basis: MatchBasis::ArtistTitleLength,
    };
    assert_eq!(
        outcome("Fixture N\u{2bc} Credit", "Lone Song", 150_000).await,
        lone
    );
}

#[tokio::test]
async fn an_edition_label_in_the_source_album_title_does_not_block_the_match() {
    const ARTIST: &str = "e7e7e7e7-0000-4000-8000-000000000001";
    const GROUP: &str = "e7e7e7e7-0000-4000-8000-000000000002";
    const RELEASE: &str = "e7e7e7e7-0000-4000-8000-000000000003";
    const SONG: &str = "e7e7e7e7-0000-4000-8000-000000000004";
    const ISRC: &str = "USDDD8700001";
    let client = super::postgres_tests::connect().await;
    client
        .batch_execute(&format!(
            "INSERT INTO mb_artist (mbid, name) VALUES ('{ARTIST}', 'Fixture Pop');
             INSERT INTO mb_release_group (mbid, name) VALUES ('{GROUP}', 'Eternal Fixture');
             INSERT INTO mb_release (mbid, artist_mbid, title, release_group_mbid) VALUES \
               ('{RELEASE}', '{ARTIST}', 'Eternal Fixture: LUV vs. the World 2', '{GROUP}');
             INSERT INTO mb_recording (mbid, release_mbid, title, duration_ms) VALUES \
               ('{SONG}', '{RELEASE}', 'Song', 224955);
             INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no) VALUES \
               ('{RELEASE}', '{SONG}', 1, 1);
             INSERT INTO mb_recording_isrc (recording_mbid, isrc) VALUES ('{SONG}', '{ISRC}');"
        ))
        .await
        .unwrap();
    let mirror = PgMirror::new(client);
    let release = target(TargetKind::Release, RELEASE);
    let at = |album: &str, ms: u32| {
        let mut source = track("s-10", 1);
        source.isrc = Some(Isrc::parse(ISRC).unwrap());
        (source.album, source.duration_ms) = (Some(album.into()), Some(ms));
        let (mirror, release) = (&mirror, &release);
        async move { mirror.album_at(release, &source).await.unwrap() }
    };
    let edition = "Eternal Fixture (Deluxe) - LUV vs. The World 2";
    assert!(matches!(at(edition, 224_000).await,
        Some(MatchOutcome::Match { release_mbid, .. }) if release_mbid == RELEASE));
    assert!(at(edition, 240_000).await.is_none());
    assert!(at("Eternal Fixture (Deluxe)", 224_000).await.is_none());
    assert!(at("Another Album", 224_000).await.is_none());
}

#[tokio::test]
async fn a_release_without_isrcs_offers_its_tracklist_and_confirms_files_by_position() {
    const ARTIST: &str = "d8d8d8d8-0000-4000-8000-000000000001";
    const BARE: &str = "d8d8d8d8-0000-4000-8000-000000000002";
    const FIRST: &str = "d8d8d8d8-0000-4000-8000-000000000003";
    const SECOND: &str = "d8d8d8d8-0000-4000-8000-000000000004";
    const MIXED: &str = "d8d8d8d8-0000-4000-8000-000000000005";
    const CODED: &str = "d8d8d8d8-0000-4000-8000-000000000006";
    let client = super::postgres_tests::connect().await;
    client
        .batch_execute(&format!(
            "INSERT INTO mb_artist (mbid, name) VALUES ('{ARTIST}', 'Fixture Antwoord');
             INSERT INTO mb_release (mbid, artist_mbid, title) VALUES \
               ('{BARE}', '{ARTIST}', 'Fixture Bare'), ('{MIXED}', '{ARTIST}', 'Fixture Mixed');
             INSERT INTO mb_recording (mbid, release_mbid, title, duration_ms) VALUES \
               ('{FIRST}', '{BARE}', 'STIEK UIT', 204000), ('{SECOND}', '{BARE}', 'UGLY BOY', 190000), \
               ('{CODED}', '{MIXED}', 'Coded', 100000);
             INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no) VALUES \
               ('{BARE}', '{FIRST}', 1, 1), ('{BARE}', '{SECOND}', 1, 2), ('{MIXED}', '{CODED}', 1, 1), \
               ('{MIXED}', '{FIRST}', 1, 2);
             INSERT INTO mb_recording_isrc (recording_mbid, isrc) VALUES ('{CODED}', 'USEEE8700001');"
        ))
        .await
        .unwrap();
    let mirror = PgMirror::new(client);
    let list = |kind, mbid| {
        let (mirror, target) = (&mirror, target(kind, mbid));
        async move { mirror.tracklist_without_isrcs(&target).await.unwrap() }
    };
    let by_release = list(TargetKind::Release, BARE).await.unwrap();
    assert_eq!(
        (by_release.release_mbid.as_str(), by_release.artist.as_str()),
        (BARE, "Fixture Antwoord")
    );
    let titles: Vec<_> = by_release
        .tracks
        .iter()
        .map(|t| (t.track_no, t.title.as_str(), t.length_ms))
        .collect();
    assert_eq!(
        titles,
        [
            (1, "STIEK UIT", Some(204_000)),
            (2, "UGLY BOY", Some(190_000))
        ]
    );
    assert_eq!(list(TargetKind::Recording, SECOND).await, Some(by_release));
    assert_eq!(list(TargetKind::Release, MIXED).await, None);
    assert_eq!(list(TargetKind::Release, FIRST).await, None);

    use super::worker_tests::file;
    let at = |no: u32| {
        let mut f = file(&format!("f{no}"), no);
        (f.disc_number, f.track_number, f.isrc) = (Some(1), Some(no), None);
        f
    };
    let whole = mirror
        .album_files_match(BARE, &[at(2), at(1)])
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (whole.release_mbid.as_str(), whole.positions),
        (BARE, vec![(1, 1), (1, 2)])
    );
    assert!(mirror
        .album_files_match(BARE, &[at(1)])
        .await
        .unwrap()
        .is_none());
    assert!(mirror
        .album_files_match(BARE, &[at(1), at(2), at(3)])
        .await
        .unwrap()
        .is_none());
    assert!(mirror
        .album_files_match(BARE, &[at(1), at(1)])
        .await
        .unwrap()
        .is_none());
    // One coded recording no longer hides the rest of the release.
    let mixed = mirror.tracklist(&target(TargetKind::Release, MIXED)).await;
    let mixed: Vec<_> = (mixed.unwrap().unwrap().tracks.iter())
        .map(|t| (t.track_no, t.title.clone()))
        .collect();
    assert_eq!(mixed, [(1, "Coded".into()), (2, "STIEK UIT".into())]);
    let nominated = mirror.album_files_match(MIXED, &[at(1), at(2)]).await;
    assert_eq!(nominated.unwrap().unwrap().positions, [(1, 1), (1, 2)]);
}

fn at_barcode(
    upc: &str,
    disc: u32,
    no: u32,
    ms: u32,
    isrc: Option<&str>,
) -> nntune_music_source::SourceTrack {
    let mut source = track("s-bc", no);
    source.upc = Some(nntune_music_source::Upc::parse(upc).unwrap());
    source.isrc = isrc.map(|i| Isrc::parse(i).unwrap());
    (source.disc_number, source.track_number) = (Some(disc), Some(no));
    source.duration_ms = Some(ms);
    source
}

#[tokio::test]
async fn a_barcode_confirms_the_album_the_source_carries() {
    const ARTIST: &str = "ba0b0b0b-0000-4000-8000-000000000001";
    const ZAMA: &str = "ba0b0b0b-0000-4000-8000-000000000010";
    const STIEK: &str = "ba0b0b0b-0000-4000-8000-000000000011";
    const UGLY: &str = "ba0b0b0b-0000-4000-8000-000000000012";
    const ZERO: &str = "ba0b0b0b-0000-4000-8000-000000000050";
    const ZERO_REC: &str = "ba0b0b0b-0000-4000-8000-000000000051";
    const ATAKE: &str = "ba0b0b0b-0000-4000-8000-000000000020";
    const MYRON: &str = "ba0b0b0b-0000-4000-8000-000000000021";
    const GROUP: &str = "ba0b0b0b-0000-4000-8000-000000000030";
    const NEXT: [&str; 3] = [
        "ba0b0b0b-0000-4000-8000-000000000031",
        "ba0b0b0b-0000-4000-8000-000000000032",
        "ba0b0b0b-0000-4000-8000-000000000033",
    ];
    const IMAGINE: &str = "ba0b0b0b-0000-4000-8000-000000000041";
    const REMASTER: &str = "ba0b0b0b-0000-4000-8000-000000000034";
    // A code a 2019 pressing and a 2021 reissue both carry.
    const PRESSING: &str = "ba0b0b0b-0000-4000-8000-000000000035";
    const REISSUE: &str = "ba0b0b0b-0000-4000-8000-000000000036";
    // One year's two pressings of the same two recordings: one disc, then two.
    const SPLIT: &str = "ba0b0b0b-0000-4000-8000-000000000060";
    const ONE_DISC: &str = "ba0b0b0b-0000-4000-8000-000000000061";
    const TWO_DISCS: &str = "ba0b0b0b-0000-4000-8000-000000000062";
    const SIDES: [&str; 2] = [
        "ba0b0b0b-0000-4000-8000-000000000063",
        "ba0b0b0b-0000-4000-8000-000000000064",
    ];
    // The mirror vouches for its barcodes as a replay that fills them would leave it. No migration adds the column yet.
    let vouch = "ALTER TABLE mb_cc0_refresh_state ADD COLUMN IF NOT EXISTS filled_sequence BIGINT;
         INSERT INTO mb_cc0_refresh_state (singleton, sequence, schema_sequence, published_at, \
           snapshot_sha256, filled_sequence) VALUES (true, 2, 31, now(), repeat('0', 64), 2)
         ON CONFLICT (singleton) DO UPDATE SET sequence = 2, filled_sequence = 2;";
    let state = super::postgres_tests::connect().await;
    state.batch_execute(vouch).await.unwrap();
    let client = super::postgres_tests::connect().await;
    client
        .batch_execute(&format!(
            "INSERT INTO mb_artist (mbid, name) VALUES ('{ARTIST}', 'Fixture Barcode');
             INSERT INTO mb_release_group (mbid, name) VALUES ('{GROUP}', 'thank u, next');
             INSERT INTO mb_release_group (mbid, name) VALUES ('{SPLIT}', 'Split');
             INSERT INTO mb_release (mbid, artist_mbid, title, release_group_mbid, year) VALUES \
               ('{ONE_DISC}', '{ARTIST}', 'Split', '{SPLIT}', 2021), \
               ('{TWO_DISCS}', '{ARTIST}', 'Split', '{SPLIT}', 2021);
             INSERT INTO mb_release_barcode (release_mbid, barcode) VALUES \
               ('{ONE_DISC}', '00602577500012'), ('{TWO_DISCS}', '00602577500029');
             INSERT INTO mb_release (mbid, artist_mbid, title, release_group_mbid, year) VALUES \
               ('{ZAMA}', '{ARTIST}', 'ZAMA ZAMA', NULL, NULL), \
               ('{ZERO}', '{ARTIST}', 'No ISRCs', NULL, NULL), \
               ('{ATAKE}', '{ARTIST}', 'Eternal Atake: LUV vs. the World 2', NULL, 2020), \
               ('{n0}', '{ARTIST}', 'thank u, next', '{GROUP}', 2019), \
               ('{n1}', '{ARTIST}', 'thank u, next', '{GROUP}', 2019), \
               ('{n2}', '{ARTIST}', 'thank u, next', '{GROUP}', 2019), \
               ('{REMASTER}', '{ARTIST}', 'thank u, next', '{GROUP}', 2020), \
               ('{PRESSING}', '{ARTIST}', 'thank u, next', '{GROUP}', 2019), \
               ('{REISSUE}', '{ARTIST}', 'thank u, next', '{GROUP}', 2021);
             INSERT INTO mb_release_barcode (release_mbid, barcode) VALUES \
               ('{ZAMA}', '00193436474290'), ('{ATAKE}', '00075679820310'), ('{ZERO}', '00111111111118'), \
               ('{n0}', '00602577497452'), ('{n1}', '00602577464997'), ('{n2}', '00602577497421'), \
               ('{REMASTER}', '00602577400000'), ('{PRESSING}', '00602577433333'), \
               ('{REISSUE}', '00602577433333');
             INSERT INTO mb_recording (mbid, release_mbid, title, duration_ms) VALUES \
               ('{STIEK}', '{ZAMA}', 'STIEK UIT', 204000), ('{UGLY}', '{ZAMA}', 'UGLY BOY', 190000), \
               ('{MYRON}', '{ATAKE}', 'Myron', 224955), ('{ZERO_REC}', '{ZERO}', 'Zero', 100000), \
               ('{IMAGINE}', '{n0}', 'imagine', 212000), \
               ('{a}', '{ONE_DISC}', 'Side A', 200000), ('{b}', '{ONE_DISC}', 'Side B', 200000);
             INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no) VALUES \
               ('{ZAMA}', '{STIEK}', 1, 1), ('{ZAMA}', '{UGLY}', 1, 2), ('{ATAKE}', '{MYRON}', 1, 1), ('{ZERO}', '{ZERO_REC}', 1, 1), \
               ('{n0}', '{IMAGINE}', 1, 1), ('{n1}', '{IMAGINE}', 1, 1), ('{n2}', '{IMAGINE}', 1, 1), \
               ('{REMASTER}', '{IMAGINE}', 1, 1), ('{PRESSING}', '{IMAGINE}', 1, 1), \
               ('{REISSUE}', '{IMAGINE}', 1, 1), \
               ('{ONE_DISC}', '{a}', 1, 1), ('{ONE_DISC}', '{b}', 1, 2), \
               ('{TWO_DISCS}', '{a}', 1, 1), ('{TWO_DISCS}', '{b}', 2, 1);
             INSERT INTO mb_recording_isrc (recording_mbid, isrc) VALUES \
               ('{UGLY}', 'USXXX2000002'), ('{MYRON}', 'USAT22001372'), ('{IMAGINE}', 'USUM71822237'), \
               ('{a}', 'USXXX2100001'), ('{b}', 'USXXX2100002');",
            n0 = NEXT[0], n1 = NEXT[1], n2 = NEXT[2], a = SIDES[0], b = SIDES[1],
        ))
        .await
        .unwrap();
    let mirror = PgMirror::new(client);
    let verdict = |kind, mbid: &'static str, source: nntune_music_source::SourceTrack| {
        let (mirror, target) = (&mirror, target(kind, mbid));
        async move {
            match mirror.barcode_at(&target, &source).await.unwrap() {
                Some(MatchOutcome::Match {
                    release_mbid,
                    recording_mbid,
                    ..
                }) => Some((release_mbid, recording_mbid)),
                other => {
                    assert!(other.is_none(), "{other:?}");
                    None
                }
            }
        }
    };
    let (r, s) = (TargetKind::Release, TargetKind::Recording);

    let zero = |isrc| at_barcode("0111111111118", 1, 1, 100_000, isrc);
    assert_eq!(verdict(r, ZERO, zero(None)).await, None);
    assert_eq!(verdict(s, ZERO_REC, zero(None)).await, None);
    let zama = |disc, no, ms, isrc| at_barcode("0193436474290", disc, no, ms, isrc);
    assert_eq!(
        verdict(r, ZAMA, zama(1, 1, 204_000, None)).await,
        Some((ZAMA.into(), STIEK.into()))
    );
    assert_eq!(
        verdict(r, ZAMA, zama(1, 2, 190_900, Some("USXXX2000002"))).await,
        Some((ZAMA.into(), UGLY.into()))
    );
    assert_eq!(
        verdict(s, UGLY, zama(1, 2, 190_900, None)).await,
        Some((ZAMA.into(), UGLY.into()))
    );
    assert_eq!(verdict(s, STIEK, zama(1, 2, 190_000, None)).await, None);
    assert_eq!(verdict(r, ZAMA, zama(1, 1, 207_000, None)).await, None);
    assert_eq!(verdict(r, ZAMA, zama(1, 3, 204_000, None)).await, None);
    assert_eq!(verdict(r, ZAMA, zama(2, 1, 204_000, None)).await, None);
    assert_eq!(
        verdict(r, ZAMA, at_barcode("0193436474291", 1, 1, 204_000, None)).await,
        None
    );
    let mut unknown = zama(1, 1, 204_000, None);
    unknown.duration_ms = None;
    assert_eq!(
        mirror.barcode_at(&target(r, ZAMA), &unknown).await.unwrap(),
        None
    );

    let atake = |ms, isrc| at_barcode("0075679820310", 1, 1, ms, Some(isrc));
    assert_eq!(
        verdict(r, ATAKE, atake(224_000, "USAT22001372")).await,
        Some((ATAKE.into(), MYRON.into()))
    );
    assert_eq!(
        verdict(s, MYRON, atake(224_000, "USAT22001372")).await,
        Some((ATAKE.into(), MYRON.into()))
    );
    assert_eq!(
        verdict(r, ATAKE, atake(224_000, "USAT22009999")).await,
        None
    );

    for upc in ["0602577497452", "0602577464997", "0602577497421"] {
        let got = verdict(
            r,
            NEXT[0],
            at_barcode(upc, 1, 1, 212_000, Some("USUM71822237")),
        )
        .await;
        assert!(
            matches!(&got, Some((release, _)) if release == NEXT[0]),
            "{upc} {got:?}"
        );
    }
    assert_eq!(
        verdict(
            r,
            NEXT[0],
            at_barcode("0602577497421", 1, 1, 218_000, Some("USUM71822237"))
        )
        .await,
        None
    );
    assert_eq!(
        verdict(r, ZAMA, at_barcode("0602577497421", 1, 1, 212_000, None)).await,
        None
    );
    let imagine = |upc| at_barcode(upc, 1, 1, 212_000, Some("USUM71822237"));
    assert_eq!(verdict(r, NEXT[0], imagine("0602577400000")).await, None);
    assert_eq!(verdict(r, REMASTER, imagine("0602577497452")).await, None);
    assert_eq!(
        verdict(r, REMASTER, imagine("0602577400000")).await,
        Some((REMASTER.into(), IMAGINE.into()))
    );
    // A code a pressing and the reissue both carry names neither.
    assert_eq!(verdict(r, NEXT[0], imagine("0602577433333")).await, None);
    assert_eq!(verdict(r, REISSUE, imagine("0602577433333")).await, None);

    let elsewhere = |kind, mbid: &'static str, upc| {
        let (mirror, target, source) = (&mirror, target(kind, mbid), imagine(upc));
        async move { mirror.other_edition(&target, &source).await.unwrap() }
    };
    assert!(elsewhere(r, NEXT[0], "0602577400000").await);
    assert!(elsewhere(r, REMASTER, "0602577497452").await);
    assert!(!elsewhere(r, NEXT[0], "0602577999999").await);
    assert!(!elsewhere(r, NEXT[0], "0602577497452").await);
    assert!(elsewhere(r, PRESSING, "0602577433333").await);
    assert!(!elsewhere(r, ZAMA, "0602577497452").await);
    assert!(!elsewhere(s, IMAGINE, "0602577400000").await);

    // The one-disc pressing's barcode never confirms the two-disc release, so the
    // source's one-disc album is never fetched for it; its own barcode does.
    let side_b = |upc, disc| at_barcode(upc, disc, if disc == 1 { 2 } else { 1 }, 200_000, None);
    assert_eq!(
        verdict(r, TWO_DISCS, side_b("0602577500012", 1)).await,
        None
    );
    let (mirror, two) = (&mirror, target(r, TWO_DISCS));
    assert!(mirror
        .other_edition(&two, &side_b("0602577500012", 1))
        .await
        .unwrap());
    assert_eq!(
        verdict(r, TWO_DISCS, side_b("0602577500029", 2)).await,
        Some((TWO_DISCS.into(), SIDES[1].into()))
    );

    let hints = |kind, mbid: &'static str| {
        let (mirror, target) = (&mirror, target(kind, mbid));
        async move {
            mirror
                .target_hints(&target)
                .await
                .unwrap()
                .unwrap()
                .barcodes
        }
    };
    assert_eq!(
        hints(r, NEXT[1]).await,
        [
            "0602577464997",
            "0602577400000",
            "0602577433333",
            "0602577497421",
            "0602577497452"
        ]
    );
    assert_eq!(hints(r, ZAMA).await, ["0193436474290"]);
    assert_eq!(hints(s, UGLY).await, ["0193436474290"]);

    // Without the mirror's word a barcode confirms nothing: a refill waiting for
    // its reconcile, or older replay code moving the sequence on.
    let zama_hit = || verdict(r, ZAMA, zama(1, 1, 204_000, None));
    for unvouched in [
        "UPDATE mb_cc0_refresh_state SET filled_sequence = NULL",
        "UPDATE mb_cc0_refresh_state SET sequence = 3, filled_sequence = 2",
    ] {
        state.batch_execute(unvouched).await.unwrap();
        assert_eq!(zama_hit().await, None, "{unvouched}");
    }
    state.batch_execute(vouch).await.unwrap();
    assert_eq!(zama_hit().await, Some((ZAMA.into(), STIEK.into())));
}

#[tokio::test]
async fn a_claimed_code_names_something_else_only_when_the_mirror_lists_it_elsewhere() {
    const ARTIST: &str = "c1a1c1a1-0000-4000-8000-000000000001";
    const ALBUM: &str = "c1a1c1a1-0000-4000-8000-000000000002";
    const SINGLE: &str = "c1a1c1a1-0000-4000-8000-000000000003";
    const ONE: &str = "c1a1c1a1-0000-4000-8000-000000000011";
    const TWO: &str = "c1a1c1a1-0000-4000-8000-000000000012";
    let client = super::postgres_tests::connect().await;
    client
        .batch_execute(&format!(
            "INSERT INTO mb_artist (mbid, name) VALUES ('{ARTIST}', 'Fixture Claims');
             INSERT INTO mb_release (mbid, artist_mbid, title) VALUES \
               ('{ALBUM}', '{ARTIST}', 'Claims Album'), ('{SINGLE}', '{ARTIST}', 'Claims Single');
             INSERT INTO mb_release_barcode (release_mbid, barcode) VALUES ('{ALBUM}', '00000000000017');
             INSERT INTO mb_recording (mbid, release_mbid, title, duration_ms) VALUES \
               ('{ONE}', '{ALBUM}', 'One', 100000), ('{TWO}', '{ALBUM}', 'Two', 100000);
             INSERT INTO mb_recording_isrc (recording_mbid, isrc) VALUES \
               ('{ONE}', 'XXCLM2600001'), ('{TWO}', 'XXCLM2600002'), \
               ('{ONE}', 'XXCLM2600009'), ('{TWO}', 'XXCLM2600009');"
        ))
        .await
        .unwrap();
    let mirror = PgMirror::new(client);
    let code = |claim, code: &str, of: &str| Code {
        claim,
        code: code.into(),
        of: of.into(),
    };
    let fits = [
        code(Claim::Isrc, "XXCLM2600001", ONE),
        // A code the mirror lists on both recordings, and one it lists on none.
        code(Claim::Isrc, "XXCLM2600009", TWO),
        code(Claim::Isrc, "XXZZZ9900001", ONE),
        code(Claim::Barcode, "00000000000017", ALBUM),
        // A release without a barcode, and a code no release lists.
        code(Claim::Barcode, "00000000000099", SINGLE),
    ];
    let named_elsewhere = [
        code(Claim::Isrc, "XXCLM2600002", ONE),
        // Another barcode than the album's own, and the album's on the single.
        code(Claim::Barcode, "00000000000024", ALBUM),
        code(Claim::Barcode, "00000000000017", SINGLE),
    ];
    let asked: Vec<_> = (fits.iter().chain(&named_elsewhere))
        .chain(&named_elsewhere[..1])
        .cloned()
        .collect();
    let mut misnamed = mirror.misnamed(&asked).await.unwrap();
    misnamed.sort_unstable();
    let mut want = named_elsewhere.to_vec();
    want.sort_unstable();
    assert_eq!(misnamed, want);
    assert_eq!(mirror.misnamed(&fits).await.unwrap(), []);
}

/// The worker on the real mirror, with the source and ingest faked. Each test seeds its
/// own `n`: a coded album, one without codes, and a stranger's recording.
struct Desk {
    n: u8,
    settings: FulfilmentSettings,
    source: MemorySource,
    store: MemoryStore,
    mirror: PgMirror<Client>,
    ingest: FakeIngest,
}

impl FulfilmentDeps for Desk {
    type Source = MemorySource;
    type Store = MemoryStore;
    type Mirror = PgMirror<Client>;
    type Ingest = FakeIngest;
    fn settings(&self) -> &FulfilmentSettings {
        &self.settings
    }
    fn source(&self) -> &MemorySource {
        &self.source
    }
    fn store(&self) -> &MemoryStore {
        &self.store
    }
    fn mirror(&self) -> &Self::Mirror {
        &self.mirror
    }
    fn ingest(&self) -> &FakeIngest {
        &self.ingest
    }
    async fn delay(&self, _: u64) {
        std::future::pending().await
    }
}

const CODED: u8 = 1;
const BARE: u8 = 2;
const STRANGER: u8 = 3;
/// Codes 11 and 12 are the coded album's tracks, 31 is the stranger's, and the mirror
/// does not list 99.
const UNLISTED: Option<u8> = Some(99);

impl Desk {
    async fn open(n: u8) -> Self {
        let client = super::postgres_tests::connect().await;
        let id = |no: u8| Self::id(n, no);
        let mut sql = format!(
            "INSERT INTO mb_artist (mbid, name) VALUES ('{}', 'Belongs Fixture {n}');",
            id(0)
        );
        for (album, tracks) in [(CODED, 2), (BARE, 2), (STRANGER, 1)] {
            sql += &format!(
                "INSERT INTO mb_release (mbid, artist_mbid, title) VALUES ('{}', '{}', 'Album {album}');",
                id(album),
                id(0)
            );
            for no in 1..=tracks {
                let song = album * 10 + no;
                sql += &format!(
                    "INSERT INTO mb_recording (mbid, release_mbid, title, duration_ms) \
                       VALUES ('{rec}', '{rel}', 'Song {song}', 200000);
                     INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no) \
                       VALUES ('{rel}', '{rec}', 1, {no});",
                    rec = id(song),
                    rel = id(album)
                );
                if album != BARE {
                    sql += &format!(
                        "INSERT INTO mb_recording_isrc (recording_mbid, isrc) VALUES ('{}', '{}');",
                        id(song),
                        Self::code(n, song)
                    );
                }
            }
        }
        client.batch_execute(&sql).await.unwrap();
        Self {
            n,
            settings: FulfilmentSettings {
                enabled: true,
                start_imports: true,
                ..FulfilmentSettings::default()
            },
            source: MemorySource::default(),
            store: MemoryStore::default(),
            mirror: PgMirror::new(client),
            ingest: FakeIngest::default(),
        }
    }

    fn id(n: u8, no: u8) -> String {
        format!("2612000{n}-0000-4000-8000-{no:012}")
    }

    fn code(n: u8, no: u8) -> String {
        format!("QZBL{n}26{no:05}")
    }

    /// The tracks taken in, and why the job failed if it did, once an album fetched for
    /// `target` on `album` arrives as `files`, each a (track, code). The source gave the
    /// song `song_code`.
    async fn receive(
        &mut self,
        target: (TargetKind, u8),
        album: u8,
        song_code: Option<u8>,
        files: &[(u32, Option<u8>)],
        approve: bool,
    ) -> (Vec<u32>, Option<String>) {
        (self.source, self.store, self.ingest) = Default::default();
        let code = |c: Option<u8>| c.map(|c| Self::code(self.n, c));
        if approve {
            let release = Self::id(self.n, album);
            let refs = files
                .iter()
                .enumerate()
                .map(|(i, &(track, _))| {
                    let file_id = format!("f{i}");
                    let audio = super::fixtures::audio_of(&file_id);
                    self.ingest.decoded.insert(file_id, audio);
                    super::placement::Reference {
                        at: (1, track),
                        recording: Self::id(self.n, album * 10 + track as u8),
                        audio,
                    }
                })
                .collect();
            self.ingest.approved.insert(release, refs);
        }
        for (i, &(_, isrc)) in files.iter().enumerate() {
            if let Some(isrc) = code(isrc) {
                self.ingest
                    .tags
                    .insert(format!("f{i}"), vec![("ISRC".into(), isrc)]);
            }
        }
        let file = |(i, &(track, isrc)): (usize, &(u32, Option<u8>))| JobFile {
            file_id: FileId::parse(&format!("f{i}")).unwrap(),
            isrc: code(isrc).map(|c| Isrc::parse(&c).unwrap()),
            track_number: Some(track),
            ..super::worker_tests::file("f", 1)
        };
        let done = FetchJob {
            job_id: JobId::parse("sj-1").unwrap(),
            kind: FetchKind::Album,
            source_id: SourceId::parse("alb-1").unwrap(),
            state: JobState::Completed {
                files: files.iter().enumerate().map(file).collect(),
            },
        };
        self.source.jobs.borrow_mut().insert("sj-1".into(), done);
        let job = serde_json::json!({
            "request_id": "r1", "target": {"kind": target.0, "mbid": Self::id(self.n, target.1)},
            "attempts": 0, "due_at": 0, "created_at": 0, "updated_at": 0, "version": 0,
            "state": {
                "state": "fetching", "scope": "album", "slot_reserved": true, "source_job_id": "sj-1",
                "chosen": {
                    "release_mbid": Self::id(self.n, album),
                    "recording_mbid": Self::id(self.n, album * 10 + 1),
                    "candidate": {
                        "source_id": "t1", "album_source_id": "alb-1", "isrc": code(song_code),
                        "artist": "Belongs Fixture", "title": "Song", "disc_number": 1, "track_number": 1,
                    },
                },
            },
        });
        let job = serde_json::from_value(job).unwrap();
        assert_eq!(self.store.insert(&job).await, Ok(true));
        for tick in 0..6 {
            run_tick(self, tick * POLL_SECS).await.unwrap();
        }
        let sent = self.ingest.submitted.borrow();
        let taken = sent.iter().filter_map(|f| f.file.track_number).collect();
        match self.store.job("r1").unwrap().state {
            State::Playable => (taken, None),
            State::Failed { reason } => (taken, Some(reason)),
            other => panic!("{other:?}"),
        }
    }
}

const ALBUM: TargetKind = TargetKind::Release;
const SONG: TargetKind = TargetKind::Recording;

fn refused(reason: &str) -> (Vec<u32>, Option<String>) {
    (Vec::new(), Some(reason.into()))
}

#[tokio::test]
async fn files_of_the_confirmed_release_are_taken_in_with_or_without_codes() {
    let mut desk = Desk::open(1).await;
    let whole = (vec![1, 2], None);
    let coded = [(1, Some(11)), (2, Some(12))];
    let bare = [(1, None), (2, None)];
    let unlisted = [(1, UNLISTED), (2, None)];
    for (target, album, song_code, files) in [
        ((ALBUM, CODED), CODED, Some(11), &coded),
        ((SONG, 11), CODED, Some(11), &coded),
        ((ALBUM, BARE), BARE, None, &bare),
        ((SONG, 21), BARE, None, &bare),
        ((ALBUM, BARE), BARE, UNLISTED, &unlisted),
        ((SONG, 21), BARE, None, &unlisted),
    ] {
        let got = desk.receive(target, album, song_code, files, true).await;
        assert_eq!(got, whole, "{target:?} {files:?}");
    }
}

#[tokio::test]
async fn a_code_of_a_recording_elsewhere_refuses_the_whole_delivery() {
    let mut desk = Desk::open(2).await;
    for files in [
        [(1, Some(31)), (2, None)],
        [(1, None), (2, Some(31))],
        [(1, UNLISTED), (2, Some(31))],
    ] {
        let got = desk
            .receive((ALBUM, BARE), BARE, UNLISTED, &files, true)
            .await;
        assert_eq!(got, refused("album_tracklist_mismatch"), "{files:?}");
        let got = desk.receive((SONG, 21), BARE, UNLISTED, &files, true).await;
        let expected = if files[0].1 == Some(31) {
            "target_file_missing"
        } else {
            "album_tracklist_mismatch"
        };
        assert_eq!(got, refused(expected), "{files:?}");
    }
}

#[tokio::test]
async fn two_files_at_one_position_are_never_taken_in() {
    let mut desk = Desk::open(3).await;
    for second in [Some(11), UNLISTED, None] {
        let files = [(1, Some(11)), (1, second), (2, Some(12))];
        let got = desk
            .receive((ALBUM, CODED), CODED, Some(11), &files, false)
            .await;
        assert_eq!(got, refused("not_on_source"), "{files:?}");
        let got = desk
            .receive((SONG, 11), CODED, Some(11), &files, false)
            .await;
        assert_eq!(got, refused("not_on_source"), "{files:?}");
    }
    // This branch is stricter than #3434: duplicate positions fail song requests too.
    let files = [(1, Some(11)), (2, Some(12)), (2, Some(12))];
    let got = desk
        .receive((SONG, 11), CODED, Some(11), &files, false)
        .await;
    assert_eq!(got, refused("not_on_source"));
}

#[tokio::test]
async fn a_duplicate_or_partial_album_refuses_a_barcode_matched_song() {
    // Stricter than #3616 on main: whole-edition verification refuses duplicate
    // positions and partial deliveries even for song requests.
    let mut desk = Desk::open(6).await;
    let first = (1, Some(11));
    let second = (2, Some(12));
    let extra = (3, UNLISTED);
    for files in [
        &[first, second, second][..],
        &[first, second, extra, extra],
        &[first],
    ] {
        let got = desk.receive((SONG, 11), CODED, None, files, true).await;
        assert_eq!(got, refused("not_on_source"), "{files:?}");
    }
}

#[tokio::test]
async fn an_unmatched_album_without_codes_never_stands_in_for_the_song() {
    let mut desk = Desk::open(4).await;
    let files = [(1, None), (2, None)];
    let got = desk
        .receive((SONG, 11), CODED, Some(11), &files, false)
        .await;
    assert_eq!(got, refused("not_on_source"));
}
