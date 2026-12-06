#!/usr/bin/env python3
"""Pin the committed backfill SQL to its frozen generator state."""
import os
import pathlib
import re
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import schema_migrations_backfill as backfill
import staging_api_schema_gate as gate

REPO = pathlib.Path(__file__).resolve().parents[2]
INSERT_RE = re.compile(
    r"VALUES \(\s*'(\d{4}_[^']+\.sql)',\s*'([0-9a-f]{64})',")


def rendered_rows(target):
    return INSERT_RE.findall(backfill.render(target))


class BackfillTests(unittest.TestCase):
    def test_check_rejects_line_ending_drift_and_missing_artifact(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = pathlib.Path(tmp) / "backfill.sql"
            args = ["--target", "app", "--check", str(path)]
            path.write_bytes(backfill.render("app").replace("\n", "\r\n").encode())
            self.assertEqual(backfill.main(args), 1)
            path.unlink()
            self.assertEqual(backfill.main(args), 1)

    def test_committed_files_match_the_generator(self):
        for target in backfill.TARGETS:
            committed = (REPO / "docs" / "ops" /
                         f"schema-migrations-backfill-2026-11-03-{target}.sql")
            self.assertEqual(committed.read_bytes(), backfill.render(target).encode("utf-8"))

    def test_app_backfill_satisfies_the_gate_immediately(self):
        # The app file records exactly the frozen (2026-11-03) merged
        # manifest — no pre-merge extras — so the staging gate is green
        # as soon as the operator applies it.
        expected = [(name, sha, ()) for name, sha in backfill.rows_for("app")]
        self.assertTrue(gate.compare(expected, rendered_rows("app")))
        self.assertEqual(len(rendered_rows("app")), 25)

if __name__ == "__main__":
    unittest.main()
