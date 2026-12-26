use nntune_ingest::nzb_intake::{
    estimate_nzb, estimate_nzb_with_limits, IntakeRejection, DEFAULT_LIMITS, MAX_NZB_BYTES,
};

const FORTY_GIB: u64 = 40 * 1024 * 1024 * 1024;
const TWO_FORTY_GIB: u64 = 2 * FORTY_GIB;

fn over_bytes_doc() -> String {
    format!(
        "<?xml?><nzb><file><segments>\
<segment bytes=\"{FORTY_GIB}\" number=\"1\">big-one@news</segment>\
<segment bytes=\"{FORTY_GIB}\" number=\"2\">big-two@news</segment>\
</segments></file></nzb>"
    )
}

fn unparseable_doc(bytes_value: &str) -> String {
    format!("<?xml?><nzb><segment bytes=\"{bytes_value}\">x@y</segment></nzb>")
}

fn nesting_doc(depth: usize) -> String {
    let mut doc = String::from("<?xml?><nzb>");
    for _ in 0..depth {
        doc.push_str("<a>");
    }
    doc.push_str("<segment>x@y</segment>");
    for _ in 0..depth {
        doc.push_str("</a>");
    }
    doc.push_str("</nzb>");
    doc
}

#[test]
fn two_40gib_segments_rejected_with_exact_declared() {
    assert_eq!(FORTY_GIB, 42_949_672_960);
    assert_eq!(TWO_FORTY_GIB, 85_899_345_920);
    let doc = over_bytes_doc();
    assert!(doc.len() < MAX_NZB_BYTES);
    let rejected = estimate_nzb(&doc).unwrap_err();
    assert_eq!(rejected.code(), "NZB_DECLARED_BYTES_OVER_CAP");
    assert_eq!(rejected.http_status(), 413);
    assert_eq!(
        rejected,
        IntakeRejection::DeclaredBytesOverCap {
            declared: 85_899_345_920,
            max: 68_719_476_736,
        }
    );
    assert_eq!(
        estimate_nzb_with_limits(&doc, &DEFAULT_LIMITS).unwrap_err(),
        rejected
    );
}

#[test]
fn unparseable_bytes_is_malformed_without_wrap_or_panic() {
    for value in ["lots", "", "12.5", "0x10", "-5", "1e3"] {
        let doc = unparseable_doc(value);
        let rejected = estimate_nzb(&doc).unwrap_err();
        assert_eq!(rejected, IntakeRejection::Malformed, "bytes={value:?}");
        assert_eq!(rejected.code(), "NZB_MALFORMED");
        assert_eq!(rejected.http_status(), 400);
        assert_eq!(
            estimate_nzb_with_limits(&doc, &DEFAULT_LIMITS).unwrap_err(),
            IntakeRejection::Malformed,
            "bytes={value:?} through DEFAULT_LIMITS"
        );
    }
}

#[test]
fn nesting_1025_deep_is_malformed_while_4_deep_passes() {
    let shallow =
        "<?xml?><nzb><file><segments><segment bytes=\"100\">x@y</segment></segments></file></nzb>";
    let est = estimate_nzb(shallow).unwrap();
    assert_eq!(est.segment_count, 1);
    assert_eq!(est.declared_bytes, 100);

    for (depth, ok) in [(1_022, true), (1_023, false)] {
        let doc = nesting_doc(depth);
        assert!(doc.len() < MAX_NZB_BYTES);
        if ok {
            let expected = Ok(nntune_ingest::nzb_intake::IntakeEstimate {
                file_count: 0,
                segment_count: 1,
                declared_bytes: 0,
            });
            assert_eq!(estimate_nzb(&doc), expected, "depth {depth}");
            assert_eq!(
                estimate_nzb_with_limits(&doc, &DEFAULT_LIMITS),
                expected,
                "depth {depth} through DEFAULT_LIMITS",
            );
        } else {
            assert_eq!(
                estimate_nzb(&doc).unwrap_err(),
                IntakeRejection::Malformed,
                "depth {depth} (1_023 intermediates) should be malformed",
            );
            assert_eq!(
                estimate_nzb_with_limits(&doc, &DEFAULT_LIMITS).unwrap_err(),
                IntakeRejection::Malformed,
                "depth {depth} through DEFAULT_LIMITS should be malformed",
            );
        }
    }
    let deep = nesting_doc(1_025);
    assert!(deep.len() < MAX_NZB_BYTES);
    let rejected = estimate_nzb(&deep).unwrap_err();
    assert_eq!(rejected, IntakeRejection::Malformed);
    assert_eq!(rejected.code(), "NZB_MALFORMED");
    assert_eq!(rejected.http_status(), 400);
    assert_eq!(
        estimate_nzb_with_limits(&deep, &DEFAULT_LIMITS).unwrap_err(),
        IntakeRejection::Malformed
    );
}
