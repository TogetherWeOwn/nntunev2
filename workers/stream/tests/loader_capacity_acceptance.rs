//! Independently owned live-loader capacity-derivation acceptance tests.
//! Oracle: pinned seam S:343 (whole-object deny, never truncate), S:345-354
//! (bounds table), S:353/P1:226 (90% refusal, no live eviction), S:360/P2:404
//! (<=50 cap, playback-first headroom, quarantine, metering, backpressure),
//! P1:184 (cap formula, disabled-plan denial before clamp). See
//! loader-slice-acceptance.md for the oracle, seam, matrix and proof limits.
//! This handoff is intentionally RED until the portable seam exists.
//! All inputs are inert synthetic counts/sizes; no clock, DB, vault or pool.

use nntune_stream::loader::{
    derive_capacity, CapacityGrant, CapacityRequest, LoaderDenial, MAX_ACTION_ROWS,
    MAX_AUDIT_OUTBOX, MAX_EFFECTIVE_CONNECTIONS, MAX_GLOBAL_SCOPES,
    MAX_ISSUE_ATTEMPTS_PER_OWNER_PER_MIN, MAX_NONTERMINAL_JTIS_PER_OWNER,
    MAX_OPEN_SCOPES_PER_OWNER, MAX_PROOF_NONCES, MAX_PROVIDER_REQUEST_BYTES, MAX_RETAINED_JTIS,
    REFUSAL_USE_PERMILLE,
};
use nntune_stream::pool::{effective_cap, Lane};

fn request() -> CapacityRequest {
    CapacityRequest {
        object_bytes: 100,
        bound_bytes: MAX_PROVIDER_REQUEST_BYTES,
        provider_cap: 10,
        plan_cap: 10,
        lane: Lane::Playback,
        in_flight: 0,
        quarantined: false,
        global_used: 0,
        global_bound: MAX_RETAINED_JTIS,
        owner_used: 0,
        owner_bound: MAX_NONTERMINAL_JTIS_PER_OWNER,
        resolve_used: 0,
    }
}

fn grant(req: &CapacityRequest) -> CapacityGrant {
    match derive_capacity(req) {
        Ok(grant) => grant,
        Err(denial) => panic!("admissible capacity denied: {denial}"),
    }
}

fn deny(req: &CapacityRequest) -> LoaderDenial {
    match derive_capacity(req) {
        Ok(_) => panic!("inadmissible capacity granted"),
        Err(denial) => denial,
    }
}

fn deny_unavailable(req: &CapacityRequest) {
    assert_eq!(deny(req), LoaderDenial::ProviderUnavailable);
}

#[test]
fn effective_cap_is_the_minimum_clamped_to_fifty() {
    for (provider, plan, effective) in [
        (3, 10, 3),
        (10, 3, 3),
        (1, 1, 1),
        (50, 50, 50),
        (50, 10_000, 50),
    ] {
        let mut req = request();
        req.provider_cap = provider;
        req.plan_cap = plan;
        assert_eq!(
            grant(&req).effective_max_connections(),
            effective,
            "provider {provider} plan {plan}"
        );
    }
    assert_eq!(MAX_EFFECTIVE_CONNECTIONS, 50);
}

#[test]
fn nonpositive_or_oversize_caps_deny_before_any_clamp() {
    // P1:184: validate each cap positive and the provider cap at most 50
    // before the min/50 clamp. A zero plan is disabled entitlement, denied
    // as authorization; unusable stored values deny as unavailable.
    for (provider, plan) in [(0, 5), (5, 0), (0, 0), (-1, 5), (5, -1), (-3, -3)] {
        let mut req = request();
        req.provider_cap = provider;
        req.plan_cap = plan;
        if plan <= 0 {
            assert_eq!(deny(&req), LoaderDenial::AuthorizationDenied);
        } else {
            deny_unavailable(&req);
        }
    }
    for (provider, plan) in [(51, 5), (51, 50), (100, 51), (i64::MAX, i64::MAX)] {
        let mut req = request();
        req.provider_cap = provider;
        req.plan_cap = plan;
        deny_unavailable(&req);
    }
}

#[test]
fn whole_object_bound_compares_the_full_width() {
    let mut req = request();
    req.bound_bytes = MAX_PROVIDER_REQUEST_BYTES;
    req.object_bytes = req.bound_bytes;
    assert_eq!(grant(&req).object_bytes(), req.bound_bytes);
    req.object_bytes += 1_u64 << 32;
    deny_unavailable(&req);
}

#[test]
fn disabled_plan_denial_precedes_the_existing_clamp_helper() {
    // The existing pool helper clamps zero to one; the loader must never
    // route a disabled plan through it. This pins the contrast so a future
    // refactor cannot silently delegate.
    assert_eq!(effective_cap(0, 0), 1);
    assert_eq!(effective_cap(0, 5), 1);
    let mut req = request();
    req.provider_cap = 5;
    req.plan_cap = 0;
    assert_eq!(deny(&req), LoaderDenial::AuthorizationDenied);
}

#[test]
fn global_ninety_percent_refusal_without_live_eviction() {
    assert_eq!(REFUSAL_USE_PERMILLE, 900);
    // 90% is refusal; just below admits. No eviction input exists: the
    // derivation only denies new work, never frees live records.
    let mut admit = request();
    admit.global_used = 89_999;
    admit.global_bound = MAX_RETAINED_JTIS;
    grant(&admit);
    let mut refuse = request();
    refuse.global_used = 90_000;
    refuse.global_bound = MAX_RETAINED_JTIS;
    deny_unavailable(&refuse);
    // Saturated counters must fail closed, never wrap to admit.
    let mut saturated = request();
    saturated.global_used = u64::MAX;
    saturated.global_bound = MAX_RETAINED_JTIS;
    deny_unavailable(&saturated);
    assert_eq!(MAX_RETAINED_JTIS, 100_000);
    assert_eq!(MAX_PROOF_NONCES, 500_000);
    assert_eq!(MAX_AUDIT_OUTBOX, 100_000);
    assert_eq!(MAX_GLOBAL_SCOPES, 100_000);
    assert_eq!(MAX_ACTION_ROWS, 2_000_000);
}

#[test]
fn per_owner_ceilings_deny_at_the_bound() {
    for (bound, just_below) in [
        (MAX_NONTERMINAL_JTIS_PER_OWNER, 7),
        (MAX_OPEN_SCOPES_PER_OWNER, 63),
        (MAX_ISSUE_ATTEMPTS_PER_OWNER_PER_MIN, 59),
    ] {
        let mut admit = request();
        admit.owner_used = just_below;
        admit.owner_bound = bound;
        grant(&admit);
        let mut refuse = request();
        refuse.owner_used = bound;
        refuse.owner_bound = bound;
        deny_unavailable(&refuse);
    }
    assert_eq!(MAX_NONTERMINAL_JTIS_PER_OWNER, 8);
    assert_eq!(MAX_OPEN_SCOPES_PER_OWNER, 64);
    assert_eq!(MAX_ISSUE_ATTEMPTS_PER_OWNER_PER_MIN, 60);
}

#[test]
fn second_resolve_attempt_for_a_jti_only_denies() {
    // S:353: two resolve attempts per JTI are retained, but the second can
    // only deny, so any recorded prior attempt fails a new one closed.
    let mut first = request();
    first.resolve_used = 0;
    grant(&first);
    for used in [1, 2, u32::MAX] {
        let mut retry = request();
        retry.resolve_used = used;
        deny_unavailable(&retry);
    }
}

#[test]
fn quarantine_denies_before_slot_accounting() {
    let mut req = request();
    req.quarantined = true;
    deny_unavailable(&req);
}

#[test]
fn playback_takes_the_last_slot_while_other_lanes_keep_headroom() {
    // Mirrors the pool's reserve rule exactly: Playback reserve 0,
    // Prefetch/Ingest reserve 1 (playback-first headroom).
    let mut last = request();
    last.provider_cap = 4;
    last.plan_cap = 4;
    last.in_flight = 3;
    last.lane = Lane::Playback;
    let last_grant = grant(&last);
    assert_eq!(last_grant.effective_max_connections(), 4);
    assert_eq!(last_grant.admitted_slot(), 4);
    for lane in [Lane::Prefetch, Lane::Ingest] {
        let mut held = request();
        held.provider_cap = 4;
        held.plan_cap = 4;
        held.in_flight = 3;
        held.lane = lane;
        deny_unavailable(&held);
        let mut spare = request();
        spare.provider_cap = 4;
        spare.plan_cap = 4;
        spare.in_flight = 2;
        spare.lane = lane;
        assert_eq!(grant(&spare).admitted_slot(), 3);
    }
}
