use nntune_mb::replication::{PacketLedger, ReplicationSloProbe};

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
fn repeated_conflicting_writes_yield_exactly_one_breach() {
    let mut ledger = PacketLedger::default();
    record(&mut ledger, "id-A", 5, 1_000, 1_120);
    record(&mut ledger, "id-B", 5, 2_000, 1_999);
    assert_eq!(ledger.packet_id_conflicts(), vec![5]);
    record(&mut ledger, "id-B", 5, 2_000, 2_600);
    record(&mut ledger, "id-C", 5, 3_000, 3_600);

    assert_eq!(ledger.packet_id_conflicts(), vec![5]);
    assert_eq!(ledger.records()[0].packet_id, "id-A");

    let report = ReplicationSloProbe::default().evaluate(&ledger, 5, 4_000);
    let conflicts: Vec<_> = report
        .breaches
        .iter()
        .filter(|b| b.kind == "packet_id_conflict")
        .collect();
    assert_eq!(
        conflicts.len(),
        1,
        "one conflicted sequence must yield exactly one breach, got {:?}",
        report.breaches
    );
    assert_eq!(report.breach_count, 1);
    assert_eq!(conflicts[0].sequence, Some(5));

    ledger.record_published(6, 3_000);
    for (packet_id, expected_kind, pending_after_retry) in [
        ("id-A", "packet_id_conflict", 1),
        ("id-B", "invalid_packet_record", 0),
    ] {
        let mut replay = ledger.clone();
        for (applied_at, expected_pending) in [(2_999, 1), (3_600, pending_after_retry)] {
            record(&mut replay, packet_id, 6, 3_000, applied_at);
            let report = ReplicationSloProbe::default().evaluate(&replay, 6, 4_000);
            let mut breaches: Vec<_> = report
                .breaches
                .iter()
                .map(|b| (b.sequence, b.kind))
                .collect();
            breaches.sort_unstable();
            assert_eq!(
                breaches,
                [(Some(5), "packet_id_conflict"), (Some(6), expected_kind)],
                "{packet_id} applied at {applied_at}"
            );
            assert_eq!(report.breach_count, 2);
            assert_eq!(report.pending_count, expected_pending);
        }
    }
}

#[test]
fn same_id_rerecord_after_conflict_does_not_clear_the_conflict() {
    let mut ledger = PacketLedger::default();
    record(&mut ledger, "id-A", 5, 1_000, 1_120);
    record(&mut ledger, "id-B", 5, 2_000, 2_600);
    record(&mut ledger, "id-A", 5, 1_000, 1_120);

    assert_eq!(ledger.packet_id_conflicts(), vec![5]);
    assert_eq!(ledger.records()[0].packet_id, "id-A");
    assert_eq!(ledger.records()[0].published_at, 1_000);
    assert_eq!(ledger.records()[0].applied_at, 1_120);

    let report = ReplicationSloProbe::default().evaluate(&ledger, 5, 3_000);
    assert_eq!(
        report.breach_count, 1,
        "sticky conflict must survive a same-id re-record, got {:?}",
        report.breaches
    );
    assert_eq!(report.breaches[0].kind, "packet_id_conflict");
    assert_eq!(report.breaches[0].sequence, Some(5));
}
