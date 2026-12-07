import os
import sys
import unittest

sys.path.insert(0, os.path.dirname(__file__))
import production_subsonic_route as route


def fake(rows):
    calls = []

    def send(method, path, body=None):
        calls.append((method, path, body))
        return rows if method == "GET" else {"id": "new"}

    return send, calls


class SubsonicRouteTests(unittest.TestCase):
    def test_a_missing_route_is_added_alone(self):
        send, calls = fake([{"pattern": "nntune.com/v1/*", "script": "nntune-api"}])
        self.assertEqual(route.ensure_route("zone", send), "created")
        self.assertEqual(calls[-1], ("POST", "/zones/zone/workers/routes",
                                     {"pattern": "nntune.com/rest/*", "script": "nntune-api"}))
        self.assertEqual([call[0] for call in calls], ["GET", "POST"])

    def test_an_existing_route_is_left_alone(self):
        send, calls = fake([{"pattern": "nntune.com/rest/*", "script": "nntune-api"}])
        self.assertEqual(route.ensure_route("zone", send), "present")
        self.assertEqual([call[0] for call in calls], ["GET"])

    def test_a_route_owned_by_another_worker_is_refused(self):
        send, calls = fake([{"pattern": "nntune.com/rest/*", "script": "nntune-web"}])
        with self.assertRaises(SystemExit):
            route.ensure_route("zone", send)
        self.assertEqual([call[0] for call in calls], ["GET"])


if __name__ == "__main__":
    unittest.main()
