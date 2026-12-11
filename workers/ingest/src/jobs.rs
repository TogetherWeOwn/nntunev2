use serde::{Deserialize, Serialize};

use crate::probe::ProbeTally;

pub const MAX_ATTEMPTS: u32 = 5;

pub const MAX_REPAIR_ROUNDS: u32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Queued,
    Searching,
    Parsing,
    Probing,
    Verifying,
    Repairing,
    Matching,
    Transcoding,
    Writing,
    Done,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobSource {
    IndexerSearch,
    NzbUpload,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobCheckpoint {
    pub job_id: String,
    pub user_id: String,
    pub idempotency_key: String,
    pub source: JobSource,
    pub state: JobState,
    pub attempt: u32,
    #[serde(default)]
    pub repair_rounds: u32,
    #[serde(default)]
    pub probe_tally: Option<ProbeTally>,
    #[serde(default)]
    pub par2_set_id: Option<String>,
    #[serde(default)]
    pub missing_blocks: u32,
    #[serde(default)]
    pub failure_code: Option<String>,
    pub failure_reason: Option<String>,
    #[serde(default)]
    pub provider_id: Option<String>,
    #[serde(default)]
    pub transcode_inputs: Vec<crate::transcode::TranscodeInput>,
    #[serde(default)]
    pub transcode_next: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) accepted_audio_manifest_v1: Option<crate::audio_manifest::AcceptedAudioManifest>,
}

impl JobCheckpoint {
    pub fn audio_manifest(&self) -> Option<&crate::audio_manifest::AcceptedAudioManifest> {
        self.accepted_audio_manifest_v1.as_ref()
    }

    pub fn freeze_audio_manifest(
        &mut self,
        manifest: crate::audio_manifest::AcceptedAudioManifest,
    ) -> Result<(), crate::audio_manifest::ManifestError> {
        use crate::audio_manifest::ManifestError;
        if !manifest.is_for(&self.job_id, &self.user_id) {
            return Err(ManifestError::Identity);
        }
        match self.audio_manifest() {
            Some(existing) if existing == &manifest => return Ok(()),
            Some(_) => return Err(ManifestError::Frozen),
            None if self.state != JobState::Matching => return Err(ManifestError::Invalid),
            None => {}
        }
        self.accepted_audio_manifest_v1 = Some(manifest);
        Ok(())
    }

    pub fn validate_audio_manifest(&self) -> Result<(), crate::audio_manifest::ManifestError> {
        if self
            .audio_manifest()
            .is_some_and(|m| !m.is_for(&self.job_id, &self.user_id))
        {
            return Err(crate::audio_manifest::ManifestError::Identity);
        }
        Ok(())
    }

    pub fn public_status(&self) -> serde_json::Value {
        let mut value = serde_json::to_value(self).expect("checkpoint serializes");
        value
            .as_object_mut()
            .expect("checkpoint object")
            .remove("accepted_audio_manifest_v1");
        value
    }
}

pub fn advance(state: JobState, source: JobSource, repair_needed: bool) -> JobState {
    match state {
        JobState::Queued => match source {
            JobSource::IndexerSearch => JobState::Searching,
            JobSource::NzbUpload => JobState::Parsing,
        },
        JobState::Searching => JobState::Parsing,
        JobState::Parsing => JobState::Probing,
        JobState::Probing => JobState::Verifying,
        JobState::Verifying => {
            if repair_needed {
                JobState::Repairing
            } else {
                JobState::Matching
            }
        }
        JobState::Repairing => JobState::Verifying,
        JobState::Matching => JobState::Transcoding,
        JobState::Transcoding => JobState::Writing,
        JobState::Writing => JobState::Done,
        JobState::Done => JobState::Done,
        JobState::Failed => JobState::Failed,
    }
}

pub fn advance_checkpoint(cp: &mut JobCheckpoint, repair_needed: bool) -> JobState {
    match cp.state {
        JobState::Verifying if repair_needed => {
            if cp.repair_rounds >= MAX_REPAIR_ROUNDS {
                cp.failure_code = Some("repair_budget_exhausted".to_string());
                cp.failure_reason = Some("repair budget exhausted".to_string());
                cp.state = JobState::Failed;
            } else {
                cp.repair_rounds += 1;
                cp.state = JobState::Repairing;
            }
        }
        _ => {
            cp.state = advance(cp.state, cp.source, repair_needed);
        }
    }
    cp.state
}

pub fn fail(state: JobState) -> JobState {
    match state {
        JobState::Done | JobState::Failed => state,
        _ => JobState::Failed,
    }
}

pub fn is_terminal(state: JobState) -> bool {
    matches!(state, JobState::Done | JobState::Failed)
}

pub fn can_retry(attempt: u32) -> bool {
    (1..MAX_ATTEMPTS).contains(&attempt)
}

pub fn derive_idempotency_key(
    user_id: &str,
    content_sha256_hex: &str,
    source_ref: &str,
) -> Result<String, &'static str> {
    if user_id.is_empty() || user_id.len() > 128 {
        return Err("user id must be 1..=128 chars");
    }
    if user_id.contains(':') || user_id.contains('\0') {
        return Err("user id must not contain ':'");
    }
    let hex_ok =
        content_sha256_hex.len() == 64 && content_sha256_hex.bytes().all(|b| b.is_ascii_hexdigit());
    if !hex_ok {
        return Err("content sha256 must be 64 hex chars");
    }
    if source_ref.is_empty() || source_ref.len() > 512 {
        return Err("source ref must be 1..=512 chars");
    }
    if source_ref.contains(':') || source_ref.contains('\0') {
        return Err("source ref must not contain ':'");
    }
    Ok(format!(
        "ingest:{user_id}:{}:{source_ref}",
        content_sha256_hex.to_ascii_lowercase()
    ))
}

pub fn validate_job_id(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= 64
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_job_skips_nothing_upload_skips_search() {
        assert_eq!(
            advance(JobState::Queued, JobSource::IndexerSearch, false),
            JobState::Searching
        );
        assert_eq!(
            advance(JobState::Queued, JobSource::NzbUpload, false),
            JobState::Parsing
        );
    }

    #[test]
    fn happy_path_reaches_done() {
        let mut s = advance(JobState::Queued, JobSource::IndexerSearch, false);
        for _ in 0..10 {
            s = advance(s, JobSource::IndexerSearch, false);
        }
        assert_eq!(s, JobState::Done);
        assert!(is_terminal(s));
    }

    #[test]
    fn repair_loops_back_to_verify_then_matches() {
        assert_eq!(
            advance(JobState::Verifying, JobSource::NzbUpload, true),
            JobState::Repairing
        );
        assert_eq!(
            advance(JobState::Repairing, JobSource::NzbUpload, false),
            JobState::Verifying
        );
        assert_eq!(
            advance(JobState::Verifying, JobSource::NzbUpload, false),
            JobState::Matching
        );
    }

    #[test]
    fn fail_sticks_terminal_states() {
        assert_eq!(fail(JobState::Probing), JobState::Failed);
        assert!(is_terminal(JobState::Failed));
        assert_eq!(fail(JobState::Done), JobState::Done);
        assert_eq!(fail(JobState::Failed), JobState::Failed);
    }

    #[test]
    fn retry_budget_is_bounded() {
        assert!(can_retry(1));
        assert!(can_retry(MAX_ATTEMPTS - 1));
        assert!(!can_retry(0));
        assert!(!can_retry(MAX_ATTEMPTS));
        assert!(!can_retry(MAX_ATTEMPTS + 1));
    }

    #[test]
    fn idempotency_key_binds_user_content_and_source() {
        let sha = "a".repeat(64);
        let k1 = derive_idempotency_key("u1", &sha, "upload").unwrap();
        let k2 = derive_idempotency_key("u1", &sha, "upload").unwrap();
        assert_eq!(k1, k2);
        assert!(k1.starts_with("ingest:u1:"));
        assert_ne!(k1, derive_idempotency_key("u2", &sha, "upload").unwrap());
        assert_ne!(k1, derive_idempotency_key("u1", &sha, "guid-9").unwrap());
    }

    #[test]
    fn idempotency_key_rejects_bad_inputs() {
        let sha = "b".repeat(64);
        assert!(derive_idempotency_key("", &sha, "upload").is_err());
        assert!(derive_idempotency_key("u", "xyz", "upload").is_err());
        assert!(derive_idempotency_key("u", &sha, "").is_err());
        assert!(derive_idempotency_key("u", &"A".repeat(64), "upload").is_ok());
    }

    #[test]
    fn idempotency_key_rejects_delimiter_confusion() {
        let s1 = "c".repeat(64);
        let s2 = "d".repeat(64);
        assert!(derive_idempotency_key("u", &s1, "x/y/S2/r").is_ok());
        assert!(derive_idempotency_key("u", &s1, "x:y").is_err());
        assert!(derive_idempotency_key("u:y:x", &s2, "r").is_err());
        assert!(derive_idempotency_key("u\0", &s1, "upload").is_err());
        assert!(derive_idempotency_key("u", &s1, "up\0load").is_err());
    }

    fn checkpoint_at(state: JobState) -> JobCheckpoint {
        JobCheckpoint {
            job_id: "job_0123456789abcdef".to_string(),
            user_id: "user_01".to_string(),
            idempotency_key: format!("ingest:user_01:{}:upload", "a".repeat(64)),
            source: JobSource::NzbUpload,
            state,
            attempt: 1,
            repair_rounds: 0,
            probe_tally: None,
            par2_set_id: None,
            missing_blocks: 0,
            failure_code: None,
            failure_reason: None,
            provider_id: None,
            transcode_inputs: Vec::new(),
            transcode_next: 0,
            accepted_audio_manifest_v1: None,
        }
    }

    #[test]
    fn perpetual_repair_need_terminates_in_failed() {
        let mut cp = checkpoint_at(JobState::Verifying);
        cp.attempt = 3;
        for _ in 0..MAX_REPAIR_ROUNDS {
            assert_eq!(advance_checkpoint(&mut cp, true), JobState::Repairing);
            assert_eq!(advance_checkpoint(&mut cp, false), JobState::Verifying);
        }
        assert_eq!(advance_checkpoint(&mut cp, true), JobState::Failed);
        assert_eq!(cp.attempt, 3);
        assert_eq!(cp.repair_rounds, MAX_REPAIR_ROUNDS);
        assert!(is_terminal(cp.state));
        assert_eq!(cp.failure_code.as_deref(), Some("repair_budget_exhausted"));
        assert_eq!(
            cp.failure_reason.as_deref(),
            Some("repair budget exhausted")
        );
    }

    #[test]
    fn checkpoint_advance_matches_pure_advance_off_the_repair_path() {
        let mut cp = checkpoint_at(JobState::Queued);
        assert_eq!(advance_checkpoint(&mut cp, false), JobState::Parsing);
        assert_eq!(cp.repair_rounds, 0);
        let mut cp = checkpoint_at(JobState::Verifying);
        assert_eq!(advance_checkpoint(&mut cp, false), JobState::Matching);
        assert_eq!(cp.repair_rounds, 0);
    }

    #[test]
    fn checkpoint_carries_the_probe_tally_with_legacy_default() {
        use crate::probe::ProbeTally;

        let mut cp = checkpoint_at(JobState::Probing);
        assert!(cp.probe_tally.is_none());
        cp.probe_tally = Some(ProbeTally::new(2));
        let back: JobCheckpoint =
            serde_json::from_str(&serde_json::to_string(&cp).unwrap()).unwrap();
        assert_eq!(back, cp);

        let legacy = serde_json::json!({
            "job_id": "job_0123456789abcdef",
            "user_id": "user_01",
            "idempotency_key": format!("ingest:user_01:{}:upload", "a".repeat(64)),
            "source": "nzb_upload",
            "state": "probing",
            "attempt": 1,
            "failure_reason": null,
        });
        let legacy_cp: JobCheckpoint = serde_json::from_value(legacy).unwrap();
        assert!(legacy_cp.probe_tally.is_none());
        assert_eq!(legacy_cp.repair_rounds, 0);
    }

    #[test]
    fn checkpoint_carries_provider_attribution_with_legacy_default() {
        let mut cp = checkpoint_at(JobState::Verifying);
        assert!(cp.provider_id.is_none());
        cp.provider_id = Some("11111111-1111-4111-8111-111111111111".to_string());
        let back: JobCheckpoint =
            serde_json::from_str(&serde_json::to_string(&cp).unwrap()).unwrap();
        assert_eq!(back, cp);
        assert_eq!(
            back.provider_id.as_deref(),
            Some("11111111-1111-4111-8111-111111111111")
        );

        let legacy = serde_json::json!({
            "job_id": "job_0123456789abcdef",
            "user_id": "user_01",
            "idempotency_key": format!("ingest:user_01:{}:upload", "a".repeat(64)),
            "source": "nzb_upload",
            "state": "verifying",
            "attempt": 1,
            "failure_reason": null,
        });
        let legacy_cp: JobCheckpoint = serde_json::from_value(legacy).unwrap();
        assert!(legacy_cp.provider_id.is_none());
    }

    #[test]
    fn job_id_validation_rejects_path_tricks() {
        assert!(validate_job_id("job_01-abc"));
        assert!(!validate_job_id(""));
        assert!(!validate_job_id("../../etc"));
        assert!(!validate_job_id("a/b"));
        assert!(!validate_job_id(&"x".repeat(65)));
    }
}
