use serde::{Deserialize, Serialize};

use crate::dispatch::{content_sha256_hex, PAYLOAD_KEY_PREFIX};
use crate::jobs::{JobSource, JobState};

pub const WORKFLOW_STEPS: [&str; 8] = [
    "search",
    "parse",
    "probe",
    "verify",
    "repair",
    "match",
    "transcode",
    "write",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueMsg {
    pub job_id: String,
    pub user_id: String,
    pub idempotency_key: String,
    pub source: JobSource,
    pub state: JobState,
    pub attempt: u32,
    #[serde(default)]
    pub repair_rounds: u32,
    #[serde(default)]
    pub query: Option<String>,
    #[serde(default)]
    pub indexer_ref: Option<String>,
    #[serde(default)]
    pub categories: Vec<u32>,
    #[serde(default)]
    pub limit: Option<u32>,
    #[serde(default)]
    pub page: Option<u32>,
    #[serde(default)]
    pub trace_id: Option<String>,
    #[serde(default)]
    pub payload_ref: Option<String>,
    #[serde(default)]
    pub provider_id: Option<String>,
}

impl QueueMsg {
    pub(crate) fn matches_upload_payload(&self, payload: &[u8]) -> bool {
        let digest = content_sha256_hex(payload);
        self.payload_ref.as_deref() == Some(&format!("{PAYLOAD_KEY_PREFIX}{digest}"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepairRequest {
    pub job_id: String,
    pub user_id: String,
    pub idempotency_key: String,
    pub par2_set_id: String,
    pub missing_blocks: u32,
    #[serde(default)]
    pub round: u32,
    #[serde(default)]
    pub scratch_prefix: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryWrite {
    pub job_id: String,
    pub user_id: String,
    pub idempotency_key: String,
    pub release_mbid: Option<String>,
    pub recording_mbids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchRequest {
    #[serde(default)]
    pub user_id: Option<String>,
    pub query: String,
    pub indexer_ref: String,
    pub categories: Vec<u32>,
    pub limit: u32,
    pub page: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NzbUploadRequest {
    #[serde(default)]
    pub user_id: Option<String>,
    pub filename: String,
    pub nzb_xml: String,
}

pub fn validate_mbid(raw: &str) -> bool {
    const GROUPS: [usize; 5] = [8, 4, 4, 4, 12];
    let parts: Vec<&str> = raw.split('-').collect();
    if parts.len() != GROUPS.len() {
        return false;
    }
    parts
        .iter()
        .zip(GROUPS)
        .all(|(p, len)| p.len() == len && p.bytes().all(|b| b.is_ascii_hexdigit()))
}

pub fn validate_indexer_ref(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= 128
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn validate_provider_id(raw: &str) -> bool {
    const GROUPS: [usize; 5] = [8, 4, 4, 4, 12];
    let parts: Vec<&str> = raw.split('-').collect();
    if parts.len() != GROUPS.len() {
        return false;
    }
    parts
        .iter()
        .zip(GROUPS)
        .all(|(p, len)| p.len() == len && p.bytes().all(|b| b.is_ascii_hexdigit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_id_pins_the_uuid_shape() {
        assert!(validate_provider_id("11111111-1111-4111-8111-111111111111"));
        // Case-insensitive: the ::uuid cast normalizes.
        assert!(validate_provider_id("AAAAAAAA-1111-4111-8111-111111111111"));
        for bad in [
            "",
            "not-a-uuid",
            "11111111-1111-4111-8111-11111111111",
            "11111111-1111-4111-8111-1111111111111",
            "11111111111141118111111111111111",
            "zzzzzzzz-1111-4111-8111-111111111111",
            "11111111_1111_4111_8111_111111111111",
            "11111111-1111-4111-8111-111111111111-extra",
        ] {
            assert!(!validate_provider_id(bad), "{bad}");
        }
    }

    #[test]
    fn queue_msg_reads_pre_input_messages() {
        let legacy = serde_json::json!({
            "job_id": "job_1",
            "user_id": "u1",
            "idempotency_key": "ingest:u1:abc:upload",
            "source": "nzb_upload",
            "state": "queued",
            "attempt": 1,
        });
        let msg: QueueMsg = serde_json::from_value(legacy).unwrap();
        assert_eq!(msg.repair_rounds, 0);
        assert!(msg.query.is_none());
        assert!(msg.payload_ref.is_none());
        assert!(msg.categories.is_empty());
    }

    #[test]
    fn indexer_ref_rejects_raw_urls_and_keys() {
        assert!(validate_indexer_ref("vault_idx_01-ab"));
        assert!(!validate_indexer_ref(""));
        assert!(!validate_indexer_ref("https://indexer.example?apikey=x"));
        assert!(!validate_indexer_ref("key with spaces"));
    }
}
