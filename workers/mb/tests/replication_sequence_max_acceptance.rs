use nntune_mb::replication::{
    PacketLedger, ReplicationSloProbe, MAX_MISSING_SEQUENCE_BREACHES, MAX_STRUCTURED_LOG_BREACHES,
    REPLICATION_LAG_SLO_SECS,
};
use serde_json::Value;

const MAX: i64 = i64::MAX;
const MAX_MINUS_ONE: i64 = i64::MAX - 1;

fn parse_log(report: &nntune_mb::replication::ReplicationSloReport) -> Value {
    serde_json::from_str(&report.structured_log).expect("structured log must be JSON")
}

fn assert_no_wrap(report: &nntune_mb::replication::ReplicationSloReport) {
    assert!(
        report
            .breaches
            .iter()
            .filter(|b| b.kind == "missing_sequence")
            .all(|b| matches!(b.sequence, Some(s) if s >= MAX_MINUS_ONE)),
        "top-end enumeration must never wrap to 0/MIN: {:?}",
        report.breaches.iter().take(5).collect::<Vec<_>>(),
    );
}

#[test]
fn max_present_terminates_without_wrap() {
    let mut ledger = PacketLedger::default();
    ledger.record(MAX, 0, 0);

    let report = ReplicationSloProbe::default().evaluate(&ledger, MAX, 0);

    assert_eq!(report.breach_count, report.breaches.len());
    assert_eq!(report.pending_count, 0);
    assert_no_wrap(&report);
    assert!(report.breaches.is_empty());

    let event = parse_log(&report);
    assert_eq!(event["event"], "mb_replication_slo_breach");
    assert_eq!(event["breach_count"], 0);
    assert_eq!(event["missing_count"], 0);
    assert_eq!(event["pending_count"], 0);
    assert_eq!(event["truncated"], false);
    assert_eq!(event["logged_breach_count"], 0);
}

#[test]
fn max_minus_one_gap_reports_max() {
    let mut ledger = PacketLedger::default();
    ledger.record(MAX_MINUS_ONE, 0, 0);

    let report = ReplicationSloProbe::default().evaluate(&ledger, MAX, 0);

    assert_eq!(report.breach_count, 1);
    assert_eq!(report.breaches[0].kind, "missing_sequence");
    assert_eq!(report.breaches[0].sequence, Some(MAX));
    assert_eq!(report.breaches[0].lag_secs, None);
    assert_eq!(report.pending_count, 0);
    assert_no_wrap(&report);
}

#[test]
fn full_span_to_max_truncates_with_consistent_counts() {
    let mut ledger = PacketLedger::default();
    ledger.record(0, 0, 0);

    let report = ReplicationSloProbe::default().evaluate(&ledger, MAX, 0);

    assert_eq!(report.breach_count, MAX_MISSING_SEQUENCE_BREACHES + 1);
    assert_eq!(report.breach_count, report.breaches.len());
    assert_eq!(report.pending_count, 0);
    assert_eq!(
        report.breaches.last().map(|b| b.kind),
        Some("missing_sequence_truncated")
    );

    let event = parse_log(&report);
    assert_eq!(event["breach_count"], report.breach_count);
    assert_eq!(event["missing_count"], MAX_MISSING_SEQUENCE_BREACHES);
    assert_eq!(event["pending_count"], 0);
    assert_eq!(event["truncated"], true);
    let logged = event["breaches"].as_array().unwrap();
    assert!(logged.len() <= MAX_STRUCTURED_LOG_BREACHES);
    assert!(
        logged
            .iter()
            .any(|entry| entry["kind"] == "missing_sequence_truncated"),
        "truncation marker must survive the log cap"
    );
    assert!(report.structured_log.len() < 256 * 1024);
}

#[test]
fn pending_at_max_inside_budget_is_pending_not_breach() {
    let mut ledger = PacketLedger::default();
    ledger.record(MAX_MINUS_ONE, 0, 0);
    ledger.record_published(MAX, 1_000);

    let report = ReplicationSloProbe::default().evaluate(&ledger, MAX, 1_060);

    assert_eq!(report.breach_count, 0);
    assert!(report.breaches.is_empty());
    assert_eq!(report.pending_count, 1);
    assert_no_wrap(&report);

    let event = parse_log(&report);
    assert_eq!(event["breach_count"], 0);
    assert_eq!(event["missing_count"], 0);
    assert_eq!(event["pending_count"], 1);
    assert_eq!(event["truncated"], false);

    let mut ledger_with_gap = PacketLedger::default();
    ledger_with_gap.record(MAX - 2, 0, 0);
    ledger_with_gap.record_published(MAX, 1_000);

    let report = ReplicationSloProbe::default().evaluate(&ledger_with_gap, MAX, 1_060);
    assert_eq!(report.pending_count, 1);
    assert_eq!(report.breach_count, 1);
    assert_eq!(
        report.breaches,
        [nntune_mb::replication::ReplicationBreach {
            kind: "missing_sequence",
            sequence: Some(MAX_MINUS_ONE),
            lag_secs: None,
        }]
    );
}

#[test]
fn overdue_pending_at_max_breaches_with_age() {
    let mut ledger = PacketLedger::default();
    ledger.record(MAX_MINUS_ONE, 0, 0);
    ledger.record_published(MAX, 1_000);

    let now = 1_000 + REPLICATION_LAG_SLO_SECS + 1;
    let report = ReplicationSloProbe::default().evaluate(&ledger, MAX, now);

    assert_eq!(report.breach_count, 1);
    assert_eq!(report.breaches[0].kind, "missing_sequence");
    assert_eq!(report.breaches[0].sequence, Some(MAX));
    assert_eq!(
        report.breaches[0].lag_secs,
        Some(REPLICATION_LAG_SLO_SECS + 1)
    );
    assert_eq!(report.pending_count, 0);
    assert_no_wrap(&report);

    let event = parse_log(&report);
    assert_eq!(event["breach_count"], 1);
    assert_eq!(event["missing_count"], 1);
    assert_eq!(event["pending_count"], 0);
}
