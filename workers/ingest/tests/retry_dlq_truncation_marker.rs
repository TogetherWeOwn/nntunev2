use nntune_ingest::dispatch::build_upload_dispatch;
use nntune_ingest::fixtures::SMALL_NZB;
use nntune_ingest::jobs::{JobCheckpoint, MAX_ATTEMPTS};
use nntune_ingest::queue::QueueMsg;
use nntune_ingest::retry::{
    decide_checkpoint, Disposition, JobError, ERR_PROBE_FAILED, MAX_DLQ_DETAIL_CHARS,
};

fn poison_msg() -> QueueMsg {
    build_upload_dispatch("poison_user", SMALL_NZB).expect("test fixture")
}

fn checkpoint_for(msg: &QueueMsg) -> JobCheckpoint {
    let mut cp = nntune_ingest::checkpoint::initial(msg);
    cp.state = msg.state;
    cp.attempt = MAX_ATTEMPTS;
    cp.repair_rounds = msg.repair_rounds;
    cp
}

fn straddling_detail() -> String {
    format!("{}😀{}", "a".repeat(511), "b".repeat(88))
}

#[test]
fn truncation_appends_ellipsis_marker_on_a_char_boundary() {
    let detail = straddling_detail();
    assert_eq!(detail.chars().count(), 600);

    let msg = poison_msg();
    let mut checkpoint = checkpoint_for(&msg);
    let disposition = decide_checkpoint(
        &msg,
        &mut checkpoint,
        Err(JobError::permanent(ERR_PROBE_FAILED, detail.clone())),
    )
    .unwrap();
    let Disposition::Quarantine(entry) = disposition else {
        panic!("permanent failure must quarantine");
    };

    let bounded = checkpoint.failure_reason.as_ref().unwrap();
    assert_eq!(
        bounded.chars().count(),
        MAX_DLQ_DETAIL_CHARS + 1,
        "truncated detail must be 512 kept chars + one ellipsis marker"
    );
    assert!(
        bounded.ends_with('…'),
        "truncated detail must end in the ellipsis marker"
    );

    let kept: String = detail.chars().take(MAX_DLQ_DETAIL_CHARS).collect();
    let expected = format!("{kept}…");
    assert_eq!(*bounded, expected);
    assert!(bounded.contains('😀'));
    assert!(!bounded.contains('\u{FFFD}'));
    assert!(bounded.is_char_boundary(bounded.len() - '…'.len_utf8()));
    assert_eq!(kept.chars().last(), Some('😀'));

    let suffix = entry
        .reason
        .rsplit_once(": ")
        .map(|(_, tail)| tail)
        .expect("quarantine reason must carry the detail after ': '");
    assert_eq!(suffix, *bounded);
}
