use super::import::Decoded;
use super::placement::{
    codes, place, At, Claim, Code, Conflict, Delivered, Doubt, Placement, Slot,
};

const REL: &str = "66ef0593-425d-44e2-9a3a-fc136ce572b5";
const OTHER: &str = "22c67b85-4770-5f14-b69b-a153437cbf2b";

fn audio(n: u8, bits: u8) -> Decoded {
    Decoded {
        sha256: [n; 32],
        sample_rate: 48_000,
        bits_per_sample: bits,
        channels: 2,
        channel_mask: None,
        samples: 5_901_743,
    }
}

/// Busted Guitar (JAZZ) as MusicBrainz lists it, with each original approved
/// at its own position when `approved`.
fn album(approved: bool) -> Vec<Slot> {
    let listed = [(1, "1 (jazz)", 122_976), (2, "2 (jazz)", 164_088)];
    let listed = listed
        .into_iter()
        .chain([(3, "3 (jazz)", 162_168), (4, "4 (jazz)", 256_464)]);
    listed
        .map(|(track, title, ms)| Slot {
            at: (1, track),
            recording: format!("recording-{track}"),
            title: title.into(),
            printed: None,
            length_ms: Some(ms),
            approved: approved.then(|| audio(track as u8, 24)),
        })
        .collect()
}

fn file(audio: Option<Decoded>, title: Option<&str>, length_ms: u32) -> Delivered {
    Delivered {
        audio,
        tags: title
            .map(|t| ("TITLE".into(), t.into()))
            .into_iter()
            .collect(),
        length_ms: Some(length_ms),
        sounds_like: None,
    }
}

fn verdict(slots: &[Slot], at: At, file: &Delivered) -> Placement {
    place(REL, slots, &[], at, file)
}

#[test]
fn a_wrong_recording_never_fills_a_position_whatever_its_tags_length_or_fingerprint_say() {
    // P-tags3as2: track 3's samples with track 2's tags, 1920 ms from track 2.
    let tags3as2 = file(Some(audio(3, 24)), Some("2 (jazz)"), 162_191);
    // U07: track 2's samples with track 1's tags.
    let u07 = file(Some(audio(2, 24)), Some("1 (jazz)"), 164_065);
    let (full, none) = (album(true), album(false));
    let audio_of = |at| Placement::Block(Conflict::AudioOf(at));
    assert_eq!(verdict(&full, (1, 2), &tags3as2), audio_of((1, 3)));
    assert_eq!(verdict(&full, (1, 1), &u07), audio_of((1, 2)));
    let nominated = Placement::Review(Doubt::NothingApproved);
    assert_eq!(verdict(&none, (1, 2), &tags3as2), nominated);
    assert_eq!(
        verdict(&none, (1, 1), &u07),
        Placement::Block(Conflict::Length)
    );
    let unread = Delivered {
        audio: None,
        ..tags3as2.clone()
    };
    assert_eq!(
        verdict(&full, (1, 2), &unread),
        Placement::Review(Doubt::Unverified)
    );
    // A fingerprint that hears track 3 holds the file; one that hears track 2
    // proves nothing either.
    let heard = |at| Delivered {
        sounds_like: Some(at),
        ..tags3as2.clone()
    };
    let sounds_like = Placement::Review(Doubt::SoundsLike((1, 3)));
    assert_eq!(verdict(&none, (1, 2), &heard((1, 3))), sounds_like);
    assert_eq!(verdict(&none, (1, 2), &heard((1, 2))), nominated);
    // An owner who approved track 3's samples at 2 as well cannot place them there.
    let mut approved = full.clone();
    approved[1].approved = Some(audio(3, 24));
    assert_eq!(verdict(&approved, (1, 2), &tags3as2), audio_of((1, 3)));
    assert_eq!(
        verdict(&full, (1, 5), &tags3as2),
        Placement::Block(Conflict::NotListed)
    );
}

#[test]
fn only_the_exact_approved_samples_prove_a_position_and_only_that_one() {
    let full = album(true);
    let original = file(Some(audio(1, 24)), Some("1 (jazz)"), 122_953);
    let Placement::Place(proof) = verdict(&full, (1, 1), &original) else {
        panic!("the approved samples at their own position")
    };
    assert!(proof.holds(REL, (1, 1), Some(&audio(1, 24))));
    assert!(
        !proof.holds(REL, (1, 1), Some(&audio(9, 24))),
        "approval changed"
    );
    assert!(!proof.holds(REL, (1, 1), None), "approval withdrawn");
    assert!(
        !proof.holds(REL, (1, 2), Some(&audio(1, 24))),
        "another position"
    );
    assert!(
        !proof.holds(OTHER, (1, 1), Some(&audio(1, 24))),
        "another edition"
    );
    // R12-b: Sonari's remaster label on the approved samples; and no tags at all.
    let remaster = file(
        Some(audio(1, 24)),
        Some("1 (jazz) (Remastered 2022)"),
        122_999,
    );
    assert!(matches!(
        verdict(&full, (1, 1), &remaster),
        Placement::Place(_)
    ));
    let untagged = file(Some(audio(1, 24)), None, 122_953);
    assert!(matches!(
        verdict(&full, (1, 1), &untagged),
        Placement::Place(_)
    ));
    // R12-d: track 2's own samples whose title names track 1.
    let retitled = file(Some(audio(2, 24)), Some("1 (jazz)"), 164_065);
    let title_of = Placement::Block(Conflict::Title(Some((1, 1))));
    assert_eq!(verdict(&full, (1, 2), &retitled), title_of);
    let instrumental = file(Some(audio(1, 24)), Some("1 (jazz) (Instrumental)"), 122_953);
    let unlisted = Placement::Block(Conflict::Title(None));
    assert_eq!(verdict(&full, (1, 1), &instrumental), unlisted);
    // P-16bit and P-lowbit sound like track 1, and are other samples.
    let changed = [audio(1, 16), audio(101, 24)].map(|a| Delivered {
        sounds_like: Some((1, 1)),
        ..file(Some(a), Some("1 (jazz)"), 122_953)
    });
    for changed in &changed {
        let apart = Placement::Review(Doubt::NotTheApprovedAudio);
        assert_eq!(verdict(&full, (1, 1), changed), apart);
        let nominated = Placement::Review(Doubt::NothingApproved);
        assert_eq!(verdict(&album(false), (1, 1), changed), nominated);
    }
    // The same samples on another edition prove nothing there.
    let other = place(OTHER, &album(false), &[], (1, 1), &original);
    assert_eq!(other, Placement::Review(Doubt::NothingApproved));
}

#[test]
fn two_discs_with_the_same_title_and_length_are_told_apart_by_their_samples_alone() {
    let (first, second) = (audio(21, 24), audio(22, 24));
    let intro = |at: At, recording: &str, approved| Slot {
        at,
        recording: recording.into(),
        title: "Intro".into(),
        printed: None,
        length_ms: Some(60_000),
        approved,
    };
    let full = [
        intro((1, 1), "intro-1", Some(first)),
        intro((2, 1), "intro-2", Some(second)),
    ];
    let bare = [
        intro((1, 1), "intro-1", None),
        intro((2, 1), "intro-2", None),
    ];
    let disc_two = file(Some(second), Some("Intro"), 60_000);
    let audio_of = Placement::Block(Conflict::AudioOf((2, 1)));
    assert_eq!(verdict(&full, (1, 1), &disc_two), audio_of);
    assert!(matches!(
        verdict(&full, (2, 1), &disc_two),
        Placement::Place(_)
    ));
    for at in [(1, 1), (2, 1)] {
        assert_eq!(
            verdict(&bare, at, &disc_two),
            Placement::Review(Doubt::NothingApproved)
        );
    }
    // One recording the edition repeats on both discs, approved at each.
    let repeated = [
        intro((1, 1), "intro", Some(second)),
        intro((2, 1), "intro", Some(second)),
    ];
    for at in [(1, 1), (2, 1)] {
        assert!(matches!(
            verdict(&repeated, at, &disc_two),
            Placement::Place(_)
        ));
    }
}

#[test]
fn a_printed_title_fills_only_its_own_position_and_never_stands_in_for_the_samples() {
    // (track, recording, its title, the title printed there)
    let slots = |listed: &[(u32, &str, &str, Option<&str>)]| -> Vec<Slot> {
        let slot = |&(track, recording, title, printed): &(u32, &str, &str, Option<&str>)| Slot {
            at: (1, track),
            recording: recording.into(),
            title: title.into(),
            printed: printed.map(Into::into),
            length_ms: None,
            approved: Some(audio(track as u8, 24)),
        };
        listed.iter().map(slot).collect()
    };
    // The samples approved at `track`, tagged `title`.
    let tagged = |slots: &[Slot], track: u32, title: &str| {
        let approved = slots[track as usize - 1].approved;
        verdict(slots, (1, track), &file(approved, Some(title), 0))
    };
    let placed =
        |slots: &[Slot], track, title| matches!(tagged(slots, track, title), Placement::Place(_));
    let not_here =
        |other: Option<u32>| Placement::Block(Conflict::Title(other.map(|track| (1, track))));

    let ledger = slots(&[
        (1, "lantern", "Lantern", Some("Night Ledger (Clean)")),
        (2, "harbour", "Harbour", Some("Harbour")),
        (3, "harbour", "Harbour", Some("Harbour\u{2019}s Return")),
    ]);
    assert!(placed(&ledger, 1, "night  ledger (clean)"));
    assert!(placed(&ledger, 1, "Lantern"));
    // The label is part of what is printed, so the other version is refused.
    for other in ["Night Ledger (Explicit)", "Night Ledger", "Day Ledger"] {
        assert_eq!(tagged(&ledger, 1, other), not_here(None), "{other}");
    }
    assert_eq!(
        tagged(&ledger, 2, "Night Ledger (Clean)"),
        not_here(Some(1))
    );
    // One recording at two positions, each printing its own title.
    assert!(placed(&ledger, 3, "Harbour's Return"));
    assert_eq!(tagged(&ledger, 2, "Harbour's Return"), not_here(Some(3)));

    // A title the mirror does not confirm is not there to compare with.
    let unconfirmed = slots(&[(1, "lantern", "Lantern", None)]);
    assert_eq!(
        tagged(&unconfirmed, 1, "Night Ledger (Clean)"),
        not_here(None)
    );

    // A title two recordings print, or one prints and another is called, names neither.
    let shared = slots(&[
        (1, "first", "Interlude I", Some("Interlude")),
        (2, "second", "Interlude II", Some("Interlude")),
        (3, "coda", "Coda", Some("Interlude I")),
    ]);
    assert_eq!(tagged(&shared, 1, "Interlude"), not_here(Some(2)));
    assert_eq!(tagged(&shared, 2, "Interlude"), not_here(Some(1)));
    assert_eq!(tagged(&shared, 3, "Interlude I"), not_here(Some(1)));

    let wrong = file(Some(audio(99, 24)), Some("Night Ledger (Clean)"), 0);
    let apart = Placement::Review(Doubt::NotTheApprovedAudio);
    assert_eq!(verdict(&ledger, (1, 1), &wrong), apart);
}

#[test]
fn every_value_of_every_claim_is_read_on_its_own_and_one_that_does_not_read_holds_the_file() {
    const REC1: &str = "5e3a1b7c-1d2e-4f60-8a9b-0c1d2e3f4a51";
    const REC2: &str = "5e3a1b7c-1d2e-4f60-8a9b-0c1d2e3f4a52";
    let slots: Vec<_> = [(1, "Dawn", REC1), (2, "Dusk", REC2)]
        .into_iter()
        .map(|(track, title, recording)| Slot {
            at: (1, track),
            recording: recording.into(),
            title: title.into(),
            printed: None,
            length_ms: Some(122_976),
            approved: Some(audio(track as u8, 24)),
        })
        .collect();
    let dawn = |tags: &[(&str, &str)]| Delivered {
        audio: Some(audio(1, 24)),
        tags: tags
            .iter()
            .map(|(n, v)| (n.to_string(), v.to_string()))
            .collect(),
        length_ms: Some(122_953),
        sounds_like: None,
    };
    let at = |tags: &[(&str, &str)], misnamed: &[Code]| {
        place(REL, &slots, misnamed, (1, 1), &dawn(tags))
    };
    let placed = |tags: &[(&str, &str)]| matches!(at(tags, &[]), Placement::Place(_));
    let claim = |c| Placement::Block(Conflict::Claim(c));
    let unread = |c| Placement::Review(Doubt::Unreadable(c));
    let upper = REL.to_ascii_uppercase();
    let (long, padded) = ("9".repeat(4301), format!("{}1", "0".repeat(4300)));
    // Claims that fit, a blank value and none at all.
    for fits in [
        &[
            ("TITLE", "Dawn"),
            ("DISCNUMBER", "1"),
            ("TRACKNUMBER", "1/2"),
            ("ISRC", "XX-CLM-26-00001"),
        ][..],
        &[
            ("MUSICBRAINZ_ALBUMID", upper.as_str()),
            ("musicbrainz_trackid", REC1),
        ],
        &[
            ("TRACKNUMBER", padded.as_str()),
            ("DISCNUMBER", "01 / 1"),
            ("TRACKNUMBER", ""),
        ],
        &[
            ("MUSICBRAINZ_RELEASETRACKID", REC2),
            ("BARCODE", "0000000000099"),
        ],
        &[],
    ] {
        assert!(placed(fits), "{fits:?}");
    }
    // A conflicting value conflicts in either order, beside one that fits.
    for (tags, c) in [
        (&[("DISCNUMBER", "1"), ("DISCNUMBER", "2")][..], Claim::Disc),
        (&[("DISCNUMBER", "2"), ("discnumber", "1")], Claim::Disc),
        (&[("DISCNUMBER", long.as_str())], Claim::Disc),
        (&[("TRACKNUMBER", "2")], Claim::Track),
        (&[("MUSICBRAINZ_ALBUMID", OTHER)], Claim::Release),
        (
            &[("MUSICBRAINZ_TRACKID", REC1), ("MUSICBRAINZ_TRACKID", REC2)],
            Claim::Recording,
        ),
        // A conflict holds the file for good even beside an unreadable value.
        (&[("ISRC", "XX"), ("TRACKNUMBER", "3")], Claim::Track),
    ] {
        assert_eq!(at(tags, &[]), claim(c), "{tags:?}");
    }
    for tags in [
        &[("TITLE", "Dawn"), ("TITLE", "Dusk")],
        &[("TITLE", "Dusk"), ("TITLE", "Dawn")],
    ] {
        assert_eq!(
            at(tags, &[]),
            Placement::Block(Conflict::Title(Some((1, 2))))
        );
    }
    // A value that does not read as its claim is never taken as absent.
    for (tags, c) in [
        (&[("ISRC", "XX")][..], Claim::Isrc),
        (&[("TRACKNUMBER", "\u{b2}")], Claim::Track),
        (&[("TRACKNUMBER", "1/")], Claim::Track),
        (&[("DISCNUMBER", "1 1")], Claim::Disc),
        (&[("UPC", "12345")], Claim::Barcode),
        (
            &[("MUSICBRAINZ_RELEASETRACKID", "track 1")],
            Claim::ReleaseTrack,
        ),
    ] {
        assert_eq!(at(tags, &[]), unread(c), "{tags:?}");
    }
    // Codes name something else only when the mirror says so, in either order.
    for tags in [
        &[("BARCODE", "0000000000017"), ("UPC", "000000000024")][..],
        &[("UPC", "000000000024"), ("BARCODE", "0000000000017")],
    ] {
        let asked = codes(REL, &slots, (1, 1), &dawn(tags));
        let code = |n: &str| Code {
            claim: Claim::Barcode,
            code: format!("000000000000{n}"),
            of: REL.into(),
        };
        assert_eq!(asked.len(), 2);
        assert!(asked.contains(&code("17")) && asked.contains(&code("24")));
        assert!(placed(tags));
        assert_eq!(at(tags, &[code("24")]), claim(Claim::Barcode));
    }
    let isrc = [("ISRC", "XXCLM2600002")];
    let [named] = &codes(REL, &slots, (1, 1), &dawn(&isrc))[..] else {
        panic!("one ISRC for this recording");
    };
    assert_eq!(
        (named.code.as_str(), named.of.as_str()),
        ("XXCLM2600002", REC1)
    );
    assert_eq!(at(&isrc, std::slice::from_ref(named)), claim(Claim::Isrc));
    // Claims hold a file even where nothing is approved; they never place one.
    let bare: Vec<_> = slots
        .iter()
        .map(|s| Slot {
            approved: None,
            ..s.clone()
        })
        .collect();
    let tags = dawn(&[("DISCNUMBER", "2")]);
    assert_eq!(place(REL, &bare, &[], (1, 1), &tags), claim(Claim::Disc));
    let clean = dawn(&[("DISCNUMBER", "1")]);
    let nominated = Placement::Review(Doubt::NothingApproved);
    assert_eq!(place(REL, &bare, &[], (1, 1), &clean), nominated);
}
