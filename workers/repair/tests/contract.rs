use nntune_core::par2::scratch::object_key_for_file_name;
use nntune_repair::contract::{
    classify_container_reply, container_repair_body, in_key, ingest_reply_body, manifest_digest,
    manifest_key, out_key, parse_do_reply, parse_manifest, parse_request, plan, result_key,
    ContainerOutcome, OutputFile, Plan, RepairResult, RepairStatus,
};

const JOB: &str = "job_0123456789abcdef";

fn request_json() -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "job_id": JOB,
        "user_id": "user_01",
        "idempotency_key": format!("ingest:user_01:{}:upload", "a".repeat(64)),
        "par2_set_id": "par2-set-01",
        "missing_blocks": 3,
        "round": 1,
        "scratch_prefix": "ingest-scratch/job_0123456789abcdef/r1/",
    }))
    .expect("request JSON serializes")
}

fn manifest_json_with_staging(staging_id: &str) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "staging_id": staging_id,
        "files": [
            {"file_name": "track.flac", "key": object_key_for_file_name("track.flac"), "size": 7, "role": "data"},
            {"file_name": "set.par2", "key": object_key_for_file_name("set.par2"), "size": 8, "role": "par2"},
        ]
    }))
    .expect("manifest JSON serializes")
}

fn manifest_json() -> Vec<u8> {
    manifest_json_with_staging("staging-0000000000000001")
}

#[test]
fn canonical_request_parses_and_keys_derive_from_prefix() {
    let req = parse_request(&request_json()).unwrap();
    assert_eq!(req.job_id, JOB);
    assert_eq!(
        manifest_key(&req.scratch_prefix),
        "ingest-scratch/job_0123456789abcdef/r1/in/manifest.json"
    );
    assert_eq!(
        result_key(&req.scratch_prefix),
        "ingest-scratch/job_0123456789abcdef/r1/out/result.json"
    );
    let manifest = parse_manifest(&manifest_json()).unwrap();
    assert_eq!(
        in_key(&req.scratch_prefix, &manifest.files[0].key),
        format!(
            "ingest-scratch/job_0123456789abcdef/r1/in/{}",
            object_key_for_file_name("track.flac")
        )
    );
    assert!(out_key(&req.scratch_prefix, &manifest.files[0].key).contains("/out/"));
}

#[test]
fn request_with_forged_prefix_is_rejected() {
    let mut value: serde_json::Value = serde_json::from_slice(&request_json()).unwrap();
    value["scratch_prefix"] = serde_json::json!("ingest-scratch/other_job/r1/");
    let err = parse_request(&serde_json::to_vec(&value).unwrap()).unwrap_err();
    assert_eq!((err.status, err.code), (400, "invalid_request"));

    value["scratch_prefix"] = serde_json::json!("ingest-scratch/job_0123456789abcdef/r2/");
    assert!(parse_request(&serde_json::to_vec(&value).unwrap()).is_err());

    value["scratch_prefix"] = serde_json::json!("ingest-scratch/job_0123456789abcdef/r1/");
    value["round"] = serde_json::json!(4);
    assert!(parse_request(&serde_json::to_vec(&value).unwrap()).is_err());

    let mut value: serde_json::Value = serde_json::from_slice(&request_json()).unwrap();
    value["missing_blocks"] = serde_json::json!(0);
    assert!(parse_request(&serde_json::to_vec(&value).unwrap()).is_err());
}

#[test]
fn manifest_validation_mirrors_the_container_rules() {
    assert!(parse_manifest(&manifest_json()).is_ok());

    let mut value: serde_json::Value = serde_json::from_slice(&manifest_json()).unwrap();
    value["files"][0]["key"] = serde_json::json!("b".repeat(64));
    assert!(parse_manifest(&serde_json::to_vec(&value).unwrap()).is_err());

    let mut value: serde_json::Value = serde_json::from_slice(&manifest_json()).unwrap();
    value["files"][0]["file_name"] = serde_json::json!("../track.flac");
    value["files"][0]["key"] = serde_json::json!(object_key_for_file_name("../track.flac"));
    assert!(parse_manifest(&serde_json::to_vec(&value).unwrap()).is_err());

    let mut value: serde_json::Value = serde_json::from_slice(&manifest_json()).unwrap();
    value["files"][1]["role"] = serde_json::json!("data");
    assert!(parse_manifest(&serde_json::to_vec(&value).unwrap()).is_err());

    let mut value: serde_json::Value = serde_json::from_slice(&manifest_json()).unwrap();
    value["files"][1]["file_name"] = serde_json::json!("track.flac");
    value["files"][1]["key"] = serde_json::json!(object_key_for_file_name("track.flac"));
    assert!(parse_manifest(&serde_json::to_vec(&value).unwrap()).is_err());
}

#[test]
fn existing_result_short_circuits_the_paid_run() {
    let req = parse_request(&request_json()).unwrap();
    let manifest = parse_manifest(&manifest_json()).unwrap();
    let digest = manifest_digest(&manifest);
    assert_eq!(plan(&req, None, &digest).unwrap(), Plan::Run);

    let stored = serde_json::to_vec(&serde_json::json!({
        "status": "repaired",
        "exit_code": 0,
        "files": [],
        "manifest_digest": digest,
    }))
    .unwrap();
    match plan(&req, Some(&stored), &digest).unwrap() {
        Plan::AlreadyDone(result) => assert_eq!(result.status.as_str(), "repaired"),
        other => panic!("stored result for the same manifest must short-circuit, got {other:?}"),
    }

    let err = plan(&req, Some(b"not json"), &digest).unwrap_err();
    assert_eq!(err.status, 500);
}

#[test]
fn stored_result_for_a_different_manifest_reruns() {
    let req = parse_request(&request_json()).unwrap();
    let stored = br#"{"status":"unrepairable","exit_code":1,"files":[],"manifest_digest":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}"#;
    let digest = manifest_digest(&parse_manifest(&manifest_json()).unwrap());
    assert_eq!(plan(&req, Some(stored), &digest).unwrap(), Plan::Rerun);

    let legacy = br#"{"status":"unrepairable","exit_code":1,"files":[]}"#;
    assert_eq!(plan(&req, Some(legacy), &digest).unwrap(), Plan::Rerun);
}

#[test]
fn same_names_and_sizes_with_a_new_staging_id_rerun() {
    let req = parse_request(&request_json()).unwrap();
    let first = parse_manifest(&manifest_json_with_staging("staging-0000000000000001")).unwrap();
    let restaged = parse_manifest(&manifest_json_with_staging("staging-0000000000000002")).unwrap();
    assert_eq!(first.files, restaged.files);
    let first_digest = manifest_digest(&first);
    let restaged_digest = manifest_digest(&restaged);
    assert_ne!(first_digest, restaged_digest);

    let stored = serde_json::to_vec(&serde_json::json!({
        "status": "unrepairable",
        "exit_code": 1,
        "files": [],
        "manifest_digest": first_digest,
    }))
    .unwrap();
    assert_eq!(
        plan(&req, Some(&stored), &restaged_digest).unwrap(),
        Plan::Rerun
    );
    match plan(&req, Some(&stored), &first_digest).unwrap() {
        Plan::AlreadyDone(result) => assert_eq!(result.status.as_str(), "unrepairable"),
        other => panic!("same staging must short-circuit, got {other:?}"),
    }
}

#[test]
fn manifest_requires_a_well_formed_staging_id() {
    let mut value: serde_json::Value = serde_json::from_slice(&manifest_json()).unwrap();
    value.as_object_mut().unwrap().remove("staging_id");
    assert!(parse_manifest(&serde_json::to_vec(&value).unwrap()).is_err());

    for bad in [
        "",
        "short",
        "has spaces in it......",
        "slash/inside........",
    ] {
        assert!(
            parse_manifest(&manifest_json_with_staging(bad)).is_err(),
            "staging_id {bad:?} must be rejected"
        );
    }
}

#[test]
fn ingest_reply_is_status_only_even_for_max_file_count() {
    let files = (0..1024)
        .map(|i| {
            let file_name = format!("Artist - Album (2024) [FLAC].part{i:03}.rar");
            OutputFile {
                key: object_key_for_file_name(&file_name),
                file_name,
                size: 1234,
            }
        })
        .collect();
    let result = RepairResult {
        status: RepairStatus::Repaired,
        exit_code: Some(0),
        files,
        manifest_digest: "b".repeat(64),
    };
    let body = ingest_reply_body(&result);
    assert!(body.len() < 1024, "reply body is {} bytes", body.len());
    let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["status"], "repaired");
    assert_eq!(value["exit_code"], 0);
    assert_eq!(value["file_count"], 1024);
    assert!(value.get("files").is_none());
}

#[test]
fn container_body_carries_only_the_manifest() {
    let req = parse_request(&request_json()).unwrap();
    let manifest = parse_manifest(&manifest_json()).unwrap();
    let body = container_repair_body(&req, &manifest);
    let value = serde_json::to_value(&body).unwrap();
    assert_eq!(value["job_id"], JOB);
    assert_eq!(value["round"], 1);
    assert_eq!(value["staging_id"], "staging-0000000000000001");
    assert_eq!(value["files"].as_array().unwrap().len(), 2);
    assert!(value.get("user_id").is_none());
    assert!(value.get("idempotency_key").is_none());
}

#[test]
fn container_replies_classify_for_the_ingest_mapping() {
    match classify_container_reply(200, br#"{"status":"repaired","exit_code":0,"files":[]}"#) {
        ContainerOutcome::Done(result) => assert_eq!(result.status.as_str(), "repaired"),
        other => panic!("expected Done, got {other:?}"),
    }
    match classify_container_reply(503, br#"{"error":"repair_timeout"}"#) {
        ContainerOutcome::Forward(status, code) => {
            assert_eq!((status, code), (503, "repair_timeout"))
        }
        other => panic!("expected Forward, got {other:?}"),
    }
    match classify_container_reply(409, br#"{"error":"repair_manifest_conflict"}"#) {
        ContainerOutcome::Forward(status, code) => {
            assert_eq!((status, code), (409, "repair_manifest_conflict"))
        }
        other => panic!("expected Forward, got {other:?}"),
    }
    match classify_container_reply(200, b"garbage") {
        ContainerOutcome::Forward(status, code) => {
            assert_eq!((status, code), (502, "container_unavailable"))
        }
        other => panic!("expected Forward, got {other:?}"),
    }
    match classify_container_reply(502, b"") {
        ContainerOutcome::Forward(status, _) => assert_eq!(status, 502),
        other => panic!("expected Forward, got {other:?}"),
    }
}

#[test]
fn untrusted_faults_cannot_become_permanent() {
    let unavailable = ContainerOutcome::Forward(502, "container_unavailable");
    for body in [
        br#"{"error":"synthetic_diagnostic"}"#.as_slice(),
        br#"{"error":"repair_timeout"}"#,
    ] {
        assert_eq!(classify_container_reply(400, body), unavailable);
        let err = parse_do_reply(400, body).unwrap_err();
        assert_eq!((err.status, err.code), (503, "repair_unavailable"));
    }
}

#[test]
fn do_reply_preserves_staging_size_refusal() {
    let err = parse_do_reply(413, br#"{"error":"scratch_input_mismatch"}"#).unwrap_err();
    assert_eq!((err.status, err.code), (413, "scratch_input_mismatch"));
}

#[test]
fn do_reply_discards_diagnostic_fields_and_rejects_false_verdicts() {
    let runtime = include_str!("../src/runtime.rs");
    assert!(runtime.contains(".and_then(|(status, bytes)| parse_do_reply(status, &bytes))"));
    let reply = parse_do_reply(
        200,
        br#"{"status":"repaired","exit_code":0,"file_count":1,"diagnostic":"synthetic_detail"}"#,
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(reply).unwrap(),
        serde_json::json!({"status":"repaired","exit_code":0,"file_count":1})
    );
    assert!(parse_do_reply(
        200,
        br#"{"status":"unrepairable","exit_code":8,"file_count":0}"#
    )
    .is_err());
    assert!(parse_do_reply(
        200,
        br#"{"status":"unrepairable","exit_code":1,"file_count":1}"#
    )
    .is_err());
}

#[test]
fn one_job_runs_offline_and_commits_its_result_last() {
    let squash = |s: &str| s.split_whitespace().collect::<String>();
    let runtime = squash(include_str!("../src/runtime.rs"));
    for pin in [
        "if self.state.id().name().as_deref() != Some(parsed.job_id.as_str()) {",
        "options.enable_internet(false);",
        "if let ResponseBody::Stream(stream) = response.body() { let _ = stream.cancel(); }",
        "if !push_chunk_capped(&mut body, &chunk, cap) { return Err(ApiFault::new(413,",
    ] {
        assert!(runtime.contains(&squash(pin)), "{pin}");
    }
    let mut at = 0;
    for step in [
        "\"/cleanup\", Some(cleanup)",
        ".delete(result_key(prefix))",
        "self.stage_input(&bucket, &container, req, file).await?;",
        "self.fetch_output(&bucket, &container, req, output).await?;",
        ".put(result_key(prefix), result_body)",
    ] {
        at += runtime[at..]
            .find(&squash(step))
            .unwrap_or_else(|| panic!("{step} missing or out of order"));
    }
}

#[test]
fn no_environment_exposes_the_worker() {
    let sections: Vec<&str> = include_str!("../wrangler.toml").split("\n[env.").collect();
    assert_eq!(sections.len(), 3, "top level, staging and production");
    for section in sections {
        let settings: Vec<&str> = section
            .lines()
            .map(str::trim)
            .filter(|line| !line.starts_with('#'))
            .collect();
        let workers_dev: Vec<&&str> = settings
            .iter()
            .filter(|line| line.starts_with("workers_dev"))
            .collect();
        assert_eq!(workers_dev, [&"workers_dev = false"], "{section}");
        assert!(
            !settings
                .iter()
                .any(|line| line.starts_with("route") || line.contains("routes]")),
            "{section}"
        );
    }
}
