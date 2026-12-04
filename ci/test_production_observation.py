from datetime import datetime, timedelta, timezone
import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest

from production_observation import Refused, validate_observation


def fixture(*, start_hour=12, run_attempt="2", smoke_job_id="456"):
    start = datetime(2026, 10, 1, start_hour, tzinfo=timezone.utc)

    def utc(minute):
        return (start + timedelta(minutes=minute)).strftime("%Y-%m-%dT%H:%M:%SZ")

    candidate = {"sha": "a" * 40, "api_sha": "b" * 40, "run_id": "123", "run_attempt": run_attempt,
                 "promoted_version_id": "12345678-1234-1234-1234-123456789abc",
                 "deployment_id": "12345678-1234-1234-1234-123456789def"}
    smoke = {key: value for key, value in candidate.items() if key != "api_sha"}
    smoke.update(outcome="success", completed_at=utc(0), allocation_percent=100,
                 evidence=f"https://github.com/TogetherWeOwn/nntunev2/actions/runs/123/job/{smoke_job_id}")
    policy = {"recorded_at": utc(-5), "evidence": "#evidence-error-policy"}
    pins = {"schema": 1, "candidate": candidate, "final_smoke": smoke, "error_policy": policy}
    assignment = {"from": utc(0), "through": utc(35), "recovery_access": "confirmed"}
    watch = {"schema": 1, "run_id": "123", "run_attempt": run_attempt, "error_policy_evidence": policy["evidence"],
             "watcher": {**assignment, "name": "watcher", "evidence": "#evidence-primary"},
             "backup": {**assignment, "name": "backup", "evidence": "#evidence-backup"},
             "closed_at": utc(30), "result": "satisfied", "samples": []}
    for minute in range(0, 31, 5):
        watch["samples"].append({
            "observed_at": utc(minute), "web_sha": "a" * 40, "api_sha": "b" * 40,
            "promoted_version_id": candidate["promoted_version_id"], "deployment_id": candidate["deployment_id"],
            "allocation_percent": 100, "evidence": f"#evidence-readback-{minute}",
            "readbacks": {"health": "passed", "readiness": "passed", "authorized_playback": "passed",
                          "expected_denials": "passed", "web_errors": "within-threshold",
                          "api_errors": "within-threshold", "stream_errors": "within-threshold"},
        })
    return pins, watch


class ProductionObservationTests(unittest.TestCase):
    def test_missing_provider_identity_sentinel_cannot_be_pinned(self):
        for field in ("promoted_version_id", "deployment_id"):
            with self.subTest(field=field):
                pins, watch = fixture()
                for row in (pins["candidate"], pins["final_smoke"], *watch["samples"]):
                    row[field] = "00000000-0000-0000-0000-000000000000"
                with self.assertRaisesRegex(Refused, "^invalid candidate identity$"):
                    validate_observation(pins, watch)

    def test_missing_build_sentinel_cannot_be_pinned(self):
        for pin, deployed in (("sha", "web_sha"), ("api_sha", "api_sha")):
            with self.subTest(pin=pin):
                pins, watch = fixture()
                missing = "0" * 40
                pins["candidate"][pin] = missing
                if pin == "sha":
                    pins["final_smoke"][pin] = missing
                for sample in watch["samples"]:
                    sample[deployed] = missing
                with self.assertRaisesRegex(Refused, "^invalid candidate identity$"):
                    validate_observation(pins, watch)

    def test_cli_refuses_an_earlier_healthy_window_for_the_same_build(self):
        _, earlier_watch = fixture()
        pins, fresh_watch = fixture(start_hour=13, run_attempt="3", smoke_job_id="789")
        replayed_samples = {**fresh_watch, "samples": earlier_watch["samples"]}
        cases = (
            ("fresh watch", fresh_watch, (0, "Production observation evidence satisfied\n", "")),
            ("earlier attempt", earlier_watch,
             (1, "", "Production observation refused: watch run or attempt mismatch\n")),
            ("earlier samples in current watch", replayed_samples,
             (1, "", "Production observation refused: opening readback missed its deadline\n")),
        )
        script = Path(__file__).with_name("production_observation.py")
        with TemporaryDirectory(prefix="nntune-observation-") as directory:
            pin_file = Path(directory) / "pins.json"
            watch_file = Path(directory) / "watch.json"
            pin_file.write_text(json.dumps(pins))
            for label, watch, expected in cases:
                with self.subTest(case=label):
                    watch_file.write_text(json.dumps(watch))
                    result = subprocess.run([sys.executable, "-B", script, pin_file, watch_file],
                                            capture_output=True, text=True, check=False)
                    self.assertEqual((result.returncode, result.stdout, result.stderr), expected)

    def test_cli_refuses_a_same_build_deployment_change_at_close(self):
        pins, watch = fixture()
        closing_sample = watch["samples"][-1]
        cases = (
            (pins["candidate"]["deployment_id"], (0, "Production observation evidence satisfied\n", "")),
            ("12345678-1234-4234-8234-123456789fed",
             (1, "", "Production observation refused: serving identity drift\n")),
        )
        script = Path(__file__).with_name("production_observation.py")
        with TemporaryDirectory(prefix="nntune-observation-") as directory:
            pin_file = Path(directory) / "pins.json"
            watch_file = Path(directory) / "watch.json"
            pin_file.write_text(json.dumps(pins))
            for deployment_id, expected in cases:
                with self.subTest(deployment_id=deployment_id):
                    closing_sample["deployment_id"] = deployment_id
                    watch_file.write_text(json.dumps(watch))
                    result = subprocess.run([sys.executable, "-B", script, pin_file, watch_file],
                                            capture_output=True, text=True, check=False)
                    self.assertEqual((result.returncode, result.stdout, result.stderr), expected)

    def test_complete_healthy_window_and_later_close_with_coverage(self):
        pins, watch = fixture()
        validate_observation(pins, watch)
        watch["samples"][0]["observed_at"] = "2026-10-01T12:00:03Z"
        validate_observation(pins, watch)
        watch["closed_at"] = "2026-10-01T12:35:00+00:00"
        watch["samples"].append({**watch["samples"][-1], "observed_at": watch["closed_at"],
                                 "evidence": "#evidence-readback-35"})
        validate_observation(pins, watch)

    def test_healthy_samples_stop_short_of_declared_close(self):
        pins, watch = fixture()
        # Moving only the final readback earlier keeps the count and valid cadence.
        closing_sample = watch["samples"][-1]
        closing_sample["observed_at"] = "2026-10-01T12:29:59.999999Z"
        with self.assertRaisesRegex(Refused, "^closing readback is missing$"):
            validate_observation(pins, watch)

        closing_sample["observed_at"] = watch["closed_at"]
        validate_observation(pins, watch)

    def test_start_requires_successful_pinned_final_smoke(self):
        for field, value in (("outcome", "failure"), ("sha", "c" * 40), ("run_attempt", "1"),
                             ("evidence", "https://github.com/TogetherWeOwn/nntunev2/actions/runs/999/job/456"),
                             ("allocation_percent", 50), ("deployment_id", "missing"),
                             ("completed_at", "2026-10-01T11:59:00Z"),
                             ("completed_at", "2026-10-01T12:01:00Z"),
                             ("completed_at", "2026-10-01T12:00:00")):
            with self.subTest(field=field, value=value):
                pins, watch = fixture()
                pins["final_smoke"][field] = value
                with self.assertRaises(Refused):
                    validate_observation(pins, watch)
        pins, watch = fixture()
        del pins["final_smoke"]
        with self.assertRaises(Refused):
            validate_observation(pins, watch)

    def test_opening_readback_must_follow_smoke_before_first_cadence_deadline(self):
        pins, watch = fixture()
        watch["samples"].insert(0, {**watch["samples"][0], "observed_at": "2026-10-01T11:59:59Z"})
        with self.assertRaisesRegex(Refused, "opening readback missed its deadline"):
            validate_observation(pins, watch)
        pins, watch = fixture()
        watch["samples"].pop(0)
        with self.assertRaisesRegex(Refused, "opening readback missed its deadline"):
            validate_observation(pins, watch)

    def test_missing_or_invalid_coverage_fails_closed(self):
        cases = (
            lambda pins, watch: watch.pop("backup"),
            lambda pins, watch: watch["backup"].update(name="WATCHER"),
            lambda pins, watch: watch["backup"].update(recovery_access="unknown"),
            lambda pins, watch: watch["watcher"].update(**{"from": "2026-10-01T12:00:01Z"}),
            lambda pins, watch: watch["backup"].update(through="2026-10-01T12:29:59Z"),
            lambda pins, watch: watch.update(run_attempt="1"),
            lambda pins, watch: watch.update(error_policy_evidence="#evidence-other-policy"),
            lambda pins, watch: pins["error_policy"].update(recorded_at="2026-10-01T12:05:00Z"),
            lambda pins, watch: watch.update(samples=[]),
            lambda pins, watch: watch["samples"].pop(3),
            lambda pins, watch: watch["samples"].insert(3, watch["samples"][2]),
            lambda pins, watch: watch["samples"][3].update(observed_at="2026-10-01T12:15:00.000001Z"),
            lambda pins, watch: watch["samples"].pop(),
            lambda pins, watch: watch.update(result="failed"),
        )
        for index, change in enumerate(cases):
            with self.subTest(case=index):
                pins, watch = fixture()
                change(pins, watch)
                with self.assertRaises(Refused):
                    validate_observation(pins, watch)
        pins, watch = fixture()
        watch["closed_at"] = watch["samples"][-1]["observed_at"] = "2026-10-01T12:29:59Z"
        with self.assertRaises(Refused):
            validate_observation(pins, watch)

    def test_cli_refuses_mid_window_recovery_handoff(self):
        script = Path(__file__).with_name("production_observation.py")
        accepted = (0, "Production observation evidence satisfied\n", "")
        refused = (1, "", "Production observation refused: "
                          "watch assignment or recovery access does not cover the window\n")
        midpoint = "2026-10-01T12:15:00Z"
        cases = (
            ("both cover the window", None, None, accepted),
            ("intervals touch", midpoint, midpoint, refused),
            ("one-second gap", midpoint, "2026-10-01T12:15:01Z", refused),
            ("backup starts late", None, midpoint, refused),
        )
        with TemporaryDirectory(prefix="nntune-observation-") as directory:
            pin_file = Path(directory) / "pins.json"
            watch_file = Path(directory) / "watch.json"
            for label, watcher_end, backup_start, verdict in cases:
                with self.subTest(case=label):
                    pins, watch = fixture()
                    watch["watcher"]["through"] = watcher_end or watch["closed_at"]
                    watch["backup"]["from"] = backup_start or watch["backup"]["from"]
                    watch["backup"]["through"] = watch["closed_at"]
                    pin_file.write_text(json.dumps(pins))
                    watch_file.write_text(json.dumps(watch))
                    result = subprocess.run([sys.executable, "-B", script, pin_file, watch_file],
                                            capture_output=True, text=True, check=False)
                    self.assertEqual((result.returncode, result.stdout, result.stderr), verdict)

    def test_identity_and_every_readback_can_fail_at_start_during_and_close(self):
        for index in (0, 3, 6):
            for field, value in (("web_sha", "c" * 40), ("api_sha", "c" * 40),
                                 ("promoted_version_id", "other"), ("deployment_id", "other"),
                                 ("allocation_percent", 50), ("evidence", "")):
                with self.subTest(sample=index, field=field):
                    pins, watch = fixture()
                    watch["samples"][index][field] = value
                    with self.assertRaises(Refused):
                        validate_observation(pins, watch)
            for outcome in ("failed", "unknown", "missing", "breached"):
                _, template = fixture()
                for check in template["samples"][index]["readbacks"]:
                    with self.subTest(sample=index, check=check, outcome=outcome):
                        pins, watch = fixture()
                        readbacks = watch["samples"][index]["readbacks"]
                        if outcome == "missing":
                            del readbacks[check]
                        else:
                            readbacks[check] = outcome
                        with self.assertRaises(Refused):
                            validate_observation(pins, watch)

    def test_cli_verdicts_keep_evidence_out_of_output(self):
        pins, watch = fixture()
        script = Path(__file__).with_name("production_observation.py")
        with TemporaryDirectory(prefix="nntune-observation-") as directory:
            pin_file = Path(directory) / "pins.json"
            watch_file = Path(directory) / "watch.json"
            pin_file.write_text(json.dumps(pins))

            def check(payload, code):
                watch_file.write_text(payload)
                result = subprocess.run([sys.executable, script, pin_file, watch_file],
                                        capture_output=True, text=True, check=False)
                self.assertEqual(result.returncode, code)
                self.assertNotIn("synthetic-private-text", result.stdout + result.stderr)
                if code:
                    self.assertEqual(result.stdout, "")
                    self.assertIn("Production observation refused:", result.stderr)
                else:
                    self.assertEqual(result.stdout, "Production observation evidence satisfied\n")
                    self.assertEqual(result.stderr, "")

            check(json.dumps(watch), 0)
            check(json.dumps(watch)[:-24], 1)
            watch["samples"][-1]["evidence"] = "https://example.invalid/?token=synthetic-private-text"
            check(json.dumps(watch), 1)
            check('{"schema": 1, "schema": 1}', 1)
            check("{ malformed synthetic-private-text", 1)
            check(" " * (256 * 1024 + 1), 1)

    def test_cli_refuses_explicitly_pending_readback(self):
        pins, watch = fixture()
        watch["samples"][3]["readbacks"]["stream_errors"] = "pending"
        script = Path(__file__).with_name("production_observation.py")
        with TemporaryDirectory(prefix="nntune-observation-") as directory:
            pin_file = Path(directory) / "pins.json"
            watch_file = Path(directory) / "watch.json"
            pin_file.write_text(json.dumps(pins))
            watch_file.write_text(json.dumps(watch))
            result = subprocess.run([sys.executable, "-B", script, pin_file, watch_file],
                                    capture_output=True, text=True, check=False)

        self.assertEqual(result.returncode, 1)
        self.assertEqual(result.stdout, "")
        self.assertEqual(result.stderr, "Production observation refused: readback failed, missing or unusable\n")

    def test_cli_refuses_unsaved_final_watch_until_evidence_is_saved(self):
        pins, watch = fixture()
        script = Path(__file__).with_name("production_observation.py")
        with TemporaryDirectory(prefix="nntune-observation-") as directory:
            pin_file = Path(directory) / "pins.json"
            watch_file = Path(directory) / "evidence" / "watch.json"
            pin_payload = json.dumps(pins).encode("utf-8")
            watch_payload = json.dumps(watch).encode("utf-8")
            pin_file.write_bytes(pin_payload)
            command = [sys.executable, script, pin_file, watch_file]

            # A missing destination directory prevents the completed watch from being saved.
            with self.assertRaises(FileNotFoundError):
                watch_file.write_bytes(watch_payload)
            refused = subprocess.run(command, capture_output=True, text=True, check=False)
            self.assertEqual((refused.returncode, refused.stdout, refused.stderr), (
                1, "", "Production observation refused: unreadable evidence\n",
            ))
            self.assertFalse(watch_file.exists())
            self.assertEqual(pin_file.read_bytes(), pin_payload)

            watch_file.parent.mkdir()
            watch_file.write_bytes(watch_payload)
            verified = subprocess.run(command, capture_output=True, text=True, check=False)
            self.assertEqual((verified.returncode, verified.stdout, verified.stderr), (
                0, "Production observation evidence satisfied\n", "",
            ))


def load_tests(loader, tests, _pattern):
    # Run the offline public-edge probe fixtures in the production observation job.
    probe_loader = unittest.TestLoader()
    probe_loader.testNamePatterns = loader.testNamePatterns
    scripts = Path(__file__).resolve().parents[1] / "scripts"
    tests.addTests(probe_loader.discover(str(scripts), pattern="test_public_edge_ttfb.py"))
    return tests


if __name__ == "__main__":
    unittest.main()
