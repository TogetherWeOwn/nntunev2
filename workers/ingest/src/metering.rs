use serde::{Deserialize, Serialize};

use crate::dispatch::validate_user_id;
use crate::jobs::{validate_job_id, MAX_ATTEMPTS};
use crate::queue::{QueueMsg, WORKFLOW_STEPS};

pub const METER_DATASET_BINDING: &str = "INGEST_METER";
pub const METER_DATASET: &str = "nntune_ingest_meter";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MeterOutcome {
    Ok,
    Retry,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeterEvent {
    pub job_id: String,
    pub user_id: String,
    pub stage: String,
    pub outcome: MeterOutcome,
    pub attempt: u32,
}

pub fn meter_event(
    msg: &QueueMsg,
    stage: &str,
    outcome: MeterOutcome,
) -> Result<MeterEvent, MeterWriteError> {
    if !WORKFLOW_STEPS.contains(&stage) {
        return Err(MeterWriteError::UnknownStage);
    }
    if !validate_job_id(&msg.job_id)
        || !validate_user_id(&msg.user_id)
        || !(1..=MAX_ATTEMPTS).contains(&msg.attempt)
    {
        return Err(MeterWriteError::InvalidEvent);
    }
    Ok(MeterEvent {
        job_id: msg.job_id.clone(),
        user_id: msg.user_id.clone(),
        stage: stage.to_string(),
        outcome,
        attempt: msg.attempt,
    })
}

pub fn meter_write_body(event: &MeterEvent) -> serde_json::Value {
    serde_json::to_value(event).expect("MeterEvent serializes")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeterTransportReason {
    BindingMissing,
    WriteFailed,
}

impl MeterTransportReason {
    pub(crate) fn redact<T, E>(self, result: Result<T, E>) -> Result<T, Self> {
        result.map_err(|_| self)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MeterWriteError {
    UnknownStage,
    InvalidEvent,
    Transport(MeterTransportReason),
    Rejected { status: u16 },
    AdmissionLedgerUnavailable,
}

impl MeterWriteError {
    pub fn reason_code(&self) -> &'static str {
        match self {
            Self::UnknownStage => "meter_unknown_stage",
            Self::InvalidEvent => "meter_invalid_event",
            Self::Transport(MeterTransportReason::BindingMissing) => "meter_binding_missing",
            Self::Transport(MeterTransportReason::WriteFailed) => "meter_write_failed",
            Self::Rejected { .. } => "meter_write_rejected",
            Self::AdmissionLedgerUnavailable => "admission_ledger_unavailable",
        }
    }

    pub fn is_retryable(&self) -> bool {
        !matches!(self, Self::UnknownStage)
    }

    pub fn http_status(&self) -> u16 {
        if self.is_retryable() {
            503
        } else {
            400
        }
    }
}

impl core::fmt::Display for MeterWriteError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.reason_code())
    }
}

impl std::error::Error for MeterWriteError {}

pub trait MeterSink {
    fn send(&mut self, dataset: &str, body: serde_json::Value)
        -> Result<u16, MeterTransportReason>;
}

pub fn emit_meter<S: MeterSink>(
    sink: &mut S,
    msg: &QueueMsg,
    stage: &str,
    outcome: MeterOutcome,
) -> Result<(), MeterWriteError> {
    let event = meter_event(msg, stage, outcome)?;
    let body = meter_write_body(&event);
    match sink.send(METER_DATASET, body) {
        Ok(status) if (200..300).contains(&status) => Ok(()),
        Ok(status) => Err(MeterWriteError::Rejected { status }),
        Err(reason) => Err(MeterWriteError::Transport(reason)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dispatch::build_upload_dispatch;
    use crate::fixtures::SMALL_NZB;

    #[test]
    fn meter_event_roundtrips_with_stage_and_outcome() {
        let msg = build_upload_dispatch("user_01", SMALL_NZB).unwrap();
        let ev = meter_event(&msg, "probe", MeterOutcome::Ok).unwrap();
        let back: MeterEvent = serde_json::from_str(&serde_json::to_string(&ev).unwrap()).unwrap();
        assert_eq!(ev, back);
        assert_eq!(ev.stage, "probe");
        assert_eq!(ev.attempt, 1);
    }

    struct RecordingSink {
        status: u16,
        writes: Vec<(String, serde_json::Value)>,
    }

    impl MeterSink for RecordingSink {
        fn send(
            &mut self,
            dataset: &str,
            body: serde_json::Value,
        ) -> Result<u16, MeterTransportReason> {
            self.writes.push((dataset.to_owned(), body));
            Ok(self.status)
        }
    }

    #[test]
    fn bounds_reject_invalid_meter_fields_before_writing() {
        let msg = build_upload_dispatch("user_01", SMALL_NZB).unwrap();
        let mut sink = RecordingSink {
            status: 204,
            writes: Vec::new(),
        };
        let (job, user) = (msg.job_id.as_str(), msg.user_id.as_str());
        for (job_id, user_id, attempt) in [
            ("a".repeat(65).as_str(), user, 1),
            ("../job", user, 1),
            (job, "é".repeat(65).as_str(), 1),
            (job, "bad:user", 1),
            (job, user, 0),
            (job, user, MAX_ATTEMPTS + 1),
            (job, user, u32::MAX),
        ] {
            let invalid = QueueMsg {
                job_id: job_id.into(),
                user_id: user_id.into(),
                attempt,
                ..msg.clone()
            };
            let err = emit_meter(&mut sink, &invalid, "probe", MeterOutcome::Ok).unwrap_err();
            assert_eq!(err, MeterWriteError::InvalidEvent);
            assert_eq!(err.http_status(), 503);
        }
        assert!(sink.writes.is_empty());
    }

    #[test]
    fn existing_stages_emit_one_exact_event_for_each_supported_outcome() {
        let upload = build_upload_dispatch("user_01", SMALL_NZB).unwrap();
        let search = crate::dispatch::build_search_dispatch(
            "user_01",
            "synthetic query",
            "vault_idx_01-ab",
            &[3000],
            10,
            0,
        )
        .unwrap();
        for mut msg in [upload, search] {
            msg.attempt = 3;
            for stage in WORKFLOW_STEPS {
                for (outcome, wire_outcome) in [
                    (MeterOutcome::Ok, "ok"),
                    (MeterOutcome::Retry, "retry"),
                    (MeterOutcome::Failed, "failed"),
                ] {
                    let mut sink = RecordingSink {
                        status: 204,
                        writes: Vec::new(),
                    };
                    assert_eq!(emit_meter(&mut sink, &msg, stage, outcome), Ok(()));
                    assert_eq!(
                        sink.writes,
                        [(
                            METER_DATASET.to_owned(),
                            serde_json::json!({
                                "job_id": msg.job_id,
                                "user_id": msg.user_id,
                                "stage": stage,
                                "outcome": wire_outcome,
                                "attempt": 3,
                            })
                        )],
                        "{:?} {stage}/{wire_outcome} must emit exactly one five-field event",
                        msg.source,
                    );
                }
            }
        }
    }

    #[test]
    fn meter_accepts_only_2xx_at_status_boundaries() {
        let msg = build_upload_dispatch("user_01", SMALL_NZB).unwrap();
        for (status, expected) in [
            (199, Err(MeterWriteError::Rejected { status: 199 })),
            (200, Ok(())),
            (299, Ok(())),
            (300, Err(MeterWriteError::Rejected { status: 300 })),
        ] {
            let mut sink = RecordingSink {
                status,
                writes: Vec::new(),
            };
            assert_eq!(
                emit_meter(&mut sink, &msg, "probe", MeterOutcome::Ok),
                expected
            );
            assert_eq!(sink.writes.len(), 1, "no inline retry for {status}");
        }
    }

    #[test]
    fn dataset_names_match_wrangler_example() {
        assert_eq!(METER_DATASET_BINDING, "INGEST_METER");
        assert_eq!(METER_DATASET, "nntune_ingest_meter");
    }
}
