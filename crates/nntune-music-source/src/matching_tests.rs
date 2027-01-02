use super::*;
use crate::{Isrc, SourceId, SourceTrack, Upc};

const REL_A: &str = "aaaaaaaa-0000-4000-8000-000000000001";
const REL_B: &str = "aaaaaaaa-0000-4000-8000-000000000002";
const REC_1: &str = "bbbbbbbb-0000-4000-8000-000000000001";
const REC_2: &str = "bbbbbbbb-0000-4000-8000-000000000002";
const ISRC: &str = "GBAAA2400001";
const OTHER_ISRC: &str = "GBAAA2400002";

fn source() -> SourceTrack {
    SourceTrack {
        source_id: SourceId::parse("t1").unwrap(),
        album_source_id: None,
        isrc: Some(Isrc::parse(ISRC).unwrap()),
        upc: Some(Upc::parse("012345678905").unwrap()),
        artist: "The Example Band".into(),
        title: "Don\u{2019}t Stop".into(),
        album: None,
        disc_number: Some(1),
        track_number: Some(3),
        duration_ms: Some(200_000),
    }
}

fn track(medium_no: u32, track_no: u32, rec: &str, isrc: &str) -> MbReleaseTrack {
    MbReleaseTrack {
        medium_no,
        track_no,
        recording_mbid: rec.into(),
        length_ms: Some(200_500),
        isrcs: vec![isrc.into()],
    }
}

fn release(mbid: &str, barcode: &str, tracks: Vec<MbReleaseTrack>) -> MbRelease {
    MbRelease {
        release_mbid: mbid.into(),
        barcode: barcode.into(),
        tracks,
    }
}

fn rec(mbid: &str, artist: &str, title: &str, length_ms: Option<u32>, isrc: &str) -> MbRecording {
    MbRecording {
        recording_mbid: mbid.into(),
        artist_name: artist.into(),
        title: title.into(),
        length_ms,
        isrcs: vec![isrc.into()],
    }
}

fn matched(release: &str, recording: &str) -> MatchOutcome {
    MatchOutcome::Match {
        release_mbid: release.into(),
        recording_mbid: recording.into(),
        medium_no: 1,
        track_no: 3,
    }
}

fn by(recording: &str, basis: MatchBasis) -> MatchOutcome {
    MatchOutcome::RecordingMatch {
        recording_mbid: recording.into(),
        basis,
    }
}

fn review(reasons: &[ReviewReason]) -> MatchOutcome {
    MatchOutcome::NeedsReview {
        reasons: reasons.to_vec(),
    }
}

type Case = (&'static str, SourceTrack, MbEvidence, MatchOutcome);

fn check(cases: Vec<Case>) {
    for (name, src, evidence, want) in cases {
        assert_eq!(match_track(&src, &evidence), want, "{name}");
        let mut reversed = evidence.clone();
        reversed.releases_for_barcode.reverse();
        for release in &mut reversed.releases_for_barcode {
            release.tracks.reverse();
            release.tracks.iter_mut().for_each(|t| t.isrcs.reverse());
        }
        reversed.recordings_for_isrc.reverse();
        reversed.recordings_for_artist_title.reverse();
        let recs = reversed.recordings_for_isrc.iter_mut();
        recs.chain(&mut reversed.recordings_for_artist_title)
            .for_each(|r| r.isrcs.reverse());
        assert_eq!(match_track(&src, &reversed), want, "{name} (reversed)");
    }
}

fn good_release() -> MbRelease {
    let tracks = vec![track(1, 2, REC_2, OTHER_ISRC), track(1, 3, REC_1, ISRC)];
    release(REL_A, "0012345678905", tracks)
}

fn isrc_rec() -> MbRecording {
    rec(
        REC_1,
        "The Example Band",
        "Don't Stop",
        Some(201_000),
        "gbaaa-24-00001",
    )
}

fn no_upc() -> SourceTrack {
    SourceTrack {
        upc: None,
        ..source()
    }
}

#[test]
fn matcher_table() {
    use ReviewReason::*;
    #[rustfmt::skip]
    let cases: Vec<Case> = vec![
        ("upc+position+isrc confirms one release", source(),
            MbEvidence { releases_for_barcode: vec![good_release()], ..Default::default() }, matched(REL_A, REC_1)),
        ("barcode rows for another product are ignored", source(),
            MbEvidence { releases_for_barcode: vec![release(REL_B, "999999999999", vec![])], recordings_for_isrc: vec![isrc_rec()], ..Default::default() },
            by(REC_1, MatchBasis::Isrc)),
        ("isrc confirms only one of two barcode releases", source(),
            MbEvidence { releases_for_barcode: vec![good_release(), release(REL_B, "012345678905", vec![track(1, 3, REC_2, OTHER_ISRC)])], ..Default::default() },
            review(&[BarcodeAmbiguous])),
        ("two releases confirm the same position", source(),
            MbEvidence { releases_for_barcode: vec![good_release(), release(REL_B, "012345678905", vec![track(1, 3, REC_1, ISRC)])], ..Default::default() },
            review(&[BarcodeAmbiguous])),
        ("duplicate release rows collapse", source(),
            MbEvidence { releases_for_barcode: vec![good_release(), good_release()], ..Default::default() }, matched(REL_A, REC_1)),
        ("position recording lacks the isrc", source(),
            MbEvidence { releases_for_barcode: vec![release(REL_A, "012345678905", vec![track(1, 3, REC_2, OTHER_ISRC)])], recordings_for_isrc: vec![isrc_rec()], ..Default::default() },
            review(&[BarcodeIsrcMismatch])),
        ("position not on release", source(),
            MbEvidence { releases_for_barcode: vec![release(REL_A, "012345678905", vec![track(1, 2, REC_2, OTHER_ISRC)])], ..Default::default() },
            review(&[BarcodePositionNotOnRelease])),
        ("no position falls back to isrc", SourceTrack { track_number: None, ..source() },
            MbEvidence { releases_for_barcode: vec![good_release()], recordings_for_isrc: vec![isrc_rec()], ..Default::default() },
            by(REC_1, MatchBasis::Isrc)),
        ("no isrc to confirm and no other evidence", SourceTrack { isrc: None, ..source() },
            MbEvidence { releases_for_barcode: vec![good_release()], ..Default::default() }, review(&[BarcodeIsrcMissing])),
        ("isrc-only recording match (empty barcode evidence)", source(),
            MbEvidence { recordings_for_isrc: vec![isrc_rec()], ..Default::default() }, by(REC_1, MatchBasis::Isrc)),
        ("isrc rows that do not carry the isrc are ignored", no_upc(),
            MbEvidence { recordings_for_isrc: vec![rec(REC_2, "x", "y", None, OTHER_ISRC)], ..Default::default() }, review(&[NoCandidate])),
        ("isrc on two recordings", no_upc(),
            MbEvidence { recordings_for_isrc: vec![isrc_rec(), rec(REC_2, "x", "y", None, ISRC)], ..Default::default() }, review(&[IsrcAmbiguous])),
        ("isrc length disagrees", SourceTrack { duration_ms: Some(260_000), ..no_upc() },
            MbEvidence { recordings_for_isrc: vec![isrc_rec()], recordings_for_artist_title: vec![rec(REC_1, "The Example Band", "Don't Stop", Some(260_000), ISRC)], ..Default::default() },
            review(&[IsrcLengthMismatch])),
        ("isrc length exactly at the 5 s limit matches", no_upc(),
            MbEvidence { recordings_for_isrc: vec![rec(REC_1, "x", "y", Some(205_000), ISRC)], ..Default::default() }, by(REC_1, MatchBasis::Isrc)),
        ("isrc with unknown length still matches", SourceTrack { duration_ms: None, ..no_upc() },
            MbEvidence { recordings_for_isrc: vec![isrc_rec()], ..Default::default() }, by(REC_1, MatchBasis::Isrc)),
        ("duplicate isrc rows: any far length is a conflict", no_upc(),
            MbEvidence { recordings_for_isrc: vec![isrc_rec(), rec(REC_1, "x", "y", Some(260_000), ISRC)], ..Default::default() },
            review(&[IsrcLengthMismatch])),
        ("duplicate row without the isrc does not hide it", no_upc(),
            MbEvidence { recordings_for_isrc: vec![rec(REC_1, "x", "y", None, OTHER_ISRC), isrc_rec()], ..Default::default() },
            by(REC_1, MatchBasis::Isrc)),
        ("duplicate release rows merge their tracklists", source(),
            MbEvidence { releases_for_barcode: vec![release(REL_A, "012345678905", vec![track(1, 2, REC_2, OTHER_ISRC)]),
                release(REL_A, "012345678905", vec![track(1, 3, REC_1, ISRC)])], ..Default::default() }, matched(REL_A, REC_1)),
        ("barcode position with a far duplicate length", source(),
            MbEvidence { releases_for_barcode: vec![release(REL_A, "012345678905", vec![track(1, 3, REC_1, ISRC),
                MbReleaseTrack { length_ms: Some(260_000), ..track(1, 3, REC_1, ISRC) }])], ..Default::default() },
            review(&[IsrcLengthMismatch])),
        ("barcode match blocked by a far length in the isrc list", source(),
            MbEvidence { releases_for_barcode: vec![good_release()],
                recordings_for_isrc: vec![rec(REC_1, "x", "y", Some(260_000), ISRC)], ..Default::default() },
            review(&[IsrcLengthMismatch])),
        ("no evidence at all", source(), MbEvidence::default(), review(&[NoCandidate])),
    ];
    check(cases);
}

#[test]
fn matcher_table_artist_title() {
    use ReviewReason::*;
    let at_rec = |mbid, len| {
        rec(
            mbid,
            "the  example band",
            "DON\u{2019}T STOP",
            len,
            OTHER_ISRC,
        )
    };
    let no_ids = || SourceTrack {
        upc: None,
        isrc: None,
        ..source()
    };
    #[rustfmt::skip]
    let cases: Vec<Case> = vec![
        ("artist+title+length near-exact", no_ids(),
            MbEvidence { recordings_for_artist_title: vec![at_rec(REC_2, Some(201_900))], ..Default::default() },
            by(REC_2, MatchBasis::ArtistTitleLength)),
        ("artist+title length exactly at the 2 s limit", no_ids(),
            MbEvidence { recordings_for_artist_title: vec![at_rec(REC_2, Some(202_000))], ..Default::default() },
            by(REC_2, MatchBasis::ArtistTitleLength)),
        ("artist+title length too far", no_ids(),
            MbEvidence { recordings_for_artist_title: vec![at_rec(REC_2, Some(202_100))], ..Default::default() }, review(&[NoCandidate])),
        ("artist+title two close recordings", no_ids(),
            MbEvidence { recordings_for_artist_title: vec![at_rec(REC_1, Some(200_000)), at_rec(REC_2, Some(199_000))], ..Default::default() },
            review(&[ArtistTitleAmbiguous])),
        ("artist+title with an unknown-length twin", no_ids(),
            MbEvidence { recordings_for_artist_title: vec![at_rec(REC_1, Some(200_000)), at_rec(REC_2, None)], ..Default::default() },
            review(&[ArtistTitleLengthUnknown])),
        ("artist+title without a source duration", SourceTrack { duration_ms: None, ..no_ids() },
            MbEvidence { recordings_for_artist_title: vec![at_rec(REC_2, Some(200_000))], ..Default::default() }, review(&[ArtistTitleLengthUnknown])),
        ("artist+title is near-exact, not fuzzy", SourceTrack { title: "Dont Stop".into(), ..no_ids() },
            MbEvidence { recordings_for_artist_title: vec![at_rec(REC_2, Some(200_000))], ..Default::default() }, review(&[NoCandidate])),
        ("artist+title rows for another artist are ignored", no_ids(),
            MbEvidence { recordings_for_artist_title: vec![rec(REC_2, "Someone Else", "Don't Stop", Some(200_000), OTHER_ISRC)], ..Default::default() },
            review(&[NoCandidate])),
        ("inconclusive barcode then artist+title", SourceTrack { isrc: None, ..source() },
            MbEvidence { releases_for_barcode: vec![good_release()], recordings_for_artist_title: vec![at_rec(REC_2, Some(200_000))], ..Default::default() },
            by(REC_2, MatchBasis::ArtistTitleLength)),
        ("reasons accumulate across inconclusive paths", SourceTrack { isrc: None, duration_ms: None, ..source() },
            MbEvidence { releases_for_barcode: vec![good_release()], recordings_for_artist_title: vec![at_rec(REC_2, Some(200_000))], ..Default::default() },
            review(&[BarcodeIsrcMissing, ArtistTitleLengthUnknown])),
        ("text candidate carrying another isrc", no_upc(),
            MbEvidence { recordings_for_artist_title: vec![at_rec(REC_2, Some(200_000))], ..Default::default() }, review(&[ArtistTitleIsrcConflict])),
        ("text candidate without isrcs may match an isrc source", no_upc(),
            MbEvidence { recordings_for_artist_title: vec![rec(REC_2, "The Example Band", "Don't Stop", Some(200_000), "")], ..Default::default() },
            by(REC_2, MatchBasis::ArtistTitleLength)),
        ("text candidate with conflicting duplicate lengths beside a clean one", no_ids(),
            MbEvidence { recordings_for_artist_title: vec![at_rec(REC_1, Some(200_000)), at_rec(REC_1, Some(260_000)), at_rec(REC_2, Some(200_000))], ..Default::default() },
            review(&[ArtistTitleAmbiguous])),
    ];
    check(cases);
}

#[test]
fn reason_codes_are_stable_and_unique() {
    use ReviewReason::*;
    #[rustfmt::skip]
    let all = [
        (NoCandidate, "no_candidate"),
        (BarcodeAmbiguous, "barcode_ambiguous"),
        (BarcodePositionMissing, "barcode_position_missing"),
        (BarcodePositionNotOnRelease, "barcode_position_not_on_release"),
        (BarcodeIsrcMismatch, "barcode_isrc_mismatch"),
        (BarcodeIsrcMissing, "barcode_isrc_missing"),
        (IsrcAmbiguous, "isrc_ambiguous"),
        (IsrcLengthMismatch, "isrc_length_mismatch"),
        (ArtistTitleAmbiguous, "artist_title_ambiguous"),
        (ArtistTitleLengthUnknown, "artist_title_length_unknown"),
        (ArtistTitleIsrcConflict, "artist_title_isrc_conflict"),
    ];
    for (reason, code) in all {
        assert_eq!(reason.as_str(), code);
    }
    assert_eq!(MatchBasis::Isrc.as_str(), "isrc");
    assert_eq!(
        MatchBasis::ArtistTitleLength.as_str(),
        "artist_title_length"
    );
}

#[test]
fn edition_labels_drop_from_an_album_title_and_nothing_else() {
    for (source, mirror) in [
        ("thank u, next (Edited)", "thank u, next"),
        ("thank u, next (Explicit)", "thank u, next"),
        (
            "Eternal Atake (Deluxe) - LUV vs. The World 2",
            "Eternal Atake - LUV vs. The World 2",
        ),
        ("Abbey Road - Remastered 2019", "Abbey Road"),
        ("Rumours [Expanded Edition]", "Rumours"),
        (
            "Thriller (25th Anniversary Edition) (Bonus Track Version)",
            "Thriller",
        ),
    ] {
        assert_eq!(without_edition(source), mirror, "{source}");
    }
    for title in [
        "Clean (Live)",
        "(Deluxe)",
        "Songs - Of Experience",
        "Mask (arcade version)",
    ] {
        assert_eq!(without_edition(title), title.trim(), "{title}");
    }
}

fn zama(disc: u32, no: u32, title: &str, ms: u32) -> SourceTrack {
    SourceTrack {
        artist: "Die Antwoord".into(),
        title: title.into(),
        disc_number: Some(disc),
        track_number: Some(no),
        duration_ms: Some(ms),
        ..source()
    }
}

fn listed(no: u32, title: &str, ms: u32) -> MbListedTrack {
    MbListedTrack {
        medium_no: 1,
        track_no: no,
        recording_mbid: format!("bbbbbbbb-0000-4000-8000-{no:012}"),
        title: title.into(),
        printed: None,
        length_ms: Some(ms),
    }
}

fn zama_release() -> MbTracklist {
    MbTracklist {
        release_mbid: REL_A.into(),
        artist: "Die Antwoord".into(),
        tracks: vec![
            listed(1, "STIEK UIT", 204_000),
            listed(2, "UGLY BOY", 190_000),
        ],
        elsewhere: Some(Vec::new()),
    }
}

fn zama_album() -> Vec<SourceTrack> {
    vec![
        zama(1, 1, "Stiek Uit", 204_000),
        zama(1, 2, "UGLY BOY", 190_900),
    ]
}

#[test]
fn a_whole_tracklist_confirms_a_release_with_no_isrcs() {
    assert!(tracklist_confirms(&zama_album(), &zama_release()));
    let mut cases: Vec<(&str, Vec<SourceTrack>)> = Vec::new();
    cases.push(("a missing track", zama_album()[..1].to_vec()));
    let mut extra = zama_album();
    extra.push(zama(1, 3, "BONUS", 100_000));
    cases.push(("an extra track", extra));
    let mut moved = zama_album();
    moved[1].track_number = Some(3);
    cases.push(("a moved position", moved));
    let mut twice = zama_album();
    twice[1].track_number = Some(1);
    cases.push(("one position twice", twice));
    let mut title = zama_album();
    title[1].title = "UGLY GIRL".into();
    cases.push(("another title", title));
    let mut far = zama_album();
    far[1].duration_ms = Some(193_000);
    cases.push(("a length 3 s off", far));
    let mut unknown = zama_album();
    unknown[1].duration_ms = None;
    cases.push(("an unknown length", unknown));
    let mut artist = zama_album();
    artist[1].artist = "Someone Else".into();
    cases.push(("another artist", artist));
    for (name, album) in cases {
        assert!(!tracklist_confirms(&album, &zama_release()), "{name}");
    }
    let mut unlisted = zama_release();
    unlisted.tracks.clear();
    assert!(!tracklist_confirms(&[], &unlisted));
}

#[test]
fn a_tracklist_where_two_recordings_could_pass_for_each_other_never_confirms() {
    let first = zama_release().tracks[0].recording_mbid.clone();
    let other = "bbbbbbbb-0000-4000-8000-000000000099";
    // "Intro" opens the release and returns at track 3, `ms` long.
    let release = |third: &str, ms: u32| {
        let mut release = zama_release();
        release.tracks[0].title = "Intro".into();
        release.tracks.push(MbListedTrack {
            recording_mbid: third.into(),
            ..listed(3, "Intro", ms)
        });
        release
    };
    let album = |ms: u32| {
        let mut album = zama_album();
        album[0].title = "Intro".into();
        album.push(zama(1, 3, "Intro", ms));
        album
    };
    assert!(tracklist_confirms(
        &album(204_000),
        &release(&first, 204_000)
    ));
    assert!(tracklist_confirms(
        &album(209_000),
        &release(other, 209_000)
    ));
    for ms in [204_000, 205_000, 207_000, 208_000] {
        assert!(!tracklist_confirms(&album(ms), &release(other, ms)), "{ms}");
    }
}

#[test]
fn a_recording_is_the_source_track_at_its_release_position() {
    let release = zama_release();
    let album = zama_album();
    let second = release.tracks[1].recording_mbid.as_str();
    assert_eq!(
        track_of_recording(&album, &release, second).map(|t| t.title.as_str()),
        Some("UGLY BOY")
    );
    assert!(track_of_recording(&album, &release, "cccccccc-0000-4000-8000-000000000001").is_none());
}

#[test]
fn a_file_proves_its_position_only_by_title_and_length_together() {
    let listed = MbListedTrack {
        medium_no: 1,
        track_no: 2,
        recording_mbid: "dusk".into(),
        title: "Dusk".into(),
        printed: None,
        length_ms: Some(200_000),
    };
    let file = |title: Option<&str>, length_ms| HeardTrack {
        title: title.map(str::to_owned),
        length_ms,
    };
    let heard = |title, length_ms| listed.heard(&file(Some(title), Some(length_ms)));
    assert_eq!(heard("dusk", 201_900), Heard::Confirmed);
    // Equal length never makes up for another title, a version the source
    // tags after it included, nor a title for length.
    assert_eq!(heard("Dawn", 200_000), Heard::Contradicted);
    assert_eq!(heard("Dusk (Instrumental)", 200_000), Heard::Contradicted);
    assert_eq!(heard("Dusk", 202_100), Heard::Contradicted);
    assert_eq!(listed.heard(&file(None, Some(200_000))), Heard::Unknown);
    let unmeasured = MbListedTrack {
        length_ms: None,
        ..listed
    };
    assert_eq!(
        unmeasured.heard(&file(Some("Dusk"), Some(200_000))),
        Heard::Unknown
    );
}
