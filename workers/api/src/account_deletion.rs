pub const GRACE_SECONDS: i64 = 86_400;

pub const SCHEDULE_ACCOUNT_DELETION_SQL: &str = r#"
WITH locked_user AS MATERIALIZED (
    SELECT id FROM users WHERE id = $1 FOR NO KEY UPDATE
), request_time AS MATERIALIZED (
    SELECT id, clock_timestamp() AS requested_at FROM locked_user
), fenced_user AS (
    UPDATE users
    SET deleting_at = COALESCE(users.deleting_at, request_time.requested_at)
    FROM request_time
    WHERE users.id = request_time.id
    RETURNING users.id, request_time.requested_at
)
INSERT INTO delete_operations (
    user_id, scope, container_id, cursor, state, erase_after, started_at
)
SELECT id, 'account', NULL, '{}'::jsonb, 'scheduled',
       requested_at + interval '24 hours', requested_at
FROM fenced_user
ON CONFLICT (user_id) WHERE scope = 'account'
DO UPDATE SET id = delete_operations.id
RETURNING id
"#;

pub const LOCK_ACCOUNT_DELETION_USER_SQL: &str = r#"
SELECT id FROM users WHERE id = $1 FOR UPDATE
"#;

pub const CANCEL_ACCOUNT_DELETION_SQL: &str = r#"
WITH cancelled AS (
    DELETE FROM delete_operations
    WHERE id = $1 AND user_id = $2 AND state = 'scheduled' AND scope = 'account'
    RETURNING user_id
)
UPDATE users
SET deleting_at = NULL
FROM cancelled
WHERE users.id = cancelled.user_id
RETURNING users.id
"#;

pub const START_ACCOUNT_ERASURE_SQL: &str = r#"
UPDATE delete_operations
SET state = 'running', heartbeat_at = now()
WHERE id = $1 AND scope = 'account' AND state = 'scheduled' AND erase_after <= now()
  AND EXISTS (
      SELECT 1 FROM users WHERE users.id = delete_operations.user_id AND deleting_at IS NOT NULL
  )
RETURNING id
"#;

pub const OPERATION_STATUS_SQL: &str = r#"
SELECT id, scope, container_id, cursor, state, erase_after,
       heartbeat_at, consecutive_failures, last_error, started_at
FROM delete_operations
WHERE id = $1 AND user_id = $2
"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelOutcome {
    ErasureStarted,
    Cancelled,
}

impl CancelOutcome {
    pub const fn http_status(self) -> u16 {
        match self {
            Self::ErasureStarted => 409,
            Self::Cancelled => 200,
        }
    }
}

pub const fn cancel_outcome(affected_rows: u64) -> CancelOutcome {
    if affected_rows == 0 {
        CancelOutcome::ErasureStarted
    } else {
        CancelOutcome::Cancelled
    }
}

pub const ACCOUNT_DELETING_CODE: &str = "account_deleting";

pub const ACCOUNT_DELETING_PROBE_SQL: &str = r#"
SELECT (deleting_at IS NOT NULL) AS deleting FROM users WHERE id = $1
"#;

pub const WRITER_FENCE_USER_SQL: &str = r#"
SELECT id FROM users WHERE id = $1 AND deleting_at IS NULL FOR SHARE
"#;

/// `NO KEY` lets foreign-key checks pass: another transaction adding a child
/// row must not hold up this account's plays.
pub const PRIVATE_SESSION_ACCOUNT_FENCE_SQL: &str = r#"
SELECT id FROM users WHERE id = $1 AND deleting_at IS NULL FOR NO KEY UPDATE
"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FencedWriteOutcome {
    Written,
    AccountDeleting,
    NoRow,
}

pub const fn classify_fenced_write(
    affected_rows: u64,
    account_deleting: Option<bool>,
) -> FencedWriteOutcome {
    if affected_rows > 0 {
        FencedWriteOutcome::Written
    } else if matches!(account_deleting, Some(true)) {
        FencedWriteOutcome::AccountDeleting
    } else {
        FencedWriteOutcome::NoRow
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn normalize(value: &str) -> String {
        value
            .chars()
            .filter(|character| !character.is_whitespace())
            .flat_map(char::to_lowercase)
            .collect()
    }

    #[test]
    fn writer_fence_locks_only_a_non_deleting_user_row() {
        let sql = normalize(WRITER_FENCE_USER_SQL);
        assert_eq!(
            sql, "selectidfromuserswhereid=$1anddeleting_atisnullforshare",
            "{sql}"
        );
        assert!(!sql.contains("forupdate"), "{sql}");
        assert!(!sql.contains("nowait"), "{sql}");
    }

    #[test]
    fn probe_reads_the_marker_without_locking() {
        let sql = normalize(ACCOUNT_DELETING_PROBE_SQL);
        assert_eq!(
            sql, "select(deleting_atisnotnull)asdeletingfromuserswhereid=$1",
            "{sql}"
        );
        assert!(!sql.contains("forshare"), "{sql}");
        assert!(!sql.contains("forupdate"), "{sql}");
    }

    #[test]
    fn fenced_write_classification_is_stable() {
        for probe in [Some(true), Some(false), None] {
            assert_eq!(
                classify_fenced_write(1, probe),
                FencedWriteOutcome::Written,
                "{probe:?}"
            );
        }
        assert_eq!(
            classify_fenced_write(0, Some(true)),
            FencedWriteOutcome::AccountDeleting
        );
        assert_eq!(
            classify_fenced_write(0, Some(false)),
            FencedWriteOutcome::NoRow
        );
        assert_eq!(classify_fenced_write(0, None), FencedWriteOutcome::NoRow);
        assert_eq!(ACCOUNT_DELETING_CODE, "account_deleting");
    }
}
