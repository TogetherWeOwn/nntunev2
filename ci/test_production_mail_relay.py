from collections.abc import Callable
import json
import os
import sys
from typing import Any
import unittest

sys.path.insert(0, os.path.dirname(__file__))
import production_mail_relay as relay

OLD = "2" * 40
NEW = "3" * 40
OWNER = "owner@example.invalid"
BEFORE = "11111111-1111-4111-8111-111111111111"
AFTER = "22222222-2222-4222-8222-222222222222"


def live(build: str = OLD, version: str = BEFORE, deployment: str = "d1", **changes: object) -> dict[str, Any]:
    state: dict[str, Any] = {
        "compatibility_date": "2026-10-01", "compatibility_flags": [],
        "observability": json.loads(json.dumps(relay.OBSERVABILITY)),
        "extras": {"placement": {}, "tail_consumers": [], "logpush": False, "limits": None},
        "bindings": [
            {"name": "BUILD_SHA", "type": "plain_text", "text": build},
            {"name": "EMAIL", "type": "send_email", "destination_address": OWNER},
            {"name": "MAIL_RELAY_BEARER", "type": "secret_text"},
            {"name": "MAIL_RELAY_RECIPIENT", "type": "secret_text"},
        ],
        "subdomain": {"enabled": True, "previews_enabled": False}, "domains": [],
        "deployment_id": deployment, "version_id": version,
        "endpoint": "https://nntune-mail-relay.example.workers.dev",
    }
    state.update(changes)
    return state


def api(state: dict[str, Any], percentage: object = 100) -> Callable[..., dict[str, Any]]:
    def fetch(path: str, method: str = "GET", body: dict[str, Any] | None = None) -> dict[str, Any]:
        if method == "POST" and body is not None:
            state["version_id"] = body["versions"][0]["version_id"]
            state["bindings"][0] = {"name": "BUILD_SHA", "type": "plain_text", "text": OLD}
            return {"success": True}
        if path.endswith("/settings"):
            return {"result": {"compatibility_date": state["compatibility_date"], "compatibility_flags": [],
                               "observability": state["observability"], **state["extras"], "bindings": state["bindings"]}}
        if path.endswith("/deployments"):
            return {"result": {"deployments": [{"id": state["deployment_id"],
                                                "versions": [{"version_id": state["version_id"], "percentage": percentage}]}]}}
        if path.endswith("/subdomain") and "/scripts/" in path:
            return {"result": state["subdomain"]}
        if "/workers/domains" in path:
            return {"result": [{"hostname": host} for host in state["domains"]]}
        return {"result": {"subdomain": "example"}}
    return fetch


class RenderAndPlanTests(unittest.TestCase):
    def test_the_config_comes_from_the_live_worker_and_changes_only_the_build(self):
        config = relay.render(live(), NEW, "/work/worker.mjs")
        self.assertEqual(config["vars"], {"BUILD_SHA": NEW})
        self.assertEqual(config["send_email"], [{"name": "EMAIL", "destination_address": OWNER}])
        self.assertEqual(config["observability"], relay.OBSERVABILITY)
        self.assertTrue(config["workers_dev"] and config["preview_urls"] is False)
        lines = relay.plan(live(), config)
        self.assertEqual([line for line in lines if line.startswith("~")], [f"~ BUILD_SHA: {OLD} -> {NEW}"])
        self.assertEqual(sum(line.startswith("= ") for line in lines), 6)
        self.assertNotIn(OWNER, "\n".join(lines))

    def test_a_live_worker_that_is_not_the_expected_relay_is_refused(self):
        for broken in (
            live(bindings=live()["bindings"][:3]),
            live(domains=["mail.example.invalid"]),
            live(subdomain={"enabled": True, "previews_enabled": True}),
            live(observability={**relay.OBSERVABILITY, "enabled": False}),
            live(extras={"placement": {"mode": "smart"}, "tail_consumers": [], "logpush": False, "limits": None}),
            live(extras={"placement": {}, "tail_consumers": [{"service": "x"}], "logpush": False, "limits": None}),
        ):
            with self.assertRaises(relay.Refused):
                relay.render(broken, NEW, "/work/worker.mjs")

    def test_a_config_that_changes_more_than_the_build_is_refused(self):
        config = relay.render(live(), NEW, "/work/worker.mjs")
        for change in ({"vars": {"BUILD_SHA": NEW, "EXTRA": "1"}}, {"compatibility_date": "2027-01-01"},
                       {"send_email": [{"name": "EMAIL", "destination_address": "other@example.invalid"}]},
                       {"routes": ["mail.example.invalid/*"]}, {"preview_urls": True}):
            with self.assertRaises(relay.Refused):
                relay.plan(live(), {**config, **change})

    def test_only_a_full_commit_is_a_release(self):
        with self.assertRaises(relay.Refused):
            relay.render(live(), "abc123", "/work/worker.mjs")


class DeployedStateTests(unittest.TestCase):
    def deployed(self, **changes: object) -> dict[str, Any]:
        return live(build=NEW, version=AFTER, deployment="d2", **changes)

    def test_the_new_version_keeps_everything_but_the_build(self):
        relay.check_after(live(), self.deployed(), NEW)

    def test_a_lost_secret_a_changed_destination_or_a_stale_build_is_caught(self):
        moved = self.deployed()
        moved["bindings"][1] = {"name": "EMAIL", "type": "send_email", "destination_address": "other@example.invalid"}
        for bad in (self.deployed(bindings=self.deployed()["bindings"][:3]), moved,
                    live(build=OLD, version=AFTER, deployment="d2"), live(build=NEW, version=BEFORE, deployment="d1"),
                    self.deployed(compatibility_date="2027-01-01")):
            with self.assertRaises(relay.Refused):
                relay.check_after(live(), bad, NEW)

    def test_reading_the_live_worker_matches_the_double(self):
        self.assertEqual(relay.read_live(api(live()), "a" * 32), live())

    def test_whole_numbers_sent_as_floats_are_the_same_setting(self):
        self.assertEqual(relay.read_live(api(live(), 100.0), "a" * 32), live())
        floats: dict[str, object] = {
            "enabled": True, "head_sampling_rate": 1.0, "redact_query_string": True,
            "logs": {"enabled": True, "head_sampling_rate": 1.0, "invocation_logs": True, "persist": True},
            "traces": {"enabled": True, "head_sampling_rate": 1.0, "persist": True},
        }
        config = relay.render(live(observability=floats), NEW, "/work/worker.mjs")
        relay.plan(live(), config)
        relay.check_after(live(), self.deployed(observability=floats), NEW)

    def test_a_partial_rollout_or_a_lower_sampling_rate_is_refused(self):
        for percentage in (99.5, True, "100", None):
            with self.subTest(percentage=percentage), self.assertRaises(relay.Refused):
                relay.read_live(api(live(), percentage), "a" * 32)
        for rate in (0.5, "1", None):
            with self.subTest(rate=rate), self.assertRaises(relay.Refused):
                relay.check_live(live(observability={**relay.OBSERVABILITY, "head_sampling_rate": rate}))


def response(status, request_id=None, body=b"", **headers):
    values = {"x-request-id": request_id, **headers}
    return status, {key: value for key, value in values.items() if value is not None}, body


class ProbeTests(unittest.TestCase):
    def good(self):
        return (response(401, "a" * 16, json.dumps({"request_id": "a" * 16}).encode()),
                response(204, "b" * 16, **{"x-build-sha": NEW, "x-mail-binding": "present"}),
                response(403, "c" * 16, json.dumps({"request_id": "c" * 16}).encode()))

    def test_the_new_build_answers_with_distinct_references(self):
        relay.check_responses(self.good(), NEW, True)

    def test_a_missing_reference_or_a_stale_build_fails_the_probe(self):
        denied, healthy, refused = self.good()
        for bad, sha in (((response(401, None, b"{}"), healthy, refused), NEW),
                         ((denied, healthy, response(403, "a" * 16, json.dumps({"request_id": "a" * 16}).encode())), NEW),
                         ((denied, healthy, refused), OLD),
                         ((response(200), healthy, refused), NEW)):
            with self.assertRaises(relay.Refused):
                relay.check_responses(bad, sha, True)

    def test_the_baseline_probe_needs_no_reference_on_the_old_build(self):
        old = (response(401), response(204, **{"x-build-sha": OLD, "x-mail-binding": "present"}), response(403))
        relay.check_responses(old, OLD, False)

    def test_the_probe_sends_nothing_to_the_owner_and_retries_while_the_version_propagates(self):
        seen = []
        replies = [
            response(401),
            response(204, **{"x-build-sha": OLD, "x-mail-binding": "present"}),
            response(403),
            *self.good(),
        ]

        def fetch(url, method="GET", headers=None, body=None):
            seen.append((url, method, body))
            return replies.pop(0)

        relay.probe("https://relay.example", "f" * 64, NEW, True, fetch, lambda _: None)
        self.assertEqual(replies, [])
        self.assertEqual(len(seen), 6)
        sends = [body for _, method, body in seen if method == "POST"]
        self.assertTrue(sends and all(body["to"] != OWNER for body in sends))

    def test_a_probe_that_never_passes_is_refused(self):
        with self.assertRaises(relay.Refused):
            relay.probe("https://relay.example", "f" * 64, NEW, True, lambda *a, **k: response(502), lambda _: None)


class BearerlessProbeTests(unittest.TestCase):
    def test_a_bearer_the_relay_refuses_is_reported_and_a_malformed_one_stops_the_lane(self):
        for status, expected in ((204, True), (401, False)):
            self.assertIs(relay.bearer_works("https://r", "a" * 64, lambda *a, **k: response(status)), expected)
        for bearer in ("", "A" * 64, "a" * 63, "a" * 64 + "\n"):
            with self.assertRaises(relay.Refused):
                relay.bearer_works("https://r", bearer, lambda *a, **k: response(204))
        with self.assertRaises(relay.Refused):
            relay.bearer_works("https://r", "a" * 64, lambda *a, **k: response(502))

    def test_the_open_probe_checks_the_refused_health_check_and_the_refused_send(self):
        def good(url, method="GET", headers=None, body=None):
            reference = ("a" if method == "GET" else "b") * 16
            return response(401, reference, json.dumps({"request_id": reference}).encode())
        self.assertEqual(relay.probe_open("https://r", True, good, lambda _: None), "a" * 16)
        old = lambda *a, **k: response(401)
        self.assertIsNone(relay.probe_open("https://r", False, old, lambda _: None))
        for bad in (old, lambda *a, **k: response(204),
                    lambda url, method="GET", headers=None, body=None: good(url, method) if method == "GET" else response(401)):
            with self.assertRaises(relay.Refused):
                relay.probe_open("https://r", True, bad, lambda _: None)
        same = lambda *a, **k: response(401, "c" * 16, json.dumps({"request_id": "c" * 16}).encode())
        with self.assertRaises(relay.Refused):
            relay.probe_open("https://r", True, same, lambda _: None)


class RollbackTests(unittest.TestCase):
    def test_the_recorded_version_is_put_back_and_confirmed(self):
        now = live(build=NEW, version=AFTER, deployment="d2")
        restored = relay.rollback(live(), api(now), "a" * 32, lambda _: None)
        self.assertEqual(now["version_id"], BEFORE)
        self.assertEqual(restored["version_id"], BEFORE)

    def test_a_transient_refusal_of_the_restore_is_retried(self):
        now = live(build=NEW, version=AFTER, deployment="d2")
        inner, posts = api(now), []

        def flaky(path, method="GET", body=None):
            if method == "POST":
                posts.append(1)
                if len(posts) < 3:
                    raise relay.Refused("HTTP 503")
            return inner(path, method, body)
        self.assertEqual(relay.rollback(live(), flaky, "a" * 32, lambda _: None)["version_id"], BEFORE)

    def test_a_rollback_that_cannot_be_confirmed_is_refused(self):
        now = live(build=NEW, version=AFTER, deployment="d2")
        inner = api(now)

        def stuck(path, method="GET", body=None):
            return {"success": True} if method == "POST" else inner(path, method, body)
        with self.assertRaises(relay.Refused):
            relay.rollback(live(), stuck, "a" * 32, lambda _: None)

    def test_a_record_written_by_hand_from_the_runbook_restores_the_version(self):
        now = live(build=NEW, version=AFTER, deployment="d2")
        record = {"version_id": BEFORE, "bindings": live()["bindings"]}
        self.assertEqual(relay.rollback(record, api(now), "a" * 32, lambda _: None)["version_id"], BEFORE)

    def test_a_lost_reply_fails_the_restore_though_the_old_version_serves(self):
        now = live(build=NEW, version=AFTER, deployment="d2")
        inner = api(now)

        def lost(path, method="GET", body=None):
            answer = inner(path, method, body)
            if method == "POST":
                raise TimeoutError
            return answer
        with self.assertRaises(OSError):
            relay.rollback(live(), lost, "a" * 32, lambda _: None)
        self.assertEqual(relay.read_live(inner, "a" * 32)["version_id"], BEFORE)

    def test_malformed_outside_json_raises_refused_naming_field(self):
        with self.assertRaisesRegex(relay.Refused, "missing required field 'result'"):
            relay.read_live(lambda *_a, **_k: {}, "a" * 32)
        with self.assertRaisesRegex(relay.Refused, "missing required field 'version_id'"):
            relay.rollback({"bindings": live()["bindings"]}, api(live()), "a" * 32, lambda _: None)
        _denied, healthy, refused = ProbeTests().good()
        for bad_body in (b"null", b"[]", b"{not-json"):
            with self.subTest(body=bad_body), self.assertRaisesRegex(relay.Refused, "relay error body"):
                relay.check_responses((response(401, "a" * 16, bad_body), healthy, refused), NEW, True)
        with self.assertRaisesRegex(relay.Refused, "relay error body"):
            relay.probe_open("https://r", True, lambda *a, **k: response(401, "a" * 16, b"null"), lambda _: None)


if __name__ == "__main__":
    unittest.main()
