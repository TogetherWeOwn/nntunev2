use nntune_ingest::matching::{
    parse_mb_recordings_detailed, parse_mb_recordings_response, pick_release_mbid, MbSearchHit,
};
use serde_json::{json, Value};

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
    t.sort_by_key(|x| x["position"].as_u64().expect("test fixture"));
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
    let wrong_artist = hit(
        DECOY_A,
        r["title"].as_str().unwrap(),
        0.95,
        Some("Someone Else"),
        Some(DECOY_ARTIST),
    );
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
