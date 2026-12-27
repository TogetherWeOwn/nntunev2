use nntune_ingest::dispatch::build_search_dispatch;
use nntune_ingest::library::validate_library_write;
use nntune_ingest::matching::{
    library_write_for, parse_mb_recordings_response, MAX_RECORDING_MBIDS,
};

const RELEASE_MBID: &str = "aaaaaaaa-1111-4111-8111-111111111111";

fn mbid_for(i: u32) -> String {
    format!("aaaaaaaa-1111-4111-8111-{i:012x}")
}

fn medium_for(i: u32) -> i16 {
    (1 + i / 5000) as i16
}

fn track_for(i: u32) -> i16 {
    (i % 5000 + 1) as i16
}

type WireEntry = (String, i16, i16);

fn unique_entries(n: u32) -> Vec<WireEntry> {
    (0..n)
        .map(|i| (mbid_for(i), medium_for(i), track_for(i)))
        .collect()
}

fn shuffled_order(n: usize) -> Vec<usize> {
    (0..n).map(|k| (k * 7919) % n).collect()
}

fn body_for(wire: &[WireEntry]) -> String {
    let mut out = String::from("{\"release_mbid\":\"");
    out.push_str(RELEASE_MBID);
    out.push_str("\",\"recordings\":[");
    for (pos, (mbid, medium, track)) in wire.iter().enumerate() {
        if pos > 0 {
            out.push(',');
        }
        out.push_str(&format!(
            "{{\"mbid\":\"{mbid}\",\"track_no\":{track},\"medium_no\":{medium}}}"
        ));
    }
    out.push_str("]}");
    out
}

fn expected_for(n_unique: u32) -> Vec<String> {
    let kept = (n_unique as usize).min(MAX_RECORDING_MBIDS);
    (0..kept as u32).map(mbid_for).collect()
}

fn invalid_entries() -> Vec<WireEntry> {
    [
        "not-an-mbid",
        "",
        "zzzzzzzz-1111-4111-8111-111111111111",
        "aaaaaaaa11114111811111111111111",
        "aaaaaaaa-1111-4111-8111-11111111111",
        "too-short",
    ]
    .into_iter()
    .enumerate()
    .map(|(k, bad)| (bad.to_string(), 1, 9000 + k as i16))
    .collect()
}

fn duplicate_entries(indices: &[u32]) -> Vec<WireEntry> {
    indices
        .iter()
        .map(|&i| (mbid_for(i), medium_for(i), track_for(i)))
        .collect()
}

fn parse(body: &str) -> Vec<String> {
    parse_mb_recordings_response(200, body).expect("synthetic body must parse")
}

fn search_msg() -> nntune_ingest::queue::QueueMsg {
    build_search_dispatch("user_01", "animals", "vault_idx_01", &[3000], 25, 0)
        .expect("test dispatch must build")
}

#[test]
fn cap_10001_truncates_to_first_10000_in_order() {
    let mut wire = unique_entries(10_001);
    wire.reverse();
    wire.splice(0..0, invalid_entries());
    wire.extend(duplicate_entries(&[0, 9999, 10_000]));
    wire.extend(invalid_entries());
    let got = parse(&body_for(&wire));
    let expected = expected_for(10_001);
    assert_eq!(expected.len(), 10_000);
    assert_eq!(got, expected);
    assert_eq!(got.last(), Some(&mbid_for(9999)));
    assert!(
        !got.contains(&mbid_for(10_000)),
        "the 10,001st sorted ID must be the one dropped"
    );
}

#[test]
fn shuffled_wire_order_yields_same_capped_set() {
    let unique = unique_entries(10_001);
    let mut reversed = unique.clone();
    reversed.reverse();
    let shuffled: Vec<WireEntry> = shuffled_order(unique.len())
        .iter()
        .map(|&k| unique[k].clone())
        .collect();
    let expected = expected_for(10_001);
    assert_eq!(parse(&body_for(&unique)), expected);
    assert_eq!(parse(&body_for(&reversed)), expected);
    assert_eq!(parse(&body_for(&shuffled)), expected);
}

#[test]
fn capped_output_feeds_library_validation() {
    let mut wire = unique_entries(10_001);
    wire.reverse();
    let capped = parse(&body_for(&wire));
    assert_eq!(capped.len(), MAX_RECORDING_MBIDS);
    let msg = search_msg();
    let write = library_write_for(&msg, Some(RELEASE_MBID.to_string()), capped.clone());
    assert_eq!(write.release_mbid.as_deref(), Some(RELEASE_MBID));
    assert_eq!(write.recording_mbids, expected_for(10_001));
    assert_eq!(validate_library_write(&write), Ok(()));

    let mut duplicate = write;
    duplicate.recording_mbids[MAX_RECORDING_MBIDS - 1] = mbid_for(0);
    assert_eq!(
        validate_library_write(&duplicate),
        Err("duplicate recording mbids")
    );

    let mut over = capped;
    over.push(mbid_for(10_000));
    let rejected = library_write_for(&msg, Some(RELEASE_MBID.to_string()), over);
    assert_eq!(
        validate_library_write(&rejected),
        Err("too many recording mbids")
    );
}
