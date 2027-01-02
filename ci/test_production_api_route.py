import io
import os
import sys
import unittest
from unittest.mock import patch

sys.path.insert(0, os.path.dirname(__file__))
import production_api_route as route

PATTERN = "stream.nntune.com/v1/art/*"


def fake(rows: object):
    calls: list[tuple[str, str, dict[str, object] | None]] = []

    def send(method: str, path: str, body: dict[str, object] | None = None) -> object:
        calls.append((method, path, body))
        return rows if method == "GET" else {"id": "new"}

    return send, calls


class ApiRouteTests(unittest.TestCase):
    def test_a_missing_route_is_added_alone(self) -> None:
        send, calls = fake([{"pattern": "nntune.com/v1/*", "script": "nntune-api"}])
        self.assertEqual(route.ensure_route("zone", PATTERN, send), "created")
        self.assertEqual(
            calls[-1],
            ("POST", "/zones/zone/workers/routes", {"pattern": PATTERN, "script": "nntune-api"}),
        )
        self.assertEqual([call[0] for call in calls], ["GET", "POST"])

    def test_an_existing_route_is_left_alone(self) -> None:
        send, calls = fake([{"pattern": PATTERN, "script": "nntune-api"}])
        self.assertEqual(route.ensure_route("zone", PATTERN, send), "present")
        self.assertEqual([call[0] for call in calls], ["GET"])

    def test_a_route_owned_by_another_worker_is_refused(self) -> None:
        send, calls = fake([{"pattern": PATTERN, "script": "nntune-web"}])
        with self.assertRaises(SystemExit):
            route.ensure_route("zone", PATTERN, send)
        self.assertEqual([call[0] for call in calls], ["GET"])

    def test_unrelated_route_without_script_is_ignored_and_unbound_match_is_refused(self) -> None:
        send, calls = fake([{"pattern": "nntune.com/disabled/*"}])
        self.assertEqual(route.ensure_route("zone", PATTERN, send), "created")
        self.assertEqual([call[0] for call in calls], ["GET", "POST"])

        send_unbound, calls_unbound = fake([{"pattern": PATTERN}])
        with self.assertRaises(SystemExit):
            route.ensure_route("zone", PATTERN, send_unbound)
        self.assertEqual([call[0] for call in calls_unbound], ["GET"])

    def test_malformed_route_raises_value_error_naming_field(self) -> None:
        send, _ = fake([{"script": "nntune-api"}])
        with self.assertRaisesRegex(ValueError, "missing required field 'pattern'"):
            route.ensure_route("zone", PATTERN, send)

    def test_call_refuses_http_200_error_envelope_and_missing_result(self) -> None:
        with patch.dict(os.environ, {"CLOUDFLARE_API_TOKEN": "tok"}):
            with patch.object(route.urllib.request, "urlopen", return_value=io.BytesIO(b'{"success": false}')):
                with self.assertRaises(SystemExit):
                    route.call("GET", "/zones/z/workers/routes")
            with patch.object(route.urllib.request, "urlopen", return_value=io.BytesIO(b'{"success": true}')):
                with self.assertRaisesRegex(ValueError, "missing required field 'result'"):
                    route.call("GET", "/zones/z/workers/routes")


if __name__ == "__main__":
    unittest.main()
