use nntune_mb::replication::{PacketLedger, ReplicationSloProbe};
use serde_json::Value;

fn record(
    ledger: &mut PacketLedger,
    packet_id: &str,
    sequence: i64,
    published_at: i64,
    applied_at: i64,
) {
    ledger.record_packet(packet_id.to_string(), sequence, published_at, applied_at);
}

#[test]
fn conflicting_packet_id_does_not_overwrite_the_recorded_packet() {
    let mut ledger = PacketLedger::default();
    record(&mut ledger, "id-A", 5, 1_000, 1_120);
    record(&mut ledger, "id-B", 5, 2_000, 2_600);

    let records = ledger.records();
    assert_eq!(records.len(), 1, "one recorded packet per sequence");
    assert_eq!(records[0].packet_id, "id-A");
    assert_eq!(records[0].sequence, 5);
    assert_eq!(records[0].published_at, 1_000);
    assert_eq!(records[0].applied_at, 1_120);
    assert_eq!(records[0].lag_secs, 120);

    for (incoming_sequence, expected) in [
        (
            5,
            vec![
                ("id-A", 5, 1_000, 1_120, 120),
                ("id-C", 6, 1_100, 1_220, 120),
            ],
        ),
        (
            7,
            vec![
                ("id-A", 5, 1_000, 1_120, 120),
                ("id-C", 6, 1_100, 1_220, 120),
                ("id-B", 7, 2_000, 2_600, 600),
            ],
        ),
    ] {
        let mut ledger = PacketLedger::default();
        record(&mut ledger, "id-C", 6, 1_100, 1_220);
        record(&mut ledger, "id-A", 5, 1_000, 1_120);
        record(&mut ledger, "id-B", incoming_sequence, 2_000, 2_600);

        let records = ledger.records();
        let actual: Vec<_> = records
            .iter()
            .map(|r| {
                (
                    r.packet_id.as_str(),
                    r.sequence,
                    r.published_at,
                    r.applied_at,
                    r.lag_secs,
                )
            })
            .collect();
        assert_eq!(actual, expected, "incoming sequence {incoming_sequence}");
    }
}

#[test]
fn conflicting_packet_id_is_surfaced_as_a_probe_breach() {
    let mut ledger = PacketLedger::default();
    record(&mut ledger, "id-A", 5, 1_000, 1_120);
    record(&mut ledger, "id-B", 5, 2_000, 2_600);

    let report = ReplicationSloProbe::default().evaluate(&ledger, 5, 3_000);
    assert_eq!(
        report.breach_count, 1,
        "conflict must surface as exactly one breach, got {:?}",
        report.breaches
    );
    assert_eq!(report.breaches[0].kind, "packet_id_conflict");
    assert_eq!(report.breaches[0].sequence, Some(5));

    let event: Value = serde_json::from_str(&report.structured_log).unwrap();
    assert_eq!(event["event"], "mb_replication_slo_breach");
    assert_eq!(event["breach_count"], 1);
    assert!(
        event["breaches"].as_array().is_some_and(|logged| logged
            .iter()
            .any(|entry| { entry["kind"] == "packet_id_conflict" && entry["sequence"] == 5 })),
        "structured log must carry the conflict, got {}",
        report.structured_log
    );
}

#[test]
fn same_packet_id_retry_is_idempotent_and_not_a_conflict() {
    let mut ledger = PacketLedger::default();
    record(&mut ledger, "id-A", 5, 1_000, 1_120);
    record(&mut ledger, "id-A", 5, 1_000, 1_120);

    let records = ledger.records();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].packet_id, "id-A");
    assert_eq!(records[0].published_at, 1_000);
    assert_eq!(records[0].applied_at, 1_120);
    assert_eq!(records[0].lag_secs, 120);

    let report = ReplicationSloProbe::default().evaluate(&ledger, 5, 3_000);
    assert_eq!(
        report.breach_count, 0,
        "same-id retry must not breach, got {:?}",
        report.breaches
    );
}

#[test]
fn same_packet_id_rerecord_still_updates_lag_like_today() {
    let mut ledger = PacketLedger::default();
    record(&mut ledger, "id-A", 5, 1_000, 1_120);
    record(&mut ledger, "id-A", 5, 1_000, 1_300);

    let records = ledger.records();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].packet_id, "id-A");
    assert_eq!(records[0].applied_at, 1_300);
    assert_eq!(records[0].lag_secs, 300);

    let report = ReplicationSloProbe::default().evaluate(&ledger, 5, 3_000);
    assert_eq!(
        report.breach_count, 0,
        "same-id re-record must not breach, got {:?}",
        report.breaches
    );
}

#[test]
fn conflict_does_not_touch_other_records_pending_or_later_recording() {
    let mut ledger = PacketLedger::default();
    record(&mut ledger, "id-A", 5, 1_000, 1_120);
    record(&mut ledger, "id-B", 5, 2_000, 2_600);
    record(&mut ledger, "id-C", 6, 1_100, 1_220);
    ledger.record_published(7, 2_900);

    let records = ledger.records();
    assert_eq!(records.len(), 2);
    assert_eq!(records[0].packet_id, "id-A");
    assert_eq!(records[0].lag_secs, 120);
    assert_eq!(records[1].packet_id, "id-C");
    assert_eq!(records[1].sequence, 6);
    assert_eq!(records[1].lag_secs, 120);

    let pending = ledger.pending();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].sequence, 7);
    assert_eq!(pending[0].published_at, 2_900);

    let report = ReplicationSloProbe::default().evaluate(&ledger, 7, 3_000);
    assert_eq!(report.pending_count, 1);
    assert_eq!(
        report.breach_count, 1,
        "only the conflict may breach, got {:?}",
        report.breaches
    );
    assert_eq!(report.breaches[0].kind, "packet_id_conflict");
    assert_eq!(report.breaches[0].sequence, Some(5));
}
