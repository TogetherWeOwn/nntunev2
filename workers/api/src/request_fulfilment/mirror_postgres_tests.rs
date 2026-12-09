//! The mirror lookup against real mirror tables, on the fulfilment CI
//! step's template copy of the migrated `nntune_ci`.

use nntune_music_source::{Isrc, JobFile, MatchBasis, MatchOutcome, ReviewReason};

use super::fixtures::track;
use super::{Mirror, PgMirror, Target, TargetHints, TargetKind};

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
    assert_eq!(matches(&[first.clone(), second.clone()]).await, None);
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
    second.track_number = first.track_number;
    assert_eq!(matches(&[first, second]).await, None);
}

/// A request for one edition is met by a sibling edition of its release
/// group that the source's album equals, and a title differing only in
/// punctuation still names the album.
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

/// The shared Various Artists row, which tests running at once both need:
/// a serializable conflict on it is retried.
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

/// Ambiguity the bounds and filters must not hide: a second recording whose
/// title has a leading tab, an ISRC that sorts after 20 others on one of two
/// recordings, and a Various Artists compilation that is never evidence.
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

/// Text evidence never confirms past what it saw: an alternate take whose
/// twin's home is a compilation, a title twin spelled with the letter-class
/// apostrophe, a recording homed on another artist's release (also one only
/// a wildcard matched), a no-break-space credit twin, and an artist
/// whose releases overrun the bound. The source may spell a credit with the
/// letter-class apostrophe and still match.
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
