use nntune_api::vault::{TestConnectionBudget, DIAL_TIMEOUT_MS, TOTAL_TIMEOUT_MS};

const START_MS: u64 = 1_700_000_000_000;

#[test]
fn dial_timeout_is_5000_ms() {
    assert_eq!(
        DIAL_TIMEOUT_MS, 5_000,
        "vault dial timeout must stay exactly 5_000 ms; \
         a new budget needs a threat-model update plus this pin"
    );
}

#[test]
fn total_timeout_is_15000_ms() {
    assert_eq!(
        TOTAL_TIMEOUT_MS, 15_000,
        "vault total timeout must stay exactly 15_000 ms; \
         a new budget needs a threat-model update plus this pin"
    );
}

#[test]
fn deadlines_from_fixed_start_match_bare_literals() {
    let budget = TestConnectionBudget::new(START_MS);
    assert_eq!(
        budget.start_ms, START_MS,
        "budget must retain the caller-supplied start"
    );
    assert_eq!(
        budget.dial_deadline_ms,
        START_MS + 5_000,
        "dial deadline must be exactly start + 5_000 ms through the helper"
    );
    assert_eq!(
        budget.total_deadline_ms,
        START_MS + 15_000,
        "total deadline must be exactly start + 15_000 ms through the helper"
    );
}
