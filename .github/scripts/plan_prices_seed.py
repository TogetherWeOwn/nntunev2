"""Offline plan_prices seed (ADR 0005): Stripe evidence JSON on stdin -> one guarded SQL
transaction. No network; off unless NNTUNE_PLAN_PRICES_SEED=1; staging test mode only.
Evidence: environment, expected_account, account, plans {plan: price_id}, prices [Price].
"""

import json
import os
import re
import sys


MAX_BYTES = 64 * 1024
PLAN_CENTS = {"plus": 800, "pro": 1500, "max": 2500}
ENVIRONMENTS = {"staging": (False, "nntunev2_staging")}
ACCOUNT_ID = r"acct_[A-Za-z0-9]{1,64}"
PRICE_ID = r"price_[A-Za-z0-9]{1,64}"
AMOUNT_MODIFIERS = ("transform_quantity", "custom_unit_amount", "tiers")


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


def parse(raw):
    require(len(raw) <= MAX_BYTES, "too_large")
    try:
        evidence = json.loads(raw, object_pairs_hook=unique_object)
    except (UnicodeDecodeError, ValueError, RecursionError):
        raise Refused("invalid_json") from None
    require(isinstance(evidence, dict), "invalid_json")
    require(set(evidence) == {"environment", "expected_account", "account", "plans", "prices"},
            "evidence_fields")
    return evidence


def verify_price(price, plan, price_id, livemode):
    require(isinstance(price, dict), "price_shape")
    recurring = price.get("recurring")
    require(isinstance(recurring, dict), "price_not_recurring")
    checks = (
        (price.get("object") == "price", "price_shape"),
        (price.get("id") == price_id, "price_id"),
        (price.get("livemode") is livemode, "price_mode"),
        (price.get("active") is True, "price_inactive"),
        (price.get("type") == "recurring", "price_not_recurring"),
        (price.get("billing_scheme") == "per_unit", "price_scheme"),
        (price.get("currency") == "usd", "price_currency"),
        (type(price.get("unit_amount")) is int and price["unit_amount"] == PLAN_CENTS[plan],
         "price_amount"),
        (recurring.get("interval") == "month", "price_interval"),
        (type(recurring.get("interval_count")) is int and recurring["interval_count"] == 1,
         "price_interval"),
        (recurring.get("usage_type") == "licensed", "price_usage_type"),
        (all(price.get(key) is None for key in AMOUNT_MODIFIERS)
         and recurring.get("trial_period_days") is None, "price_amount"),
        (isinstance(price.get("currency_options"), dict)
         and price["currency_options"].keys() == {"usd"}, "price_currency"),
    )
    for ok, code in checks:
        require(ok, code)


def verify(evidence):
    environment = evidence["environment"]
    require(environment in ENVIRONMENTS, "environment_not_admitted")
    livemode, database = ENVIRONMENTS[environment]
    expected = evidence["expected_account"]
    account = evidence["account"]
    require(matches(expected, ACCOUNT_ID), "expected_account")
    require(isinstance(account, dict) and account.get("object") == "account"
            and account.get("id") == expected, "account_mismatch")
    plans = evidence["plans"]
    require(isinstance(plans, dict) and set(plans) == set(PLAN_CENTS), "plan_set")
    require(all(matches(price_id, PRICE_ID) for price_id in plans.values()), "price_id")
    require(len(set(plans.values())) == len(plans), "price_reused")
    prices = evidence["prices"]
    require(isinstance(prices, list) and len(prices) == len(plans), "price_set")
    require(all(isinstance(price, dict) and isinstance(price.get("id"), str) for price in prices),
            "price_shape")
    by_id = {price["id"]: price for price in prices}
    require(len(by_id) == len(prices) and set(by_id) == set(plans.values()), "price_set")
    for plan, price_id in plans.items():
        verify_price(by_id[price_id], plan, price_id, livemode)
    return database, [(plans[plan], plan, PLAN_CENTS[plan], livemode) for plan in PLAN_CENTS]


def render(target):
    database, rows = target
    values = ",\n    ".join(
        f"('{price_id}', '{plan}', 'usd', {cents}, 'month', {str(livemode).upper()})"
        for price_id, plan, cents, livemode in rows
    )
    return f"""\\set ON_ERROR_STOP on
BEGIN;
DO $db$ BEGIN IF current_database() <> '{database}' THEN
    RAISE EXCEPTION 'plan_prices_seed: connected to the wrong database'; END IF; END $db$;
LOCK TABLE plan_prices IN SHARE ROW EXCLUSIVE MODE;
CREATE TEMP TABLE plan_prices_seed (
    stripe_price_id TEXT PRIMARY KEY, plan_id TEXT NOT NULL, currency TEXT NOT NULL,
    price_cents INTEGER NOT NULL, billing_interval TEXT NOT NULL, livemode BOOLEAN NOT NULL
) ON COMMIT DROP;
INSERT INTO plan_prices_seed VALUES
    {values};
DO $seed$
BEGIN
    IF (SELECT count(*) FROM plans p JOIN plan_prices_seed s
        ON s.plan_id = p.id AND s.price_cents = p.price_cents) <> {len(rows)} THEN
        RAISE EXCEPTION 'plan_prices_seed: plans rows differ from the verified prices';
    END IF;
    IF EXISTS (SELECT 1 FROM plan_prices p JOIN plan_prices_seed s USING (stripe_price_id)
        WHERE (p.plan_id, p.currency, p.price_cents, p.billing_interval, p.livemode)
           IS DISTINCT FROM (s.plan_id, s.currency, s.price_cents, s.billing_interval, s.livemode)) THEN
        RAISE EXCEPTION 'plan_prices_seed: an existing mapping differs; never repoint a price';
    END IF;
    IF EXISTS (SELECT 1 FROM plan_prices p JOIN plan_prices_seed s USING (plan_id)
        WHERE p.selectable AND p.stripe_price_id <> s.stripe_price_id) THEN
        RAISE EXCEPTION 'plan_prices_seed: another selectable price exists; replacement is not supported';
    END IF;
    IF EXISTS (SELECT 1 FROM plan_prices WHERE livemode <> {str(rows[0][3]).upper()}) THEN
        RAISE EXCEPTION 'plan_prices_seed: environment holds a mapping in the other Stripe mode';
    END IF;
END
$seed$;
INSERT INTO plan_prices
    (stripe_price_id, plan_id, currency, price_cents, billing_interval, livemode, selectable)
SELECT stripe_price_id, plan_id, currency, price_cents, billing_interval, livemode, TRUE
FROM plan_prices_seed
ON CONFLICT (stripe_price_id) DO NOTHING;
DO $verify$
BEGIN
    IF (SELECT count(*) FROM plan_prices p JOIN plan_prices_seed s USING (stripe_price_id)
        WHERE p.selectable) <> {len(rows)} THEN
        RAISE EXCEPTION 'plan_prices_seed: a verified price is not selectable after the seed';
    END IF;
END
$verify$;
COMMIT;
"""


def main(stdin=sys.stdin.buffer, stdout=sys.stdout, stderr=sys.stderr, environ=os.environ):
    if environ.get("NNTUNE_PLAN_PRICES_SEED") != "1":
        print("disabled", file=stderr)
        return 3
    try:
        sql = render(verify(parse(stdin.read(MAX_BYTES + 1))))
    except Refused as refusal:
        print(f"refused: {refusal}", file=stderr)
        return 2
    stdout.write(sql)
    return 0


if __name__ == "__main__":
    sys.exit(main())
