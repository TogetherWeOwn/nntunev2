//! The mirror lookup against real mirror tables, on the fulfilment CI
//! step's template copy of the migrated `nntune_ci`.

use nntune_music_source::{Isrc, MatchBasis, MatchOutcome, ReviewReason};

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
             INSERT INTO mb_recording_isrc (recording_mbid, isrc) VALUES ('{REC}', '{ISRC}');"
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
    assert_eq!((rel.title.as_str(), rel.isrcs.len()), ("Fixture Album", 0));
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
}
