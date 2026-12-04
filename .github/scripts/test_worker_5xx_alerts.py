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

    def test_partial_arm_rolls_back_every_worker_even_if_detaching_one_fails(self):
        scripts = alerts.REQUIRED + alerts.OPTIONAL
        outcomes = [True, False, RuntimeError(), True, True, True, False, False]
        owned = {"bindings": [{"name": alerts.OWNER_VAR, "text": "true"}]}
        with (patch.object(alerts, "api", return_value=owned), patch.object(alerts, "consumer"),
              patch.object(alerts, "attachments", side_effect=outcomes) as mutate):
            with self.assertRaisesRegex(RuntimeError, "Detachment unverified: nntune-api"):
                alerts.arm(None)
        self.assertEqual([call.args for call in mutate.call_args_list],
                         [(script, alerts.CONSUMER, True) for script in scripts[:2]]
                         + [(script, alerts.CONSUMER, False) for script in scripts])


if __name__ == "__main__":
    unittest.main()
