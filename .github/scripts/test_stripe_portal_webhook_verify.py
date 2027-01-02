import io
import json
import pathlib
import re
import unittest
from typing import TypedDict

import stripe_portal_webhook_verify as verify


ROOT = pathlib.Path(__file__).resolve().parents[2]
PORTAL = "bpc_1Fixture"
URL = "https://staging.nntune.com/v1/billing/webhook"


class Webhook(TypedDict):
    id: str
    object: str
    livemode: bool
    status: str
    api_version: str
    url: str
    enabled_events: list[str]


class Evidence(TypedDict):
    environment: str
    expected_portal: str
    portal: dict[str, object]
    webhook: Webhook


def evidence() -> Evidence:
    return {
        "environment": "staging", "expected_portal": PORTAL,
        "portal": {
            "id": PORTAL, "object": "billing_portal.configuration", "active": True,
            "livemode": False,
            "features": {
                "subscription_update": {"enabled": False, "products": None},
                "subscription_cancel": {"enabled": True, "mode": "at_period_end"},
                "payment_method_update": {"enabled": True},
            },
        },
        "webhook": {
            "id": "we_1Fixture", "object": "webhook_endpoint", "livemode": False,
            "status": "enabled", "api_version": "2024-12-18.acacia", "url": URL,
            "enabled_events": ["invoice.paid", "checkout.session.completed",
                               "customer.subscription.updated",
                               "customer.subscription.deleted"],
        },
    }


def run(raw, flag="1"):
    out, err = io.StringIO(), io.StringIO()
    environ = {"NNTUNE_STRIPE_CONFIG_VERIFY": flag} if flag else {}
    code = verify.main(io.BytesIO(raw), out, err, environ)
    return code, out.getvalue(), err.getvalue()


def refused(mutate):
    data = evidence()
    mutate(data)
    code, out, err = run(json.dumps(data).encode())
    assert code == 2 and out == "", (code, out, err)
    return err.strip().removeprefix("refused: ")


def repo_text(path):
    return (ROOT / path).read_text(encoding="utf-8")


class VerifyTest(unittest.TestCase):
    def test_disabled_without_flag(self):
        for flag in ("", "0", "true"):
            self.assertEqual(run(json.dumps(evidence()).encode(), flag), (3, "", "disabled\n"))

    def test_accepts_matching_evidence_and_prints_only_a_fixed_line(self):
        self.assertEqual(run(json.dumps(evidence()).encode()), (0, "verified: staging\n", ""))

    def test_portal_refusals(self):
        def feat(name, key, value):
            return lambda d: d["portal"]["features"][name].__setitem__(key, value)

        cases = {
            "portal_id": lambda d: d["portal"].__setitem__("id", "bpc_1Other"),
            "portal_mode": lambda d: d["portal"].__setitem__("livemode", True),
            "portal_inactive": lambda d: d["portal"].__setitem__("active", False),
            "portal_plan_change": feat("subscription_update", "enabled", True),
            "portal_cancel_mode": feat("subscription_cancel", "mode", "immediately"),
        }
        for code, mutate in cases.items():
            with self.subTest(code):
                self.assertEqual(refused(mutate), code)
        self.assertEqual(refused(feat("subscription_cancel", "enabled", False)), "portal_cancel_mode")
        for off in (None, 0, "false", "", []):
            self.assertEqual(refused(feat("subscription_update", "enabled", off)),
                             "portal_plan_change")
        for flag in (None, 1, "true", [], 0):
            self.assertEqual(refused(lambda d: d["portal"].__setitem__("active", flag)),
                             "portal_inactive")
            self.assertEqual(refused(feat("subscription_cancel", "enabled", flag)),
                             "portal_cancel_mode")
        for mode in (0, 1, "false", None):
            self.assertEqual(refused(lambda d: d["portal"].__setitem__("livemode", mode)), "portal_mode")
            self.assertEqual(refused(lambda d: d["webhook"].__setitem__("livemode", mode)), "webhook_mode")
        self.assertEqual(refused(lambda d: d["portal"].__setitem__("object", "billing_portal.session")),
                         "portal_id")
        self.assertEqual(refused(lambda d: d["webhook"].__setitem__("object", "event")), "webhook_shape")
        self.assertEqual(refused(lambda d: d["webhook"].__setitem__("id", "we_1x-y")), "webhook_shape")
        self.assertEqual(refused(lambda d: d["portal"]["features"].pop("subscription_update")),
                         "portal_features")
        self.assertEqual(refused(lambda d: d["portal"].__setitem__("features", [])), "portal_features")
        self.assertEqual(refused(lambda d: d.__setitem__("portal", [])), "portal_shape")

    def test_webhook_refusals(self):
        cases = {
            "webhook_mode": ("livemode", True),
            "webhook_disabled": ("status", "disabled"),
            "webhook_api_version": ("api_version", "2025-01-27.acacia"),
            "webhook_url": ("url", URL + "?x=1"),
            "webhook_shape": ("id", "evt_1"),
            "webhook_events": ("enabled_events", ["*"]),
        }
        for code, (key, value) in cases.items():
            with self.subTest(code):
                self.assertEqual(refused(lambda d: d["webhook"].__setitem__(key, value)), code)
        for url in ("http://staging.nntune.com/v1/billing/webhook",
                    "https://staging.nntune.com/v1/billing/webhook#f",
                    "https://staging.nntune.com:8443/v1/billing/webhook",
                    "https://evil.example/v1/billing/webhook",
                    "https://staging.nntune.com/v1/billing/webhook/"):
            self.assertEqual(refused(lambda d: d["webhook"].__setitem__("url", url)), "webhook_url")
        base = evidence()["webhook"]["enabled_events"]
        for events in (base[:3], base + ["charge.refunded"], base + [base[0]], base[:2] * 2,
                       [1, 2, 3], None):
            self.assertEqual(refused(lambda d: d["webhook"].__setitem__("enabled_events", events)),
                             "webhook_events")
        self.assertEqual(refused(lambda d: d["webhook"].pop("api_version")), "webhook_api_version")
        self.assertEqual(refused(lambda d: d.__setitem__("webhook", None)), "webhook_shape")

    def test_evidence_and_input_refusals(self):
        self.assertEqual(refused(lambda d: d.__setitem__("environment", "production")),
                         "environment_not_admitted")
        for bad in (["staging"], {"a": 1}, None, 1):
            self.assertEqual(refused(lambda d: d.__setitem__("environment", bad)),
                             "environment_not_admitted")
        self.assertEqual(refused(lambda d: d.__setitem__("expected_portal", "bpc_")), "expected_portal")
        self.assertEqual(refused(lambda d: d.__setitem__("expected_portal", PORTAL + "-x")),
                         "expected_portal")
        self.assertEqual(refused(lambda d: d.__setitem__("extra", 1)), "evidence_fields")
        self.assertEqual(refused(lambda d: d.pop("webhook")), "evidence_fields")
        self.assertEqual(refused(lambda d: d["webhook"].__setitem__("secret", "whsec_x")),
                         "secret_in_evidence")
        self.assertEqual(refused(lambda d: d["portal"]["features"].__setitem__(
            "nested", {"a": [{"client_secret": "x"}]})), "secret_in_evidence")
        self.assertEqual(refused(lambda d: d["webhook"].__setitem__("Secret", "x")),
                         "secret_in_evidence")
        deep = current = {}
        for _ in range(12):
            current["a"] = {}
            current = current["a"]
        self.assertEqual(refused(lambda d: d["portal"].__setitem__("deep", deep)), "too_deep")
        raw = json.dumps(evidence())
        for payload, code in (
            (b"x" * (verify.MAX_BYTES + 1), "too_large"),
            (b"[" * 10000 + b"]" * 10000, "invalid_json"), (b"[" * 60000, "invalid_json"),
            (b"[]", "invalid_json"), (b"\xff", "invalid_json"), (b"{", "invalid_json"),
            (raw.replace('"status"', '"status": "enabled", "status"').encode(), "duplicate_key"),
        ):
            with self.subTest(code):
                self.assertEqual(run(payload), (2, "", f"refused: {code}\n"))

    def test_refusals_never_echo_evidence_values(self):
        data = evidence()
        data["webhook"]["url"] = "https://leak.example/path-secret-marker"
        _, out, err = run(json.dumps(data).encode())
        self.assertNotIn("leak.example", out + err)

    def test_constants_match_the_worker_and_docs(self):
        stripe = repo_text("workers/api/src/stripe.rs")
        self.assertIn(f'pub const STRIPE_API_VERSION: &str = "{verify.API_VERSION}";', stripe)
        handlers = repo_text("workers/api/src/handlers.rs")
        path = re.search(r'BILLING_WEBHOOK_PATH: &str = "([^"]+)"', handlers).group(1)
        self.assertEqual(verify.ENVIRONMENTS["staging"][1], "https://staging.nntune.com" + path)
        handled = re.findall(r'event\.event_type == "([^"]+)"', handlers.split("#[cfg(test)]")[0])
        self.assertEqual(sorted(set(handled)), list(verify.EVENTS))
        docs = repo_text("docs/paid-invite-acceptance.md")
        for event in verify.EVENTS:
            self.assertIn(f"`{event}`", docs)
        self.assertIn("stripe_portal_webhook_verify.py", docs)


if __name__ == "__main__":
    unittest.main()
