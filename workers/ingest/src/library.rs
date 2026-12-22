use crate::jobs::validate_job_id;
use crate::queue::{validate_mbid, LibraryWrite};
use crate::retry::{JobError, ERR_ACCOUNT_DELETING};
use std::collections::HashSet;

pub const LIBRARY_DB_BINDING: &str = "LIBRARY_DB";

pub const LIBRARY_DB_DEADLINE_MS: u64 = 10_000;

pub async fn with_db_deadline<O, D, T, E>(
    operation: O,
    deadline: D,
    on_expiry: impl FnOnce() -> E,
) -> Result<T, E>
where
    O: std::future::Future<Output = Result<T, E>>,
    D: std::future::Future<Output = ()>,
{
    use std::task::Poll;
    let mut operation = Box::pin(operation);
    let mut deadline = Box::pin(deadline);
    match std::future::poll_fn(|cx| {
        if deadline.as_mut().poll(cx).is_ready() {
            return Poll::Ready(None);
        }
        match operation.as_mut().poll(cx) {
            Poll::Ready(output) => Poll::Ready(Some(output)),
            Poll::Pending => Poll::Pending,
        }
    })
    .await
    {
        Some(output) => output,
        None => Err(on_expiry()),
    }
}

pub const UPSERT_PARAM_ORDER: [&str; 5] = [
    "job_id",
    "user_id",
    "idempotency_key",
    "release_mbid",
    "recording_mbids",
];

pub fn upsert_library_sql() -> &'static str {
    "INSERT INTO library (job_id, user_id, idempotency_key, release_mbid, recording_mbids) \
     SELECT $1, $2, $3, $4, $5 \
     FROM (SELECT id FROM users WHERE id = $2 AND deleting_at IS NULL FOR SHARE) AS writer_fence \
     ON CONFLICT (idempotency_key) DO UPDATE SET \
     job_id = EXCLUDED.job_id, \
     release_mbid = EXCLUDED.release_mbid, \
     recording_mbids = EXCLUDED.recording_mbids \
     WHERE library.user_id = EXCLUDED.user_id"
}

pub fn upsert_shared_library_sql() -> &'static str {
    include_str!("library_shared_upsert.sql").trim_end()
}

pub const SHARED_UPSERT_PARAM_ORDER: [&str; 4] = [
    "job_id",
    "idempotency_key",
    "release_mbid",
    "recording_mbids",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedUpsertParams<'a> {
    pub job_id: &'a str,
    pub idempotency_key: &'a str,
    pub release_mbid: Option<&'a str>,
    pub recording_mbids: &'a [String],
}

pub fn shared_upsert_params(write: &LibraryWrite) -> SharedUpsertParams<'_> {
    SharedUpsertParams {
        job_id: &write.job_id,
        idempotency_key: &write.idempotency_key,
        release_mbid: write.release_mbid.as_deref(),
        recording_mbids: &write.recording_mbids,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpsertOutcome {
    Written,
    AccountDeleting,
}

pub const fn upsert_outcome(affected_rows: u64) -> UpsertOutcome {
    if affected_rows == 0 {
        UpsertOutcome::AccountDeleting
    } else {
        UpsertOutcome::Written
    }
}

pub fn upsert_job_result(affected_rows: u64) -> Result<(), JobError> {
    match upsert_outcome(affected_rows) {
        UpsertOutcome::Written => Ok(()),
        UpsertOutcome::AccountDeleting => Err(JobError::permanent(
            ERR_ACCOUNT_DELETING,
            "account is being deleted",
        )),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpsertParams<'a> {
    pub job_id: &'a str,
    pub user_id: &'a str,
    pub idempotency_key: &'a str,
    pub release_mbid: Option<&'a str>,
    pub recording_mbids: &'a [String],
}

pub fn upsert_params(write: &LibraryWrite) -> UpsertParams<'_> {
    UpsertParams {
        job_id: &write.job_id,
        user_id: &write.user_id,
        idempotency_key: &write.idempotency_key,
        release_mbid: write.release_mbid.as_deref(),
        recording_mbids: &write.recording_mbids,
    }
}

pub fn is_deterministic_sqlstate(sqlstate: Option<&str>) -> bool {
    matches!(
        sqlstate.and_then(|code| code.get(..2)),
        Some("42" | "22" | "23")
    )
}

pub fn validate_library_write(write: &LibraryWrite) -> Result<(), &'static str> {
    if write.user_id.is_empty() || write.user_id.len() > 128 {
        return Err("user id must be 1..=128 chars");
    }
    validate_shared_library_write(&shared_upsert_params(write))?;
    if write.idempotency_key.split(':').nth(1) != Some(write.user_id.as_str()) {
        return Err("idempotency key must belong to the write owner");
    }
    Ok(())
}

pub fn validate_shared_library_write(write: &SharedUpsertParams<'_>) -> Result<(), &'static str> {
    if !validate_job_id(write.job_id) {
        return Err("job id must be 1..=64 url-safe chars");
    }
    if write.idempotency_key.len() > 640
        || !write.idempotency_key.starts_with("ingest:")
        || write.idempotency_key.bytes().filter(|b| *b == b':').count() < 2
    {
        return Err("idempotency key must be an ingest key");
    }
    if let Some(mbid) = write.release_mbid {
        if !validate_mbid(mbid) {
            return Err("release mbid must be canonical 8-4-4-4-12 hex");
        }
    }
    if write.recording_mbids.len() > 10_000 {
        return Err("too many recording mbids");
    }
    if write.recording_mbids.iter().any(|m| !validate_mbid(m)) {
        return Err("recording mbids must be canonical 8-4-4-4-12 hex");
    }
    if !write.recording_mbids.is_empty() && write.release_mbid.is_none() {
        return Err("recordings require a release mbid");
    }
    {
        let mut seen = HashSet::with_capacity(write.recording_mbids.len());
        if write
            .recording_mbids
            .iter()
            .any(|m| !seen.insert(m.to_ascii_lowercase()))
        {
            return Err("duplicate recording mbids");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::queue::LibraryWrite;

    fn write() -> LibraryWrite {
        LibraryWrite {
            job_id: "job_0123456789abcdef".into(),
            user_id: "user_01".into(),
            idempotency_key: format!("ingest:user_01:{}:upload", "a".repeat(64)),
            release_mbid: Some("f5c2d4b1-3a7e-4d1c-9e2f-0a1b2c3d4e5f".into()),
            recording_mbids: vec!["f5c2d4b1-3a7e-4d1c-9e2f-0a1b2c3d4e5f".into()],
        }
    }

    #[test]
    fn shared_upsert_binds_no_owner_and_locks_the_job() {
        let sql = upsert_shared_library_sql();
        assert!(sql.contains("SELECT $1, NULL, $2, $3, $4"));
        assert!(sql
            .contains("FROM (SELECT id FROM ingest_jobs WHERE id = $1 FOR SHARE) AS writer_fence"));
        assert!(!sql.contains("FROM users"));
        assert!(!sql.contains("deleting_at"));
        assert!(!sql.contains("$5"));
        assert!(sql.contains("ON CONFLICT (idempotency_key) DO UPDATE SET"));
        assert!(sql.contains("user_id = EXCLUDED.user_id"));
        assert!(sql.ends_with("WHERE library.user_id IS NULL"));
        assert_eq!(
            SHARED_UPSERT_PARAM_ORDER,
            [
                "job_id",
                "idempotency_key",
                "release_mbid",
                "recording_mbids"
            ]
        );
        let mut w = write();
        w.user_id.clear();
        let params = shared_upsert_params(&w);
        assert_eq!(
            [
                params.job_id,
                params.idempotency_key,
                params.release_mbid.unwrap()
            ],
            [
                w.job_id.as_str(),
                w.idempotency_key.as_str(),
                w.release_mbid.as_deref().unwrap()
            ]
        );
        assert_eq!(params.recording_mbids, w.recording_mbids);
        assert_eq!(params, shared_upsert_params(&w.clone()));
        assert!(validate_shared_library_write(&params).is_ok());
        assert!(validate_library_write(&w).is_err());
        w.recording_mbids.push(w.recording_mbids[0].clone());
        assert!(validate_shared_library_write(&shared_upsert_params(&w)).is_err());
        w.recording_mbids.clear();
        w.release_mbid = None;
        assert!(validate_shared_library_write(&shared_upsert_params(&w)).is_ok());
        w.job_id.clear();
        assert!(validate_shared_library_write(&shared_upsert_params(&w)).is_err());
    }

    #[test]
    fn upsert_is_fenced_on_the_owner_row_in_statement() {
        let sql = upsert_library_sql();
        assert!(
            sql.contains(
                "SELECT $1, $2, $3, $4, $5 FROM (SELECT id FROM users WHERE id = $2 AND deleting_at IS NULL FOR SHARE) AS writer_fence"
            ),
            "{sql}"
        );
        assert!(!sql.contains("FROM users WHERE id = $1"), "{sql}");
        assert!(!sql.contains("WHERE id = $1 AND deleting_at"), "{sql}");
        assert!(!sql.contains("FOR UPDATE"), "{sql}");
        assert!(!sql.contains("NOWAIT"), "{sql}");
        assert!(!sql.contains("SKIP LOCKED"), "{sql}");
        assert!(!sql.contains("deleting_at IS NOT NULL"), "{sql}");
        let fence_at = sql.find("writer_fence").unwrap();
        let conflict_at = sql.find("ON CONFLICT (idempotency_key)").unwrap();
        assert!(fence_at < conflict_at, "{sql}");
    }

    #[test]
    fn upsert_job_result_pins_the_fenced_zero_row_to_permanent_account_deleting() {
        assert!(upsert_job_result(1).is_ok());
        assert!(upsert_job_result(u64::MAX).is_ok());
        let err = upsert_job_result(0).expect_err("0 rows is the fence refusal");
        assert_eq!(err.code, ERR_ACCOUNT_DELETING);
        assert!(
            !err.transient,
            "a fenced writer never queues behind the delete"
        );
    }

    #[test]
    fn validation_accepts_unmatched_and_matched_writes() {
        assert!(validate_library_write(&write()).is_ok());
        let mut unmatched = write();
        unmatched.release_mbid = None;
        unmatched.recording_mbids.clear();
        assert!(validate_library_write(&unmatched).is_ok());
    }

    #[test]
    fn validation_rejects_bad_keys_and_mbids() {
        let mut w = write();
        w.idempotency_key.clear();
        assert!(validate_library_write(&w).is_err());
        w = write();
        w.idempotency_key = "not-our-key".into();
        assert!(validate_library_write(&w).is_err());
        w = write();
        w.release_mbid = Some("not-an-mbid".into());
        assert!(validate_library_write(&w).is_err());
        w = write();
        w.recording_mbids = vec!["zzz".into()];
        assert!(validate_library_write(&w).is_err());
        w = write();
        w.job_id.clear();
        assert!(validate_library_write(&w).is_err());
    }

    #[test]
    fn deterministic_sqlstate_classes_fail_fast() {
        for code in ["42P01", "42P10", "42501", "22001", "22P02", "23505"] {
            assert!(is_deterministic_sqlstate(Some(code)), "{code}");
        }
        for code in [Some("08006"), Some("57P03"), Some(""), Some("4"), None] {
            assert!(!is_deterministic_sqlstate(code), "{code:?}");
        }
    }

    #[test]
    fn binding_name_matches_wrangler_example() {
        assert_eq!(LIBRARY_DB_BINDING, "LIBRARY_DB");
    }
}
