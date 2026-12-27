use nntune_core::par2::scratch::object_key_for_file_name;
use nntune_repair::contract::{
    classify_container_reply, ContainerOutcome, OutputFile, RepairResult, RepairStatus,
    MAX_RESULT_BYTES,
};

fn valid_result_bytes() -> Vec<u8> {
    let result = RepairResult {
        status: RepairStatus::Repaired,
        exit_code: Some(0),
        files: vec![OutputFile {
            file_name: "track.flac".to_string(),
            key: object_key_for_file_name("track.flac"),
            size: 7,
        }],
        manifest_digest: String::new(),
    };
    serde_json::to_vec(&result).expect("repair result JSON serializes")
}

fn padded_to(base: &[u8], target_len: usize) -> Vec<u8> {
    assert!(
        base.len() <= target_len,
        "base body is {} bytes, over target {target_len}",
        base.len()
    );
    let mut body = base.to_vec();
    body.resize(target_len, b' ');
    body
}

#[test]
fn classify_admits_valid_result_exactly_at_cap() {
    let body = padded_to(&valid_result_bytes(), MAX_RESULT_BYTES);
    assert_eq!(body.len(), MAX_RESULT_BYTES);
    match classify_container_reply(200, &body) {
        ContainerOutcome::Done(result) => {
            assert_eq!(result.status, RepairStatus::Repaired);
            assert_eq!(result.files.len(), 1);
        }
        other => panic!("expected Done for exactly-at-cap valid result, got {other:?}"),
    }
}

#[test]
fn classify_rejects_valid_result_one_byte_over_cap_as_502() {
    let body = padded_to(&valid_result_bytes(), MAX_RESULT_BYTES + 1);
    assert_eq!(body.len(), MAX_RESULT_BYTES + 1);
    serde_json::from_slice::<RepairResult>(&body).unwrap();
    assert_eq!(
        classify_container_reply(200, &body),
        ContainerOutcome::Forward(502, "container_unavailable")
    );
}
