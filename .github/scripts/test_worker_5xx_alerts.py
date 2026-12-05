import unittest
from unittest.mock import patch
from urllib.error import HTTPError

import worker_5xx_alerts as alerts


OWNED = {"bindings": [{"name": alerts.OWNER_VAR, "text": "true"}]}


class AttachmentsTest(unittest.TestCase):
    def test_existing_canary_stops_both_arm_paths_before_deploy(self):
        active = {"bindings": [*OWNED["bindings"], {"name": alerts.CONFIG, "type": "secret_text"}]}
        with (patch.object(alerts, "api", side_effect=[active, active, {"schedules": []}]),
              patch.object(alerts, "consumer") as deploy):
            with self.assertRaisesRegex(RuntimeError, "active playback canary"):
                alerts.arm(None)
            with self.assertRaisesRegex(RuntimeError, "already enabled"):
                alerts.production_canary(None, "canary-arm", "a" * 40)
        deploy.assert_not_called()

    def test_canary_disarm_rejects_stale_schedule(self):
        with patch.object(alerts, "api", side_effect=[None, None, {"schedules": [{"cron": alerts.CRON}]}]):
            with self.assertRaisesRegex(RuntimeError, "did not clear"):
                alerts.disarm_canary()

    def test_canary_staging_cleans_up_after_failed_deploy(self):
        with (patch.object(alerts, "api", side_effect=[None, OWNED]),
              patch.dict(alerts.os.environ, {alerts.CONFIG: "test"}),
              patch.object(alerts, "consumer", side_effect=RuntimeError("deploy failed")),
              patch.object(alerts, "delete_proof_worker") as cleanup):
            with self.assertRaisesRegex(RuntimeError, "deploy failed"):
                alerts.stage_canary(None, "a" * 40)
        cleanup.assert_called_once_with(alerts.STAGE)

    def test_canary_failed_readback_rolls_back_without_redeploying(self):
        schedules = {"schedules": []}
        with (patch.dict(alerts.os.environ, {alerts.CONFIG: "test"}),
              patch.object(alerts, "consumer") as deploy,
              patch.object(alerts, "api", side_effect=[OWNED, schedules, OWNED, schedules,
                                                      None, None, schedules, OWNED]) as client):
            with self.assertRaisesRegex(RuntimeError, "schedule readback"):
                alerts.production_canary(None, "canary-arm", "a" * 40)
        deploy.assert_called_once()
        writes = [call.args for call in client.call_args_list if call.args[0] != "GET"]
        self.assertEqual(writes, [("PUT", f"scripts/{alerts.CONSUMER}/schedules", []),
                                  ("DELETE", f"scripts/{alerts.CONSUMER}/secrets/{alerts.CONFIG}")])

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

        def mutate_attachment(script, _, enabled):
            if (script, enabled) in {("nntune-stream", True), ("nntune-api", False)}:
                raise RuntimeError()
            return script in alerts.REQUIRED

        with (patch.object(alerts, "api", side_effect=[OWNED, None, *([{}] * len(scripts)), None]),
              patch.object(alerts, "consumer"),
              patch.object(alerts, "attachments", side_effect=mutate_attachment) as mutate):
            with self.assertRaisesRegex(RuntimeError, "Rollback unverified: nntune-api"):
                alerts.arm(None)
        self.assertEqual([call.args for call in mutate.call_args_list],
                         [(script, alerts.CONSUMER, True) for script in scripts[:3]]
                         + [(script, alerts.CONSUMER, False) for script in scripts])

    def test_arm_requires_the_production_mail_relay(self):
        with patch.object(alerts, "api", return_value={}) as client:
            client.side_effect = [None, None] + [{}] * (len(alerts.REQUIRED) - 1) + [RuntimeError("mail unavailable")]
            with patch.object(alerts, "consumer") as deploy:
                with self.assertRaisesRegex(RuntimeError, "mail unavailable"):
                    alerts.arm(None)
            self.assertEqual(client.call_args.args, ("GET", "scripts/nntune-mail-relay/script-settings"))
            self.assertFalse(client.call_args.kwargs["missing"])
            deploy.assert_not_called()

    def test_failed_production_proof_rolls_back_attachments(self):
        settings = [None, None, *([{}] * len(alerts.REQUIRED + alerts.OPTIONAL))]
        with (patch.object(alerts, "api", side_effect=settings), patch.object(alerts, "consumer"),
              patch.object(alerts, "attachments", return_value=True),
              patch.object(alerts, "proof", side_effect=RuntimeError("Delivery missing")) as proof,
              patch.object(alerts, "disarm") as disarm):
            with self.assertRaisesRegex(RuntimeError, "Delivery missing"):
                alerts.arm(None)
        proof.assert_called_once_with(None, production=True)
        disarm.assert_called_once_with()

    def test_production_proof_sends_one_503_and_cleans_up_only_the_producer(self):
        script = alerts.PRODUCTION_PROOF
        path = f"scripts/{script}"
        old = b"1796445800000"
        new = b"1796446100000"

        def wait_for(check, _, failure):
            for _ in range(2):
                if receipt := check():
                    return receipt
            raise RuntimeError(failure)

        with (patch.object(alerts, "api", side_effect=[{"subdomain": "test"}, None, OWNED, None, None]) as api,
              patch.object(alerts, "deploy") as deploy,
              patch.object(alerts, "attachments", return_value=True) as attach,
              patch.object(alerts, "wait_for", side_effect=wait_for),
              patch.object(alerts, "probe", side_effect=[
                  (204, b""), (200, old), (503, b""), (200, old), (200, new),
              ]) as probe, patch("builtins.print") as output):
            alerts.proof(None, production=True)
        deploy.assert_called_once()
        attach.assert_called_once_with(script, alerts.CONSUMER, True)
        self.assertEqual([call.args[-1] for call in probe.call_args_list],
                         ["/", "/receipt", "/burst", "/receipt", "/receipt"])
        self.assertEqual([call.args for call in api.call_args_list], [
            ("GET", "subdomain"), ("GET", f"{path}/settings"),
            ("GET", f"{path}/settings"), ("DELETE", path),
            ("GET", f"{path}/settings"),
        ])
        self.assertIn(new.decode(), output.call_args_list[0].args[0])

    def test_existing_production_probe_stops_arm_before_deploy(self):
        with (patch.object(alerts, "api", side_effect=[None, OWNED]),
              patch.object(alerts, "consumer") as consumer):
            with self.assertRaisesRegex(RuntimeError, "Run disarm before arming"):
                alerts.arm(None)
        consumer.assert_not_called()

    def test_disarm_refuses_to_delete_an_unowned_production_probe(self):
        with (patch.object(alerts, "attachments", return_value=True),
              patch.object(alerts, "api", return_value={}) as api):
            with self.assertRaisesRegex(RuntimeError, rf"Rollback unverified: {alerts.PRODUCTION_PROOF}"):
                alerts.disarm()
        api.assert_called_once_with("GET", f"scripts/{alerts.PRODUCTION_PROOF}/settings", missing=True)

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
