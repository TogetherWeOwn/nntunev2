//! Acceptance contract for the replication-lag SLO probe.
//!
//! The builder owns the implementation; this file deliberately imports the
//! public contract that implementation must provide.
use nntune_mb::replication::{PacketLedger, ReplicationSloProbe};

const TWO_HOURS_SECS: i64 = 2 * 60 * 60;

#[test]
fn pending_age_overflow_exceeds_even_the_largest_lag_budget() {
    let mut ledger = PacketLedger::default();
    ledger.record(0, 0, 0);
    ledger.record_published(1, i64::MIN);
    ledger.record_published(2, 0);

    let probe = ReplicationSloProbe { slo_secs: i64::MAX };
    let report = probe.evaluate(&ledger, 2, i64::MAX);
    assert_eq!(report.pending_count, 1, "age at the budget is in flight");
    assert_eq!(report.breach_count, 1);
    assert_eq!(report.breaches[0].sequence, Some(1));
    assert_eq!(report.breaches[0].kind, "missing_sequence");
    assert_eq!(report.breaches[0].lag_secs, Some(i64::MAX));
}

#[test]
fn probe_reports_over_two_hour_lag_and_missing_packet_sequences() {
    let mut ledger = PacketLedger::default();
    ledger.record(7, 1_000, 1_000 + TWO_HOURS_SECS + 1);
    ledger.record(9, 1_500, 1_600);

    let report = ReplicationSloProbe::default().evaluate(&ledger, 9, 1_700);

    assert!(report.breaches.iter().any(|breach| {
        breach.kind == "lag_exceeded"
            && breach.sequence == Some(7)
            && breach.lag_secs == Some(TWO_HOURS_SECS + 1)
    }));
    assert!(report
        .breaches
        .iter()
        .any(|breach| breach.kind == "missing_sequence" && breach.sequence == Some(8)));
}

#[test]
fn readme_documents_p95_source_and_breach_definition() {
    let readme = include_str!("../README.md").to_ascii_lowercase();
    assert!(
        readme.contains("p95 source"),
        "document the source population for p95"
    );
    assert!(
        readme.contains("breach definition"),
        "document exactly when a breach occurs"
    );
    assert!(
        readme.contains("mb_replication_slo_breach"),
        "document the emitted metric name"
    );
}
