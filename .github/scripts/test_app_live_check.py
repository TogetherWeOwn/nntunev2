import json
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import app_live_check as live

ROOT = Path(__file__).resolve().parents[2]
SHA = "a" * 40


class AppLiveCheckTest(unittest.TestCase):
    def test_ledger_must_cover_the_manifest_in_order(self):
        rows = [[file, sha] for file, sha, _ in live.load_expected()]
        with tempfile.TemporaryDirectory() as tmp:
            ledger = Path(tmp) / "ledger.json"
            for n in (len(rows), len(rows) - 2):
                ledger.write_text(json.dumps({"applied": rows[:n], "pending": [row[0] for row in rows[n:]]}))
                applied, pending = live.migrations(ROOT, ledger)
                self.assertEqual([path.name for path in applied], [row[0] for row in rows[:n]])
                self.assertEqual([path.name for path in pending], [row[0] for row in rows[n:]])
            for bad in (rows[:-1], rows[::-1], [], rows + rows):
                ledger.write_text(json.dumps({"applied": bad, "pending": []}))
                with self.assertRaises(ValueError):
                    live.migrations(ROOT, ledger)

    def test_old_versions_need_explicit_mapping_and_cannot_override_new_marks(self):
        def read(path: str) -> object:
            if path.endswith("/deployments"):
                return {"deployments": [{"versions": [{"version_id": "old"}, {"version_id": "new"}]}]}
            if path.endswith("/old"):
                return {"resources": {"bindings": []}, "annotations": {"workers/tag": "b" * 40 + "-123-1"}}
            return {"annotations": {"workers/tag": SHA},
                    "resources": {"bindings": [{"name": "RELEASE_SHA", "type": "plain_text", "text": SHA}]}}

        with self.assertRaises(ValueError):
            live.serving_commits("api", read)
        known = {"old": "b" * 40}
        self.assertEqual(live.serving_commits("api", read, known), {SHA, known["old"]})
        with self.assertRaises(ValueError):
            live.serving_commits("api", read, {"old": SHA})
        with self.assertRaises(ValueError):
            live.serving_commits("api", read, {**known, "new": known["old"]})

    def test_interruption_and_pending_collisions_stop_the_replay(self):
        path = Path(__file__)
        with patch("app_live_check.subprocess.run") as run:
            run.side_effect = TimeoutError
            with self.assertRaises(TimeoutError):
                live.replay("a" * 64, "setup", [], [path])
            run.side_effect = None
            run.return_value = subprocess.CompletedProcess(["psql"], 0, stderr=b"already exists, skipping")
            live.replay("a" * 64, "setup", [path], [])
            with self.assertRaises(ValueError):
                live.replay("a" * 64, "setup", [], [path])
            run.return_value = subprocess.CompletedProcess(["psql"], 1, stderr=b"invalid SQL")
            with self.assertRaises(ValueError):
                live.replay("a" * 64, "setup", [path], [])
