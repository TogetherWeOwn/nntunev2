use crate::billing_reconcile::RENEWAL_GRACE_SECS;

/// Fixed renewal-settlement allowance past the last confirmed paid end
/// (ADR 0002 rule 4): 3 hours covering Stripe's normal draft/charge window
/// and webhook delay. Requires a non-NULL previously paid end, excludes
/// scheduled cancellation, and never slides on retry.
pub const RENEWAL_SETTLEMENT_ALLOWANCE_SECS: i64 = 3 * 3_600;

/// The one reserved plan id. It never entitles. Every other plan id is a row
/// in `plans`, including plans the owner creates.
pub const FREE_PLAN_ID: &str = "free";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectivePlan {
    pub plan: String,
    pub entitled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubscriptionView<'a> {
    pub plan_id: &'a str,
    pub status: &'a str,
    pub cancel_at_period_end: bool,
    pub paid_through_at_unix: Option<i64>,
    pub grace_until_unix: Option<i64>,
    pub current_period_end_unix: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BillingAccountView<'a> {
    pub user_id: &'a str,
    pub stripe_customer_id: Option<&'a str>,
}

fn closed() -> EffectivePlan {
    EffectivePlan {
        plan: FREE_PLAN_ID.to_string(),
        entitled: false,
    }
}

pub(crate) fn active_paid_invite_end(sub: SubscriptionView<'_>) -> Option<i64> {
    if sub.status == "active" && sub.plan_id != FREE_PLAN_ID {
        sub.paid_through_at_unix
    } else {
        None
    }
}

pub fn resolve_effective_plan(
    subscription: Option<SubscriptionView<'_>>,
    now_unix: i64,
) -> EffectivePlan {
    let Some(sub) = subscription else {
        return closed();
    };
    if sub.plan_id == FREE_PLAN_ID {
        return closed();
    }
    let open = || EffectivePlan {
        plan: sub.plan_id.to_string(),
        entitled: true,
    };
    let covered = matches!(sub.paid_through_at_unix, Some(paid) if now_unix < paid);
    match sub.status {
        // Owner-assigned term: covered until `ends_at`, or indefinitely when
        // there is none. No settlement allowance and no grace.
        "assigned" if sub.paid_through_at_unix.is_none() || covered => open(),
        "active" => match sub.paid_through_at_unix {
            Some(_) if covered => open(),
            Some(paid)
                if !sub.cancel_at_period_end
                    && now_unix < paid.saturating_add(RENEWAL_SETTLEMENT_ALLOWANCE_SECS) =>
            {
                open()
            }
            _ => closed(),
        },
        "past_due" => {
            if covered {
                return open();
            }
            match (sub.paid_through_at_unix, sub.grace_until_unix) {
                (Some(paid), Some(grace))
                    if now_unix < grace.min(paid.saturating_add(RENEWAL_GRACE_SECS)) =>
                {
                    open()
                }
                _ => closed(),
            }
        }
        _ => closed(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountState {
    NoSubscription,
    Active,
    Lapsed,
}

impl AccountState {
    pub fn as_str(self) -> &'static str {
        match self {
            AccountState::NoSubscription => "no_subscription",
            AccountState::Active => "active",
            AccountState::Lapsed => "lapsed",
        }
    }
}

pub fn account_state(
    subscription: Option<SubscriptionView<'_>>,
    ever_subscribed: bool,
    now_unix: i64,
) -> AccountState {
    if resolve_effective_plan(subscription, now_unix).entitled {
        return AccountState::Active;
    }
    if subscription.is_some() || ever_subscribed {
        AccountState::Lapsed
    } else {
        AccountState::NoSubscription
    }
}

pub fn billing_account_select_statement() -> &'static str {
    "SELECT user_id, stripe_customer_id FROM billing_accounts WHERE user_id = $1"
}

/// The live Stripe subscription row only. Invite-issuer checks lock it
/// (`FOR SHARE`) and an owner-assigned term never grants invite rights.
pub fn subscription_stripe_live_select_statement() -> &'static str {
    "SELECT plan_id, status, cancel_at_period_end, EXTRACT(EPOCH FROM paid_through_at)::BIGINT AS paid_through_at_unix, EXTRACT(EPOCH FROM grace_until)::BIGINT AS grace_until_unix, EXTRACT(EPOCH FROM current_period_end)::BIGINT AS current_period_end_unix FROM subscriptions WHERE user_id = $1 AND status IN ('incomplete', 'active', 'past_due', 'unpaid', 'paused')"
}

/// One entitlement row: an `active` subscription that is paid or settling, an open
/// owner term (status `assigned`, paid through `ends_at`), `past_due`, an ended term,
/// then the rest. Only a current payment reinstates an ended term or outranks an open one.
pub fn subscription_live_select_statement() -> &'static str {
    "SELECT plan_id, status, cancel_at_period_end, paid_through_at_unix, grace_until_unix, current_period_end_unix FROM (SELECT CASE WHEN status = 'past_due' THEN 2 WHEN paid_through_at > clock_timestamp() - CASE WHEN cancel_at_period_end THEN interval '0' ELSE interval '10800 seconds' END THEN 0 ELSE 4 END AS rank, plan_id, status, cancel_at_period_end, EXTRACT(EPOCH FROM paid_through_at)::BIGINT AS paid_through_at_unix, EXTRACT(EPOCH FROM grace_until)::BIGINT AS grace_until_unix, EXTRACT(EPOCH FROM current_period_end)::BIGINT AS current_period_end_unix FROM subscriptions WHERE user_id = $1 AND status IN ('active', 'past_due') UNION ALL SELECT CASE WHEN ends_at IS NULL OR ends_at > EXTRACT(EPOCH FROM clock_timestamp()) THEN 1 ELSE 3 END, plan_id, 'assigned', TRUE, ends_at, NULL::BIGINT, ends_at FROM plan_assignments WHERE user_id = $1 UNION ALL SELECT 4, plan_id, status, cancel_at_period_end, EXTRACT(EPOCH FROM paid_through_at)::BIGINT, EXTRACT(EPOCH FROM grace_until)::BIGINT, EXTRACT(EPOCH FROM current_period_end)::BIGINT FROM subscriptions WHERE user_id = $1 AND status IN ('incomplete', 'unpaid', 'paused')) live ORDER BY rank LIMIT 1"
}

pub fn subscription_any_select_statement() -> &'static str {
    "SELECT 1 AS present FROM subscriptions WHERE user_id = $1 LIMIT 1"
}

/// The member's own paid subscription, an unfinished one first. Billing pages
/// need it while an owner term answers for access.
pub fn subscription_own_status_statement() -> &'static str {
    "SELECT status FROM subscriptions WHERE user_id = $1 ORDER BY status IN ('canceled', 'incomplete_expired') LIMIT 1"
}

pub fn plans_select_statement() -> &'static str {
    "SELECT id, price_cents, stream_hours_month, max_concurrent_streams, hidden, enabled FROM plans ORDER BY price_cents ASC, id ASC"
}

pub fn subscription_ever_paid_statement() -> &'static str {
    "SELECT EXISTS(SELECT 1 FROM subscriptions WHERE user_id = $1 AND paid_through_at IS NOT NULL) OR EXISTS(SELECT 1 FROM plan_assignments WHERE user_id = $1) AS ever_paid"
}

/// The end of the member's owner term, and whether they are an admin. Paid
/// history is left out on purpose: it never closes the library or catalogue.
pub fn member_term_statement() -> &'static str {
    "SELECT (SELECT ends_at FROM plan_assignments WHERE user_id = $1) AS term_ends_at, EXISTS(SELECT 1 FROM users WHERE id = $1 AND role = 'admin') AS admin"
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn statements_match_exact_text() {
        assert_eq!(
            billing_account_select_statement(),
            "SELECT user_id, stripe_customer_id FROM billing_accounts WHERE user_id = $1",
            "billing account select",
        );
        assert_eq!(
            subscription_stripe_live_select_statement(),
            "SELECT plan_id, status, cancel_at_period_end, EXTRACT(EPOCH FROM paid_through_at)::BIGINT AS paid_through_at_unix, EXTRACT(EPOCH FROM grace_until)::BIGINT AS grace_until_unix, EXTRACT(EPOCH FROM current_period_end)::BIGINT AS current_period_end_unix FROM subscriptions WHERE user_id = $1 AND status IN ('incomplete', 'active', 'past_due', 'unpaid', 'paused')",
            "live Stripe subscription select",
        );
        assert_eq!(
            subscription_any_select_statement(),
            "SELECT 1 AS present FROM subscriptions WHERE user_id = $1 LIMIT 1",
            "any-subscription select",
        );
        assert_eq!(
            plans_select_statement(),
            "SELECT id, price_cents, stream_hours_month, max_concurrent_streams, hidden, enabled FROM plans ORDER BY price_cents ASC, id ASC",
            "plans select",
        );
        assert_eq!(
            subscription_ever_paid_statement(),
            "SELECT EXISTS(SELECT 1 FROM subscriptions WHERE user_id = $1 AND paid_through_at IS NOT NULL) OR EXISTS(SELECT 1 FROM plan_assignments WHERE user_id = $1) AS ever_paid",
            "ever-paid probe",
        );
    }

    #[test]
    fn settlement_allowance_is_three_hours() {
        assert_eq!(RENEWAL_SETTLEMENT_ALLOWANCE_SECS, 10_800);
        let interval = format!("interval '{RENEWAL_SETTLEMENT_ALLOWANCE_SECS} seconds'");
        assert!(subscription_live_select_statement().contains(&interval));
    }

    #[test]
    fn seed_rows_match_adr_0004() {
        let doc = include_str!("../../../docs/adr/0004-plan-matrix.md");
        let migration = include_str!("../../../migrations/0026_plan_reseed_no_trial.sql");
        let mut seen = HashSet::new();
        for line in doc.lines().filter(|l| l.starts_with('|')) {
            let cells: Vec<&str> = line.split('|').map(str::trim).collect();
            if cells.len() < 5 || !cells[2].starts_with('$') {
                continue;
            }
            let id = match cells[1] {
                p if p.starts_with("Free") => "free",
                "Plus" => "plus",
                "Pro" => "pro",
                "Max" => "max",
                _ => continue,
            };
            let cents: i64 = cells[2]
                .trim_start_matches('$')
                .replace(',', "")
                .parse::<i64>()
                .expect("ADR price parses")
                * 100;
            let expected = format!(
                "('{id}', {cents}, {stream_hrs}, {concurrent})",
                stream_hrs = cells[3].replace(',', ""),
                concurrent = cells[4].replace(',', ""),
            );
            assert!(
                migration.contains(&expected),
                "plans seed for {id} must carry the ADR 0004 row: {expected}"
            );
            seen.insert(id);
        }
        assert_eq!(seen.len(), 4, "ADR table must pin all four rows");
        assert!(
            migration.contains("ON CONFLICT (id) DO UPDATE"),
            "plans reseed must be replay-safe"
        );
    }

    const NOW: i64 = 1_786_032_000;
    const DAY: i64 = 86_400;

    fn sub<'a>(
        plan_id: &'a str,
        status: &'a str,
        cancel_at_period_end: bool,
        paid_through_at_unix: Option<i64>,
        grace_until_unix: Option<i64>,
    ) -> SubscriptionView<'a> {
        SubscriptionView {
            plan_id,
            status,
            cancel_at_period_end,
            paid_through_at_unix,
            grace_until_unix,
            current_period_end_unix: None,
        }
    }

    #[test]
    fn no_row_is_closed() {
        assert_eq!(
            resolve_effective_plan(None, NOW),
            EffectivePlan {
                plan: "free".to_string(),
                entitled: false,
            }
        );
    }

    #[test]
    fn trialing_is_unknown_and_closed() {
        for plan_id in ["free", "plus"] {
            assert_eq!(
                resolve_effective_plan(
                    Some(sub(
                        plan_id,
                        "trialing",
                        true,
                        Some(NOW + DAY),
                        Some(NOW + 6 * DAY)
                    )),
                    NOW
                ),
                closed(),
                "trialing on {plan_id} must be closed"
            );
        }
    }

    #[test]
    fn active_free_is_never_entitled() {
        for paid in [Some(NOW + DAY), None] {
            assert_eq!(
                resolve_effective_plan(Some(sub("free", "active", false, paid, None)), NOW),
                closed(),
                "active free must never entitle"
            );
        }
    }

    #[test]
    fn active_paid_coverage_and_settlement() {
        let live = sub("plus", "active", false, Some(NOW + DAY), None);
        assert_eq!(
            resolve_effective_plan(Some(live), NOW),
            EffectivePlan {
                plan: "plus".to_string(),
                entitled: true,
            }
        );
        let settling = sub("pro", "active", false, Some(NOW - 7_200), None);
        assert_eq!(
            resolve_effective_plan(Some(settling), NOW),
            EffectivePlan {
                plan: "pro".to_string(),
                entitled: true,
            }
        );
        let scheduled_live = sub("plus", "active", true, Some(NOW + DAY), None);
        assert_eq!(
            resolve_effective_plan(Some(scheduled_live), NOW),
            EffectivePlan {
                plan: "plus".to_string(),
                entitled: true,
            }
        );
        let at_bound = sub(
            "pro",
            "active",
            false,
            Some(NOW - RENEWAL_SETTLEMENT_ALLOWANCE_SECS),
            None,
        );
        assert_eq!(resolve_effective_plan(Some(at_bound), NOW), closed());
        let scheduled = sub("plus", "active", true, Some(NOW - 1), None);
        assert_eq!(resolve_effective_plan(Some(scheduled), NOW), closed());
        let unpaid = sub("plus", "active", false, None, None);
        assert_eq!(resolve_effective_plan(Some(unpaid), NOW), closed());
        let lapsed = sub("plus", "active", false, Some(NOW - 30 * DAY), None);
        assert_eq!(resolve_effective_plan(Some(lapsed), NOW), closed());
    }

    #[test]
    fn past_due_holds_paid_then_renewal_grace_only() {
        let covered = sub("plus", "past_due", false, Some(NOW + DAY), None);
        assert_eq!(
            resolve_effective_plan(Some(covered), NOW),
            EffectivePlan {
                plan: "plus".to_string(),
                entitled: true,
            }
        );
        let grace = sub(
            "max",
            "past_due",
            false,
            Some(NOW - DAY),
            Some(NOW + 6 * DAY),
        );
        assert_eq!(
            resolve_effective_plan(Some(grace), NOW),
            EffectivePlan {
                plan: "max".to_string(),
                entitled: true,
            }
        );
        let covered_cancel = sub("plus", "past_due", true, Some(NOW + DAY), None);
        assert_eq!(
            resolve_effective_plan(Some(covered_cancel), NOW),
            EffectivePlan {
                plan: "plus".to_string(),
                entitled: true,
            }
        );
        let grace_cancel = sub(
            "max",
            "past_due",
            true,
            Some(NOW - DAY),
            Some(NOW + 6 * DAY),
        );
        assert_eq!(
            resolve_effective_plan(Some(grace_cancel), NOW),
            EffectivePlan {
                plan: "max".to_string(),
                entitled: true,
            }
        );
        let grace_over = sub("max", "past_due", false, Some(NOW - 8 * DAY), Some(NOW));
        assert_eq!(resolve_effective_plan(Some(grace_over), NOW), closed());
        let first_failure = sub("plus", "past_due", false, None, Some(NOW + 6 * DAY));
        assert_eq!(resolve_effective_plan(Some(first_failure), NOW), closed());
        let no_grace = sub("plus", "past_due", false, Some(NOW - DAY), None);
        assert_eq!(resolve_effective_plan(Some(no_grace), NOW), closed());
        let free_due = sub("free", "past_due", false, Some(NOW + DAY), None);
        assert_eq!(resolve_effective_plan(Some(free_due), NOW), closed());
    }

    #[test]
    fn non_entitling_and_unknown_states_are_closed() {
        for status in [
            "incomplete",
            "unpaid",
            "paused",
            "canceled",
            "incomplete_expired",
            "weird_remote_status",
            "",
        ] {
            assert_eq!(
                resolve_effective_plan(
                    Some(sub(
                        "plus",
                        status,
                        false,
                        Some(NOW + DAY),
                        Some(NOW + 6 * DAY),
                    )),
                    NOW
                ),
                closed(),
                "status {status:?} must be closed even with live coverage"
            );
        }
    }

    #[test]
    fn invite_privilege_needs_active_paid_coverage() {
        let paid = Some(NOW + DAY);
        assert_eq!(
            active_paid_invite_end(sub("plus", "active", false, paid, None)),
            paid
        );
        for (plan, status) in [
            ("tester", "assigned"),
            ("plus", "past_due"),
            ("free", "active"),
            ("plus", "trialing"),
        ] {
            let view = sub(plan, status, false, paid, Some(NOW + 6 * DAY));
            assert_eq!(active_paid_invite_end(view), None, "{plan} {status}");
        }
    }

    #[test]
    fn owner_made_plan_entitles_with_its_own_id() {
        let live = sub("vip", "active", false, Some(NOW + DAY), None);
        assert_eq!(
            resolve_effective_plan(Some(live), NOW),
            EffectivePlan {
                plan: "vip".to_string(),
                entitled: true,
            }
        );
    }

    #[test]
    fn only_free_is_reserved_and_owner_plan_ids_entitle() {
        for plan in ["vip", "tester", "pro-5x", "plus"] {
            let live = sub(plan, "active", false, Some(NOW + DAY), None);
            assert_eq!(
                resolve_effective_plan(Some(live), NOW),
                EffectivePlan {
                    plan: plan.to_string(),
                    entitled: true,
                },
                "{plan}"
            );
        }
        let free = sub("free", "assigned", false, None, None);
        assert_eq!(resolve_effective_plan(Some(free), NOW), closed());
    }

    #[test]
    fn assigned_term_runs_to_its_end_with_no_allowance() {
        let term = |paid| sub("tester", "assigned", true, paid, None);
        for paid in [None, Some(NOW + 1)] {
            assert!(resolve_effective_plan(Some(term(paid)), NOW).entitled);
        }
        for paid in [NOW, NOW - 1, NOW - 60] {
            assert_eq!(
                resolve_effective_plan(Some(term(Some(paid))), NOW),
                closed(),
                "an ended term closes at once: no settlement allowance"
            );
        }
    }
}
