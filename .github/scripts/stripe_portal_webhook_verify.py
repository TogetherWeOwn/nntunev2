"""Offline Stripe portal and webhook-endpoint check (ADR 0005): evidence JSON on stdin ->
one result line. No network; off unless NNTUNE_STRIPE_CONFIG_VERIFY=1; staging test mode only.
Evidence: environment, expected_portal, portal (GET /v1/billing_portal/configurations/{id}),
webhook (GET /v1/webhook_endpoints/{id}). Prints a fixed code only, never evidence values.
"""

import json
import os
import re
import sys


MAX_BYTES = 64 * 1024
MAX_DEPTH = 8
ENVIRONMENTS = {"staging": (False, "https://staging.nntune.com/v1/billing/webhook")}
PORTAL_ID = r"bpc_[A-Za-z0-9]{1,64}"
WEBHOOK_ID = r"we_[A-Za-z0-9]{1,64}"
API_VERSION = "2024-12-18.acacia"
EVENTS = ("checkout.session.completed", "customer.subscription.updated", "invoice.paid")


class Refused(Exception):
    """Carries only a runner-defined result code."""


def require(condition, code):
    if not condition:
        raise Refused(code)


def matches(value, pattern):
    return isinstance(value, str) and re.fullmatch(pattern, value) is not None


def unique_object(pairs):
    obj = dict(pairs)
    require(len(obj) == len(pairs), "duplicate_key")
    return obj


def has_secret(value, depth=0):
    require(depth <= MAX_DEPTH, "too_deep")
    if isinstance(value, dict):
        return any("secret" in key.lower() or has_secret(item, depth + 1)
                   for key, item in value.items())
    return isinstance(value, list) and any(has_secret(item, depth + 1) for item in value)


def parse(raw):
    require(len(raw) <= MAX_BYTES, "too_large")
    try:
        evidence = json.loads(raw, object_pairs_hook=unique_object)
    except (UnicodeDecodeError, ValueError, RecursionError):
        raise Refused("invalid_json") from None
    require(isinstance(evidence, dict), "invalid_json")
    require(set(evidence) == {"environment", "expected_portal", "portal", "webhook"},
            "evidence_fields")
    require(not has_secret(evidence), "secret_in_evidence")
    return evidence


def feature(portal, name):
    features = portal.get("features")
    require(isinstance(features, dict) and isinstance(features.get(name), dict), "portal_features")
    return features[name]


def verify_portal(portal, expected, livemode):
    require(isinstance(portal, dict), "portal_shape")
    require(portal.get("object") == "billing_portal.configuration"
            and portal.get("id") == expected, "portal_id")
    require(portal.get("livemode") is livemode, "portal_mode")
    require(portal.get("active") is True, "portal_inactive")
    # A plan switch made in the portal would bypass the price mapping and upgrade gate.
    require(feature(portal, "subscription_update").get("enabled") is False, "portal_plan_change")
    cancel = feature(portal, "subscription_cancel")
    require(cancel.get("enabled") is True and cancel.get("mode") == "at_period_end",
            "portal_cancel_mode")


def verify_webhook(webhook, livemode, url):
    require(isinstance(webhook, dict), "webhook_shape")
    require(webhook.get("object") == "webhook_endpoint"
            and matches(webhook.get("id"), WEBHOOK_ID), "webhook_shape")
    require(webhook.get("livemode") is livemode, "webhook_mode")
    require(webhook.get("status") == "enabled", "webhook_disabled")
    require(webhook.get("api_version") == API_VERSION, "webhook_api_version")
    events = webhook.get("enabled_events")
    require(isinstance(events, list) and len(events) == len(set(map(str, events)))
            and sorted(map(str, events)) == list(EVENTS), "webhook_events")
    require(webhook.get("url") == url, "webhook_url")


def verify(evidence):
    environment = evidence["environment"]
    require(isinstance(environment, str) and environment in ENVIRONMENTS,
            "environment_not_admitted")
    livemode, url = ENVIRONMENTS[environment]
    require(matches(evidence["expected_portal"], PORTAL_ID), "expected_portal")
    verify_portal(evidence["portal"], evidence["expected_portal"], livemode)
    verify_webhook(evidence["webhook"], livemode, url)
    return environment


def main(stdin=sys.stdin.buffer, stdout=sys.stdout, stderr=sys.stderr, environ=os.environ):
    if environ.get("NNTUNE_STRIPE_CONFIG_VERIFY") != "1":
        print("disabled", file=stderr)
        return 3
    try:
        environment = verify(parse(stdin.read(MAX_BYTES + 1)))
    except Refused as refusal:
        print(f"refused: {refusal}", file=stderr)
        return 2
    print(f"verified: {environment}", file=stdout)
    return 0


if __name__ == "__main__":
    sys.exit(main())
