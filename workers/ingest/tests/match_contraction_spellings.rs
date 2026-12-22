use nntune_ingest::matching::{derive_upload_query, pick_release_mbid, MbSearchHit};

const MBID_A: &str = "aaaaaaaa-1111-4111-8111-111111111111";
const MBID_B: &str = "bbbbbbbb-2222-4222-8222-222222222222";
const MBID_C: &str = "cccccccc-3333-4333-8333-333333333333";

fn hit(mbid: &str, title: &str, artist_name: Option<&str>, score: f32) -> MbSearchHit {
    MbSearchHit {
        mbid: mbid.to_string(),
        title: title.to_string(),
        score,
        artist_mbid: None,
        artist_name: artist_name.map(str::to_string),
    }
}

fn plain_contraction_hit() -> MbSearchHit {
    hit(MBID_A, "Dont Stop", None, 0.99)
}

fn verified_plain_hit() -> MbSearchHit {
    hit(MBID_A, "Dont Stop", Some("Cant Sing"), 0.8)
}

#[test]
fn plain_title_ascii_apostrophe_matches_unapostrophed_spelling() {
    assert_eq!(
        pick_release_mbid("Don't Stop", &[plain_contraction_hit()]).as_deref(),
        Some(MBID_A),
        "the documented contraction title must match its plain spelling"
    );
}

#[test]
fn artist_and_title_contractions_match_plain_spellings() {
    assert_eq!(
        pick_release_mbid("Can't Sing - Don't Stop", &[verified_plain_hit()]).as_deref(),
        Some(MBID_A),
        "contractions are ignored in both artist and title comparison"
    );
    let hits = vec![hit(MBID_A, "Don't Stop", Some("Can't Sing"), 0.8)];
    assert_eq!(
        pick_release_mbid("Cant Sing - Dont Stop", &hits).as_deref(),
        Some(MBID_A),
        "a plain query must match the apostrophed hit artist and title"
    );
}

#[test]
fn contraction_hit_wins_over_a_higher_scored_decoy_regardless_of_order() {
    let decoy = || hit(MBID_B, "Different Album", Some("Cant Sing"), 0.99);
    let hits = vec![decoy(), verified_plain_hit()];
    assert_eq!(
        pick_release_mbid("Can't Sing - Don't Stop", &hits).as_deref(),
        Some(MBID_A),
        "the contraction-equivalent release is the pick, not the decoy"
    );
    let hits_rev = vec![verified_plain_hit(), decoy()];
    assert_eq!(
        pick_release_mbid("Can't Sing - Don't Stop", &hits_rev).as_deref(),
        Some(MBID_A),
        "the contraction pick must not depend on wire order"
    );
}

#[test]
fn contraction_subject_derives_and_picks_the_plain_spelled_release() {
    let subjects = vec![r#"Can't Sing - Don't Stop [01/05] - "01.flac" yEnc (1/3)"#.to_string()];
    let query = derive_upload_query(&subjects).expect("contraction subject must derive a query");
    assert_eq!(
        pick_release_mbid(&query, &[verified_plain_hit()]).as_deref(),
        Some(MBID_A),
        "query {query:?} must match the plain-spelled artist/title hit"
    );
}

#[test]
fn separate_words_never_merge_into_one_word() {
    let hits = vec![hit(MBID_A, "Abcd", None, 0.99)];
    assert_eq!(
        pick_release_mbid("Ab Cd", &hits),
        None,
        "the two words `ab cd` are not the one word `abcd`"
    );
    let hits = vec![hit(MBID_A, "Ab Cd", None, 0.99)];
    assert_eq!(
        pick_release_mbid("Abcd", &hits),
        None,
        "the one word `abcd` is not the two words `ab cd`"
    );
}

#[test]
fn other_punctuation_still_marks_a_word_boundary() {
    let merged = vec![hit(MBID_A, "Abcd", None, 0.99)];
    for query in ["Ab-Cd", "Ab.Cd", "Ab, Cd", "Ab/Cd"] {
        assert_eq!(
            pick_release_mbid(query, &merged),
            None,
            "query {query:?}: non-apostrophe punctuation never merges words"
        );
    }
    let separated = vec![hit(MBID_A, "Ab-Cd", None, 0.99)];
    assert_eq!(
        pick_release_mbid("Abcd", &separated),
        None,
        "one-word query must not match a hyphen-separated title"
    );
}

#[test]
fn other_punctuation_still_separates_like_a_space() {
    let hits = vec![hit(MBID_A, "Ab Cd", None, 0.99)];
    assert_eq!(
        pick_release_mbid("Ab-Cd", &hits).as_deref(),
        Some(MBID_A),
        "a hyphen boundary still equals a space boundary"
    );
}

#[test]
fn wrong_artist_still_rejects_a_contraction_title_match() {
    let hits = vec![hit(MBID_A, "Dont Stop", Some("Another Band"), 0.8)];
    assert_eq!(
        pick_release_mbid("Can't Sing - Don't Stop", &hits),
        None,
        "a contraction-equivalent title with the wrong artist must reject"
    );
    assert_eq!(
        pick_release_mbid("Can T Sing - Don't Stop", &[verified_plain_hit()]),
        None,
        "spaced artist fragments must not merge into the contraction"
    );
}

#[test]
fn distinct_releases_both_matching_via_contractions_are_ambiguous() {
    let hits = vec![
        hit(MBID_A, "Dont Stop", Some("Cant Sing"), 0.8),
        hit(MBID_C, "Don't Stop", Some("Can't Sing"), 0.79),
    ];
    assert_eq!(
        pick_release_mbid("Cant Sing - Dont Stop", &hits),
        None,
        "two distinct contraction-equivalent releases must stay unpicked"
    );
    let hits_rev = vec![
        hit(MBID_C, "Don't Stop", Some("Can't Sing"), 0.79),
        hit(MBID_A, "Dont Stop", Some("Cant Sing"), 0.8),
    ];
    assert_eq!(
        pick_release_mbid("Cant Sing - Dont Stop", &hits_rev),
        None,
        "ambiguity must not depend on wire order"
    );
}

#[test]
fn edition_suffix_still_distinguishes_contraction_titles() {
    let hits = vec![hit(MBID_A, "Dont Stop", Some("Artist"), 0.8)];
    assert_eq!(
        pick_release_mbid("Artist - Don't Stop (Live)", &hits),
        None,
        "a live-edition query must not fall back to the plain release"
    );
}
