use nntune_api::ledger::{fold_monthly_totals, prepare_play_ledger_row};

#[test]
fn fold_separates_february_and_march_at_century_boundaries() {
    let feb_2000 = prepare_play_ledger_row(
        "user-century",
        "track-century",
        "play-2000-feb",
        48_000,
        1,
        951_868_799,
    )
    .expect("feb 2000 row");
    let mar_2000 = prepare_play_ledger_row(
        "user-century",
        "track-century",
        "play-2000-mar",
        96_000,
        2,
        951_868_800,
    )
    .expect("mar 2000 row");
    assert_eq!(feb_2000.period_month, "2000-02");
    assert_eq!(mar_2000.period_month, "2000-03");

    let feb_2100 = prepare_play_ledger_row(
        "user-century",
        "track-century",
        "play-2100-feb",
        48_000,
        1,
        4_107_542_399,
    )
    .expect("feb 2100 row");
    let mar_2100 = prepare_play_ledger_row(
        "user-century",
        "track-century",
        "play-2100-mar",
        96_000,
        2,
        4_107_542_400,
    )
    .expect("mar 2100 row");
    assert_eq!(feb_2100.period_month, "2100-02");
    assert_eq!(mar_2100.period_month, "2100-03");

    let feb_2400 = prepare_play_ledger_row(
        "user-century",
        "track-century",
        "play-2400-feb",
        48_000,
        1,
        13_574_649_599,
    )
    .expect("feb 2400 row");
    let mar_2400 = prepare_play_ledger_row(
        "user-century",
        "track-century",
        "play-2400-mar",
        96_000,
        2,
        13_574_649_600,
    )
    .expect("mar 2400 row");
    assert_eq!(feb_2400.period_month, "2400-02");
    assert_eq!(mar_2400.period_month, "2400-03");

    let rows = vec![feb_2000, mar_2000, feb_2100, mar_2100, feb_2400, mar_2400];
    let totals = fold_monthly_totals(&rows);
    assert_eq!(totals.len(), 6, "one bucket per century month: {totals:?}");
    let mut months: Vec<&str> = totals.iter().map(|t| t.period_month.as_str()).collect();
    months.sort_unstable();
    assert_eq!(
        months,
        ["2000-02", "2000-03", "2100-02", "2100-03", "2400-02", "2400-03"],
        "fold must preserve each century month: {totals:?}"
    );
    for total in &totals {
        if total.period_month.ends_with("-02") {
            assert_eq!((total.stream_seconds, total.bytes_served), (1, 48_000));
        } else {
            assert_eq!((total.stream_seconds, total.bytes_served), (2, 96_000));
        }
    }
    let bytes: u64 = totals.iter().map(|t| t.bytes_served).sum();
    let seconds: u64 = totals.iter().map(|t| t.stream_seconds).sum();
    assert_eq!(bytes, 48_000 * 3 + 96_000 * 3);
    assert_eq!(seconds, 9);
}
