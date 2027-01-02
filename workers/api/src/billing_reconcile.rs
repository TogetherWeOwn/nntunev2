use crate::stripe::{Invoice, Subscription};

pub const RENEWAL_GRACE_SECS: i64 = 7 * 24 * 3_600;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PriceBinding {
    pub price_id: String,
    pub plan_id: String,
    pub selectable: bool,
    pub livemode: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveRow {
    pub stripe_subscription_id: String,
    pub stripe_customer_id: String,
    pub stripe_item_id: String,
    pub stripe_price_id: String,
    pub plan_id: String,
    pub status: String,
    pub paid_through_unix: Option<i64>,
    pub paid_invoice_id: Option<String>,
    pub grace_until_unix: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReconcileInput {
    pub stripe_customer_id: Option<String>,
    pub live: Option<LiveRow>,
    pub bindings: Vec<PriceBinding>,
    pub livemode: bool,
}

impl ReconcileInput {
    pub fn in_mode(mut self, livemode: bool) -> Self {
        self.livemode = livemode;
        self
    }
}

/// The remote side: a retrieved subscription plus its paid invoices with
/// FULL lines (the caller follows `has_more` until exhausted — a first
/// page is never the full invoice).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteSubscription {
    pub subscription: Subscription,
    pub invoices: Vec<Invoice>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailClosedReason {
    WrongLivemode,
    CustomerMismatch,
    AmbiguousItems,
    UnknownPrice,
    UnknownStatus,
    InvalidInvoiceEvidence,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconciledRow {
    pub stripe_subscription_id: String,
    pub stripe_customer_id: String,
    pub stripe_item_id: String,
    pub stripe_price_id: String,
    pub plan_id: String,
    pub status: String,
    pub current_period_end_unix: Option<i64>,
    pub cancel_at_period_end: bool,
    pub paid_through_unix: Option<i64>,
    pub paid_invoice_id: Option<String>,
    pub grace_until_unix: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaidInvoiceRow {
    pub stripe_invoice_id: String,
    pub stripe_subscription_id: String,
    pub plan_id: String,
    pub period_start_unix: i64,
    pub period_end_unix: i64,
    pub amount_cents: i64,
    pub currency: String,
    pub paid_at_unix: i64,
    pub covered_periods: Vec<(i64, i64)>,
}

impl PaidInvoiceRow {
    pub fn coverage_bounds(&self) -> (Vec<i64>, Vec<i64>) {
        self.covered_periods.iter().copied().unzip()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconcileOutcome {
    pub row: ReconciledRow,
    pub history: Vec<PaidInvoiceRow>,
    pub fail_closed: Option<FailClosedReason>,
    pub explicit_stale: bool,
    pub read_plan: Option<String>,
    pub read_anchor: Option<String>,
}

impl ReconcileOutcome {
    pub fn disable_new_purchases(&self) -> bool {
        self.fail_closed.is_some()
    }
}

fn is_held_status(status: &str) -> bool {
    matches!(status, "incomplete" | "unpaid" | "paused")
}

pub(crate) fn is_terminal_status(status: &str) -> bool {
    matches!(status, "canceled" | "incomplete_expired")
}

fn is_advancing_status(status: &str) -> bool {
    matches!(status, "active" | "past_due")
}

fn resolve_plan(bindings: &[PriceBinding], livemode: bool, price_id: &str) -> Option<String> {
    bindings
        .iter()
        .find(|binding| binding.livemode == livemode && binding.price_id == price_id)
        .map(|binding| binding.plan_id.clone())
}

struct QualifiedLine {
    plan: String,
    start: i64,
    end: i64,
}

fn qualify_line(
    bindings: &[PriceBinding],
    livemode: bool,
    line_price: Option<&str>,
    amount: i64,
    period: Option<&crate::stripe::InvoiceLinePeriod>,
) -> Option<QualifiedLine> {
    if amount <= 0 {
        return None;
    }
    let price_id = line_price?;
    let plan = resolve_plan(bindings, livemode, price_id)?;
    if plan == "free" {
        return None;
    }
    let period = period?;
    let end = period.end?;
    let start = period.start.unwrap_or(end);
    (start <= end).then_some(QualifiedLine { plan, start, end })
}

pub(crate) fn reconcile_exact_target(
    requested_id: &str,
    mut local: ReconcileInput,
    remote: &RemoteSubscription,
    now_unix: i64,
) -> Option<ReconcileOutcome> {
    if remote.subscription.id != requested_id {
        return None;
    }
    local.live = local
        .live
        .filter(|row| row.stripe_subscription_id == requested_id);
    reconcile_complete_snapshot(&local, remote, now_unix)
}

pub(crate) fn reconcile_complete_snapshot(
    local: &ReconcileInput,
    remote: &RemoteSubscription,
    now_unix: i64,
) -> Option<ReconcileOutcome> {
    let outcome = reconcile_subscription(local, remote, now_unix);
    (!outcome.explicit_stale || outcome.fail_closed.is_none()).then_some(outcome)
}

pub fn reconcile_subscription(
    local: &ReconcileInput,
    remote: &RemoteSubscription,
    now_unix: i64,
) -> ReconcileOutcome {
    let _ = now_unix;
    let sub = &remote.subscription;

    if sub.livemode != local.livemode {
        return fail_closed(local, sub, None, None, FailClosedReason::WrongLivemode);
    }
    let Some(remote_customer) = sub.customer.clone() else {
        return fail_closed(local, sub, None, None, FailClosedReason::CustomerMismatch);
    };
    if let Some(bound) = local.stripe_customer_id.as_deref() {
        if bound != remote_customer {
            return fail_closed(local, sub, None, None, FailClosedReason::CustomerMismatch);
        }
    }
    let bound_paid = |invoice: &Invoice| {
        invoice.livemode == local.livemode
            && invoice.status == "paid"
            && invoice.customer.as_deref() == Some(remote_customer.as_str())
            && invoice.subscription.as_deref() == Some(sub.id.as_str())
    };
    let valid_anchor = |invoice: &Invoice| bound_paid(invoice) && invoice.paid_at().is_some();
    let read_anchor = local
        .live
        .as_ref()
        .filter(|row| row.stripe_subscription_id == sub.id)
        .and_then(|row| row.paid_invoice_id.as_deref());
    if remote.invoices.iter().any(|invoice| {
        (read_anchor == Some(invoice.id.as_str()) && !valid_anchor(invoice))
            || (bound_paid(invoice) && invoice.lines.as_ref().is_none_or(|lines| lines.has_more))
    }) {
        return fail_closed(
            local,
            sub,
            Some(remote_customer),
            None,
            FailClosedReason::InvalidInvoiceEvidence,
        );
    }
    let anchor_invoice_in_snapshot = |anchor: &str| {
        remote
            .invoices
            .iter()
            .find(|invoice| invoice.id == anchor && valid_anchor(invoice))
    };
    let status = sub.status.as_str();
    let previous = local.live.as_ref();
    if is_terminal_status(status) || is_held_status(status) {
        if let Some(kept) = previous.filter(|_| {
            read_anchor.is_some_and(|anchor| anchor_invoice_in_snapshot(anchor).is_none())
        }) {
            return stale_snapshot(sub, remote_customer, kept, None, Vec::new());
        }
    }
    let (item_id, price_id) = match sub.single_item() {
        Some((item_id, Some(price_id))) if !item_id.trim().is_empty() => {
            (item_id.to_string(), price_id.to_string())
        }
        _ => {
            return fail_closed(
                local,
                sub,
                Some(remote_customer),
                None,
                FailClosedReason::AmbiguousItems,
            )
        }
    };
    let Some(item_plan) = resolve_plan(&local.bindings, local.livemode, &price_id) else {
        return fail_closed(
            local,
            sub,
            Some(remote_customer),
            Some((item_id, price_id)),
            FailClosedReason::UnknownPrice,
        );
    };

    if is_terminal_status(status) {
        let previous = local.live.as_ref();
        return ReconcileOutcome {
            row: ReconciledRow {
                stripe_subscription_id: sub.id.clone(),
                stripe_customer_id: remote_customer,
                stripe_item_id: item_id,
                stripe_price_id: price_id,
                plan_id: previous
                    .map(|row| row.plan_id.clone())
                    .unwrap_or("free".to_string()),
                status: status.to_string(),
                current_period_end_unix: sub.current_period_end,
                cancel_at_period_end: sub.cancel_at_period_end,
                paid_through_unix: previous.and_then(|row| row.paid_through_unix),
                paid_invoice_id: previous.and_then(|row| row.paid_invoice_id.clone()),
                grace_until_unix: None,
            },
            history: Vec::new(),
            fail_closed: None,
            explicit_stale: false,
            read_plan: previous.map(|row| row.plan_id.clone()),
            read_anchor: previous.and_then(|row| row.paid_invoice_id.clone()),
        };
    }
    if is_held_status(status) {
        let previous = local.live.as_ref();
        return ReconcileOutcome {
            row: ReconciledRow {
                stripe_subscription_id: sub.id.clone(),
                stripe_customer_id: remote_customer,
                stripe_item_id: item_id,
                stripe_price_id: price_id,
                plan_id: previous
                    .map(|row| row.plan_id.clone())
                    .unwrap_or("free".to_string()),
                status: status.to_string(),
                current_period_end_unix: sub.current_period_end,
                cancel_at_period_end: sub.cancel_at_period_end,
                paid_through_unix: previous.and_then(|row| row.paid_through_unix),
                paid_invoice_id: previous.and_then(|row| row.paid_invoice_id.clone()),
                grace_until_unix: previous.and_then(|row| row.grace_until_unix),
            },
            history: Vec::new(),
            fail_closed: None,
            explicit_stale: false,
            read_plan: previous.map(|row| row.plan_id.clone()),
            read_anchor: previous.and_then(|row| row.paid_invoice_id.clone()),
        };
    }
    if !is_advancing_status(status) {
        return fail_closed(
            local,
            sub,
            Some(remote_customer),
            Some((item_id, price_id)),
            FailClosedReason::UnknownStatus,
        );
    }

    let mut history = Vec::new();
    let mut new_end: Option<i64> = None;
    let mut anchor_invoice: Option<String> = None;
    let mut anchor_paid_at: Option<i64> = None;
    for invoice in &remote.invoices {
        if invoice.livemode != local.livemode {
            return fail_closed(
                local,
                sub,
                Some(remote_customer),
                Some((item_id, price_id)),
                FailClosedReason::WrongLivemode,
            );
        }
        if !bound_paid(invoice) || invoice.id.trim().is_empty() {
            continue;
        }
        let Some(paid_at) = invoice.paid_at() else {
            continue;
        };
        let Some(currency) = invoice.currency.clone() else {
            continue;
        };
        let Some(lines) = invoice.lines.as_ref() else {
            continue;
        };
        let exact_coverage = invoice.amount_paid > 0
            && currency.len() == 3
            && currency.bytes().all(|b| b.is_ascii_lowercase());
        let mut covered_periods = Vec::new();
        let mut spans = std::collections::BTreeMap::<String, (i64, i64)>::new();
        let mut span_end: Option<i64> = None;
        let mut span_plan: Option<String> = None;
        let mut item_end: Option<i64> = None;
        for line in &lines.data {
            let Some(qualified) = qualify_line(
                &local.bindings,
                local.livemode,
                line.price.as_deref(),
                line.amount,
                line.period.as_ref(),
            ) else {
                continue;
            };
            if exact_coverage
                && line.currency.as_deref() == Some(currency.as_str())
                && qualified.start < qualified.end
            {
                covered_periods.push((qualified.start, qualified.end));
            }
            let span = spans
                .entry(qualified.plan.clone())
                .or_insert((qualified.start, qualified.end));
            span.0 = span.0.min(qualified.start);
            span.1 = span.1.max(qualified.end);
            if span_end.is_none_or(|end| qualified.end > end) {
                span_end = Some(qualified.end);
                span_plan = Some(qualified.plan.clone());
            }
            if qualified.plan == item_plan {
                item_end = Some(item_end.map_or(qualified.end, |end: i64| end.max(qualified.end)));
            }
        }
        let Some(plan) = span_plan else {
            continue;
        };
        let (start, end) = spans[&plan];
        covered_periods.sort_unstable();
        history.push(PaidInvoiceRow {
            stripe_invoice_id: invoice.id.clone(),
            stripe_subscription_id: sub.id.clone(),
            plan_id: plan,
            period_start_unix: start,
            period_end_unix: end,
            amount_cents: invoice.amount_paid,
            currency,
            paid_at_unix: paid_at,
            covered_periods,
        });
        if let Some(end) = item_end {
            if new_end.is_none_or(|current| {
                end > current
                    || (end == current
                        && (paid_at, invoice.id.as_str())
                            > (anchor_paid_at.unwrap(), anchor_invoice.as_deref().unwrap()))
            }) {
                new_end = Some(end);
                anchor_invoice = Some(invoice.id.clone());
                anchor_paid_at = Some(paid_at);
            }
        }
    }

    let previous = local.live.as_ref();
    let previous_end = previous.and_then(|row| row.paid_through_unix);
    let stored_anchor = previous.and_then(|row| row.paid_invoice_id.clone());
    let stale = match stored_anchor {
        Some(ref anchor) => anchor_invoice_in_snapshot(anchor).is_none(),
        None => matches!((new_end, previous_end), (Some(end), Some(prev)) if end < prev),
    };
    if stale {
        let kept = previous.expect("stale requires stored coverage");
        return stale_snapshot(sub, remote_customer, kept, new_end, history);
    }
    let recovered = new_end.is_some_and(|end| previous_end.is_none_or(|prev| end > prev));
    let tied = !recovered && new_end.is_some() && new_end == previous_end;
    let stored_anchor_paid_at = stored_anchor
        .as_deref()
        .and_then(anchor_invoice_in_snapshot)
        .and_then(Invoice::paid_at);
    let relabels = tied
        && anchor_invoice.is_some()
        && match (&stored_anchor, anchor_paid_at, stored_anchor_paid_at) {
            (None, _, _) => true,
            (Some(_), Some(new_paid), Some(old_paid)) => new_paid >= old_paid,
            _ => false,
        };
    let (plan_id, paid_through_unix, paid_invoice_id) = if recovered || relabels {
        (item_plan, new_end, anchor_invoice)
    } else {
        (
            previous
                .map(|row| row.plan_id.clone())
                .unwrap_or("free".to_string()),
            previous_end,
            stored_anchor.clone(),
        )
    };
    let grace_until_unix = if status == "active" || recovered {
        None
    } else if let Some(paid_end) = paid_through_unix {
        previous
            .and_then(|row| row.grace_until_unix)
            .or_else(|| Some(paid_end.saturating_add(RENEWAL_GRACE_SECS)))
    } else {
        None
    };
    ReconcileOutcome {
        row: ReconciledRow {
            stripe_subscription_id: sub.id.clone(),
            stripe_customer_id: remote_customer,
            stripe_item_id: item_id,
            stripe_price_id: price_id,
            plan_id,
            status: status.to_string(),
            current_period_end_unix: sub.current_period_end,
            cancel_at_period_end: sub.cancel_at_period_end,
            paid_through_unix,
            paid_invoice_id,
            grace_until_unix,
        },
        history,
        fail_closed: None,
        explicit_stale: false,
        read_plan: previous.map(|row| row.plan_id.clone()),
        read_anchor: stored_anchor,
    }
}

fn stale_snapshot(
    sub: &Subscription,
    customer: String,
    kept: &LiveRow,
    evidence_end: Option<i64>,
    history: Vec<PaidInvoiceRow>,
) -> ReconcileOutcome {
    ReconcileOutcome {
        row: ReconciledRow {
            stripe_subscription_id: sub.id.clone(),
            stripe_customer_id: customer,
            stripe_item_id: kept.stripe_item_id.clone(),
            stripe_price_id: kept.stripe_price_id.clone(),
            plan_id: kept.plan_id.clone(),
            status: kept.status.clone(),
            current_period_end_unix: sub.current_period_end,
            cancel_at_period_end: sub.cancel_at_period_end,
            paid_through_unix: evidence_end.or(kept.paid_through_unix),
            paid_invoice_id: None,
            grace_until_unix: kept.grace_until_unix,
        },
        history,
        fail_closed: None,
        explicit_stale: kept.stripe_subscription_id == sub.id,
        read_plan: Some(kept.plan_id.clone()),
        read_anchor: kept.paid_invoice_id.clone(),
    }
}

fn fail_closed(
    local: &ReconcileInput,
    sub: &Subscription,
    customer: Option<String>,
    item: Option<(String, String)>,
    reason: FailClosedReason,
) -> ReconcileOutcome {
    let previous = local.live.as_ref();
    let terminal = is_terminal_status(&sub.status);
    let (item_id, price_id) = item.unwrap_or_default();
    ReconcileOutcome {
        row: ReconciledRow {
            stripe_subscription_id: sub.id.clone(),
            stripe_customer_id: customer
                .or_else(|| local.stripe_customer_id.clone())
                .or_else(|| previous.map(|row| row.stripe_customer_id.clone()))
                .unwrap_or_default(),
            stripe_item_id: if item_id.is_empty() {
                previous
                    .map(|row| row.stripe_item_id.clone())
                    .unwrap_or_default()
            } else {
                item_id
            },
            stripe_price_id: if price_id.is_empty() {
                previous
                    .map(|row| row.stripe_price_id.clone())
                    .unwrap_or_default()
            } else {
                price_id
            },
            plan_id: previous
                .map(|row| row.plan_id.clone())
                .unwrap_or("free".to_string()),
            status: sub.status.clone(),
            current_period_end_unix: sub.current_period_end,
            cancel_at_period_end: sub.cancel_at_period_end,
            paid_through_unix: previous.and_then(|row| row.paid_through_unix),
            paid_invoice_id: previous.and_then(|row| row.paid_invoice_id.clone()),
            grace_until_unix: previous.and_then(|row| row.grace_until_unix.filter(|_| !terminal)),
        },
        history: Vec::new(),
        fail_closed: Some(reason),
        explicit_stale: reason == FailClosedReason::InvalidInvoiceEvidence
            || (terminal
                && matches!(
                    reason,
                    FailClosedReason::WrongLivemode | FailClosedReason::CustomerMismatch
                )),
        read_plan: previous.map(|row| row.plan_id.clone()),
        read_anchor: previous.and_then(|row| row.paid_invoice_id.clone()),
    }
}

pub const SINGLE_FLIGHT_STATES: [&str; 3] = ["pending", "submitted", "needs_reconcile"];

/// Terminal mark for an operation deliberately replaced (price-mismatch or
/// dead-session repair): the flight releases, so the replacement inserts a
/// fresh operation with a fresh Stripe idempotency key. A Stripe key is
/// therefore never reused after its session died — repairs cannot replay
/// a dead session inside Stripe's retention window. Never a member of
/// [`SINGLE_FLIGHT_STATES`], so marking it frees the slot.
pub const SUPERSEDED_OP_STATE: &str = "superseded";

pub fn is_single_flight_state(state: &str) -> bool {
    SINGLE_FLIGHT_STATES.contains(&state)
}

pub fn checkout_price_matches(op: &StoredCheckoutOp, price_id: &str) -> bool {
    op.price_id.as_deref().is_none_or(|held| held == price_id)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredCheckoutOp {
    pub id: String,
    pub user_id: String,
    pub state: String,
    pub price_id: Option<String>,
    pub session_id: Option<String>,
    pub subscription_id: Option<String>,
    pub replayable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreateOpOutcome {
    Created(StoredCheckoutOp),
    Existing(StoredCheckoutOp),
}

impl CreateOpOutcome {
    pub fn op(&self) -> &StoredCheckoutOp {
        match self {
            CreateOpOutcome::Created(op) | CreateOpOutcome::Existing(op) => op,
        }
    }
}

pub fn checkout_operation_payload(price_id: &str, session_id: Option<&str>) -> String {
    match session_id {
        Some(session_id) => serde_json::json!({
            "kind": "checkout",
            "price_id": price_id,
            "session_id": session_id,
        })
        .to_string(),
        None => serde_json::json!({
            "kind": "checkout",
            "price_id": price_id,
        })
        .to_string(),
    }
}

pub fn parse_checkout_operation_payload(payload: &str) -> (Option<String>, Option<String>) {
    let value: serde_json::Value = match serde_json::from_str(payload) {
        Ok(value) => value,
        Err(_) => return (None, None),
    };
    let string_field = |name: &str| {
        value
            .get(name)
            .and_then(|field| field.as_str())
            .map(str::to_string)
    };
    (string_field("price_id"), string_field("session_id"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckoutStep {
    ReuseSession {
        operation_id: String,
        session_id: String,
    },
    CreateSession {
        operation_id: String,
    },
}

pub fn decide_checkout(open: Option<&StoredCheckoutOp>) -> CheckoutStep {
    match open {
        Some(op) => match op.session_id.clone() {
            Some(session_id) => CheckoutStep::ReuseSession {
                operation_id: op.id.clone(),
                session_id,
            },
            None => CheckoutStep::CreateSession {
                operation_id: op.id.clone(),
            },
        },
        None => CheckoutStep::CreateSession {
            operation_id: String::new(),
        },
    }
}

pub fn reconcile_account_select_statement() -> &'static str {
    "SELECT user_id, stripe_customer_id FROM billing_accounts WHERE user_id = $1"
}

pub fn reconcile_user_by_customer_select_statement() -> &'static str {
    "SELECT user_id FROM billing_accounts WHERE stripe_customer_id = $1"
}

pub fn price_bindings_select_statement() -> &'static str {
    "SELECT pp.stripe_price_id, pp.plan_id, pp.selectable AND pp.currency = 'usd' AND pp.billing_interval = 'month' AND pp.price_cents = p.price_cents AND p.price_cents > 0 AND p.enabled AND NOT p.hidden AS selectable, pp.livemode FROM plan_prices pp JOIN plans p ON p.id = pp.plan_id"
}

pub fn reconcile_live_select_statement() -> &'static str {
    "SELECT stripe_subscription_id, stripe_customer_id, stripe_subscription_item_id, stripe_price_id, plan_id, status, cancel_at_period_end, EXTRACT(EPOCH FROM current_period_end)::BIGINT AS current_period_end_unix, EXTRACT(EPOCH FROM paid_through_at)::BIGINT AS paid_through_unix, paid_invoice_id, EXTRACT(EPOCH FROM grace_until)::BIGINT AS grace_until_unix FROM subscriptions WHERE user_id = $1 AND status IN ('incomplete', 'active', 'past_due', 'unpaid', 'paused')"
}

pub fn reconcile_target_select_statement() -> &'static str {
    "SELECT stripe_subscription_id, stripe_customer_id, stripe_subscription_item_id, stripe_price_id, plan_id, status, cancel_at_period_end, EXTRACT(EPOCH FROM current_period_end)::BIGINT AS current_period_end_unix, EXTRACT(EPOCH FROM paid_through_at)::BIGINT AS paid_through_unix, paid_invoice_id, EXTRACT(EPOCH FROM grace_until)::BIGINT AS grace_until_unix FROM subscriptions WHERE user_id = $1 AND stripe_subscription_id = $2"
}

pub fn claim_webhook_event_statement() -> &'static str {
    "INSERT INTO billing_webhook_events (stripe_event_id) VALUES ($1) ON CONFLICT DO NOTHING RETURNING stripe_event_id"
}

pub fn release_webhook_event_statement() -> &'static str {
    "DELETE FROM billing_webhook_events WHERE stripe_event_id = $1"
}

/// Parameters: user_id. The unresolved single-flight operation, if any
/// (at most one: `uq_billing_operations_single_flight`). The payload
/// projects `::text`: the column is JSONB and the store reads it as
/// `String`, which rejects the JSONB binary form.
pub fn open_checkout_operation_select_statement() -> &'static str {
    "SELECT id::text, user_id, kind, state, stripe_subscription_id, request_payload::text AS request_payload, clock_timestamp() < created_at + interval '23 hours' AS replayable FROM billing_operations WHERE user_id = $1 AND state IN ('pending', 'submitted', 'needs_reconcile') LIMIT 1"
}

pub fn checkout_operation_by_id_select_statement() -> &'static str {
    "SELECT id::text, user_id, kind, state, stripe_subscription_id, request_payload::text AS request_payload, clock_timestamp() < created_at + interval '23 hours' AS replayable FROM billing_operations WHERE id = $1::uuid"
}

pub fn create_checkout_operation_statement() -> &'static str {
    "INSERT INTO billing_operations (id, user_id, kind, state, request_key, request_payload) SELECT $1::uuid, $2, 'checkout', 'pending', $3, $4::jsonb WHERE EXISTS (SELECT 1 FROM users WHERE id = $2 AND deleting_at IS NULL FOR SHARE) AND NOT EXISTS (SELECT 1 FROM subscriptions WHERE user_id = $2 AND status IN ('incomplete', 'active', 'past_due', 'unpaid', 'paused')) ON CONFLICT (user_id) WHERE state IN ('pending', 'submitted', 'needs_reconcile') DO NOTHING RETURNING id::text"
}

pub fn bind_account_customer_statement() -> &'static str {
    "INSERT INTO billing_accounts (user_id, stripe_customer_id) VALUES ($1, $2) ON CONFLICT (user_id) DO UPDATE SET stripe_customer_id = EXCLUDED.stripe_customer_id WHERE billing_accounts.stripe_customer_id IS NULL"
}

pub fn update_checkout_operation_statement() -> &'static str {
    "UPDATE billing_operations SET state = $2, request_payload = $3::jsonb, stripe_subscription_id = $4, updated_at = now() WHERE id = $1::uuid AND state IN ('pending', 'submitted', 'needs_reconcile') AND EXISTS (SELECT 1 FROM public.users WHERE id = billing_operations.user_id AND deleting_at IS NULL FOR SHARE) RETURNING id::text"
}

/// Parameters: user_id. The per-user lock the reconcile write holds for
/// its transaction: coverage advances monotonically per user while the
/// history inserts converge on the invoice id. A separate statement (not
/// a prefix of the upsert) because parameterized execution takes exactly
/// one command — the store runs the lock first, then the writes.
pub fn reconcile_lock_statement() -> &'static str {
    "SELECT pg_advisory_xact_lock(hashtext($1))"
}

pub fn store_reconciled_subscription_statement() -> &'static str {
    "INSERT INTO subscriptions (user_id, stripe_subscription_id, stripe_customer_id, stripe_subscription_item_id, stripe_price_id, plan_id, status, current_period_end, cancel_at_period_end, paid_through_at, paid_invoice_id, grace_until) SELECT $1, $2, $3, $4, $5, $6, $7, to_timestamp($8::bigint), $9, to_timestamp($10::bigint), $11, to_timestamp($12::bigint) WHERE NOT $15::boolean ON CONFLICT (stripe_subscription_id) DO UPDATE SET stripe_customer_id = EXCLUDED.stripe_customer_id, stripe_subscription_item_id = EXCLUDED.stripe_subscription_item_id, stripe_price_id = EXCLUDED.stripe_price_id, plan_id = CASE WHEN EXCLUDED.paid_through_at IS NOT NULL AND (subscriptions.paid_through_at IS NULL OR EXCLUDED.paid_through_at > subscriptions.paid_through_at OR (EXCLUDED.paid_through_at = subscriptions.paid_through_at AND EXCLUDED.paid_invoice_id IS NOT NULL AND subscriptions.plan_id = $14 AND subscriptions.paid_invoice_id IS NOT DISTINCT FROM $13)) THEN EXCLUDED.plan_id ELSE subscriptions.plan_id END, status = CASE WHEN subscriptions.status IN ('canceled', 'incomplete_expired') AND EXCLUDED.status NOT IN ('canceled', 'incomplete_expired') THEN subscriptions.status WHEN EXCLUDED.paid_through_at IS NOT NULL AND subscriptions.paid_through_at IS NOT NULL AND (EXCLUDED.paid_through_at < subscriptions.paid_through_at OR (EXCLUDED.paid_through_at = subscriptions.paid_through_at AND EXCLUDED.paid_invoice_id IS NULL AND subscriptions.paid_invoice_id IS NOT NULL)) THEN subscriptions.status ELSE EXCLUDED.status END, current_period_end = EXCLUDED.current_period_end, cancel_at_period_end = EXCLUDED.cancel_at_period_end, paid_through_at = CASE WHEN EXCLUDED.paid_through_at IS NULL THEN subscriptions.paid_through_at WHEN subscriptions.paid_through_at IS NULL THEN EXCLUDED.paid_through_at WHEN EXCLUDED.paid_through_at > subscriptions.paid_through_at THEN EXCLUDED.paid_through_at ELSE subscriptions.paid_through_at END, paid_invoice_id = CASE WHEN EXCLUDED.paid_through_at IS NOT NULL AND (subscriptions.paid_through_at IS NULL OR EXCLUDED.paid_through_at > subscriptions.paid_through_at OR (EXCLUDED.paid_through_at = subscriptions.paid_through_at AND EXCLUDED.paid_invoice_id IS NOT NULL AND subscriptions.plan_id = $14 AND subscriptions.paid_invoice_id IS NOT DISTINCT FROM $13)) THEN COALESCE(EXCLUDED.paid_invoice_id, subscriptions.paid_invoice_id) ELSE subscriptions.paid_invoice_id END, grace_until = CASE WHEN EXCLUDED.paid_through_at IS NOT NULL AND subscriptions.paid_through_at IS NOT NULL AND (EXCLUDED.paid_through_at < subscriptions.paid_through_at OR (EXCLUDED.paid_through_at = subscriptions.paid_through_at AND EXCLUDED.paid_invoice_id IS NULL AND subscriptions.paid_invoice_id IS NOT NULL)) THEN subscriptions.grace_until ELSE EXCLUDED.grace_until END WHERE (EXCLUDED.paid_through_at IS NOT NULL AND subscriptions.paid_through_at IS NOT NULL AND (EXCLUDED.paid_through_at < subscriptions.paid_through_at OR (EXCLUDED.paid_through_at = subscriptions.paid_through_at AND EXCLUDED.paid_invoice_id IS NULL AND subscriptions.paid_invoice_id IS NOT NULL))) IS NOT TRUE"
}

macro_rules! paid_invoice_coverage {
    () => {
        "(SELECT range_agg(tstzrange(to_timestamp(lo), to_timestamp(hi), '[)'))
                      FROM unnest($10::bigint[], $11::bigint[]) AS bounds(lo, hi))"
    };
}
pub(crate) use paid_invoice_coverage;

macro_rules! insert_paid_invoice_history {
    ($relation:literal, $conflict:literal) => {
        concat!(
            "INSERT INTO ",
            $relation,
            " AS history (user_id, stripe_invoice_id,
             stripe_subscription_id, plan_id, period_start, period_end, amount_cents,
             currency, paid_at, covered_periods)
             VALUES ($1, $2, $3, $4, to_timestamp($5::bigint), to_timestamp($6::bigint),
                     $7, $8, to_timestamp($9::bigint),
                     ",
            $crate::billing_reconcile::paid_invoice_coverage!(),
            ")\n             ",
            $conflict
        )
    };
}
pub(crate) use insert_paid_invoice_history;

pub fn insert_paid_invoice_history_statement() -> &'static str {
    insert_paid_invoice_history!(
        "paid_invoice_history",
        "ON CONFLICT (stripe_invoice_id) DO UPDATE SET covered_periods = EXCLUDED.covered_periods
             WHERE history.covered_periods IS NULL AND EXCLUDED.covered_periods IS NOT NULL
               AND history.user_id = EXCLUDED.user_id
               AND history.stripe_subscription_id = EXCLUDED.stripe_subscription_id
               AND history.amount_cents > 0 AND history.currency = EXCLUDED.currency"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::billing::RENEWAL_SETTLEMENT_ALLOWANCE_SECS;
    use crate::stripe::{
        InvoiceLine, InvoiceLines, InvoiceStatusTransitions, SubscriptionItem, SubscriptionItems,
    };

    const NOW: i64 = 1_786_032_000;
    const PRICE_PLUS: &str = "price_plus_test";
    const PRICE_PRO: &str = "price_pro_test";
    const PRICE_FREE: &str = "price_free_test";

    fn bindings() -> Vec<PriceBinding> {
        vec![
            PriceBinding {
                price_id: PRICE_PLUS.to_string(),
                plan_id: "plus".to_string(),
                selectable: true,
                livemode: false,
            },
            PriceBinding {
                price_id: PRICE_PRO.to_string(),
                plan_id: "pro-5x".to_string(),
                selectable: true,
                livemode: false,
            },
            PriceBinding {
                price_id: PRICE_FREE.to_string(),
                plan_id: "free".to_string(),
                selectable: true,
                livemode: false,
            },
        ]
    }

    fn local(plan: &str, paid_through: Option<i64>, grace: Option<i64>) -> ReconcileInput {
        ReconcileInput {
            livemode: false,
            stripe_customer_id: Some("cus_123".to_string()),
            live: Some(LiveRow {
                stripe_subscription_id: "sub_123".to_string(),
                stripe_customer_id: "cus_123".to_string(),
                stripe_item_id: "si_123".to_string(),
                stripe_price_id: PRICE_PLUS.to_string(),
                plan_id: plan.to_string(),
                status: "active".to_string(),
                paid_through_unix: paid_through,
                paid_invoice_id: None,
                grace_until_unix: grace,
            }),
            bindings: bindings(),
        }
    }

    fn anchored(plan: &str, paid_through: i64, anchor: &str) -> ReconcileInput {
        let mut input = local(plan, Some(paid_through), None);
        input.live.as_mut().expect("live").paid_invoice_id = Some(anchor.to_string());
        input
    }

    fn fresh() -> ReconcileInput {
        ReconcileInput {
            livemode: false,
            stripe_customer_id: Some("cus_123".to_string()),
            live: None,
            bindings: bindings(),
        }
    }

    fn subscription(status: &str, price: &str) -> Subscription {
        Subscription {
            id: "sub_123".to_string(),
            customer: Some("cus_123".to_string()),
            status: status.to_string(),
            cancel_at_period_end: false,
            current_period_end: Some(1_786_291_200),
            items: Some(SubscriptionItems {
                data: vec![SubscriptionItem {
                    id: "si_123".to_string(),
                    price: Some(price.to_string()),
                }],
            }),
            livemode: false,
        }
    }

    fn paid_invoice(id: &str, price: &str, start: i64, end: i64, paid_at: i64) -> Invoice {
        Invoice {
            id: id.to_string(),
            customer: Some("cus_123".to_string()),
            subscription: Some("sub_123".to_string()),
            status: "paid".to_string(),
            amount_paid: 800,
            currency: Some("usd".to_string()),
            status_transitions: Some(InvoiceStatusTransitions {
                paid_at: Some(paid_at),
            }),
            lines: Some(InvoiceLines {
                data: vec![InvoiceLine {
                    id: format!("{id}-li"),
                    amount: 800,
                    currency: Some("usd".to_string()),
                    price: Some(price.to_string()),
                    period: Some(crate::stripe::InvoiceLinePeriod {
                        start: Some(start),
                        end: Some(end),
                    }),
                }],
                has_more: false,
            }),
            livemode: false,
        }
    }

    #[test]
    fn first_paid_invoice_advances_plan_and_coverage_with_history() {
        let remote = RemoteSubscription {
            subscription: subscription("active", PRICE_PLUS),
            invoices: vec![paid_invoice(
                "in_1",
                PRICE_PLUS,
                NOW - 30 * 86_400,
                NOW + 30 * 86_400,
                NOW,
            )],
        };
        let outcome = reconcile_subscription(&fresh(), &remote, NOW);
        assert_eq!(outcome.fail_closed, None);
        assert!(!outcome.disable_new_purchases());
        assert_eq!(outcome.row.plan_id, "plus");
        assert_eq!(outcome.row.paid_through_unix, Some(NOW + 30 * 86_400));
        assert_eq!(outcome.row.status, "active");
        assert_eq!(outcome.row.paid_invoice_id.as_deref(), Some("in_1"));
        assert_eq!(outcome.row.grace_until_unix, None, "active clears grace");
        assert_eq!(outcome.history.len(), 1);
        let row = &outcome.history[0];
        assert_eq!(row.stripe_invoice_id, "in_1");
        assert_eq!(row.plan_id, "plus");
        assert_eq!(row.period_end_unix, NOW + 30 * 86_400);
        assert_eq!((row.amount_cents, row.currency.as_str()), (800, "usd"));
        assert_eq!(row.paid_at_unix, NOW);
    }

    #[test]
    fn equal_end_selects_latest_payment_then_invoice_id_in_either_order() {
        for (first_paid, second_paid, expected) in [(NOW, NOW + 1, "in_a"), (NOW, NOW, "in_z")] {
            for reverse in [false, true] {
                let mut invoices = vec![
                    paid_invoice("in_z", PRICE_PLUS, NOW - 100, NOW + 100, first_paid),
                    paid_invoice("in_a", PRICE_PLUS, NOW - 100, NOW + 100, second_paid),
                ];
                if reverse {
                    invoices.reverse();
                }
                let remote = RemoteSubscription {
                    subscription: subscription("active", PRICE_PLUS),
                    invoices,
                };
                let outcome = reconcile_subscription(&fresh(), &remote, NOW);
                assert_eq!(outcome.row.paid_invoice_id.as_deref(), Some(expected));
                assert_eq!(outcome.row.paid_through_unix, Some(NOW + 100));
                assert_eq!(outcome.history.len(), 2);
            }
        }
    }

    #[test]
    fn duplicate_and_older_invoices_never_regress() {
        let confirmed = local("pro-5x", Some(NOW + 60 * 86_400), None);
        let remote = RemoteSubscription {
            subscription: subscription("active", PRICE_PRO),
            invoices: vec![
                paid_invoice(
                    "in_9",
                    PRICE_PRO,
                    NOW - 30 * 86_400,
                    NOW + 60 * 86_400,
                    NOW - 100,
                ),
                paid_invoice(
                    "in_1",
                    PRICE_PLUS,
                    NOW - 90 * 86_400,
                    NOW - 30 * 86_400,
                    NOW - 200,
                ),
            ],
        };
        let mut remote = remote;
        remote.subscription.items = Some(SubscriptionItems {
            data: vec![SubscriptionItem {
                id: "si_123".to_string(),
                price: Some(PRICE_PRO.to_string()),
            }],
        });
        let outcome = reconcile_subscription(&confirmed, &remote, NOW);
        assert_eq!(outcome.fail_closed, None);
        assert_eq!(outcome.row.plan_id, "pro-5x");
        assert_eq!(outcome.row.paid_through_unix, Some(NOW + 60 * 86_400));
        assert_eq!(outcome.history.len(), 2);
        let older = outcome
            .history
            .iter()
            .find(|row| row.stripe_invoice_id == "in_1")
            .expect("earlier-plan invoice rows");
        assert_eq!(older.plan_id, "plus");
        assert_eq!(older.period_end_unix, NOW - 30 * 86_400);
        let current = outcome
            .history
            .iter()
            .find(|row| row.stripe_invoice_id == "in_9")
            .expect("item-plan invoice rows");
        assert_eq!(current.plan_id, "pro-5x");
    }

    #[test]
    fn stale_snapshot_cannot_regress_status_or_grace() {
        let fresh_end = NOW + 60 * 86_400;
        let stale_end = NOW + 30 * 86_400;
        let stored = local("plus", Some(fresh_end), None);
        let stale = RemoteSubscription {
            subscription: subscription("past_due", PRICE_PLUS),
            invoices: vec![paid_invoice(
                "in_old",
                PRICE_PLUS,
                NOW - 30 * 86_400,
                stale_end,
                NOW - 10,
            )],
        };
        let outcome = reconcile_subscription(&stored, &stale, NOW);
        assert_eq!(outcome.fail_closed, None, "stale is clean, not fail-closed");
        assert_eq!(outcome.row.plan_id, "plus", "stored plan retained");
        assert_eq!(
            outcome.row.paid_through_unix,
            Some(stale_end),
            "stale carries its evidence end so the write guard's staleness predicate fires"
        );
        assert_eq!(outcome.row.status, "active", "stored status retained");
        assert_eq!(outcome.row.grace_until_unix, None, "no grace resurrected");
        assert_eq!(outcome.row.stripe_price_id, PRICE_PLUS);
        assert_eq!(outcome.history.len(), 1);
        assert_eq!(outcome.history[0].stripe_invoice_id, "in_old");

        let grace = fresh_end + RENEWAL_GRACE_SECS;
        let stored = local("plus", Some(fresh_end), Some(grace));
        let mut stored = stored;
        stored.live.as_mut().expect("live").status = "past_due".to_string();
        let stale = RemoteSubscription {
            subscription: subscription("active", PRICE_PLUS),
            invoices: vec![paid_invoice(
                "in_older",
                PRICE_PLUS,
                NOW - 60 * 86_400,
                stale_end,
                NOW - 20,
            )],
        };
        let outcome = reconcile_subscription(&stored, &stale, NOW);
        assert_eq!(outcome.row.status, "past_due");
        assert_eq!(outcome.row.grace_until_unix, Some(grace));
        assert_eq!(
            outcome.row.paid_through_unix,
            Some(stale_end),
            "stale carries its evidence end; the write keeps stored coverage"
        );

        let stored = local("plus", Some(fresh_end), None);
        let failed = RemoteSubscription {
            subscription: subscription("past_due", PRICE_PLUS),
            invoices: vec![],
        };
        let outcome = reconcile_subscription(&stored, &failed, NOW);
        assert_eq!(outcome.row.status, "past_due", "verbatim on empty money");
        assert_eq!(
            outcome.row.grace_until_unix,
            Some(fresh_end + RENEWAL_GRACE_SECS),
            "empty-money failure still sets the first grace"
        );
        assert_eq!(outcome.row.plan_id, "plus");
        assert_eq!(outcome.row.paid_through_unix, Some(fresh_end));
    }

    #[test]
    fn switchback_failed_renewal_is_fresh_and_sets_grace() {
        let e1 = NOW + 30 * 86_400;
        let e2 = NOW + 60 * 86_400;
        let stored = anchored("pro-5x", e2, "in_pro");
        let snapshot = RemoteSubscription {
            subscription: subscription("past_due", PRICE_PLUS),
            invoices: vec![
                paid_invoice("in_pro", PRICE_PRO, NOW - 30 * 86_400, e2, NOW - 10),
                paid_invoice("in_plus", PRICE_PLUS, NOW - 60 * 86_400, e1, NOW - 100),
            ],
        };
        let outcome = reconcile_subscription(&stored, &snapshot, NOW);
        assert_eq!(outcome.fail_closed, None);
        assert_eq!(
            outcome.row.plan_id, "pro-5x",
            "no new plan money: plan stays"
        );
        assert_eq!(outcome.row.paid_through_unix, Some(e2));
        assert_eq!(outcome.row.status, "past_due", "fresh failure applies");
        assert_eq!(
            outcome.row.grace_until_unix,
            Some(e2 + RENEWAL_GRACE_SECS),
            "grace anchors on the stored paid end"
        );
        assert_eq!(
            outcome.row.paid_invoice_id.as_deref(),
            Some("in_pro"),
            "fresh keep re-pins the stored anchor"
        );
    }

    #[test]
    fn snapshot_missing_the_stored_anchor_is_stale() {
        let e1 = NOW + 30 * 86_400;
        let e2 = NOW + 60 * 86_400;
        let stored = anchored("pro-5x", e2, "in_pro");
        let stale = RemoteSubscription {
            subscription: subscription("past_due", PRICE_PLUS),
            invoices: vec![paid_invoice(
                "in_plus",
                PRICE_PLUS,
                NOW - 60 * 86_400,
                e1,
                NOW - 100,
            )],
        };
        let outcome = reconcile_subscription(&stored, &stale, NOW);
        assert_eq!(outcome.fail_closed, None, "stale is clean, not fail-closed");
        assert_eq!(outcome.row.plan_id, "pro-5x", "stored plan retained");
        assert_eq!(outcome.row.status, "active", "stored status retained");
        assert_eq!(outcome.row.grace_until_unix, None, "no grace resurrected");
        assert_eq!(
            outcome.row.paid_through_unix,
            Some(e1),
            "stale carries its evidence end; the write keeps stored coverage"
        );
        assert_eq!(
            outcome.row.paid_invoice_id, None,
            "only the stale branch emits the anchor-less shape"
        );
        assert_eq!(
            outcome.read_plan.as_deref(),
            Some("pro-5x"),
            "the write compares the stored plan against what the pass read"
        );
        assert_eq!(
            outcome.read_anchor.as_deref(),
            Some("in_pro"),
            "the write needs the read plan/anchor to tell a moved row from a quiet one"
        );
    }

    #[test]
    fn equal_end_relabel_requires_fresher_paid_evidence() {
        let end = NOW + 30 * 86_400;
        let stored = anchored("plus", end, "in_plus");
        let switched = RemoteSubscription {
            subscription: subscription("active", PRICE_PRO),
            invoices: vec![
                paid_invoice("in_plus", PRICE_PLUS, NOW - 30 * 86_400, end, NOW - 200),
                paid_invoice("in_pro", PRICE_PRO, NOW - 30 * 86_400, end, NOW - 100),
            ],
        };
        let outcome = reconcile_subscription(&stored, &switched, NOW);
        assert_eq!(outcome.fail_closed, None);
        assert_eq!(outcome.row.plan_id, "pro-5x", "equal end relabels");
        assert_eq!(outcome.row.paid_through_unix, Some(end), "no advance");
        assert_eq!(outcome.row.paid_invoice_id.as_deref(), Some("in_pro"));

        let stored = anchored("pro-5x", end, "in_pro");
        let late = RemoteSubscription {
            subscription: subscription("active", PRICE_PLUS),
            invoices: vec![
                paid_invoice("in_pro", PRICE_PRO, NOW - 30 * 86_400, end, NOW - 100),
                paid_invoice("in_plus", PRICE_PLUS, NOW - 30 * 86_400, end, NOW - 200),
            ],
        };
        let outcome = reconcile_subscription(&stored, &late, NOW);
        assert_eq!(
            outcome.row.plan_id, "pro-5x",
            "older equal-end evidence never reverses a paid switch"
        );
        assert_eq!(outcome.row.paid_through_unix, Some(end));
        assert_eq!(
            outcome.row.paid_invoice_id.as_deref(),
            Some("in_pro"),
            "kept coverage re-pins the stored anchor"
        );
        assert_eq!(outcome.row.status, "active");
    }

    #[test]
    fn interleaved_plan_history_is_permutation_invariant_and_preserves_ties() {
        let permutations = [
            [0, 1, 2],
            [0, 2, 1],
            [1, 0, 2],
            [1, 2, 0],
            [2, 0, 1],
            [2, 1, 0],
        ];
        for plus_end in [15, 30] {
            let line = |id, price, start, end| {
                paid_invoice(id, price, NOW + start, NOW + end, NOW)
                    .lines
                    .expect("lines")
                    .data
                    .remove(0)
            };
            let lines = [
                line("pro_early", PRICE_PRO, 1, 10),
                line("plus", PRICE_PLUS, 0, plus_end),
                line("pro_late", PRICE_PRO, 10, 30),
            ];
            for order in permutations {
                let mut invoice = paid_invoice("in_interleaved", PRICE_PRO, NOW, NOW + 30, NOW);
                invoice.lines.as_mut().expect("lines").data =
                    order.map(|i| lines[i].clone()).to_vec();
                let remote = RemoteSubscription {
                    subscription: subscription("active", PRICE_PRO),
                    invoices: vec![invoice],
                };
                let outcome = reconcile_subscription(&fresh(), &remote, NOW);
                assert_eq!(outcome.fail_closed, None);
                assert_eq!(outcome.history.len(), 1);
                let plus_wins = plus_end == 30
                    && order.iter().position(|&i| i == 1) < order.iter().position(|&i| i == 2);
                let row = &outcome.history[0];
                assert_eq!(row.plan_id, if plus_wins { "plus" } else { "pro-5x" });
                assert_eq!(row.period_start_unix, NOW + if plus_wins { 0 } else { 1 });
                assert_eq!(row.period_end_unix, NOW + 30);
                assert_eq!(row.stripe_invoice_id, "in_interleaved");
                assert_eq!((row.amount_cents, row.currency.as_str()), (800, "usd"));
                assert_eq!(row.paid_at_unix, NOW);
                assert_eq!(outcome.row.plan_id, "pro-5x", "coverage uses the item plan");
                assert_eq!(outcome.row.paid_through_unix, Some(NOW + 30));
                assert_eq!(reconcile_subscription(&fresh(), &remote, NOW), outcome);
            }
        }
    }

    #[test]
    fn exact_coverage_requires_positive_bound_and_complete_evidence() {
        for case in [
            "total",
            "credit",
            "currency",
            "line currency",
            "empty id",
            "partial",
            "missing start",
            "reverse",
            "customer",
            "subscription",
        ] {
            let mut invoice = paid_invoice("in_bounds", PRICE_PLUS, NOW - 10, NOW, NOW);
            let lines = invoice.lines.as_mut().unwrap();
            let line = &mut lines.data[0];
            match case {
                "total" => invoice.amount_paid = 0,
                "credit" => line.amount = -100,
                "currency" => invoice.currency = Some("".into()),
                "line currency" => line.currency = Some("eur".into()),
                "empty id" => invoice.id.clear(),
                "partial" => lines.has_more = true,
                "missing start" => line.period.as_mut().unwrap().start = None,
                "reverse" => line.period.as_mut().unwrap().start = Some(NOW + 1),
                "customer" => invoice.customer = Some("cus_elsewhere".into()),
                "subscription" => invoice.subscription = Some("sub_elsewhere".into()),
                _ => unreachable!(),
            }
            let remote = RemoteSubscription {
                subscription: subscription("active", PRICE_PLUS),
                invoices: vec![invoice],
            };
            let outcome = reconcile_subscription(&fresh(), &remote, NOW);
            assert!(
                outcome
                    .history
                    .iter()
                    .all(|row| row.covered_periods.is_empty()),
                "{case}"
            );
            if matches!(case, "customer" | "subscription") {
                assert!(outcome.history.is_empty(), "{case}");
            }
        }
    }

    #[test]
    fn unrelated_one_off_and_credit_lines_confer_nothing() {
        let mut invoice = paid_invoice(
            "in_2",
            PRICE_PLUS,
            NOW - 30 * 86_400,
            NOW + 30 * 86_400,
            NOW,
        );
        let lines = invoice.lines.as_mut().expect("lines");
        lines.data.push(InvoiceLine {
            id: "in_2-extra".to_string(),
            amount: 100,
            currency: Some("usd".to_string()),
            price: Some("price_oneoff".to_string()),
            period: Some(crate::stripe::InvoiceLinePeriod {
                start: Some(NOW),
                end: Some(NOW + 86_400),
            }),
        });
        lines.data.push(InvoiceLine {
            id: "in_2-credit".to_string(),
            amount: -800,
            currency: Some("usd".to_string()),
            price: Some(PRICE_PLUS.to_string()),
            period: Some(crate::stripe::InvoiceLinePeriod {
                start: Some(NOW),
                end: Some(NOW + 86_400),
            }),
        });
        lines.data.push(InvoiceLine {
            id: "in_2-free".to_string(),
            amount: 0,
            currency: Some("usd".to_string()),
            price: Some(PRICE_FREE.to_string()),
            period: Some(crate::stripe::InvoiceLinePeriod {
                start: Some(NOW),
                end: Some(NOW + 86_400),
            }),
        });
        let remote = RemoteSubscription {
            subscription: subscription("active", PRICE_PLUS),
            invoices: vec![invoice],
        };
        let outcome = reconcile_subscription(&fresh(), &remote, NOW);
        assert_eq!(
            outcome.fail_closed, None,
            "skipped lines never fail the pass"
        );
        assert_eq!(outcome.row.paid_through_unix, Some(NOW + 30 * 86_400));
        assert_eq!(outcome.history.len(), 1);
    }

    #[test]
    fn paid_but_unanchored_invoice_is_skipped() {
        let mut invoice = paid_invoice(
            "in_3",
            PRICE_PLUS,
            NOW - 30 * 86_400,
            NOW + 30 * 86_400,
            NOW,
        );
        invoice.status_transitions = Some(InvoiceStatusTransitions { paid_at: None });
        let remote = RemoteSubscription {
            subscription: subscription("active", PRICE_PLUS),
            invoices: vec![invoice],
        };
        let outcome = reconcile_subscription(&fresh(), &remote, NOW);
        assert_eq!(outcome.fail_closed, None);
        assert_eq!(
            outcome.row.paid_through_unix, None,
            "no anchor, no coverage"
        );
        assert!(outcome.history.is_empty(), "no anchor, no history row");
    }

    #[test]
    fn unknown_price_records_state_without_advance_and_disables() {
        let remote = RemoteSubscription {
            subscription: subscription("active", "price_never_seeded"),
            invoices: vec![],
        };
        let outcome = reconcile_subscription(&fresh(), &remote, NOW);
        assert_eq!(outcome.fail_closed, Some(FailClosedReason::UnknownPrice));
        assert!(outcome.disable_new_purchases());
        assert_eq!(
            outcome.row.status, "active",
            "observed state recorded verbatim"
        );
        assert_eq!(outcome.row.paid_through_unix, None, "no advance");
        assert_eq!(outcome.row.plan_id, "free");
        assert!(outcome.history.is_empty());
    }

    #[test]
    fn trialing_and_unknown_statuses_fail_closed() {
        for status in ["trialing", "suspended", "weird-future-state"] {
            let remote = RemoteSubscription {
                subscription: subscription(status, PRICE_PLUS),
                invoices: vec![],
            };
            let outcome =
                reconcile_subscription(&local("plus", Some(NOW + 100), None), &remote, NOW);
            assert_eq!(
                outcome.fail_closed,
                Some(FailClosedReason::UnknownStatus),
                "status {status}"
            );
            assert!(outcome.disable_new_purchases(), "status {status}");
            assert_eq!(outcome.row.status, status, "verbatim");
            assert_eq!(
                outcome.row.paid_through_unix,
                Some(NOW + 100),
                "retained, status {status}"
            );
        }
    }

    #[test]
    fn live_remote_objects_and_customer_mismatch_fail_closed() {
        let mut remote = RemoteSubscription {
            subscription: subscription("active", PRICE_PLUS),
            invoices: vec![paid_invoice("in_1", PRICE_PLUS, NOW - 1, NOW + 1, NOW)],
        };
        remote.subscription.livemode = true;
        let outcome = reconcile_subscription(&fresh(), &remote, NOW);
        assert_eq!(outcome.fail_closed, Some(FailClosedReason::WrongLivemode));

        let mut remote = RemoteSubscription {
            subscription: subscription("active", PRICE_PLUS),
            invoices: vec![],
        };
        remote.subscription.livemode = false;
        remote.subscription.customer = Some("cus_other".to_string());
        let outcome = reconcile_subscription(&fresh(), &remote, NOW);
        assert_eq!(
            outcome.fail_closed,
            Some(FailClosedReason::CustomerMismatch)
        );

        let mut remote = RemoteSubscription {
            subscription: subscription("active", PRICE_PLUS),
            invoices: vec![],
        };
        remote.subscription.items = Some(SubscriptionItems {
            data: vec![
                SubscriptionItem {
                    id: "si_1".to_string(),
                    price: Some(PRICE_PLUS.to_string()),
                },
                SubscriptionItem {
                    id: "si_2".to_string(),
                    price: Some(PRICE_PRO.to_string()),
                },
            ],
        });
        let outcome = reconcile_subscription(&fresh(), &remote, NOW);
        assert_eq!(outcome.fail_closed, Some(FailClosedReason::AmbiguousItems));
    }

    fn live_bindings() -> Vec<PriceBinding> {
        bindings()
            .into_iter()
            .map(|binding| PriceBinding {
                livemode: true,
                ..binding
            })
            .collect()
    }

    fn live_remote() -> RemoteSubscription {
        let mut remote = RemoteSubscription {
            subscription: subscription("active", PRICE_PLUS),
            invoices: vec![paid_invoice("in_1", PRICE_PLUS, NOW - 1, NOW + 1, NOW)],
        };
        remote.subscription.livemode = true;
        remote.invoices[0].livemode = true;
        remote
    }

    #[test]
    fn live_input_admits_only_live_objects_and_live_bindings() {
        let mut live = fresh();
        live.livemode = true;
        live.bindings = live_bindings();

        let outcome = reconcile_subscription(&live, &live_remote(), NOW);
        assert_eq!(outcome.fail_closed, None);
        assert_eq!(outcome.row.plan_id, "plus");
        assert_eq!(outcome.row.paid_through_unix, Some(NOW + 1));
        assert_eq!(outcome.history.len(), 1);

        let mut remote = live_remote();
        remote.subscription.livemode = false;
        let outcome = reconcile_subscription(&live, &remote, NOW);
        assert_eq!(outcome.fail_closed, Some(FailClosedReason::WrongLivemode));
        let mut remote = live_remote();
        remote.invoices[0].livemode = false;
        let outcome = reconcile_subscription(&live, &remote, NOW);
        assert_eq!(outcome.fail_closed, Some(FailClosedReason::WrongLivemode));
        assert!(outcome.disable_new_purchases() && outcome.history.is_empty());
    }

    #[test]
    fn price_bindings_of_the_other_mode_never_resolve() {
        let mut live = fresh();
        live.livemode = true;
        let outcome = reconcile_subscription(&live, &live_remote(), NOW);
        assert_eq!(outcome.fail_closed, Some(FailClosedReason::UnknownPrice));

        let mut test = fresh();
        test.bindings = live_bindings();
        let mut remote = live_remote();
        remote.subscription.livemode = false;
        remote.invoices[0].livemode = false;
        let outcome = reconcile_subscription(&test, &remote, NOW);
        assert_eq!(outcome.fail_closed, Some(FailClosedReason::UnknownPrice));
    }

    #[test]
    fn live_invoice_and_mismatched_invoice_customer_fail_closed() {
        let seeded = anchored("plus", NOW + 100, "in_seed");
        let seed_inv = paid_invoice("in_seed", PRICE_PLUS, NOW, NOW + 100, NOW);
        let mut live_inv = paid_invoice("in_live", PRICE_PLUS, NOW + 100, NOW + 200, NOW + 100);
        live_inv.livemode = true;

        let remote = RemoteSubscription {
            subscription: subscription("active", PRICE_PLUS),
            invoices: vec![seed_inv.clone(), live_inv],
        };
        let out = reconcile_subscription(&seeded, &remote, NOW + 100);
        assert_eq!(out.fail_closed, Some(FailClosedReason::WrongLivemode));
        assert!(out.disable_new_purchases() && out.history.is_empty());
        assert_eq!(
            (out.row.plan_id.as_str(), out.row.paid_through_unix),
            ("plus", Some(NOW + 100))
        );
        assert_eq!(out.row.paid_invoice_id.as_deref(), Some("in_seed"));

        for cus in [Some("cus_other".to_string()), None] {
            let mut foreign =
                paid_invoice("in_foreign", PRICE_PLUS, NOW + 100, NOW + 200, NOW + 100);
            foreign.customer = cus;
            let remote = RemoteSubscription {
                subscription: subscription("active", PRICE_PLUS),
                invoices: vec![seed_inv.clone(), foreign],
            };
            let out = reconcile_subscription(&seeded, &remote, NOW + 100);
            assert_eq!(
                (out.fail_closed, out.row.paid_through_unix),
                (None, Some(NOW + 100))
            );
            assert_eq!(out.row.paid_invoice_id.as_deref(), Some("in_seed"));
            assert_eq!(out.history.len(), 1);
            assert_eq!(out.history[0].stripe_invoice_id, "in_seed");
        }
    }

    #[test]
    fn held_statuses_record_without_alert_or_disable() {
        for status in ["incomplete", "unpaid", "paused"] {
            let remote = RemoteSubscription {
                subscription: subscription(status, PRICE_PLUS),
                invoices: vec![],
            };
            let outcome = reconcile_subscription(&fresh(), &remote, NOW);
            assert_eq!(outcome.fail_closed, None, "status {status}");
            assert!(!outcome.disable_new_purchases(), "status {status}");
            assert_eq!(outcome.row.status, status);
            assert_eq!(outcome.row.plan_id, "free", "no local plan to retain");
            assert!(outcome.history.is_empty());
        }
    }

    #[test]
    fn terminal_replay_does_not_use_replacement_subscription_anchor() {
        let mut input = anchored("plus", NOW + 100, "in_replacement");
        input.live.as_mut().expect("live").stripe_subscription_id = "sub_replacement".to_string();
        for status in ["canceled", "incomplete_expired"] {
            for empty in [false, true] {
                let remote = RemoteSubscription {
                    subscription: subscription(status, PRICE_PLUS),
                    invoices: if empty {
                        vec![]
                    } else {
                        vec![paid_invoice(
                            "in_old",
                            PRICE_PLUS,
                            NOW - 100,
                            NOW,
                            NOW - 100,
                        )]
                    },
                };
                let outcome = reconcile_subscription(&input, &remote, NOW);
                assert_eq!(outcome.fail_closed, None);
                assert_eq!(outcome.row.stripe_subscription_id, "sub_123");
                assert_eq!(
                    outcome.row.status, status,
                    "old subscription must not become active"
                );
                assert_eq!(outcome.row.grace_until_unix, None);
                assert!(outcome.history.is_empty());
            }
        }
    }

    #[test]
    fn exact_target_rejects_mismatched_subscription_and_isolates_customer_and_invoices() {
        let remote = RemoteSubscription {
            subscription: subscription("active", PRICE_PLUS),
            invoices: vec![paid_invoice("in_target", PRICE_PLUS, NOW, NOW + 100, NOW)],
        };
        let mut other_live = anchored("pro-5x", NOW + 500, "in_other_sub");
        other_live.live.as_mut().unwrap().stripe_subscription_id = "sub_requested".into();
        for input in [
            fresh(),
            anchored("plus", NOW + 100, "in_target"),
            other_live.clone(),
        ] {
            assert!(reconcile_exact_target("sub_requested", input, &remote, NOW).is_none());
        }

        for bad_customer in [Some("cus_other".to_string()), None] {
            let mut foreign = remote.clone();
            foreign.subscription.customer = bad_customer;
            let out = reconcile_exact_target("sub_123", other_live.clone(), &foreign, NOW).unwrap();
            assert_eq!(out.fail_closed, Some(FailClosedReason::CustomerMismatch));
            assert!(out.disable_new_purchases() && !out.explicit_stale && out.history.is_empty());
            assert_eq!(
                (
                    out.row.stripe_customer_id.as_str(),
                    out.row.plan_id.as_str()
                ),
                ("cus_123", "free")
            );
            assert_eq!(out.row.paid_through_unix, None);
            assert_eq!(
                (out.row.paid_invoice_id, out.read_plan, out.read_anchor),
                (None, None, None)
            );
        }

        let mut wrong_sub = paid_invoice("in_wrong_sub", PRICE_PLUS, NOW, NOW + 500, NOW + 10);
        wrong_sub.subscription = Some("sub_other".into());
        let mut wrong_cus = paid_invoice("in_wrong_cus", PRICE_PLUS, NOW, NOW + 600, NOW + 20);
        wrong_cus.customer = Some("cus_other".into());
        let mixed = RemoteSubscription {
            subscription: subscription("active", PRICE_PLUS),
            invoices: vec![
                paid_invoice("in_target", PRICE_PLUS, NOW, NOW + 100, NOW),
                wrong_sub,
                wrong_cus,
            ],
        };
        let out = reconcile_exact_target(
            "sub_123",
            anchored("plus", NOW + 100, "in_target"),
            &mixed,
            NOW,
        )
        .unwrap();
        assert!(out.fail_closed.is_none() && !out.explicit_stale);
        assert_eq!(out.row.paid_through_unix, Some(NOW + 100));
        assert_eq!(out.row.paid_invoice_id.as_deref(), Some("in_target"));
        assert_eq!(out.history.len(), 1);
        assert_eq!(out.history[0].stripe_invoice_id, "in_target");
        assert_eq!(out.history[0].stripe_subscription_id, "sub_123");
    }

    #[test]
    fn exact_target_fold_to_classification_enforces_identity_isolation_and_release_ordering() {
        use crate::billing_store_classification::{
            classify_explicit_stale, classify_target, classify_write, has_slot_suppression_proof,
            validate_equal_end_provenance, validate_history_target, validate_read_provenance,
            Accepted, Identity, ObservedTarget, Refused, Target,
        };

        let end = NOW + 100;
        let req = Identity {
            user_id: "user-a",
            subscription_id: "sub_123",
        };
        let obs = |user_id, predicate_stale, equal_end_provenance_changed| ObservedTarget {
            identity: Identity {
                user_id,
                subscription_id: "sub_123",
            },
            predicate_stale,
            other_live_holder: false,
            equal_end_provenance_changed,
            matching_proof_cancel_conflict: false,
        };
        let release_remote = RemoteSubscription {
            subscription: subscription("canceled", PRICE_PLUS),
            invoices: vec![paid_invoice("in_anchor", PRICE_PLUS, NOW, end, NOW)],
        };

        let mut replacement = anchored("plus", end, "in_rep");
        replacement.live.as_mut().unwrap().stripe_subscription_id = "sub_replacement".into();
        let isolated =
            reconcile_exact_target("sub_123", replacement, &release_remote, NOW).unwrap();
        assert_eq!(
            (
                isolated.read_plan.as_deref(),
                isolated.read_anchor.as_deref()
            ),
            (None, None)
        );
        assert_eq!(
            classify_target(&req, &[obs("user-b", false, false)]),
            Err(Refused)
        );
        assert_eq!(validate_read_provenance(&isolated, true), Err(Refused));

        let owned_input = anchored("plus", end, "in_anchor");
        let stale_remote = RemoteSubscription {
            subscription: subscription("canceled", PRICE_PLUS),
            invoices: vec![],
        };
        let stale =
            reconcile_exact_target("sub_123", owned_input.clone(), &stale_remote, NOW).unwrap();
        assert!(stale.explicit_stale && stale.row.status == "active");
        let own = classify_target(&req, &[obs("user-a", true, false)]).unwrap();
        assert_eq!(
            classify_explicit_stale(&own, stale.history.is_empty()),
            Ok(Accepted::StaleOwned)
        );

        let fresh = reconcile_exact_target("sub_123", owned_input, &release_remote, NOW).unwrap();
        assert!(!fresh.explicit_stale && fresh.row.status == "canceled");
        assert_eq!(validate_history_target(&fresh), Ok(()));
        assert_eq!(validate_read_provenance(&fresh, true), Ok(()));
        let changed = classify_target(&req, &[obs("user-a", true, true)]).unwrap();
        assert_eq!(
            validate_equal_end_provenance(&fresh, &changed),
            Err(Refused)
        );
        let unchanged = Target::Owned {
            predicate_stale: false,
            other_live_holder: false,
            equal_end_provenance_changed: false,
            matching_proof_cancel_conflict: false,
        };
        assert_eq!(validate_equal_end_provenance(&fresh, &unchanged), Ok(()));
        let returned = [Identity {
            user_id: "user-a",
            subscription_id: "sub_123",
        }];
        assert_eq!(
            classify_write(
                &req,
                &unchanged,
                &returned,
                has_slot_suppression_proof(&fresh)
            ),
            Ok(Accepted::AppliedOwned)
        );
    }

    #[test]
    fn first_failed_renewal_sets_fixed_grace_duplicates_keep_it() {
        let end = NOW - 3_600;
        let past_due = RemoteSubscription {
            subscription: subscription("past_due", PRICE_PLUS),
            invoices: vec![],
        };
        let first = reconcile_subscription(&local("plus", Some(end), None), &past_due, NOW);
        assert_eq!(first.fail_closed, None);
        assert_eq!(first.row.paid_through_unix, Some(end));
        assert_eq!(first.row.grace_until_unix, Some(end + RENEWAL_GRACE_SECS));
        assert_eq!(RENEWAL_GRACE_SECS, 604_800);

        let input = ReconcileInput {
            livemode: false,
            stripe_customer_id: Some("cus_123".to_string()),
            live: Some(LiveRow {
                stripe_subscription_id: "sub_123".to_string(),
                stripe_customer_id: "cus_123".to_string(),
                stripe_item_id: "si_123".to_string(),
                stripe_price_id: PRICE_PLUS.to_string(),
                plan_id: "plus".to_string(),
                status: "past_due".to_string(),
                paid_through_unix: Some(end),
                paid_invoice_id: None,
                grace_until_unix: Some(end + RENEWAL_GRACE_SECS),
            }),
            bindings: bindings(),
        };
        let second = reconcile_subscription(&input, &past_due, NOW + 3_600);
        assert_eq!(second.row.grace_until_unix, Some(end + RENEWAL_GRACE_SECS));
    }

    #[test]
    fn failed_first_payment_gets_no_grace_and_recovery_clears() {
        let past_due = RemoteSubscription {
            subscription: subscription("past_due", PRICE_PLUS),
            invoices: vec![],
        };
        let outcome = reconcile_subscription(&fresh(), &past_due, NOW);
        assert_eq!(outcome.fail_closed, None);
        assert_eq!(outcome.row.grace_until_unix, None);

        let end = NOW - 3_600;
        let mut input = local("plus", Some(end), Some(end + RENEWAL_GRACE_SECS));
        input.live.as_mut().expect("live").status = "past_due".to_string();
        let recovered = RemoteSubscription {
            subscription: subscription("active", PRICE_PLUS),
            invoices: vec![paid_invoice(
                "in_2",
                PRICE_PLUS,
                end,
                NOW + 30 * 86_400,
                NOW,
            )],
        };
        let outcome = reconcile_subscription(&input, &recovered, NOW);
        assert_eq!(outcome.row.paid_through_unix, Some(NOW + 30 * 86_400));
        assert_eq!(outcome.row.grace_until_unix, None, "recovery clears grace");
        assert_eq!(outcome.history.len(), 1, "only the new invoice rows");
    }

    #[test]
    fn refused_evidence_never_becomes_a_writable_outcome() {
        let mut partial = paid_invoice("in_partial", PRICE_PLUS, NOW - 10, NOW + 10, NOW);
        partial.lines.as_mut().expect("lines").has_more = true;
        let remote = RemoteSubscription {
            subscription: subscription("active", PRICE_PLUS),
            invoices: vec![partial],
        };
        assert_eq!(
            reconcile_subscription(&fresh(), &remote, NOW).fail_closed,
            Some(FailClosedReason::InvalidInvoiceEvidence)
        );
        assert!(reconcile_complete_snapshot(&fresh(), &remote, NOW).is_none());
        assert!(reconcile_exact_target("sub_123", fresh(), &remote, NOW).is_none());
    }

    #[test]
    fn single_row_statements_keep_their_guards() {
        assert_eq!(
            reconcile_lock_statement(),
            "SELECT pg_advisory_xact_lock(hashtext($1))",
            "per-user advisory lock"
        );
        assert!(
            claim_webhook_event_statement().contains("ON CONFLICT DO NOTHING RETURNING"),
            "claim insert tolerates redelivery"
        );
        assert!(
            bind_account_customer_statement()
                .ends_with("WHERE billing_accounts.stripe_customer_id IS NULL"),
            "customer bind only when unbound"
        );
        assert!(
            update_checkout_operation_statement().contains(
                "WHERE id = $1::uuid AND state IN ('pending', 'submitted', 'needs_reconcile')"
            ),
            "mark only while holding the flight"
        );
    }

    #[test]
    fn settlement_allowance_matches_the_read_path_constant() {
        assert_eq!(
            RENEWAL_SETTLEMENT_ALLOWANCE_SECS, 10_800,
            "the reconcile slice reuses billing.rs, never a copy",
        );
    }

    #[test]
    fn checkout_steps_reuse_repair_or_start() {
        let open = StoredCheckoutOp {
            id: "op-1".to_string(),
            user_id: "u1".to_string(),
            state: "submitted".to_string(),
            price_id: Some(PRICE_PLUS.to_string()),
            session_id: Some("cs_123".to_string()),
            subscription_id: None,
            replayable: true,
        };
        assert_eq!(
            decide_checkout(Some(&open)),
            CheckoutStep::ReuseSession {
                operation_id: "op-1".to_string(),
                session_id: "cs_123".to_string(),
            }
        );
        let orphan = StoredCheckoutOp {
            session_id: None,
            ..open.clone()
        };
        assert_eq!(
            decide_checkout(Some(&orphan)),
            CheckoutStep::CreateSession {
                operation_id: "op-1".to_string(),
            }
        );
        assert_eq!(
            decide_checkout(None),
            CheckoutStep::CreateSession {
                operation_id: String::new(),
            }
        );
    }

    #[test]
    fn single_flight_states_match_the_partial_unique() {
        assert!(is_single_flight_state("pending"));
        assert!(is_single_flight_state("submitted"));
        assert!(is_single_flight_state("needs_reconcile"));
        for released in ["succeeded", "failed", "canceled", SUPERSEDED_OP_STATE, ""] {
            assert!(!is_single_flight_state(released), "{released} releases");
        }
    }

    #[test]
    fn price_check_matches_held_price_only() {
        let op = StoredCheckoutOp {
            id: "op-1".to_string(),
            user_id: "u1".to_string(),
            state: "submitted".to_string(),
            price_id: Some(PRICE_PLUS.to_string()),
            session_id: Some("cs_123".to_string()),
            subscription_id: None,
            replayable: true,
        };
        assert!(checkout_price_matches(&op, PRICE_PLUS));
        assert!(!checkout_price_matches(&op, PRICE_PRO));
        let corrupt = StoredCheckoutOp {
            price_id: None,
            ..op
        };
        assert!(checkout_price_matches(&corrupt, PRICE_PRO));
    }

    #[test]
    fn operation_payload_round_trips_and_tolerates_corruption() {
        let payload = checkout_operation_payload(PRICE_PLUS, Some("cs_123"));
        assert_eq!(
            parse_checkout_operation_payload(&payload),
            (Some(PRICE_PLUS.to_string()), Some("cs_123".to_string()))
        );
        let bare = checkout_operation_payload(PRICE_PLUS, None);
        assert_eq!(
            parse_checkout_operation_payload(&bare),
            (Some(PRICE_PLUS.to_string()), None)
        );
        assert_eq!(parse_checkout_operation_payload("not json"), (None, None));
        assert_eq!(
            parse_checkout_operation_payload(r#"{"price_id": 7}"#),
            (None, None)
        );
    }
}
