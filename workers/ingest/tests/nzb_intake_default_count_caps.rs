use nntune_ingest::nzb_intake::{
    estimate_nzb, estimate_nzb_with_limits, IntakeRejection, DEFAULT_LIMITS, MAX_FILES,
    MAX_NZB_BYTES,
};

fn file_bomb(count: usize) -> String {
    let mut bomb = String::from("<?xml?><nzb>");
    for _ in 0..count {
        bomb.push_str("<file></file>");
    }
    bomb.push_str("</nzb>");
    bomb
}

#[test]
fn file_count_one_over_default_cap_is_rejected_with_exact_count() {
    let bomb = file_bomb(MAX_FILES + 1);
    assert!(bomb.len() < MAX_NZB_BYTES);
    let rejected = estimate_nzb(&bomb).unwrap_err();
    assert_eq!(rejected.code(), "NZB_TOO_MANY_FILES");
    assert_eq!(rejected.http_status(), 413);
    assert_eq!(
        rejected,
        IntakeRejection::TooManyFiles {
            count: 5_001,
            max: 5_000,
        }
    );
    assert_eq!(
        estimate_nzb_with_limits(&bomb, &DEFAULT_LIMITS).unwrap_err(),
        rejected
    );
}
