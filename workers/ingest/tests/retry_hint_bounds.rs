use nntune_ingest::dispatch::build_upload_dispatch;
use nntune_ingest::fixtures::SMALL_NZB;
use nntune_ingest::jobs::{JobCheckpoint, MAX_ATTEMPTS};
use nntune_ingest::queue::QueueMsg;
use nntune_ingest::retry::{
    decide_checkpoint, retry_delay_secs, Disposition, JobError, ERR_PROBE_FAILED,
    MAX_HINTED_RETRY_DELAY_SECS,
};

fn msg_at(attempt: u32) -> QueueMsg {
    let mut msg = build_upload_dispatch("hint_bounds_user", SMALL_NZB).expect("test fixture");
    msg.attempt = attempt;
    msg
}

fn checkpoint_for(msg: &QueueMsg) -> JobCheckpoint {
    let mut cp = nntune_ingest::checkpoint::initial(msg);
    cp.state = msg.state;
    cp.attempt = msg.attempt;
    cp.repair_rounds = msg.repair_rounds;
    cp
}

fn retry_delay_for_hint(attempt: u32, hint: u32) -> u32 {
    let msg = msg_at(attempt);
    let mut cp = checkpoint_for(&msg);
    let err = JobError::transient_after(ERR_PROBE_FAILED, "pool busy", hint);
    match decide_checkpoint(&msg, &mut cp, Err(err)).expect("test fixture") {
        Disposition::Retry { delay_secs } => delay_secs,
        d => panic!("attempt {attempt} hint {hint} must retry, got {d:?}"),
    }
}

#[test]
fn zero_hint_yields_computed_backoff_never_zero() {
    for attempt in 1..MAX_ATTEMPTS {
        let delay = retry_delay_for_hint(attempt, 0);
        assert_eq!(
            delay,
            retry_delay_secs(attempt),
            "zero hint at attempt {attempt} must yield the computed backoff"
        );
        assert!(
            delay > 0,
            "zero hint at attempt {attempt} must never yield a 0-second retry"
        );
    }
    assert_eq!(
        retry_delay_for_hint(1, 2),
        retry_delay_secs(1),
        "short hint must not shorten the computed backoff"
    );
}

#[test]
fn huge_hint_clamps_to_ceiling_via_decide_checkpoint() {
    for hint in [301, 3_600, u32::MAX] {
        let delay = retry_delay_for_hint(1, hint);
        assert_eq!(
            delay, MAX_HINTED_RETRY_DELAY_SECS,
            "huge hint {hint} must clamp to the ceiling via decide_checkpoint"
        );
        assert_eq!(delay, 300, "huge hint {hint} must clamp to exactly 300s");
    }
}
