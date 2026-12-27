use nntune_stream::meter::{
    derive_play_idempotency_key, reconcile, CompletePlay, LedgerEntry, MemoryMeter, MeterKind,
    RecordOutcome, UsageLedger,
};

fn play(user: &str, track: &str, play_id: &str, bytes: u64) -> CompletePlay {
    CompletePlay::new(user, track, play_id, bytes).expect("valid play")
}

fn ledger_with(plays: &[CompletePlay]) -> UsageLedger {
    let mut ledger = UsageLedger::default();
    for p in plays {
        ledger.record(p);
    }
    ledger
}

fn mismatch_events(meter: &MemoryMeter) -> usize {
    meter
        .events
        .iter()
        .filter(|e| e.kind == MeterKind::ReconcileMismatch)
        .count()
}

#[test]
fn idempotency_key_binds_user_track_and_play() {
    let key = derive_play_idempotency_key("user-1", "track-9", "play-7").expect("key");
    assert_eq!(key, "play:user-1:track-9:play-7");
    assert_eq!(
        key,
        derive_play_idempotency_key("user-1", "track-9", "play-7").expect("key")
    );
    assert_ne!(
        key,
        derive_play_idempotency_key("user-2", "track-9", "play-7").expect("key")
    );
    assert_ne!(
        key,
        derive_play_idempotency_key("user-1", "track-8", "play-7").expect("key")
    );
    assert_ne!(
        key,
        derive_play_idempotency_key("user-1", "track-9", "play-8").expect("key")
    );
}

#[test]
fn idempotency_key_rejects_empty_delimiter_and_nul_fields() {
    let key = derive_play_idempotency_key("user-1", "track-9", "play-7").unwrap();
    assert_eq!(key, "play:user-1:track-9:play-7");
    assert_eq!(play("user-1", "track-9", "play-7", 1).idempotency_key, key);

    for (user, track, play_id, field) in [
        ("", "track-9", "play-7", "user id"),
        ("user-1", "", "play-7", "track id"),
        ("user-1", "track-9", "", "play id"),
        ("a:b", "c", "d", "user id"),
        ("a", "b:c", "d", "track id"),
        ("user-1", "track-9", "play:7", "play id"),
        ("user\0", "track-9", "play-7", "user id"),
        ("user-1", "track\09", "play-7", "track id"),
        ("user-1", "track-9", "play\0", "play id"),
    ] {
        for error in [
            derive_play_idempotency_key(user, track, play_id).unwrap_err(),
            CompletePlay::new(user, track, play_id, 1).unwrap_err(),
        ] {
            assert!(
                error.starts_with(field),
                "({user:?}, {track:?}, {play_id:?}) expected {field} error, got {error:?}"
            );
        }
    }
}

#[test]
fn redelivered_play_converges_to_one_ledger_entry() {
    let p = play("user-1", "track-9", "play-7", 40_000);
    let mut ledger = UsageLedger::default();
    assert!(ledger.is_empty());
    assert_eq!(ledger.record(&p), RecordOutcome::Recorded);
    assert_eq!(ledger.record(&p), RecordOutcome::Duplicate);
    assert_eq!(ledger.record(&p), RecordOutcome::Duplicate);
    assert_eq!(ledger.len(), 1, "redeliveries converge to one entry");
    assert_eq!(
        ledger.entries(),
        &[LedgerEntry {
            idempotency_key: "play:user-1:track-9:play-7".to_string(),
            user_id: "user-1".to_string(),
            track_id: "track-9".to_string(),
            bytes: 40_000,
        }]
    );
    assert_eq!(
        ledger.total_bytes_for_user("user-1"),
        40_000,
        "a redelivered play bills once, not three times"
    );
}

#[test]
fn ledger_lookup_order_and_totals_are_stable() {
    let plays = [
        play("user-1", "track-9", "play-7", 10),
        play("user-1", "track-1", "play-2", 20),
        play("user-1", "track-9", "play-7", 10),
        play("user-1", "track-2", "play-3", 30),
    ];
    let ledger = ledger_with(&plays);
    assert_eq!(ledger.len(), 3);
    let keys: Vec<&str> = ledger
        .entries()
        .iter()
        .map(|e| e.idempotency_key.as_str())
        .collect();
    assert_eq!(
        keys,
        [
            "play:user-1:track-9:play-7",
            "play:user-1:track-1:play-2",
            "play:user-1:track-2:play-3"
        ],
        "entries keep first-record order"
    );
    assert!(ledger.get("play:user-1:track-1:play-2").is_some());
    assert!(ledger.get("play:user-1:track-1:play-99").is_none());
    assert!(ledger.get("").is_none());

    let huge = ledger_with(&[
        play("user-9", "track-1", "play-1", u64::MAX),
        play("user-9", "track-1", "play-2", u64::MAX),
    ]);
    assert_eq!(huge.total_bytes_for_user("user-9"), u64::MAX);
}

#[test]
fn reconcile_is_clean_when_every_play_matches_the_ledger() {
    let plays = [
        play("user-1", "track-9", "play-7", 40_000),
        play("user-1", "track-2", "play-8", 12_345),
        play("user-2", "track-9", "play-1", 40_000),
    ];
    let ledger = ledger_with(&plays);
    let mut meter = MemoryMeter::default();
    let report = reconcile(&plays, &ledger, &mut meter);
    assert_eq!(report.checked, 3);
    assert!(report.mismatches.is_empty());
    assert!(report.is_clean());
    assert_eq!(
        mismatch_events(&meter),
        0,
        "no metric may fire on a clean pass"
    );
    assert!(meter.events.is_empty());
}

#[test]
fn byte_mismatch_is_flagged_with_metric_and_log_and_never_adjusted() {
    let metered = [play("user-1", "track-9", "play-7", 39_999)];
    let ledger = ledger_with(&[play("user-1", "track-9", "play-7", 40_000)]);
    let before: Vec<LedgerEntry> = ledger.entries().to_vec();

    let mut meter = MemoryMeter::default();
    let report = reconcile(&metered, &ledger, &mut meter);

    assert_eq!(report.checked, 1);
    assert!(!report.is_clean());
    assert_eq!(report.mismatches.len(), 1);
    let m = &report.mismatches[0];
    assert_eq!(m.idempotency_key, "play:user-1:track-9:play-7");
    assert_eq!(m.user_id, "user-1");
    assert_eq!(m.track_id, "track-9");
    assert_eq!(m.metered_bytes, 39_999);
    assert_eq!(m.ledger_bytes, Some(40_000));

    assert_eq!(mismatch_events(&meter), 1);
    let ev = &meter.events[0];
    assert_eq!(ev.kind, MeterKind::ReconcileMismatch);
    assert_eq!(ev.user_id, "user-1");
    assert_eq!(ev.track_id, "track-9");
    assert_eq!(ev.bytes, 0);

    let line = m.log_line();
    assert!(!line.contains('\n'), "log line must be a single line");
    for needle in [
        "event=play_reconcile_mismatch",
        "idempotency_key=play:user-1:track-9:play-7",
        "user_id=user-1",
        "track_id=track-9",
        "metered_bytes=39999",
        "ledger_bytes=40000",
    ] {
        assert!(line.contains(needle), "log line missing {needle}: {line}");
    }

    assert_eq!(ledger.entries(), before.as_slice());
    assert_eq!(ledger.total_bytes_for_user("user-1"), 40_000);
}

#[test]
fn reconcile_checks_each_redelivery_once_in_input_order() {
    let metered = [
        play("user-1", "track-b", "play-2", 200),
        play("user-1", "track-a", "play-1", 100),
        play("user-1", "track-b", "play-2", 999),
        play("user-1", "track-c", "play-3", 300),
        play("user-1", "track-a", "play-1", 555),
    ];
    let ledger = ledger_with(&[
        play("user-1", "track-a", "play-1", 100),
        play("user-1", "track-c", "play-3", 301),
        play("user-1", "track-z", "play-9", 1),
    ]);
    let mut meter = MemoryMeter::default();
    let report = reconcile(&metered, &ledger, &mut meter);
    assert_eq!(report.checked, 3, "distinct play keys, not input rows");
    let flagged: Vec<(&str, u64)> = report
        .mismatches
        .iter()
        .map(|m| (m.idempotency_key.as_str(), m.metered_bytes))
        .collect();
    assert_eq!(
        flagged,
        [
            ("play:user-1:track-b:play-2", 200),
            ("play:user-1:track-b:play-2", 999),
            ("play:user-1:track-c:play-3", 300),
            ("play:user-1:track-a:play-1", 555),
        ],
        "one record per mismatch, first-occurrence input order"
    );
    let ledger_bytes: Vec<Option<u64>> = report.mismatches.iter().map(|m| m.ledger_bytes).collect();
    assert_eq!(ledger_bytes, [None, None, Some(301), Some(100)]);
    assert_eq!(mismatch_events(&meter), 4, "one metric per mismatch record");
    assert!(
        meter.events.iter().all(|e| e.bytes == 0),
        "mismatch events are non-serving"
    );
    assert_eq!(ledger.len(), 3, "ledger untouched, extra entry included");
}
