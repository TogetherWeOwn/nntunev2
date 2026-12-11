use nntune_ingest::nzb_intake::IntakeEstimate;
use nntune_ingest::parse::{check_parsed, ParsedNzb};
use nntune_ingest::probe::MAX_SEGMENT_BYTES;

const DOCUMENT_CAP: u64 = 64 << 30;

const BOUNDS_MSG: &str = "segment byte ranges exceed their valid bounds";
const DOCUMENT_LIMIT_MSG: &str = "total segment byte ranges exceed the document limit";

fn parsed_with_bytes(bytes: Vec<Option<u64>>) -> (IntakeEstimate, ParsedNzb) {
    let segment_count = bytes.len();
    let message_ids: Vec<String> = (0..segment_count)
        .map(|i| format!("seg-{i}@synthetic.invalid"))
        .collect();
    let estimate = IntakeEstimate {
        file_count: 1,
        segment_count,
        declared_bytes: 0,
    };
    let parsed = ParsedNzb {
        file_count: 1,
        segment_count,
        message_ids,
        segment_bytes: bytes.clone(),
        file_segment_bytes: vec![bytes],
    };
    (estimate, parsed)
}

#[test]
fn over_cap_segment_byte_yields_bounds_error() {
    let over_cap = MAX_SEGMENT_BYTES + 1;
    let (estimate, parsed) = parsed_with_bytes(vec![Some(100), Some(over_cap)]);
    let err =
        check_parsed(&estimate, &parsed).expect_err("above-cap segment bytes must fail the fold");
    assert_eq!(err, BOUNDS_MSG);
}

#[test]
fn hostile_u64_max_magnitudes_yield_bounds_error_without_wrapping() {
    assert_eq!(u64::MAX.checked_add(u64::MAX), None);
    let (estimate, parsed) = parsed_with_bytes(vec![Some(u64::MAX), Some(u64::MAX)]);
    let err = check_parsed(&estimate, &parsed).expect_err("u64::MAX magnitudes must fail the fold");
    assert_eq!(err, BOUNDS_MSG);
}

#[test]
fn total_over_64gib_yields_document_limit_error() {
    assert_eq!(33u64 * MAX_SEGMENT_BYTES, 70_866_960_351);
    const { assert!(33u64 * MAX_SEGMENT_BYTES > DOCUMENT_CAP) };
    let (estimate, parsed) = parsed_with_bytes(vec![Some(MAX_SEGMENT_BYTES); 33]);
    let err =
        check_parsed(&estimate, &parsed).expect_err("total over 64 GiB must fail the document cap");
    assert_eq!(err, DOCUMENT_LIMIT_MSG);
}

#[test]
fn just_under_cap_control_passes() {
    assert_eq!(32u64 * MAX_SEGMENT_BYTES, DOCUMENT_CAP - 32);
    let (estimate, parsed) = parsed_with_bytes(vec![Some(MAX_SEGMENT_BYTES); 32]);
    check_parsed(&estimate, &parsed).expect("just-under-cap total must pass");
}
