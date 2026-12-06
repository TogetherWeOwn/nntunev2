//! CC0 fixture album (Holizna "Busted Guitar (JAZZ)") against the MB
//! match pipeline and the manifest's dedupe keys (tests-only).
//!
//! Contract under test:
//!
//! - `pick_release_mbid` (`workers/ingest/src/matching.rs`) resolves the
//!   query `Holizna - Busted Guitar (JAZZ)` to the manifest release MBID
//!   among decoys, and to `None` when only wrong-artist hits exist.
//! - `parse_mb_recordings_detailed` / `parse_mb_recordings_response`
//!   return the manifest recordings in track order whatever the wire
//!   order, with MBIDs exactly the manifest `recording_mbid`s.
//! - The manifest is self-consistent: MB length vs. decoded duration,
//!   and the dedupe keys (FLAC STREAMINFO MD5, sha256, recording and
//!   track MBIDs) are well-formed and pairwise distinct.
//! - Real bytes (skipped without R2 read access): track 1 matches the
//!   manifest bytes, sha256, STREAMINFO format and MD5. The mini
//!   STREAMINFO reader lives in this test only; it verifies the
//!   manifest, it is not production code.
//!
//! Run only this file:
//!
//! ```sh
//! cargo test --locked --manifest-path workers/ingest/Cargo.toml \
//!     --test cc0_fixture_album
//! ```

use nntune_ingest::matching::{
    parse_mb_recordings_detailed, parse_mb_recordings_response, pick_release_mbid, MbSearchHit,
};
use serde_json::{json, Value};
use sha2::Digest;

const MANIFEST: &str =
    include_str!("../../../fixtures/cc0/holiznacc0-busted-guitar-jazz-66ef0593/manifest.json");

const QUERY: &str = "Holizna - Busted Guitar (JAZZ)";
const DECOY_A: &str = "aaaaaaaa-1111-4111-8111-111111111111";
const DECOY_B: &str = "bbbbbbbb-2222-4222-8222-222222222222";
const DECOY_ARTIST: &str = "cccccccc-3333-4333-8333-333333333333";

fn manifest() -> Value {
    serde_json::from_str(MANIFEST).expect("manifest parses")
}

fn tracks(m: &Value) -> Vec<Value> {
    let mut t = m["tracks"].as_array().expect("tracks array").clone();
    t.sort_by_key(|x| x["position"].as_u64().unwrap());
    t
}

fn s(v: &Value) -> String {
    v.as_str().expect("string").to_string()
}

fn hit(
    mbid: &str,
    title: &str,
    score: f32,
    artist: Option<&str>,
    artist_mbid: Option<&str>,
) -> MbSearchHit {
    MbSearchHit {
        mbid: mbid.to_string(),
        title: title.to_string(),
        score,
        artist_mbid: artist_mbid.map(str::to_string),
        artist_name: artist.map(str::to_string),
    }
}

#[test]
fn pick_release_mbid_finds_the_manifest_release_among_decoys() {
    let m = manifest();
    let r = &m["release"];
    let correct = hit(
        r["mbid"].as_str().unwrap(),
        r["title"].as_str().unwrap(),
        0.7,
        r["artist"].as_str(),
        r["artist_mbid"].as_str(),
    );
    // Same title, different artist, higher score.
    let wrong_artist = hit(
        DECOY_A,
        r["title"].as_str().unwrap(),
        0.95,
        Some("Someone Else"),
        Some(DECOY_ARTIST),
    );
    // Same artist, different title.
    let wrong_title = hit(
        DECOY_B,
        "Busted Guitar (BLUES)",
        0.9,
        r["artist"].as_str(),
        r["artist_mbid"].as_str(),
    );
    let hits = vec![wrong_artist.clone(), wrong_title.clone(), correct];
    assert_eq!(pick_release_mbid(QUERY, &hits), Some(s(&r["mbid"])));

    let only_wrong = vec![wrong_artist, wrong_title];
    assert_eq!(pick_release_mbid(QUERY, &only_wrong), None);
}

#[test]
fn recordings_parse_in_track_order_from_a_shuffled_body() {
    let m = manifest();
    let ordered = tracks(&m);
    let expected: Vec<String> = ordered.iter().map(|t| s(&t["recording_mbid"])).collect();

    let mut shuffled: Vec<&Value> = ordered.iter().collect();
    shuffled.reverse();
    shuffled.swap(0, 2);
    let recordings: Vec<Value> = shuffled
        .iter()
        .map(|t| {
            json!({
                "mbid": t["recording_mbid"],
                "title": t["title"],
                "track_no": t["position"],
                "medium_no": 1,
            })
        })
        .collect();
    let body = json!({ "recordings": recordings }).to_string();
    assert_ne!(
        shuffled
            .iter()
            .map(|t| s(&t["recording_mbid"]))
            .collect::<Vec<_>>(),
        expected,
        "wire order must differ from track order"
    );

    let detailed = parse_mb_recordings_detailed(200, &body).expect("200 parses");
    assert_eq!(
        detailed.iter().map(|r| r.mbid.clone()).collect::<Vec<_>>(),
        expected
    );
    for (rec, t) in detailed.iter().zip(&ordered) {
        assert_eq!(rec.title, s(&t["title"]));
        assert_eq!(rec.track_no, Some(t["position"].as_i64().unwrap() as i16));
        assert_eq!(rec.medium_no, Some(1));
    }

    assert_eq!(parse_mb_recordings_response(200, &body), Ok(expected));
}

/// Canonical MusicBrainz UUID shape: lowercase hex with hyphens at 8/13/18/23.
fn is_mbid(v: &str) -> bool {
    v.len() == 36
        && v.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_digit() || (b'a'..=b'f').contains(&b),
        })
}
