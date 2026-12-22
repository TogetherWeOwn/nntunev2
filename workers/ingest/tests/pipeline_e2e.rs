use nntune_ingest::dispatch::build_upload_dispatch;
use nntune_ingest::fixtures::{GAPPED_NZB, GAPPED_PAR2_SET, SMALL_NZB, SMALL_NZB_SEGMENTS};
use nntune_ingest::jobs::{advance, JobSource, JobState};
use nntune_ingest::library::{upsert_library_sql, validate_library_write};
use nntune_ingest::metering::{meter_event, MeterOutcome};
use nntune_ingest::nzb_intake::estimate_nzb;
use nntune_ingest::parse::{check_parsed, probe_batches, ParsedNzb};
use nntune_ingest::probe::{
    apply_probe, apply_probe_batch, build_probe_request, ProbeOutcome, ProbeTally,
};
use nntune_ingest::queue::{LibraryWrite, WORKFLOW_STEPS};
use nntune_ingest::repair::decide_repair;

const MBID: &str = "f5c2d4b1-3a7e-4d1c-9e2f-0a1b2c3d4e5f";

fn parsed_from(ids: &[&str]) -> ParsedNzb {
    ParsedNzb {
        file_count: 1,
        segment_count: ids.len(),
        message_ids: ids.iter().map(|s| s.to_string()).collect(),
        segment_bytes: vec![None; ids.len()],
        file_segment_bytes: vec![vec![None; ids.len()]],
    }
}

#[test]
fn happy_path_reaches_done_with_one_library_row() {
    let est = estimate_nzb(SMALL_NZB).unwrap();
    let msg = build_upload_dispatch("user_01", SMALL_NZB).unwrap();

    let parsed = parsed_from(&SMALL_NZB_SEGMENTS);
    check_parsed(&est, &parsed).unwrap();
    let batches = probe_batches(&parsed);
    assert_eq!(batches.len(), 1);
    let req = build_probe_request(&msg, 0, &SMALL_NZB_SEGMENTS).unwrap();
    assert_eq!(req.idempotency_key, msg.idempotency_key);
    let outcome = ProbeOutcome {
        batch_index: 0,
        present: req.segment_ids.clone(),
        missing: vec![],
    };
    let (next, missing) = apply_probe(JobState::Probing, &outcome);
    assert_eq!((next, missing), (JobState::Verifying, 0));

    assert!(
        decide_repair(&msg.job_id, &msg.user_id, &msg.idempotency_key, "", 0, 1)
            .unwrap()
            .is_none()
    );
    let mut state = JobState::Queued;
    for _ in 0..10 {
        state = advance(state, JobSource::NzbUpload, false);
    }
    assert_eq!(state, JobState::Done);

    let write = LibraryWrite {
        job_id: msg.job_id.clone(),
        user_id: msg.user_id.clone(),
        idempotency_key: msg.idempotency_key.clone(),
        release_mbid: Some(MBID.into()),
        recording_mbids: vec![MBID.into()],
    };
    validate_library_write(&write).unwrap();
    assert!(upsert_library_sql().contains("ON CONFLICT (idempotency_key)"));

    for step in WORKFLOW_STEPS {
        meter_event(&msg, step, MeterOutcome::Ok).unwrap();
    }
}

#[test]
fn gapped_set_repairs_then_reaches_done() {
    let est = estimate_nzb(GAPPED_NZB).unwrap();
    let msg = build_upload_dispatch("user_01", GAPPED_NZB).unwrap();
    let parsed = parsed_from(&["gap-one@synthetic.invalid", "gap-missing@synthetic.invalid"]);
    check_parsed(&est, &parsed).unwrap();

    let outcome = ProbeOutcome {
        batch_index: 0,
        present: vec!["gap-one@synthetic.invalid".into()],
        missing: vec!["gap-missing@synthetic.invalid".into()],
    };
    let (held, missing) = apply_probe(JobState::Probing, &outcome);
    assert_eq!((held, missing), (JobState::Verifying, 1));
    let repair = decide_repair(
        &msg.job_id,
        &msg.user_id,
        &msg.idempotency_key,
        GAPPED_PAR2_SET,
        missing,
        1,
    )
    .unwrap()
    .expect("gapped set must dispatch repair");
    assert_eq!(repair.missing_blocks, 1);

    assert_eq!(
        advance(JobState::Verifying, JobSource::NzbUpload, true),
        JobState::Repairing
    );
    assert_eq!(
        advance(JobState::Repairing, JobSource::NzbUpload, false),
        JobState::Verifying
    );
    let mut state = JobState::Verifying;
    for _ in 0..10 {
        state = advance(state, JobSource::NzbUpload, false);
    }
    assert_eq!(state, JobState::Done);

    let again = build_upload_dispatch("user_01", GAPPED_NZB).unwrap();
    assert_eq!(again.job_id, msg.job_id);
    assert_eq!(again.idempotency_key, msg.idempotency_key);
    meter_event(&msg, "repair", MeterOutcome::Ok).unwrap();
}

#[test]
fn multi_batch_probe_keeps_middle_gap_to_verify() {
    let total = nntune_ingest::probe::MAX_PROBE_SEGMENTS + 1;
    let ids: Vec<String> = (0..total)
        .map(|i| format!("seg-{i:05}@synthetic.invalid"))
        .collect();
    let parsed = ParsedNzb {
        file_count: 1,
        segment_count: ids.len(),
        message_ids: ids.clone(),
        segment_bytes: vec![None; ids.len()],
        file_segment_bytes: vec![vec![None; ids.len()]],
    };
    let batches = probe_batches(&parsed);
    assert_eq!(batches.len(), 2);
    let mut tally = ProbeTally::new(batches.len());
    let mut state = JobState::Probing;
    let mut missing = 0;
    for (n, batch) in batches.iter().enumerate() {
        let batch_refs: Vec<&str> = batch.iter().map(|s| s.as_str()).collect();
        let gap = &batches[1][0];
        let outcome = ProbeOutcome {
            batch_index: n,
            present: batch_refs
                .iter()
                .filter(|id| *id != gap)
                .map(|s| s.to_string())
                .collect(),
            missing: if n == 1 { vec![gap.clone()] } else { vec![] },
        };
        (state, missing) = apply_probe_batch(state, &mut tally, &outcome);
    }
    assert_eq!((state, missing), (JobState::Verifying, 1));
}
