use nntune_ingest::nzb_intake::{
    estimate_nzb, estimate_nzb_with_limits, IntakeRejection, DEFAULT_LIMITS,
};

const CAP_BYTES: usize = 2_097_152;

const PREFIX: &str = "<?xml version=\"1.0\"?><nzb>";
const SUFFIX: &str = "</nzb>";

fn sized_nzb(total_len: usize) -> String {
    assert!(
        total_len >= PREFIX.len() + SUFFIX.len(),
        "document must fit the nzb envelope"
    );
    let pad_len = total_len - PREFIX.len() - SUFFIX.len();
    let mut doc = String::with_capacity(total_len);
    doc.push_str(PREFIX);
    doc.push_str(&"a".repeat(pad_len));
    doc.push_str(SUFFIX);
    debug_assert_eq!(doc.len(), total_len);
    doc
}

#[test]
fn cap_plus_one_fails_closed_through_public_helper() {
    let doc = sized_nzb(CAP_BYTES + 1);
    assert_eq!(doc.len(), 2_097_153, "pin body must be exactly cap + 1");
    let rejected = estimate_nzb(&doc).unwrap_err();
    assert_eq!(rejected.code(), "NZB_TOO_LARGE");
    assert_eq!(rejected.http_status(), 413);
    assert_eq!(
        rejected,
        IntakeRejection::TooLarge {
            size_bytes: 2_097_152 + 1,
            max_bytes: 2_097_152,
        },
        "cap+1 must fail closed carrying the measured size and the cap"
    );
    assert_eq!(
        estimate_nzb_with_limits(&doc, &DEFAULT_LIMITS).unwrap_err(),
        rejected,
        "same verdict through the explicit route policy object"
    );

    let mut utf8_doc = sized_nzb(CAP_BYTES);
    utf8_doc.insert(PREFIX.len(), 'é');
    assert_eq!(
        estimate_nzb(&utf8_doc),
        Err(IntakeRejection::TooLarge {
            size_bytes: 2_097_154,
            max_bytes: 2_097_152,
        })
    );
}
