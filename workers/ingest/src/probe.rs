use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::jobs::JobState;
use crate::queue::QueueMsg;

pub const MAX_PROBE_SEGMENTS: usize = 500;
pub const MAX_SEGMENT_BYTES: u64 = (1 << 31) - 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeRequest {
    pub job_id: String,
    pub user_id: String,
    pub idempotency_key: String,
    pub batch_index: usize,
    pub segment_ids: Vec<String>,
    pub segment_bytes: Vec<Option<u64>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeOutcome {
    pub batch_index: usize,
    pub present: Vec<String>,
    pub missing: Vec<String>,
}

impl ProbeOutcome {
    fn has_segment_evidence(&self) -> bool {
        (!self.present.is_empty() || !self.missing.is_empty())
            && self
                .present
                .iter()
                .chain(&self.missing)
                .all(|id| validate_message_id(id))
    }
}

pub fn validate_message_id(id: &str) -> bool {
    nntune_core::segment_identity::valid_segment_id(id)
}

pub fn build_probe_request(
    msg: &QueueMsg,
    batch_index: usize,
    segment_ids: &[&str],
) -> Result<ProbeRequest, &'static str> {
    if segment_ids.is_empty() || segment_ids.len() > MAX_PROBE_SEGMENTS {
        return Err("probe batch must be 1..=500 segments");
    }
    if segment_ids.iter().any(|s| !validate_message_id(s)) {
        return Err("segment ids must be valid message-ids");
    }
    Ok(ProbeRequest {
        job_id: msg.job_id.clone(),
        user_id: msg.user_id.clone(),
        idempotency_key: msg.idempotency_key.clone(),
        batch_index,
        segment_ids: segment_ids.iter().map(|s| s.to_string()).collect(),
        segment_bytes: vec![None; segment_ids.len()],
    })
}

pub fn build_probe_request_with_ranges(
    msg: &QueueMsg,
    batch_index: usize,
    segments: &[(&str, Option<u64>)],
) -> Result<ProbeRequest, &'static str> {
    if segments.is_empty() || segments.len() > MAX_PROBE_SEGMENTS {
        return Err("probe batch must be 1..=500 segments");
    }
    if segments.iter().any(|(s, _)| !validate_message_id(s)) {
        return Err("segment ids must be valid message-ids");
    }
    if segments
        .iter()
        .any(|(_, bytes)| bytes.is_some_and(|n| n == 0 || n > MAX_SEGMENT_BYTES))
    {
        return Err("segment byte ranges must be within the valid bounds");
    }
    Ok(ProbeRequest {
        job_id: msg.job_id.clone(),
        user_id: msg.user_id.clone(),
        idempotency_key: msg.idempotency_key.clone(),
        batch_index,
        segment_ids: segments.iter().map(|(s, _)| s.to_string()).collect(),
        segment_bytes: segments.iter().map(|(_, b)| *b).collect(),
    })
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeTally {
    pub total_batches: usize,
    pub missing_by_batch: BTreeMap<usize, u32>,
}

impl ProbeTally {
    pub fn new(total_batches: usize) -> Self {
        Self {
            total_batches,
            missing_by_batch: BTreeMap::new(),
        }
    }

    pub fn record(&mut self, outcome: &ProbeOutcome) -> bool {
        if outcome.batch_index >= self.total_batches
            || self.missing_by_batch.contains_key(&outcome.batch_index)
            || outcome.present.len().saturating_add(outcome.missing.len()) > MAX_PROBE_SEGMENTS
        {
            return false;
        }
        self.missing_by_batch
            .insert(outcome.batch_index, outcome.missing.len() as u32);
        true
    }

    pub fn missing_segments(&self) -> u32 {
        self.missing_by_batch
            .values()
            .copied()
            .fold(0, u32::saturating_add)
    }

    pub fn is_complete(&self) -> bool {
        self.total_batches != 0
            && self.missing_by_batch.len() == self.total_batches
            && self.missing_by_batch.iter().all(|(&index, &missing)| {
                index < self.total_batches && missing as usize <= MAX_PROBE_SEGMENTS
            })
    }
}

pub fn apply_probe(state: JobState, outcome: &ProbeOutcome) -> (JobState, u32) {
    if state != JobState::Probing || !outcome.has_segment_evidence() {
        return (state, 0);
    }
    (
        JobState::Verifying,
        u32::try_from(outcome.missing.len()).unwrap_or(u32::MAX),
    )
}

pub fn apply_probe_batch(
    state: JobState,
    tally: &mut ProbeTally,
    outcome: &ProbeOutcome,
) -> (JobState, u32) {
    if state != JobState::Probing {
        return (state, 0);
    }
    let next = if outcome.has_segment_evidence() && tally.record(outcome) && tally.is_complete() {
        JobState::Verifying
    } else {
        JobState::Probing
    };
    (next, tally.missing_segments())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dispatch::build_upload_dispatch;
    use crate::fixtures::{GAPPED_PAR2_SET, SMALL_NZB, SMALL_NZB_SEGMENTS};
    use crate::jobs::JobState;

    #[test]
    fn probe_request_carries_idempotency_and_caps_segments() {
        let msg = build_upload_dispatch("user_01", SMALL_NZB).unwrap();
        let req = build_probe_request(&msg, 0, &SMALL_NZB_SEGMENTS).unwrap();
        assert_eq!(req.idempotency_key, msg.idempotency_key);
        assert_eq!(req.segment_ids.len(), 2);
        assert_eq!(
            req,
            build_probe_request(&msg, 0, &SMALL_NZB_SEGMENTS).unwrap()
        );
    }

    #[test]
    fn probe_request_refuses_empty_and_oversize_batches() {
        let msg = build_upload_dispatch("user_01", SMALL_NZB).unwrap();
        assert!(build_probe_request(&msg, 0, &[]).is_err());
        let many = vec!["seg@synthetic.invalid"; MAX_PROBE_SEGMENTS + 1];
        assert!(build_probe_request(&msg, 0, &many).is_err());
        assert!(build_probe_request(&msg, 0, &[""]).is_err());
        let _ = GAPPED_PAR2_SET;
    }

    #[test]
    fn message_id_validation_rejects_injection_shapes() {
        assert!(validate_message_id("seg-one@synthetic.invalid"));
        assert!(!validate_message_id(""));
        assert!(!validate_message_id(&"a".repeat(513)));
        assert!(validate_message_id(&format!("{}@b", "a".repeat(248))));
        assert!(!validate_message_id(&format!("{}@b", "a".repeat(249))));
        assert!(!validate_message_id("has space@synthetic.invalid"));
        assert!(!validate_message_id(
            "x@y>\r\nAUTHINFO USER attacker\r\nQUIT\r\n<z"
        ));
        assert!(!validate_message_id("x@sy\nthetic.invalid"));
        assert!(!validate_message_id("x@sy\rthetic.invalid"));
        assert!(!validate_message_id("x\0@synthetic.invalid"));
        assert!(!validate_message_id("x@y@z"));
        assert!(!validate_message_id("@synthetic.invalid"));
        assert!(!validate_message_id("local@"));
        assert!(!validate_message_id("<seg@synthetic.invalid>"));
        assert!(!validate_message_id("seg@synthetic.invalid>"));
    }

    fn outcome_with_index(batch_index: usize, missing: &[&str]) -> ProbeOutcome {
        ProbeOutcome {
            batch_index,
            present: vec!["present@synthetic.invalid".into()],
            missing: missing.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn replayed_batch_outcome_neither_completes_nor_double_counts() {
        let mut tally = ProbeTally::new(2);
        let mut state = JobState::Probing;
        let outcome = outcome_with_index(0, &["gap-missing@synthetic.invalid"]);
        (state, _) = apply_probe_batch(state, &mut tally, &outcome);
        assert_eq!(state, JobState::Probing);
        let (replayed, missing) = apply_probe_batch(state, &mut tally, &outcome);
        assert_eq!(replayed, JobState::Probing);
        assert_eq!(missing, 1);
        assert!(!tally.is_complete());
        let (done, missing) = apply_probe_batch(replayed, &mut tally, &outcome_with_index(1, &[]));
        assert_eq!((done, missing), (JobState::Verifying, 1));
    }

    #[test]
    fn outcomes_outside_probing_never_move_the_job_or_the_tally() {
        let mut tally = ProbeTally::new(2);
        let outcome = outcome_with_index(0, &["gap-missing@synthetic.invalid"]);
        for state in [JobState::Verifying, JobState::Failed] {
            assert_eq!(apply_probe_batch(state, &mut tally, &outcome), (state, 0));
        }
        assert_eq!(tally.missing_segments(), 0);
    }

    #[test]
    fn out_of_range_batch_index_is_rejected() {
        let mut tally = ProbeTally::new(2);
        assert!(!tally.record(&outcome_with_index(2, &[])));
        assert!(!tally.record(&outcome_with_index(99, &["gap-missing@synthetic.invalid"])));
        assert!(!tally.is_complete());
        assert_eq!(tally.missing_segments(), 0);
    }

    #[test]
    fn batched_probe_keeps_gaps_from_any_position() {
        for gap_at in 0..3 {
            let mut tally = ProbeTally::new(3);
            let mut state = JobState::Probing;
            let mut last_missing = 0;
            for batch in 0..3 {
                let outcome = if batch == gap_at {
                    outcome_with_index(batch, &["gap-missing@synthetic.invalid"])
                } else {
                    outcome_with_index(batch, &[])
                };
                (state, last_missing) = apply_probe_batch(state, &mut tally, &outcome);
                if batch < 2 {
                    assert_eq!(state, JobState::Probing, "gap_at={gap_at} batch={batch}");
                }
            }
            assert_eq!(state, JobState::Verifying, "gap_at={gap_at}");
            assert_eq!(last_missing, 1, "gap_at={gap_at}");
        }
    }
}
