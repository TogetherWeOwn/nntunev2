import os
import sys
import unittest

sys.path.insert(0, os.path.dirname(__file__))
import production_api_route as route

PATTERN = "stream.nntune.com/v1/art/*"


def fake(rows):
    calls = []

    def send(method, path, body=None):
        calls.append((method, path, body))
        return rows if method == "GET" else {"id": "new"}

    return send, calls


class ApiRouteTests(unittest.TestCase):
    def test_a_missing_route_is_added_alone(self):
        send, calls = fake([{"pattern": "nntune.com/v1/*", "script": "nntune-api"}])
        self.assertEqual(route.ensure_route("zone", PATTERN, send), "created")
        self.assertEqual(calls[-1], ("POST", "/zones/zone/workers/routes",
                                     {"pattern": PATTERN, "script": "nntune-api"}))
        self.assertEqual([call[0] for call in calls], ["GET", "POST"])

    def test_an_existing_route_is_left_alone(self):
        send, calls = fake([{"pattern": PATTERN, "script": "nntune-api"}])
        self.assertEqual(route.ensure_route("zone", PATTERN, send), "present")
        self.assertEqual([call[0] for call in calls], ["GET"])

    def test_a_route_owned_by_another_worker_is_refused(self):
        send, calls = fake([{"pattern": PATTERN, "script": "nntune-web"}])
        with self.assertRaises(SystemExit):
            route.ensure_route("zone", PATTERN, send)
        self.assertEqual([call[0] for call in calls], ["GET"])


if __name__ == "__main__":
    unittest.main()
