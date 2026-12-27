use nntune_core::par2::scratch::{object_key_for_file_name, MAX_SCRATCH_TOTAL_BYTES};
use nntune_repair::contract::{
    classify_container_reply, manifest_digest, plan, replay_reply, ContainerOutcome, FileRole,
    OutputFile, Plan, RepairRequest, RepairResult, RepairStatus, ScratchFile, ScratchManifest,
    MAX_RESULT_BYTES,
};

const JOB: &str = "job_0123456789abcdef";

fn dummy_req() -> RepairRequest {
    RepairRequest {
        job_id: JOB.to_string(),
        user_id: "user_01".to_string(),
        idempotency_key: "ingest:user_01:upload".to_string(),
        par2_set_id: "par2-set-01".to_string(),
        missing_blocks: 3,
        round: 1,
        scratch_prefix: format!("ingest-scratch/{JOB}/r1/"),
    }
}

fn manifest() -> ScratchManifest {
    ScratchManifest {
        staging_id: "staging-0000000000000001".to_string(),
        files: vec![
            ScratchFile {
                file_name: "track.flac".to_string(),
                key: object_key_for_file_name("track.flac"),
                size: 7,
                role: FileRole::Data,
            },
            ScratchFile {
                file_name: "set.par2".to_string(),
                key: object_key_for_file_name("set.par2"),
                size: 8,
                role: FileRole::Par2,
            },
        ],
    }
}

fn valid_result_bytes(digest: &str) -> Vec<u8> {
    let result = RepairResult {
        status: RepairStatus::Repaired,
        exit_code: Some(0),
        files: vec![OutputFile {
            file_name: "track.flac".to_string(),
            key: object_key_for_file_name("track.flac"),
            size: 7,
        }],
        manifest_digest: digest.to_string(),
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
fn stored_result_one_byte_over_cap_is_500_before_parse() {
    let runtime: String = include_str!("../src/runtime.rs")
        .split_whitespace()
        .collect();
    assert!(runtime.contains(
        "&result_key(prefix),MAX_RESULT_BYTES,ApiFault::new(500,\"repair_unavailable\"),"
    ));
    let req = dummy_req();
    let digest = manifest_digest(&manifest());
    let base = valid_result_bytes(&digest);
    assert!(
        base.len() < MAX_RESULT_BYTES,
        "pin sensitivity: valid fixture is {} bytes, cap is {MAX_RESULT_BYTES}",
        base.len()
    );
    let body = padded_to(&base, MAX_RESULT_BYTES + 1);
    assert_eq!(body.len(), MAX_RESULT_BYTES + 1);
    serde_json::from_slice::<RepairResult>(&body).unwrap();
    let err = plan(&req, Some(&body), &digest).unwrap_err();
    assert_eq!((err.status, err.code), (500, "repair_unavailable"));
}

#[test]
fn output_budget_rejects_oversize_and_overflow() {
    let mut result: RepairResult = serde_json::from_slice(&valid_result_bytes("")).unwrap();
    result.files[0].size = MAX_SCRATCH_TOTAL_BYTES;
    let classify =
        |result: &RepairResult| classify_container_reply(200, &serde_json::to_vec(result).unwrap());
    assert!(matches!(classify(&result), ContainerOutcome::Done(_)));
    result.files[0].size += 1;
    let unavailable = ContainerOutcome::Forward(502, "container_unavailable");
    assert_eq!(classify(&result), unavailable);
    result.files[0].size = u64::MAX;
    result.files.push(OutputFile {
        size: 2,
        ..result.files[0].clone()
    });
    assert_eq!(classify(&result), unavailable);
}

#[test]
fn matching_digest_cannot_replay_a_missing_output() {
    let runtime = include_str!("../src/runtime.rs");
    assert!(
        runtime.contains("Plan::AlreadyDone(result) => return replay_reply(&manifest, &result)")
    );
    let manifest = manifest();
    let digest = manifest_digest(&manifest);
    let mut result: RepairResult = serde_json::from_slice(&valid_result_bytes(&digest)).unwrap();
    result.files.clear();
    let body = serde_json::to_vec(&result).unwrap();
    let Plan::AlreadyDone(result) = plan(&dummy_req(), Some(&body), &digest).unwrap() else {
        panic!("matching digest must reach the replay validation");
    };
    let err = replay_reply(&manifest, &result).unwrap_err();
    assert_eq!((err.status, err.code), (500, "repair_unavailable"));
}
