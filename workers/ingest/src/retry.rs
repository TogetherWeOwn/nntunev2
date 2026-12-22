use serde::{Deserialize, Serialize};

use crate::dispatch::{payload_retry_delay_ms, PAYLOAD_RETRY_ATTEMPTS};
use crate::jobs::{can_retry, is_terminal, JobCheckpoint, JobSource, JobState, MAX_ATTEMPTS};
use crate::newznab::redact_api_key;
use crate::queue::QueueMsg;

pub const DLQ_QUEUE_BINDING: &str = "INGEST_DLQ";
pub const DLQ_QUEUE_NAME: &str = "nntune-ingest-dlq";
pub const CONSUMER_MAX_RETRIES: u32 = 4;
pub const MAX_RETRY_DELAY_SECS: u32 = 60;
pub const MAX_HINTED_RETRY_DELAY_SECS: u32 = 300;

pub const ERR_SEARCH_FAILED: &str = "search_failed";
pub const ERR_PAYLOAD_MISSING: &str = "payload_missing";
pub const ERR_PARSE_FAILED: &str = "parse_failed";
pub const ERR_PROBE_FAILED: &str = "probe_failed";
pub const ERR_VERIFY_FAILED: &str = "verify_failed";
pub const ERR_REPAIR_FAILED: &str = "repair_failed";
pub const ERR_MATCH_FAILED: &str = "match_failed";
pub const ERR_TRANSCODE_FAILED: &str = "transcode_failed";
pub const ERR_WRITE_FAILED: &str = "write_failed";
pub const ERR_ACCOUNT_DELETING: &str = "account_deleting";

const _: () = assert!(CONSUMER_MAX_RETRIES == MAX_ATTEMPTS - 1);
const _: () = assert!(CONSUMER_MAX_RETRIES == PAYLOAD_RETRY_ATTEMPTS);

pub fn retry_delay_secs(attempt: u32) -> u32 {
    let retry_index = attempt.saturating_sub(1);
    (payload_retry_delay_ms(retry_index) / 1000) as u32
}

pub(crate) fn pool_retry_after(header: Option<&str>, default: u32, cap: u32) -> u32 {
    let digits = header.unwrap_or_default().trim_matches([' ', '\t']);
    if digits.is_empty() || !digits.bytes().all(|digit| digit.is_ascii_digit()) {
        return default;
    }
    digits
        .bytes()
        .fold(0u32, |seconds, digit| {
            seconds
                .saturating_mul(10)
                .saturating_add(u32::from(digit - b'0'))
        })
        .clamp(1, cap)
}

pub const MAX_DLQ_DETAIL_CHARS: usize = 512;

fn bounded_redacted_detail(detail: &str) -> String {
    let redacted = redact_api_key(detail);
    let mut chars = redacted.chars();
    let bounded: String = chars.by_ref().take(MAX_DLQ_DETAIL_CHARS).collect();
    if chars.next().is_some() {
        format!("{bounded}…")
    } else {
        bounded
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobError {
    pub code: &'static str,
    pub transient: bool,
    pub detail: String,
    pub retry_after_secs: Option<u32>,
    pub made_progress: bool,
}

impl JobError {
    pub fn transient(code: &'static str, detail: impl Into<String>) -> Self {
        Self {
            code,
            transient: true,
            detail: detail.into(),
            retry_after_secs: None,
            made_progress: false,
        }
    }

    pub fn transient_after(code: &'static str, detail: impl Into<String>, after_secs: u32) -> Self {
        Self {
            code,
            transient: true,
            detail: detail.into(),
            retry_after_secs: Some(after_secs),
            made_progress: false,
        }
    }

    pub fn progress(code: &'static str, detail: impl Into<String>) -> Self {
        Self {
            code,
            transient: true,
            detail: detail.into(),
            retry_after_secs: None,
            made_progress: true,
        }
    }

    pub fn permanent(code: &'static str, detail: impl Into<String>) -> Self {
        Self {
            code,
            transient: false,
            detail: detail.into(),
            retry_after_secs: None,
            made_progress: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Disposition {
    Ack,
    Continue,
    Retry { delay_secs: u32 },
    Quarantine(Box<DlqEntry>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DlqEntry {
    pub message: QueueMsg,
    pub attempts: u32,
    pub error_code: String,
    pub reason: String,
}

pub fn record_redelivery(cp: &mut JobCheckpoint) -> Option<u32> {
    if !can_retry(cp.attempt) || is_terminal(cp.state) {
        return None;
    }
    let spent_attempt = cp.attempt;
    cp.attempt += 1;
    Some(retry_delay_secs(spent_attempt))
}

pub fn fail_checkpoint(cp: &mut JobCheckpoint, code: &str, reason: &str) {
    if !is_terminal(cp.state) {
        cp.state = JobState::Failed;
        cp.failure_code = Some(code.to_string());
        cp.failure_reason = Some(bounded_redacted_detail(reason));
    }
}

pub fn redrive_checkpoint(cp: &mut JobCheckpoint) {
    cp.state = JobState::Queued;
    cp.attempt = 1;
    cp.repair_rounds = 0;
    cp.failure_code = None;
    cp.failure_reason = None;
    cp.probe_tally = None;
    cp.par2_set_id = None;
    cp.missing_blocks = 0;
}

pub fn decide_checkpoint(
    msg: &QueueMsg,
    cp: &mut JobCheckpoint,
    result: Result<(), JobError>,
) -> Result<Disposition, RetryError> {
    if msg.job_id != cp.job_id {
        return Err(RetryError::CheckpointJobMismatch);
    }
    if cp.state == JobState::Done {
        return Ok(Disposition::Ack);
    }
    if cp.state == JobState::Failed {
        return Ok(Disposition::Quarantine(Box::new(
            quarantine_existing_failure(msg, cp),
        )));
    }
    Ok(match result {
        Ok(()) => Disposition::Ack,
        Err(e) if !e.transient => {
            fail_checkpoint(cp, e.code, &e.detail);
            Disposition::Quarantine(Box::new(quarantine(msg, cp.attempt, &e)))
        }
        Err(e) if e.made_progress => {
            if !(1..=MAX_ATTEMPTS).contains(&cp.attempt) {
                fail_checkpoint(cp, e.code, &e.detail);
                Disposition::Quarantine(Box::new(quarantine(msg, cp.attempt, &e)))
            } else {
                Disposition::Continue
            }
        }
        Err(e) => match record_redelivery(cp) {
            Some(delay_secs) => Disposition::Retry {
                delay_secs: e.retry_after_secs.map_or(delay_secs, |hint| {
                    delay_secs.max(hint.clamp(1, MAX_HINTED_RETRY_DELAY_SECS))
                }),
            },
            None => {
                fail_checkpoint(cp, e.code, &e.detail);
                Disposition::Quarantine(Box::new(quarantine(msg, cp.attempt, &e)))
            }
        },
    })
}

fn quarantine_existing_failure(msg: &QueueMsg, cp: &JobCheckpoint) -> DlqEntry {
    let attempts = cp.attempt;
    let error_code = cp
        .failure_code
        .clone()
        .unwrap_or_else(|| "job_failed".to_string());
    let mut message = msg.clone();
    message.attempt = attempts;
    message.state = JobState::Failed;
    DlqEntry {
        message,
        attempts,
        reason: format!(
            "{error_code} after {attempts} attempt(s): {}",
            bounded_redacted_detail(cp.failure_reason.as_deref().unwrap_or("previously failed"))
        ),
        error_code,
    }
}

fn quarantine(msg: &QueueMsg, attempts: u32, err: &JobError) -> DlqEntry {
    let reason = bounded_redacted_detail(&err.detail);
    let mut message = msg.clone();
    message.attempt = attempts;
    message.state = JobState::Failed;
    DlqEntry {
        message,
        attempts,
        error_code: err.code.to_string(),
        reason: format!("{} after {} attempt(s): {}", err.code, attempts, reason),
    }
}

pub fn redrive(entry: &DlqEntry, cp: &mut JobCheckpoint) -> Result<QueueMsg, RetryError> {
    if entry.message.job_id != cp.job_id {
        return Err(RetryError::CheckpointJobMismatch);
    }
    if cp.state != JobState::Failed {
        return Err(RetryError::CheckpointNotFailed);
    }
    redrive_checkpoint(cp);
    let mut msg = entry.message.clone();
    msg.state = cp.state;
    msg.attempt = cp.attempt;
    msg.repair_rounds = cp.repair_rounds;
    Ok(msg)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryError {
    CheckpointCountMismatch,
    CheckpointJobMismatch,
    CheckpointNotFailed,
}

pub fn redrive_raw(msg: &QueueMsg, cp: &mut JobCheckpoint) -> Result<QueueMsg, RetryError> {
    if msg.job_id != cp.job_id {
        return Err(RetryError::CheckpointJobMismatch);
    }
    if cp.state != JobState::Failed {
        return Err(RetryError::CheckpointNotFailed);
    }
    redrive_checkpoint(cp);
    let mut next = msg.clone();
    next.state = cp.state;
    next.attempt = cp.attempt;
    next.repair_rounds = cp.repair_rounds;
    Ok(next)
}

#[derive(Debug, Default)]
pub struct BatchReport {
    pub acked: usize,
    pub retried: usize,
    pub quarantined: Vec<DlqEntry>,
}

pub fn drive_batch<F>(
    msgs: &[QueueMsg],
    checkpoints: &mut [JobCheckpoint],
    mut run: F,
) -> Result<BatchReport, RetryError>
where
    F: FnMut(&QueueMsg) -> Result<(), JobError>,
{
    if msgs.len() != checkpoints.len() {
        return Err(RetryError::CheckpointCountMismatch);
    }
    if msgs
        .iter()
        .zip(checkpoints.iter())
        .any(|(msg, cp)| msg.job_id != cp.job_id)
    {
        return Err(RetryError::CheckpointJobMismatch);
    }
    let mut report = BatchReport::default();
    for (msg, checkpoint) in msgs.iter().zip(checkpoints) {
        let result = if is_terminal(checkpoint.state) {
            Ok(())
        } else {
            run(msg)
        };
        let disposition = decide_checkpoint(msg, checkpoint, result)
            .expect("checkpoint pairing was validated before batch processing");
        match disposition {
            Disposition::Ack => report.acked += 1,
            Disposition::Continue | Disposition::Retry { .. } => report.retried += 1,
            Disposition::Quarantine(entry) => report.quarantined.push(*entry),
        }
    }
    Ok(report)
}

pub fn poison_fixture(user_id: &str) -> QueueMsg {
    crate::dispatch::build_upload_dispatch(user_id, crate::fixtures::SMALL_NZB)
        .expect("poison fixture must pass the intake guard")
}

pub const POISON_USER: &str = "poison_user";

pub fn poison_source() -> JobSource {
    JobSource::NzbUpload
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dispatch::{payload_retry_delay_ms, PAYLOAD_KV_READ_LAG_MS};

    fn msg_at(attempt: u32) -> QueueMsg {
        let mut m = poison_fixture(POISON_USER);
        m.attempt = attempt;
        m
    }

    fn checkpoint_for(msg: &QueueMsg) -> JobCheckpoint {
        JobCheckpoint {
            job_id: msg.job_id.clone(),
            user_id: msg.user_id.clone(),
            idempotency_key: msg.idempotency_key.clone(),
            source: msg.source,
            state: msg.state,
            attempt: msg.attempt,
            repair_rounds: msg.repair_rounds,
            probe_tally: None,
            par2_set_id: None,
            missing_blocks: 0,
            failure_code: None,
            failure_reason: None,
            provider_id: msg.provider_id.clone(),
            transcode_inputs: Vec::new(),
            transcode_next: 0,
            accepted_audio_manifest_v1: None,
        }
    }

    fn boom() -> Result<(), JobError> {
        Err(JobError::transient(
            ERR_PROBE_FAILED,
            "430 on every segment",
        ))
    }

    #[test]
    fn retry_delay_is_bounded_increasing_and_covers_kv_lag() {
        for attempt in 1..=CONSUMER_MAX_RETRIES {
            assert_eq!(
                retry_delay_secs(attempt) as u64 * 1000,
                payload_retry_delay_ms(attempt - 1)
            );
        }
        assert_eq!(retry_delay_secs(0), 5);
        assert_eq!(retry_delay_secs(u32::MAX), MAX_RETRY_DELAY_SECS);
        assert!(retry_delay_secs(2) > retry_delay_secs(1));
        assert!(retry_delay_secs(3) > retry_delay_secs(2));
        let total_ms: u64 = (1..=CONSUMER_MAX_RETRIES)
            .map(|a| retry_delay_secs(a) as u64 * 1000)
            .sum();
        assert!(
            total_ms >= PAYLOAD_KV_READ_LAG_MS,
            "redelivery spacing {total_ms}ms must cover KV lag {PAYLOAD_KV_READ_LAG_MS}ms"
        );
    }

    #[test]
    fn transient_failure_retries_with_backoff_until_the_budget_runs_out() {
        let msg = msg_at(1);
        let mut cp = checkpoint_for(&msg);
        for attempt in 1..MAX_ATTEMPTS {
            match decide_checkpoint(&msg, &mut cp, boom()).unwrap() {
                Disposition::Retry { delay_secs } => {
                    assert_eq!(delay_secs, retry_delay_secs(attempt));
                    assert_eq!(cp.attempt, attempt + 1);
                }
                d => panic!("attempt {attempt} must retry, got {d:?}"),
            }
        }
        match decide_checkpoint(&msg, &mut cp, boom()).unwrap() {
            Disposition::Quarantine(entry) => {
                assert_eq!(entry.attempts, MAX_ATTEMPTS);
                assert_eq!(entry.message.attempt, MAX_ATTEMPTS);
                assert_eq!(entry.error_code, ERR_PROBE_FAILED);
                assert_eq!(cp.state, JobState::Failed);
            }
            d => panic!("spent budget must quarantine, got {d:?}"),
        }
    }

    #[test]
    fn progress_continues_without_spending_the_attempt_budget() {
        let msg = msg_at(1);
        let mut cp = checkpoint_for(&msg);
        let progress = || {
            Err(JobError::progress(
                ERR_VERIFY_FAILED,
                "verifying in progress",
            ))
        };
        for _ in 0..MAX_ATTEMPTS + 2 {
            match decide_checkpoint(&msg, &mut cp, progress()).unwrap() {
                Disposition::Continue => {
                    assert_eq!(cp.attempt, 1);
                    assert_ne!(cp.state, JobState::Failed);
                }
                d => panic!("progress must continue, got {d:?}"),
            }
        }
        cp.attempt = MAX_ATTEMPTS;
        assert!(matches!(
            decide_checkpoint(&msg, &mut cp, progress()).unwrap(),
            Disposition::Continue
        ));
        assert_eq!(cp.attempt, MAX_ATTEMPTS);
        let msg0 = msg_at(0);
        let mut cp0 = checkpoint_for(&msg0);
        assert!(matches!(
            decide_checkpoint(&msg0, &mut cp0, progress()).unwrap(),
            Disposition::Quarantine(_)
        ));
    }

    #[test]
    fn terminal_failed_checkpoint_redelivery_preserves_failure_for_dlq() {
        let mut msg = msg_at(1);
        let mut cp = checkpoint_for(&msg);
        cp.attempt = MAX_ATTEMPTS;
        fail_checkpoint(&mut cp, ERR_PROBE_FAILED, "first failure");
        let original_code = cp.failure_code.clone();
        let original_reason = cp.failure_reason.clone();
        let disposition = decide_checkpoint(&msg, &mut cp, boom()).unwrap();
        let Disposition::Quarantine(entry) = disposition else {
            panic!("failed checkpoint must remain recoverable to DLQ");
        };
        assert_eq!(entry.error_code, ERR_PROBE_FAILED);
        assert_eq!(entry.attempts, MAX_ATTEMPTS);
        assert_eq!(entry.message.attempt, MAX_ATTEMPTS);
        assert!(entry.reason.contains("first failure"));
        assert_eq!(entry.message.job_id, msg.job_id);
        msg.attempt = MAX_ATTEMPTS;
        fail_checkpoint(&mut cp, ERR_PARSE_FAILED, "later failure");
        assert_eq!(cp.failure_code, original_code);
        assert_eq!(cp.failure_reason, original_reason);
    }

    #[test]
    fn done_checkpoint_acks_even_when_direct_caller_reports_permanent_error() {
        let msg = msg_at(1);
        let mut cp = checkpoint_for(&msg);
        cp.state = JobState::Done;
        let error = JobError::permanent(ERR_PARSE_FAILED, "must not quarantine completed work");

        assert_eq!(
            decide_checkpoint(&msg, &mut cp, Err(error)).unwrap(),
            Disposition::Ack
        );
        assert_eq!(cp.state, JobState::Done);
        assert!(cp.failure_code.is_none());
        assert!(cp.failure_reason.is_none());
    }

    #[test]
    fn every_wrangler_consumer_declares_the_native_retry_budget() {
        let wrangler = include_str!("../wrangler.toml");
        let declared: Vec<&str> = wrangler
            .lines()
            .filter_map(|line| line.trim().strip_prefix("max_retries = "))
            .collect();
        assert_eq!(
            declared.len(),
            wrangler.matches("queues.consumers]]").count()
        );
        for value in declared {
            assert_eq!(value.parse::<u32>(), Ok(CONSUMER_MAX_RETRIES));
        }
    }

    #[test]
    fn permanent_failure_skips_the_budget() {
        let msg = msg_at(1);
        let mut cp = checkpoint_for(&msg);
        let err = JobError::permanent(ERR_PARSE_FAILED, "not an NZB document");
        match decide_checkpoint(&msg, &mut cp, Err(err)).unwrap() {
            Disposition::Quarantine(entry) => {
                assert_eq!(entry.attempts, 1);
                assert_eq!(entry.error_code, ERR_PARSE_FAILED);
            }
            d => panic!("permanent failure must quarantine at once, got {d:?}"),
        }

        let mut cp = checkpoint_for(&msg);
        let smuggled = JobError {
            made_progress: true,
            ..JobError::permanent(ERR_PARSE_FAILED, "not an NZB document")
        };
        assert!(matches!(
            decide_checkpoint(&msg, &mut cp, Err(smuggled)),
            Ok(Disposition::Quarantine(_))
        ));
    }

    #[test]
    fn corrupt_zero_attempt_quarantines_instead_of_looping() {
        let msg = msg_at(0);
        let mut cp = checkpoint_for(&msg);
        match decide_checkpoint(&msg, &mut cp, boom()).unwrap() {
            Disposition::Quarantine(entry) => assert_eq!(entry.attempts, 0),
            d => panic!("attempt 0 must never retry, got {d:?}"),
        }
    }

    #[test]
    fn redrive_restores_a_queued_job_with_fresh_budgets() {
        let mut spent = msg_at(MAX_ATTEMPTS);
        spent.repair_rounds = crate::jobs::MAX_REPAIR_ROUNDS;
        let mut cp = checkpoint_for(&spent);
        let entry = match decide_checkpoint(&spent, &mut cp, boom()).unwrap() {
            Disposition::Quarantine(entry) => entry,
            d => panic!("expected quarantine, got {d:?}"),
        };
        let mut cp = checkpoint_for(&spent);
        cp.state = JobState::Failed;
        cp.attempt = MAX_ATTEMPTS;
        cp.repair_rounds = crate::jobs::MAX_REPAIR_ROUNDS;
        cp.failure_code = Some(ERR_PROBE_FAILED.into());
        cp.failure_reason = Some("spent".into());
        let again = redrive(&entry, &mut cp).unwrap();
        assert_eq!(again.state, JobState::Queued);
        assert_eq!(cp.state, JobState::Queued);
        assert_eq!(cp.attempt, 1);
        assert_eq!(cp.repair_rounds, 0);
        assert!(cp.failure_code.is_none());
        assert!(cp.failure_reason.is_none());
        assert_eq!(again.attempt, 1);
        assert_eq!(again.repair_rounds, 0);
        assert_eq!(again.job_id, spent.job_id);
        assert_eq!(again.idempotency_key, spent.idempotency_key);
        cp.state = JobState::Failed;
        let raw = redrive_raw(&spent, &mut cp).unwrap();
        assert_eq!(raw.state, JobState::Queued);
        assert_eq!(raw.attempt, 1);
        assert_eq!(raw.repair_rounds, 0);
    }

    #[test]
    fn drive_batch_settles_per_message_and_never_throws() {
        let msgs = vec![
            poison_fixture(POISON_USER),
            poison_fixture("valid_a"),
            poison_fixture("valid_b"),
        ];
        let mut checkpoints: Vec<_> = msgs.iter().map(checkpoint_for).collect();
        checkpoints[0].attempt = MAX_ATTEMPTS;
        let report = drive_batch(&msgs, &mut checkpoints, |m| {
            if m.user_id == POISON_USER {
                boom()
            } else {
                Ok(())
            }
        })
        .unwrap();
        assert_eq!(report.acked, 2);
        assert_eq!(report.retried, 0);
        assert_eq!(report.quarantined.len(), 1);
        assert!(drive_batch(&[], &mut [], |_| Ok(()))
            .unwrap()
            .quarantined
            .is_empty());
    }

    #[test]
    fn drive_batch_skips_job_step_for_done_and_failed_checkpoints() {
        let msgs = vec![msg_at(1), msg_at(1)];
        let mut checkpoints: Vec<_> = msgs.iter().map(checkpoint_for).collect();
        checkpoints[0].state = JobState::Done;
        checkpoints[1].state = JobState::Failed;
        checkpoints[1].failure_code = Some(ERR_PROBE_FAILED.to_string());
        checkpoints[1].failure_reason = Some("previous failure".to_string());
        let mut run_calls = 0;

        let report = drive_batch(&msgs, &mut checkpoints, |_| {
            run_calls += 1;
            Ok(())
        })
        .unwrap();

        assert_eq!(run_calls, 0);
        assert_eq!(report.acked, 1);
        assert_eq!(report.retried, 0);
        assert_eq!(report.quarantined.len(), 1);
        assert_eq!(report.quarantined[0].error_code, ERR_PROBE_FAILED);
    }

    #[test]
    fn mismatched_checkpoint_pairs_return_errors_without_mutation() {
        let msg = msg_at(MAX_ATTEMPTS);
        let mut cp = checkpoint_for(&msg);
        let entry = match decide_checkpoint(&msg, &mut cp, boom()).unwrap() {
            Disposition::Quarantine(entry) => entry,
            d => panic!("expected quarantine, got {d:?}"),
        };

        let mut wrong_cp = cp.clone();
        wrong_cp.job_id = "different_job".to_string();
        let before = wrong_cp.clone();
        assert_eq!(
            redrive(&entry, &mut wrong_cp),
            Err(RetryError::CheckpointJobMismatch)
        );
        assert_eq!(wrong_cp, before);
        assert_eq!(
            redrive_raw(&msg, &mut wrong_cp),
            Err(RetryError::CheckpointJobMismatch)
        );
        assert_eq!(wrong_cp, before);
        assert_eq!(
            decide_checkpoint(&msg, &mut wrong_cp, boom()),
            Err(RetryError::CheckpointJobMismatch)
        );
        assert_eq!(wrong_cp, before);

        let mut active_cp = cp.clone();
        active_cp.state = JobState::Queued;
        let active_before = active_cp.clone();
        assert_eq!(
            redrive(&entry, &mut active_cp),
            Err(RetryError::CheckpointNotFailed)
        );
        assert_eq!(
            redrive_raw(&msg, &mut active_cp),
            Err(RetryError::CheckpointNotFailed)
        );
        assert_eq!(active_cp, active_before);

        assert_eq!(
            drive_batch(std::slice::from_ref(&msg), &mut [], |_| Ok(())).unwrap_err(),
            RetryError::CheckpointCountMismatch
        );
        assert_eq!(
            drive_batch(
                std::slice::from_ref(&msg),
                std::slice::from_mut(&mut wrong_cp),
                |_| Ok(())
            )
            .unwrap_err(),
            RetryError::CheckpointJobMismatch
        );
        assert_eq!(wrong_cp, before);
    }

    #[test]
    fn budgets_agree_across_job_queue_and_payload() {
        assert_eq!(CONSUMER_MAX_RETRIES, MAX_ATTEMPTS - 1);
        assert_eq!(CONSUMER_MAX_RETRIES, PAYLOAD_RETRY_ATTEMPTS);
        assert_eq!(DLQ_QUEUE_BINDING, "INGEST_DLQ");
        assert_eq!(DLQ_QUEUE_NAME, "nntune-ingest-dlq");
    }

    #[test]
    fn hinted_retry_never_shortens_the_backoff_and_honors_a_longer_wait() {
        let msg = msg_at(1);
        let mut cp = checkpoint_for(&msg);
        let short = JobError::transient_after(ERR_PROBE_FAILED, "busy", 2);
        assert_eq!(short.retry_after_secs, Some(2));
        match decide_checkpoint(&msg, &mut cp, Err(short)).unwrap() {
            Disposition::Retry { delay_secs } => assert_eq!(delay_secs, retry_delay_secs(1)),
            d => panic!("attempt 1 must retry, got {d:?}"),
        }

        let mut cp = checkpoint_for(&msg);
        let long = JobError::transient_after(ERR_PROBE_FAILED, "busy", 42);
        match decide_checkpoint(&msg, &mut cp, Err(long)).unwrap() {
            Disposition::Retry { delay_secs } => assert_eq!(delay_secs, 42),
            d => panic!("attempt 1 must retry, got {d:?}"),
        }

        let mut cp = checkpoint_for(&msg);
        let huge = JobError::transient_after(ERR_PROBE_FAILED, "busy", u32::MAX);
        match decide_checkpoint(&msg, &mut cp, Err(huge)).unwrap() {
            Disposition::Retry { delay_secs } => {
                assert_eq!(delay_secs, MAX_HINTED_RETRY_DELAY_SECS)
            }
            d => panic!("attempt 1 must retry, got {d:?}"),
        }
    }

    #[test]
    fn progress_error_continues_without_spending_the_attempt_budget() {
        for attempt in [1, MAX_ATTEMPTS] {
            let msg = msg_at(1);
            let mut cp = checkpoint_for(&msg);
            cp.attempt = attempt;
            let progress = JobError::progress(ERR_PROBE_FAILED, "pool probe continuing");
            assert!(progress.transient);
            assert!(progress.made_progress);
            let disposition = decide_checkpoint(&msg, &mut cp, Err(progress)).unwrap();
            assert_eq!(disposition, Disposition::Continue);
            assert_eq!(cp.attempt, attempt, "progress spends no attempt");
            assert_ne!(cp.state, JobState::Failed);
            assert!(cp.failure_code.is_none());
        }
    }

    #[test]
    fn poison_fixture_is_a_valid_job_with_poisoned_processing() {
        let p = poison_fixture(POISON_USER);
        assert_eq!(p.source, poison_source());
        assert!(p.payload_ref.is_some());
        assert!(p.idempotency_key.starts_with("ingest:poison_user:"));
    }
}
