import unittest
from unittest.mock import patch

import worker_5xx_alerts as alerts


class AttachmentsTest(unittest.TestCase):
    def test_round_trip_preserves_other_consumers(self):
        other = {"service": "other", "environment": "production"}
        settings = {"tail_consumers": [other]}

        def api(method, path, body=None, **_):
            self.assertEqual(path, "scripts/nntune-api/script-settings")
            if method == "PATCH":
                self.assertEqual(set(body), {"tail_consumers"})
                settings.update(body)
            return settings

        with patch.object(alerts, "api", side_effect=api) as client:
            self.assertTrue(alerts.attachments("nntune-api", alerts.CONSUMER, True))
            self.assertEqual(settings["tail_consumers"], [other, {"service": alerts.CONSUMER}])
            self.assertTrue(alerts.attachments("nntune-api", alerts.CONSUMER, False))
            self.assertEqual(settings["tail_consumers"], [other])
            self.assertEqual(client.call_count, 6)

    def test_disarm_attempts_all_workers_after_error(self):
        with patch.object(alerts, "attachments", side_effect=[RuntimeError(), True, True, True, False, False]) as mutate:
            with self.assertRaisesRegex(RuntimeError, "nntune-api"):
                alerts.disarm()
        self.assertEqual([call.args[0] for call in mutate.call_args_list], list(alerts.REQUIRED + alerts.OPTIONAL))


if __name__ == "__main__":
    unittest.main()
