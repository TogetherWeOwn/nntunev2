use std::collections::HashSet;

use nntune_ingest::matching::{
    mb_search_url, pick_release_mbid, validate_match_query, MbSearchHit,
};

const CORRECT: &str = "aaaaaaaa-1111-4111-8111-111111111111";
const CORRECT_ALT: &str = "bbbbbbbb-2222-4222-8222-222222222222";
const WRONG_ARTIST: &str = "cccccccc-3333-4333-8333-333333333333";
const STUDIO: &str = "dddddddd-4444-4444-8444-444444444444";
const LIVE: &str = "eeeeeeee-5555-4555-8555-555555555555";

const LONG_ARTIST: &str = "The International Noise Conspiracy Orchestra Collective";
const LONG_ARTIST_GO: &str = "The International Noise Conspiracy Orchestra Collective - Go";

fn hit(mbid: &str, title: &str, artist_name: Option<&str>, score: f32) -> MbSearchHit {
    MbSearchHit {
        mbid: mbid.to_string(),
        title: title.to_string(),
        score,
        artist_mbid: None,
        artist_name: artist_name.map(str::to_string),
    }
}

fn hex_val(byte: u8) -> u8 {
    match byte {
        b'0'..=b'9' => byte - b'0',
        b'a'..=b'f' => byte - b'a' + 10,
        b'A'..=b'F' => byte - b'A' + 10,
        _ => panic!("invalid percent-encoding in URL"),
    }
}

fn retrieval_q(query: &str) -> String {
    let url = mb_search_url(query);
    let encoded = url
        .strip_prefix("https://mb-api.invalid/v1/mb/search?type=release&q=")
        .unwrap_or_else(|| panic!("search URL must pin type=release and carry q=: {url}"));
    let bytes = encoded.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            out.push(hex_val(bytes[i + 1]) * 16 + hex_val(bytes[i + 2]));
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).expect("decoded q= must be UTF-8")
}

fn normalized(raw: &str) -> String {
    raw.to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn trigrams(normalized_text: &str) -> HashSet<String> {
    let mut grams = HashSet::new();
    for word in normalized_text.split_whitespace() {
        let padded: Vec<char> = format!("  {word} ").chars().collect();
        for window in padded.windows(3) {
            grams.insert(window.iter().collect());
        }
    }
    grams
}

fn trigram_similarity(a: &str, b: &str) -> f32 {
    let (ga, gb) = (trigrams(&normalized(a)), trigrams(&normalized(b)));
    if ga.is_empty() || gb.is_empty() {
        return 0.0;
    }
    let shared = ga.intersection(&gb).count() as f32;
    let union = ga.union(&gb).count() as f32;
    shared / union
}

fn fake_title_search(sent_q: &str, catalogue: &[MbSearchHit]) -> Vec<MbSearchHit> {
    catalogue
        .iter()
        .filter_map(|entry| {
            let score = trigram_similarity(sent_q, &entry.title);
            (score >= 0.3).then(|| {
                let mut found = entry.clone();
                found.score = score;
                found
            })
        })
        .collect()
}

fn retrieve_then_pick(
    original: &str,
    catalogue: &[MbSearchHit],
) -> (Vec<MbSearchHit>, Option<String>) {
    let sent = retrieval_q(original);
    let hits = fake_title_search(&sent, catalogue);
    let picked = pick_release_mbid(original, &hits);
    (hits, picked)
}

fn retrieved_mbids(hits: &[MbSearchHit]) -> Vec<&str> {
    hits.iter().map(|h| h.mbid.as_str()).collect()
}

#[test]
fn artist_heavy_identity_retrieves_by_short_album_title_alone() {
    assert!(
        validate_match_query(LONG_ARTIST_GO).is_some(),
        "fixture must be a query the caller would actually send"
    );
    let sent = retrieval_q(LONG_ARTIST_GO);
    assert_eq!(
        normalized(&sent),
        "go",
        "retrieval q={sent:?}: a title-only search must be sent the album \
         title, not the whole Artist - Album identity"
    );

    let catalogue = vec![
        hit(WRONG_ARTIST, "Go", Some("Someone Else Entirely"), 0.0),
        hit(CORRECT, "Go", Some(LONG_ARTIST), 0.0),
    ];
    for (query, expected_q, expected_mbid) in [
        (
            "The International Noise Conspiracy Orchestra Collective \u{2013} Go",
            "Go",
            Some(CORRECT),
        ),
        (
            "The International Noise Conspiracy Orchestra Collective\u{2013}Go",
            "The International Noise Conspiracy Orchestra Collective\u{2013}Go",
            None,
        ),
    ] {
        assert!(validate_match_query(query).is_some());
        let (_, picked) = retrieve_then_pick(query, &catalogue);
        assert_eq!(picked.as_deref(), expected_mbid, "query {query:?}");
        assert_eq!(retrieval_q(query), expected_q, "query {query:?}");
    }
}

#[test]
fn album_extraction_preserves_edition_text() {
    for (query, expected) in [
        (
            "The International Noise Conspiracy Orchestra Collective - Go (Live)",
            "go live",
        ),
        ("Artist - Album (Deluxe Edition)", "album deluxe edition"),
        ("Artist - Album [Remastered]", "album remastered"),
    ] {
        let sent = retrieval_q(query);
        assert_eq!(
            normalized(&sent),
            expected,
            "query {query:?}: retrieval q={sent:?} must keep the edition \
             words — dropping them would retrieve the wrong release family"
        );
    }
}

#[test]
fn remainder_after_first_separator_is_the_album_title() {
    let sent = retrieval_q("Some Long Artist Name - Album - The Subtitle");
    assert_eq!(
        normalized(&sent),
        "album the subtitle",
        "retrieval q={sent:?}"
    );
}

#[test]
fn one_character_album_title_is_never_sent_as_an_invalid_query() {
    let sent = retrieval_q("The International Noise Conspiracy Orchestra Collective - X");
    assert!(
        validate_match_query(&sent).is_some(),
        "retrieval q={sent:?} must not be an invalid extracted query"
    );
    assert_ne!(
        normalized(&sent),
        "x",
        "retrieval q={sent:?}: the bare one-character album must not be sent"
    );
}

#[test]
fn extracted_album_retrieval_stays_percent_encoded() {
    let url = mb_search_url("Long Artist Name Here - Rock & Roll? #1");
    let encoded = url.rsplit("q=").next().expect("url carries q=");
    for raw in [' ', '&', '?', '#'] {
        assert!(
            !encoded.contains(raw),
            "q= value {encoded:?} in {url} must not contain a raw {raw:?}"
        );
    }
    let sent = retrieval_q("Long Artist Name Here - Rock & Roll? #1");
    assert_eq!(
        normalized(&sent),
        "rock roll 1",
        "retrieval q={sent:?} must be the album side even when it needs encoding"
    );
}

#[test]
fn plain_title_search_is_sent_unchanged() {
    for query in ["Animals", "dark side & more?", "Spider-Man", "21"] {
        assert_eq!(
            retrieval_q(query),
            query,
            "plain-title query {query:?} has no Artist - Album shape to extract"
        );
    }
    assert!(
        mb_search_url("dark side & more?").ends_with("dark%20side%20%26%20more%3F"),
        "plain-title percent-encoding must not change"
    );
}

#[test]
fn artist_heavy_query_retrieves_the_short_album_and_verifies_the_artist() {
    let catalogue = vec![
        hit(CORRECT, "Go", Some(LONG_ARTIST), 0.0),
        hit(WRONG_ARTIST, "Go", Some("Someone Else Entirely"), 0.0),
        hit(STUDIO, "Something Longer", Some(LONG_ARTIST), 0.0),
    ];
    let (hits, picked) = retrieve_then_pick(LONG_ARTIST_GO, &catalogue);
    assert!(
        retrieved_mbids(&hits).contains(&CORRECT),
        "the correct short album exists in the mirror and must be \
         retrieved; got {hits:?}"
    );
    assert_eq!(
        picked.as_deref(),
        Some(CORRECT),
        "with the candidate retrieved, the original Artist - Album \
         verification must pick it (and not the wrong-artist namesake)"
    );
}

#[test]
fn retrieved_wrong_artist_namesake_still_stays_unmatched() {
    let catalogue = vec![hit(WRONG_ARTIST, "Go", Some("Someone Else Entirely"), 0.0)];
    let (hits, picked) = retrieve_then_pick(LONG_ARTIST_GO, &catalogue);
    assert!(
        retrieved_mbids(&hits).contains(&WRONG_ARTIST),
        "title-only retrieval should surface the namesake; got {hits:?}"
    );
    assert_eq!(
        picked, None,
        "a title match by the wrong artist must never be accepted: \
         retrieval widened, verification did not"
    );
}

#[test]
fn two_distinct_releases_for_the_identity_still_stay_unmatched() {
    let catalogue = vec![
        hit(CORRECT, "Go", Some(LONG_ARTIST), 0.0),
        hit(CORRECT_ALT, "Go", Some(LONG_ARTIST), 0.0),
        hit(WRONG_ARTIST, "Go", Some("Someone Else Entirely"), 0.0),
    ];
    let (hits, picked) = retrieve_then_pick(LONG_ARTIST_GO, &catalogue);
    let ids = retrieved_mbids(&hits);
    assert!(
        ids.contains(&CORRECT) && ids.contains(&CORRECT_ALT),
        "both same-artist releases should be retrieved; got {hits:?}"
    );
    assert_eq!(
        picked, None,
        "several distinct releases match the full identity: ambiguous \
         stays unmatched rather than guessing by title score"
    );
}

#[test]
fn edition_identity_retrieves_and_picks_the_edition_not_the_studio_release() {
    let original = "The International Noise Conspiracy Orchestra Collective - Go (Live)";
    let catalogue = vec![
        hit(STUDIO, "Go", Some(LONG_ARTIST), 0.0),
        hit(LIVE, "Go (Live)", Some(LONG_ARTIST), 0.0),
    ];
    let (hits, picked) = retrieve_then_pick(original, &catalogue);
    assert!(
        retrieved_mbids(&hits).contains(&LIVE),
        "the live release must be retrieved for a live identity; got {hits:?}"
    );
    assert_eq!(
        picked.as_deref(),
        Some(LIVE),
        "edition-preserving retrieval + full-identity verification must \
         land on the live release, never the studio one"
    );
}
