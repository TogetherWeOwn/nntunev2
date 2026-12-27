use nntune_ingest::matching::{derive_upload_query, pick_release_mbid, MbSearchHit};

const STUDIO: &str = "aaaaaaaa-1111-4111-8111-111111111111";
const LIVE: &str = "bbbbbbbb-2222-4222-8222-222222222222";
const LIVE_ALT: &str = "cccccccc-3333-4333-8333-333333333333";
const OTHER: &str = "dddddddd-4444-4444-8444-444444444444";

fn subjects(first: &str) -> Vec<String> {
    vec![first.to_string()]
}

fn hit(mbid: &str, title: &str, artist_name: Option<&str>, score: f32) -> MbSearchHit {
    MbSearchHit {
        mbid: mbid.to_string(),
        title: title.to_string(),
        score,
        artist_mbid: None,
        artist_name: artist_name.map(str::to_string),
    }
}

fn studio_hit() -> MbSearchHit {
    hit(STUDIO, "Album", Some("Artist"), 0.99)
}

fn live_hit() -> MbSearchHit {
    hit(LIVE, "Album (Live)", Some("Artist"), 0.8)
}

#[test]
fn live_suffix_survives_bracket_counter() {
    let s = subjects(r#"Artist - Album (Live) [01/05] - "01.flac" yEnc (1/3)"#);
    assert_eq!(
        derive_upload_query(&s).as_deref(),
        Some("Artist - Album (Live)"),
        "the numeric counter is stripped but (Live) is release identity"
    );
}

#[test]
fn malformed_counter_look_alikes_are_preserved() {
    for (subject, expected) in [
        (
            r#"Artist - Album [aa/bb] - "01.flac""#,
            "Artist - Album [aa/bb]",
        ),
        (
            r#"Artist - Album [01/] - "01.flac""#,
            "Artist - Album [01/]",
        ),
        (
            r#"Artist - Album [/05] - "01.flac""#,
            "Artist - Album [/05]",
        ),
        (
            r#"Artist - Album [1/2/3] - "01.flac""#,
            "Artist - Album [1/2/3]",
        ),
        (
            r#"Artist - Album [01/05 Live] - "01.flac""#,
            "Artist - Album [01/05 Live]",
        ),
    ] {
        assert_eq!(
            derive_upload_query(&subjects(subject)).as_deref(),
            Some(expected),
            "subject {subject:?}: only a clean digits/digits group is stripped"
        );
    }
}

#[test]
fn repeated_and_stacked_counters_all_strip() {
    let s = subjects(r#"Artist - Album [01/05] [02/05] - "01.flac""#);
    assert_eq!(
        derive_upload_query(&s).as_deref(),
        Some("Artist - Album"),
        "repeated same-form counters strip one after another"
    );
    let s = subjects(r#"Artist - Album [123/456] (1/3) [2/2] - "01.flac""#);
    assert_eq!(
        derive_upload_query(&s).as_deref(),
        Some("Artist - Album"),
        "mixed bracket/paren counters stack and all strip"
    );
    let s = subjects("Artist - Album yEnc [01/05]");
    assert_eq!(
        derive_upload_query(&s).as_deref(),
        Some("Artist - Album"),
        "a counter after yEnc still leaves yEnc trailing, and it strips too"
    );
}

#[test]
fn empty_and_identity_free_subjects_derive_no_query() {
    assert_eq!(derive_upload_query(&[]), None, "no subjects at all");
    assert_eq!(derive_upload_query(&subjects("")), None, "empty subject");
    assert_eq!(
        derive_upload_query(&subjects("   ")),
        None,
        "whitespace-only subject"
    );
    assert_eq!(
        derive_upload_query(&subjects(r#""only.flac" yEnc"#)),
        None,
        "nothing before the quoted file name"
    );
    assert_eq!(
        derive_upload_query(&subjects(r#"[01/05] - "01.flac""#)),
        None,
        "a counter alone is not a release identity"
    );
    assert_eq!(
        derive_upload_query(&subjects(r#"A [01/05] - "01.flac""#)),
        None,
        "one surviving character is under the query length floor"
    );
    assert_eq!(
        derive_upload_query(&subjects("Ar\u{1}tist - Album [01/05]")),
        None,
        "a control character invalidates the derived query"
    );
}

#[test]
fn live_subject_picks_the_live_release_not_the_studio_one() {
    for (subject, expected_query, expected_mbid) in [
        (
            r#"Artist - Album (Live) [01/05] - "01.flac" yEnc (1/3)"#,
            "Artist - Album (Live)",
            Some(LIVE),
        ),
        (
            r#"Artist - Album (Live 1997/98) [01/05] - "01.flac" yEnc (1/3)"#,
            "Artist - Album (Live 1997/98)",
            None,
        ),
    ] {
        let query =
            derive_upload_query(&subjects(subject)).expect("live subject must derive a query");
        for hits in [[studio_hit(), live_hit()], [live_hit(), studio_hit()]] {
            assert_eq!(
                pick_release_mbid(&query, &hits).as_deref(),
                expected_mbid,
                "subject {subject:?} produced query {query:?}"
            );
        }
        assert_eq!(query, expected_query, "subject {subject:?}");
    }
}

#[test]
fn live_subject_with_only_a_studio_candidate_stays_unmatched() {
    let query = derive_upload_query(&subjects(r#"Artist - Album (Live) [01/05] - "01.flac""#))
        .expect("live subject must derive a query");
    assert_eq!(
        pick_release_mbid(&query, &[studio_hit()]),
        None,
        "query {query:?}: no live candidate means unmatched, not studio"
    );
}

#[test]
fn live_subject_with_two_live_releases_stays_unmatched() {
    let query = derive_upload_query(&subjects(r#"Artist - Album (Live) [01/05] - "01.flac""#))
        .expect("live subject must derive a query");
    let hits = vec![
        studio_hit(),
        live_hit(),
        hit(LIVE_ALT, "Album (Live)", Some("Artist"), 0.79),
    ];
    assert_eq!(
        pick_release_mbid(&query, &hits),
        None,
        "two distinct live releases are ambiguous: unmatched, not studio"
    );
}

#[test]
fn remastered_plain_title_subject_picks_the_remaster_not_the_plain_album() {
    let query = derive_upload_query(&subjects(r#"Album [Remastered] [01/05] - "01.flac""#))
        .expect("remastered subject must derive a query");
    let hits = vec![
        hit(STUDIO, "Album", None, 0.99),
        hit(OTHER, "Album (Remastered)", None, 0.8),
    ];
    assert_eq!(
        pick_release_mbid(&query, &hits).as_deref(),
        Some(OTHER),
        "query {query:?} must select the remastered release"
    );
}

#[test]
fn counter_only_studio_subject_still_picks_the_studio_release() {
    let query = derive_upload_query(&subjects(
        r#"Artist - Album [01/05] - "01.flac" yEnc (1/3)"#,
    ))
    .expect("counter-only subject must derive a query");
    let hits = vec![live_hit(), studio_hit()];
    assert_eq!(
        pick_release_mbid(&query, &hits).as_deref(),
        Some(STUDIO),
        "query {query:?} is the plain studio identity and picks studio"
    );
}
