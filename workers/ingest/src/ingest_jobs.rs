use crate::dispatch::make_job_id;
use crate::jobs::derive_idempotency_key;

pub const MAX_ACCEPTED_AT_SECS: i64 = 253402300799;

pub const MAX_ADMIT_KEY_BYTES: usize = 768;

pub const INGEST_JOB_ADMIT_PARAM_ORDER: [&str; 4] =
    ["id", "user_id", "idempotency_key", "accepted_at"];

pub fn upsert_ingest_job_sql() -> &'static str {
    "INSERT INTO ingest_jobs (id, user_id, idempotency_key, accepted_at, status) SELECT $1, $2, $3, $4, 'queued' FROM (SELECT id FROM users WHERE id = $2 AND deleting_at IS NULL FOR SHARE) AS writer_fence ON CONFLICT (id) DO NOTHING"
}

pub const INGEST_JOB_TRANSITION_PARAM_ORDER: [&str; 3] = ["id", "user_id", "status"];

pub fn transition_ingest_job_sql() -> &'static str {
    "UPDATE ingest_jobs SET status = $3 FROM (SELECT id FROM users WHERE id = $2 AND deleting_at IS NULL FOR SHARE) AS writer_fence WHERE ingest_jobs.id = $1 AND ingest_jobs.user_id = $2 AND ingest_jobs.user_id = writer_fence.id AND ingest_jobs.status IN ('queued', 'running')"
}

pub fn select_ingest_job_status_sql() -> &'static str {
    "SELECT status FROM ingest_jobs WHERE id = $1 AND user_id = $2"
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransitionOutcome {
    Converged,
    MissingOrFenced,
}

pub fn classify_transition_zero_rows(status: Option<&str>) -> TransitionOutcome {
    match status {
        Some("done") | Some("failed") => TransitionOutcome::Converged,
        _ => TransitionOutcome::MissingOrFenced,
    }
}

pub fn validate_transition_status(raw: &str) -> bool {
    matches!(raw, "done" | "failed")
}

pub fn validate_admit_params(
    job_id: &str,
    user_id: &str,
    idempotency_key: &str,
    accepted_at: i64,
) -> Result<(), &'static str> {
    let invalid_key = "invalid ingest idempotency key";
    if idempotency_key.len() > MAX_ADMIT_KEY_BYTES {
        return Err(invalid_key);
    }
    let (key_user, rest) = idempotency_key
        .strip_prefix("ingest:")
        .and_then(|key| key.split_once(':'))
        .ok_or(invalid_key)?;
    let (sha, source_ref) = rest.split_once(':').ok_or(invalid_key)?;
    if key_user != user_id || derive_idempotency_key(user_id, sha, source_ref)? != idempotency_key {
        return Err(invalid_key);
    }
    if job_id != make_job_id(user_id, sha, source_ref) {
        return Err("job id does not match ingest idempotency key");
    }
    if !(0..=MAX_ACCEPTED_AT_SECS).contains(&accepted_at) {
        return Err("accepted_at must be 0..=253402300799 unix seconds");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admission_upsert_shape_is_pinned() {
        assert_eq!(
            upsert_ingest_job_sql(),
            "INSERT INTO ingest_jobs (id, user_id, idempotency_key, accepted_at, status) \
             SELECT $1, $2, $3, $4, 'queued' \
             FROM (SELECT id FROM users WHERE id = $2 AND deleting_at IS NULL FOR SHARE) AS writer_fence \
             ON CONFLICT (id) DO NOTHING"
        );
        assert_eq!(
            INGEST_JOB_ADMIT_PARAM_ORDER,
            ["id", "user_id", "idempotency_key", "accepted_at"]
        );
        let sql = upsert_ingest_job_sql();
        assert!(
            sql.contains(
                "SELECT $1, $2, $3, $4, 'queued' FROM (SELECT id FROM users WHERE id = $2 AND deleting_at IS NULL FOR SHARE) AS writer_fence"
            ),
            "{sql}"
        );
        assert!(!sql.contains("FOR UPDATE"), "{sql}");
        assert!(!sql.contains("NOWAIT"), "{sql}");
        assert!(!sql.contains("SKIP LOCKED"), "{sql}");
        assert!(sql.contains("SELECT $1, $2, $3, $4, 'queued'"), "{sql}");
        assert!(sql.contains("ON CONFLICT (id) DO NOTHING"), "{sql}");
        assert!(
            !sql.contains("ON CONFLICT (user_id, idempotency_key)"),
            "{sql}"
        );
    }

    #[test]
    fn terminal_transition_shape_is_pinned() {
        assert_eq!(
            transition_ingest_job_sql(),
            "UPDATE ingest_jobs SET status = $3 \
             FROM (SELECT id FROM users WHERE id = $2 AND deleting_at IS NULL FOR SHARE) AS writer_fence \
             WHERE ingest_jobs.id = $1 AND ingest_jobs.user_id = $2 AND ingest_jobs.user_id = writer_fence.id AND ingest_jobs.status IN ('queued', 'running')"
        );
        assert_eq!(
            INGEST_JOB_TRANSITION_PARAM_ORDER,
            ["id", "user_id", "status"]
        );
        let sql = transition_ingest_job_sql();
        assert!(
            sql.contains("ingest_jobs.status IN ('queued', 'running')"),
            "{sql}"
        );
        assert_eq!(
            select_ingest_job_status_sql(),
            "SELECT status FROM ingest_jobs WHERE id = $1 AND user_id = $2"
        );
    }

    #[test]
    fn transition_zero_rows_classify_by_stored_status() {
        assert_eq!(
            classify_transition_zero_rows(Some("done")),
            TransitionOutcome::Converged
        );
        assert_eq!(
            classify_transition_zero_rows(Some("failed")),
            TransitionOutcome::Converged
        );
        assert_eq!(
            classify_transition_zero_rows(Some("queued")),
            TransitionOutcome::MissingOrFenced
        );
        assert_eq!(
            classify_transition_zero_rows(Some("running")),
            TransitionOutcome::MissingOrFenced
        );
        assert_eq!(
            classify_transition_zero_rows(None),
            TransitionOutcome::MissingOrFenced
        );
    }

    #[test]
    fn admission_params_are_validated_before_they_touch_the_database() {
        let sha = "a".repeat(64);
        let key = format!("ingest:user_01:{sha}:upload");
        let id = make_job_id("user_01", &sha, "upload");
        assert!(validate_admit_params(&id, "user_01", &key, 1700000000).is_ok());
        let foreign_key = format!("ingest:user_02:{sha}:upload");
        assert!(validate_admit_params(&id, "user_01", &foreign_key, 1700000000).is_err());
        assert!(validate_admit_params("", "user_01", &key, 1700000000).is_err());
        assert!(validate_admit_params("job_1", "", &key, 1700000000).is_err());
        assert!(validate_admit_params("job_1", &"u".repeat(129), &key, 1700000000).is_err());
        assert!(validate_admit_params("job_1", "user_01", "not-our-key", 1700000000).is_err());
        assert!(validate_admit_params("job_1", "user_01", "ingest:abc", 1700000000).is_err());
        assert!(validate_admit_params("job_1", "user_01", &"k".repeat(769), 1700000000).is_err());
        assert!(validate_admit_params(&id, "user_01", &key, -1).is_err());
        assert!(validate_admit_params(&id, "user_01", &key, 253402300800).is_err());
        assert!(validate_admit_params(&id, "user_01", &key, 0).is_ok());
        assert!(validate_admit_params(&id, "user_01", &key, MAX_ACCEPTED_AT_SECS).is_ok());
    }
}
