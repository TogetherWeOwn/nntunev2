//! Dormant plan-upgrade primitives (ADR 0005, "Plan changes and subsequent
//! purchases"). Nothing here dispatches a request or touches the store: the
//! builder renders the one pending-update call the ADR allows, and the
//! classifier reads the response without trusting it. Every missing or
//! unexpected shape is `None`, so the caller keeps the operation unresolved
//! and reconciles. It never falls back to `default_incomplete` or a second
//! subscription.
//!
//! Caller contract. Refuse the upgrade before calling when the subscription
//! is not `active` or has a scheduled cancellation or paused collection: the
//! classifier cannot resolve those responses. `Applied` is not proof of payment, and neither
//! outcome moves `plan_id`; only the paid invoice does (ADR 0005). Stripe
//! creates a pending update only when the change produces an invoice, so
//! before wiring, test mode must show these parameters yield `Pending`, not
//! an unpaid `Applied`. After `Applied`, `latest_invoice` is an earlier
//! invoice, not the upgrade's. Stripe may forget an idempotency key after 24
//! hours, so a retry past that point must reconcile, never resend.

use serde_json::Value;

use super::payment_evidence::{reference, stripe_id};
use super::{form_encode, form_escape, StripeRequest};

/// Stripe discards a pending update after at most 23 hours; the slack
/// absorbs clock skew between this Worker and Stripe.
const PENDING_MAX_SECS: i64 = 23 * 3600 + 300;

/// Idempotency key for the upgrade call, derived from the billing operation
/// id so a retry or lost response replays the same pending update.
pub(crate) fn upgrade_idempotency_key(operation_id: &str) -> String {
    format!("subscription-upgrade:{operation_id}")
}

/// `POST /v1/subscriptions/{id}`: switch the existing item to the mapped
/// price as one pending update. `proration_behavior=none` and
/// `payment_behavior=pending_if_incomplete` are the ADR's exact parameters.
/// `None` if any id is not a plain Stripe id or the operation id is not a
/// short token.
pub(crate) fn upgrade_subscription_request(
    operation_id: &str,
    subscription_id: &str,
    item_id: &str,
    price_id: &str,
) -> Option<StripeRequest> {
    let operation_ok = !operation_id.is_empty()
        && operation_id.len() <= 64
        && operation_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-');
    if !operation_ok {
        return None;
    }
    stripe_id(subscription_id, "sub_")?;
    stripe_id(item_id, "si_")?;
    stripe_id(price_id, "price_")?;
    Some(StripeRequest {
        method: "POST",
        path: format!("/v1/subscriptions/{}", form_escape(subscription_id)),
        idempotency_key: Some(upgrade_idempotency_key(operation_id)),
        body: form_encode(&[
            ("items[0][id]", item_id),
            ("items[0][price]", price_id),
            ("cancel_at_period_end", "false"),
            ("proration_behavior", "none"),
            ("payment_behavior", "pending_if_incomplete"),
        ]),
    })
}

/// What a verified upgrade response says happened.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum UpgradeOutcome {
    /// The item already carries the requested price and no update is pending.
    Applied,
    /// Payment is outstanding: the applied price is unchanged. The caller
    /// persists the invoice and deadline on the operation row.
    Pending { invoice_id: String, expires_at: i64 },
}

/// Classify a subscription response to the upgrade call. The response must
/// be the same `active` subscription in the expected mode with exactly one item, the
/// expected item id, and no scheduled cancellation or paused collection. Applied and pending are
/// the only accepted states; anything else, including a silently ignored
/// update, is `None`.
pub(crate) fn classify_upgrade_response(
    livemode: bool,
    now: i64,
    subscription_id: &str,
    item_id: &str,
    price_id: &str,
    subscription: &Value,
) -> Option<UpgradeOutcome> {
    if subscription.get("object")?.as_str()? != "subscription"
        || stripe_id(subscription.get("id")?.as_str()?, "sub_")? != subscription_id
        || subscription.get("livemode")?.as_bool()? != livemode
        || subscription.get("status")?.as_str()? != "active"
        || subscription.get("cancel_at_period_end")?.as_bool()?
        || !subscription.get("cancel_at").is_none_or(Value::is_null)
        || !subscription
            .get("pause_collection")
            .is_none_or(Value::is_null)
    {
        return None;
    }
    let applied = only_item_price(subscription.pointer("/items/data")?, item_id)?;
    let pending = subscription.get("pending_update").filter(|v| !v.is_null());
    match pending {
        None => (applied == price_id).then_some(UpgradeOutcome::Applied),
        Some(update) => {
            let expires_at = update.get("expires_at")?.as_i64()?;
            if applied == price_id
                || expires_at <= now
                || expires_at > now.checked_add(PENDING_MAX_SECS)?
                || only_item_price(update.get("subscription_items")?, item_id)? != price_id
            {
                return None;
            }
            let invoice_id = reference(subscription.get("latest_invoice")?, "invoice", "in_")?;
            Some(UpgradeOutcome::Pending {
                invoice_id: invoice_id.to_string(),
                expires_at,
            })
        }
    }
}

/// The price id of the sole item in `items`, which must carry `item_id`.
fn only_item_price<'a>(items: &'a Value, item_id: &str) -> Option<&'a str> {
    let [item] = items.as_array()?.as_slice() else {
        return None;
    };
    if stripe_id(item.get("id")?.as_str()?, "si_")? != item_id {
        return None;
    }
    reference(item.get("price")?, "price", "price_")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const NOW: i64 = 1_786_032_000;
    const SUB: &str = "sub_1Abc";
    const ITEM: &str = "si_1Abc";
    const OLD: &str = "price_old";
    const NEW: &str = "price_new";

    fn item(price: &str) -> Value {
        json!({"id": ITEM, "price": {"object": "price", "id": price}})
    }

    fn applied() -> Value {
        json!({
            "object": "subscription", "id": SUB, "livemode": false, "status": "active",
            "cancel_at_period_end": false, "pending_update": null,
            "items": {"data": [item(NEW)]}, "latest_invoice": "in_1Paid"
        })
    }

    fn pending() -> Value {
        json!({
            "object": "subscription", "id": SUB, "livemode": false, "status": "active",
            "cancel_at_period_end": false, "latest_invoice": "in_1Open",
            "items": {"data": [item(OLD)]},
            "pending_update": {"expires_at": NOW + 82_800, "subscription_items": [item(NEW)]}
        })
    }

    fn classify(value: &Value) -> Option<UpgradeOutcome> {
        classify_upgrade_response(false, NOW, SUB, ITEM, NEW, value)
    }

    #[test]
    fn request_carries_exactly_the_adr_parameters() {
        let req = upgrade_subscription_request("op-1", SUB, ITEM, NEW).unwrap();
        assert_eq!(req.method, "POST");
        assert_eq!(req.path, "/v1/subscriptions/sub_1Abc");
        assert_eq!(
            req.idempotency_key.as_deref(),
            Some("subscription-upgrade:op-1")
        );
        assert_eq!(
            req.body,
            "items%5B0%5D%5Bid%5D=si_1Abc&items%5B0%5D%5Bprice%5D=price_new\
             &cancel_at_period_end=false&proration_behavior=none\
             &payment_behavior=pending_if_incomplete"
        );
    }

    #[test]
    fn request_refuses_malformed_ids() {
        assert!(upgrade_subscription_request(&"o".repeat(64), SUB, ITEM, NEW).is_some());
        for (op, sub, item, price) in [
            ("", SUB, ITEM, NEW),
            ("op 1", SUB, ITEM, NEW),
            (&"o".repeat(65), SUB, ITEM, NEW),
            ("op-1", "si_1Abc", ITEM, NEW),
            ("op-1", "sub_", ITEM, NEW),
            ("op-1", "sub_1/../x", ITEM, NEW),
            ("op-1", SUB, "sub_1Abc", NEW),
            ("op-1", SUB, "si_1&x=y", NEW),
            ("op-1", SUB, ITEM, "prod_1Abc"),
            ("op-1", SUB, ITEM, "price_1 2"),
        ] {
            assert!(upgrade_subscription_request(op, sub, item, price).is_none());
        }
    }

    #[test]
    fn applied_and_pending_are_the_only_accepted_states() {
        assert_eq!(classify(&applied()), Some(UpgradeOutcome::Applied));
        let mut no_key = applied();
        no_key.as_object_mut().unwrap().remove("pending_update");
        assert_eq!(classify(&no_key), Some(UpgradeOutcome::Applied));
        assert_eq!(
            classify(&pending()),
            Some(UpgradeOutcome::Pending {
                invoice_id: "in_1Open".into(),
                expires_at: NOW + 82_800
            })
        );
    }

    #[test]
    fn a_silently_ignored_update_is_refused() {
        let mut ignored = applied();
        ignored["items"]["data"] = json!([item(OLD)]);
        assert_eq!(classify(&ignored), None);
    }

    #[test]
    fn subscription_level_mismatches_are_refused() {
        for (path, value) in [
            ("object", json!("invoice")),
            ("id", json!("sub_1Other")),
            ("livemode", json!(true)),
            ("status", json!("past_due")),
            ("status", json!("incomplete")),
            ("cancel_at_period_end", json!(true)),
            ("cancel_at", json!(NOW + 86_400)),
            ("pause_collection", json!({"behavior": "void"})),
        ] {
            for mut base in [applied(), pending()] {
                base[path] = value.clone();
                assert_eq!(classify(&base), None, "{path}={value}");
            }
        }
        for key in ["object", "id", "livemode", "status", "cancel_at_period_end"] {
            for mut base in [applied(), pending()] {
                base.as_object_mut().unwrap().remove(key);
                assert_eq!(classify(&base), None, "missing {key}");
            }
        }
        assert_eq!(
            classify_upgrade_response(true, NOW, SUB, ITEM, NEW, &applied()),
            None
        );
    }

    #[test]
    fn item_shapes_are_strict() {
        for items in [
            json!([]),
            json!([item(NEW), item(NEW)]),
            json!([{"id": "si_1Other", "price": NEW}]),
            json!([{"id": ITEM}]),
            json!([{"id": ITEM, "price": "prod_1Abc"}]),
            json!({"id": ITEM}),
        ] {
            let mut sub = applied();
            sub["items"]["data"] = items.clone();
            assert_eq!(classify(&sub), None, "{items}");
        }
        let mut bare = applied();
        bare["items"]["data"] = json!([{"id": ITEM, "price": NEW}]);
        assert_eq!(classify(&bare), Some(UpgradeOutcome::Applied));
    }

    #[test]
    fn pending_updates_must_match_the_request_and_the_deadline_window() {
        let cases: [(&str, Value); 9] = [
            ("expires_at", json!(NOW)),
            ("expires_at", json!(NOW - 1)),
            ("expires_at", json!(NOW + 23 * 3600 + 301)),
            ("expires_at", json!("soon")),
            ("expires_at", json!(i64::MAX)),
            ("subscription_items", json!([item(OLD)])),
            ("subscription_items", json!([item(NEW), item(NEW)])),
            (
                "subscription_items",
                json!([{"id": "si_1Other", "price": NEW}]),
            ),
            ("subscription_items", json!(null)),
        ];
        for (field, value) in cases {
            let mut sub = pending();
            sub["pending_update"][field] = value.clone();
            assert_eq!(classify(&sub), None, "{field}={value}");
        }
        let mut edge = pending();
        edge["pending_update"]["expires_at"] = json!(NOW + 23 * 3600 + 300);
        assert!(classify(&edge).is_some());
        let mut soonest = pending();
        soonest["pending_update"]["expires_at"] = json!(NOW + 1);
        assert!(classify(&soonest).is_some());
    }

    #[test]
    fn pending_needs_an_invoice_reference_and_an_unchanged_applied_price() {
        for latest in [
            json!(null),
            json!("pi_1Abc"),
            json!({"id": "in_1Abc"}),
            json!(7),
        ] {
            let mut sub = pending();
            sub["latest_invoice"] = latest.clone();
            assert_eq!(classify(&sub), None, "{latest}");
        }
        let mut expanded = pending();
        expanded["latest_invoice"] = json!({"object": "invoice", "id": "in_1Exp"});
        assert_eq!(
            classify(&expanded),
            Some(UpgradeOutcome::Pending {
                invoice_id: "in_1Exp".into(),
                expires_at: NOW + 82_800
            })
        );
        let mut both = pending();
        both["items"]["data"] = json!([item(NEW)]);
        assert_eq!(classify(&both), None);
    }
}
