use nntune_ingest::matching::{pick_release_mbid, MbSearchHit};

const MBID_A: &str = "aaaaaaaa-1111-4111-8111-111111111111";
const MBID_B: &str = "bbbbbbbb-2222-4222-8222-222222222222";
const MBID_C: &str = "cccccccc-3333-4333-8333-333333333333";

fn hit(mbid: &str, score: f32) -> MbSearchHit {
    hit_titled(mbid, "Album", score)
}

fn hit_titled(mbid: &str, title: &str, score: f32) -> MbSearchHit {
    MbSearchHit {
        mbid: mbid.to_string(),
        title: title.to_string(),
        score,
        artist_mbid: None,
        artist_name: None,
    }
}

fn hit_by(mbid: &str, title: &str, artist: &str, score: f32) -> MbSearchHit {
    MbSearchHit {
        mbid: mbid.to_string(),
        title: title.to_string(),
        score,
        artist_mbid: Some("dddddddd-4444-4444-8444-444444444444".to_string()),
        artist_name: Some(artist.to_string()),
    }
}

#[test]
fn near_tied_below_floor_runner_up_rejects() {
    let hits = vec![hit(MBID_A, 0.65), hit(MBID_B, 0.59)];
    assert_eq!(
        pick_release_mbid("Album", &hits),
        None,
        "a below-floor runner-up 0.06 behind must block the pick"
    );
    let hits_rev = vec![hit(MBID_B, 0.59), hit(MBID_A, 0.65)];
    assert_eq!(
        pick_release_mbid("Album", &hits_rev),
        None,
        "the below-floor near-tie rejection must not depend on wire order"
    );
}

#[test]
fn exact_margin_below_floor_runner_up_rejects() {
    let hits = vec![hit(MBID_A, 0.65), hit(MBID_B, 0.55)];
    assert_eq!(
        pick_release_mbid("Album", &hits),
        None,
        "a lead of exactly the margin over a below-floor rival must reject"
    );
}

#[test]
fn normalized_title_below_floor_runner_up_rejects() {
    let hits = vec![hit(MBID_A, 0.65), hit_titled(MBID_B, "album!", 0.59)];
    assert_eq!(
        pick_release_mbid("Album", &hits),
        None,
        "a normalized-title rival below the floor must still block the pick"
    );
}

#[test]
fn nearest_runner_up_governs_not_the_lowest_hit() {
    let hits = vec![hit(MBID_C, 0.3), hit(MBID_A, 0.65), hit(MBID_B, 0.59)];
    assert_eq!(
        pick_release_mbid("Album", &hits),
        None,
        "the nearest below-floor rival must govern the margin comparison"
    );
}

#[test]
fn clear_lead_over_below_floor_runner_up_accepts() {
    let hits = vec![hit(MBID_B, 0.59), hit(MBID_A, 0.9)];
    assert_eq!(
        pick_release_mbid("Album", &hits).as_deref(),
        Some(MBID_A),
        "a 0.31 lead over a below-floor rival must admit the top pick"
    );
    let just_beyond = vec![hit(MBID_A, 0.71), hit(MBID_B, 0.59)];
    assert_eq!(
        pick_release_mbid("Album", &just_beyond).as_deref(),
        Some(MBID_A),
        "a lead beyond the margin over a below-floor rival must admit the pick"
    );
}

#[test]
fn top_below_floor_never_wins_even_with_clear_lead() {
    let hits = vec![hit(MBID_A, 0.59), hit(MBID_B, 0.3)];
    assert_eq!(
        pick_release_mbid("Album", &hits),
        None,
        "no hit below the floor may win, however clear its lead"
    );
}

#[test]
fn malformed_mbid_runner_up_does_not_block() {
    let hits = vec![hit("not-an-mbid", 0.64), hit(MBID_A, 0.65)];
    assert_eq!(
        pick_release_mbid("Album", &hits).as_deref(),
        Some(MBID_A),
        "a malformed-MBID hit is not a valid rival and must not block"
    );
}

#[test]
fn artist_album_verified_path_unchanged() {
    let hits = vec![
        hit_by(MBID_B, "Metallica", "Metallica", 0.667),
        hit_by(MBID_A, "Load", "Metallica", 0.333),
    ];
    assert_eq!(
        pick_release_mbid("Metallica - Load", &hits).as_deref(),
        Some(MBID_A),
        "the verified artist/album pick must ignore score and margin"
    );
    let dupes = vec![
        hit_by(MBID_A, "Load", "Metallica", 0.333),
        hit_by(MBID_B, "Load", "Metallica", 0.333),
    ];
    assert_eq!(
        pick_release_mbid("Metallica - Load", &dupes),
        None,
        "distinct verified releases with one artist/title must stay unmatched"
    );
}
