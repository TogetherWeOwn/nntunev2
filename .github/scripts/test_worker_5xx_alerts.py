import unittest
from unittest.mock import patch
from urllib.error import HTTPError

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
        owned = {"bindings": [{"name": alerts.OWNER_VAR, "text": "true"}]}

        def mutate_attachment(script, _, enabled):
            if (script, enabled) in {("nntune-stream", True), ("nntune-api", False)}:
                raise RuntimeError()
            return script in alerts.REQUIRED

        with (patch.object(alerts, "api", return_value=owned), patch.object(alerts, "consumer"),
              patch.object(alerts, "attachments", side_effect=mutate_attachment) as mutate):
            with self.assertRaisesRegex(RuntimeError, "Detachment unverified: nntune-api"):
                alerts.arm(None)
        self.assertEqual([call.args for call in mutate.call_args_list],
                         [(script, alerts.CONSUMER, True) for script in scripts[:3]]
                         + [(script, alerts.CONSUMER, False) for script in scripts])

    def test_arm_requires_the_production_mail_relay(self):
        with patch.object(alerts, "api", return_value={}) as client:
            client.side_effect = [None] + [{}] * (len(alerts.REQUIRED) - 1) + [RuntimeError("mail unavailable")]
            with patch.object(alerts, "consumer") as deploy:
                with self.assertRaisesRegex(RuntimeError, "mail unavailable"):
                    alerts.arm(None)
            self.assertEqual(client.call_args.args, ("GET", "scripts/nntune-mail-relay/script-settings"))
            self.assertFalse(client.call_args.kwargs["missing"])
            deploy.assert_not_called()

    def test_probe_uses_a_dedicated_user_agent(self):
        with patch.object(alerts, "OPEN") as open_url:
            response = open_url.return_value.__enter__.return_value
            response.status = 204
            response.read.return_value = b""
            self.assertEqual(alerts.probe("https://proof.example.workers.dev", "synthetic", "/"), (204, b""))
            request = open_url.call_args.args[0]
            self.assertEqual(request.get_header("User-agent"), "NNTuneAlertProof/1.0")
            self.assertEqual(request.get_header("Authorization"), "Bearer synthetic")

    def test_probe_reports_a_denied_request_without_retrying(self):
        origin = "https://proof.example.workers.dev"
        denied = HTTPError(f"{origin}/", 403, "Forbidden", None, None)
        with patch.object(alerts, "OPEN", side_effect=denied) as open_url:
            with self.assertRaisesRegex(RuntimeError, r"denied the proof request at / \(HTTP 403\)"):
                alerts.wait_for(lambda: alerts.probe(origin, "synthetic", "/"), 60, "Proof failed")
            open_url.assert_called_once()


if __name__ == "__main__":
    unittest.main()
