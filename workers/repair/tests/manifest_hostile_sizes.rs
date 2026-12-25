use nntune_core::par2::scratch::{object_key_for_file_name, MAX_SCRATCH_TOTAL_BYTES};
use nntune_repair::contract::parse_manifest;

fn manifest_json_for_sizes(sizes: &[u64]) -> Vec<u8> {
    let files: Vec<serde_json::Value> = sizes
        .iter()
        .enumerate()
        .map(|(i, size)| {
            let is_last = i == sizes.len() - 1;
            let file_name = if is_last {
                "set.par2".to_string()
            } else {
                format!("track{i:03}.flac")
            };
            let role = if is_last { "par2" } else { "data" };
            serde_json::json!({
                "file_name": file_name,
                "key": object_key_for_file_name(&file_name),
                "size": size,
                "role": role,
            })
        })
        .collect();
    serde_json::to_vec(&serde_json::json!({
        "staging_id": "staging-0000000000000001",
        "files": files,
    }))
    .expect("manifest JSON serializes")
}

#[test]
fn overflow_wraps_below_ceiling_fails_closed() {
    let body = manifest_json_for_sizes(&[u64::MAX, 2]);
    let err = parse_manifest(&body).unwrap_err();
    assert_eq!((err.status, err.code), (400, "invalid_manifest"));
}

#[test]
fn ceiling_plus_one_fails() {
    let body = manifest_json_for_sizes(&[MAX_SCRATCH_TOTAL_BYTES - 8, 9]);
    let err = parse_manifest(&body).unwrap_err();
    assert_eq!((err.status, err.code), (400, "invalid_manifest"));
}
