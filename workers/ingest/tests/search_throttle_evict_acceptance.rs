use nntune_ingest::rate_limit::{
    SearchDecision, SearchRateLimitConfig, SearchThrottleKey, SearchThrottleStore,
};

const CAP: usize = 4096;

const NOW: u64 = 1_700_000_000;

fn one_shot_cfg() -> SearchRateLimitConfig {
    SearchRateLimitConfig {
        max_attempts: 1,
        window_secs: 3600,
    }
}

fn key_for(i: usize) -> SearchThrottleKey {
    SearchThrottleKey::new(&format!("st-ip-{i:05}"), &format!("st-user-{i:05}"))
}

fn is_allow(d: &SearchDecision) -> bool {
    matches!(d, SearchDecision::Allow)
}

#[test]
fn overflow_preserves_spent_buckets_until_refill() {
    let fill_store = |cfg: &SearchRateLimitConfig| {
        let mut store = SearchThrottleStore::new();
        for i in 0..CAP {
            assert_eq!(store.check(&key_for(i), cfg, NOW), SearchDecision::Allow);
        }
        store
    };

    let cfg = one_shot_cfg();
    let mut store = fill_store(&cfg);
    let overflow = key_for(CAP);
    assert!(!is_allow(&store.check(&overflow, &cfg, NOW)));
    for probe in [0, 1, CAP - 1] {
        assert!(
            !is_allow(&store.check(&key_for(probe), &cfg, NOW)),
            "key {probe} must retain its spent balance"
        );
    }
    let refilled = NOW + cfg.window_secs;
    assert!(is_allow(&store.check(&overflow, &cfg, refilled)));
    assert!(!is_allow(&store.check(&overflow, &cfg, refilled)));
    let new_key = key_for(CAP + 1);
    assert!(is_allow(&store.check(&new_key, &cfg, NOW)));
    assert!(!is_allow(&store.check(&new_key, &cfg, refilled)));

    let cfg = SearchRateLimitConfig {
        max_attempts: 2,
        window_secs: 60,
    };
    let mut store = fill_store(&cfg);
    let resident = key_for(0);
    let new_ip = SearchThrottleKey::new(overflow.ip(), resident.account());
    let new_account = SearchThrottleKey::new(resident.ip(), overflow.account());
    let at_capacity = SearchDecision::Deny {
        retry_after_secs: 1,
    };
    let exhausted = SearchDecision::Deny {
        retry_after_secs: 30,
    };
    for (time, key, expected) in [
        (NOW, &new_ip, at_capacity),
        (NOW, &new_account, at_capacity),
        (NOW, &resident, SearchDecision::Allow),
        (NOW, &resident, exhausted),
        (NOW + 30, &new_ip, SearchDecision::Allow),
    ] {
        assert_eq!(store.check(key, &cfg, time), expected, "{key:?} at {time}");
    }
}

#[test]
fn pruning_reclaims_only_fully_refilled_buckets() {
    let cfg = one_shot_cfg();
    let mut store = SearchThrottleStore::new();
    for i in 0..CAP {
        let now = if i < 2 { NOW - 1 } else { NOW };
        assert!(is_allow(&store.check(&key_for(i), &cfg, now)));
    }
    let first_refill = NOW + cfg.window_secs - 1;
    assert!(is_allow(&store.check(&key_for(CAP), &cfg, first_refill)));
    let spent = key_for(2);
    let fresh = key_for(CAP + 1);
    for probe in [
        SearchThrottleKey::new(spent.ip(), fresh.account()),
        SearchThrottleKey::new(fresh.ip(), spent.account()),
    ] {
        assert!(!is_allow(&store.check(&probe, &cfg, first_refill)));
    }
}
