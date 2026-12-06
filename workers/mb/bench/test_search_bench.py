#!/usr/bin/env python3
"""Offline tests for `search_bench.py`'s pure checks. No database."""

import json
import os
import queue
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import search_bench as bench  # noqa: E402


def node(kind, relation=None, index=None, loops=1, plans=()):
    out = {"Node Type": kind, "Actual Loops": loops, "Plans": list(plans)}
    out.update({k: v for k, v in (("Relation Name", relation), ("Index Name", index)) if v})
    return out


ARTIST = node("Index Scan", "mb_artist", "mb_artist_pkey", loops=25)
RELEASE = node("Bitmap Heap Scan", "mb_release", plans=[node("Bitmap Index Scan", index="mb_release_title_trgm_idx")])
GOOD = node("Limit", plans=[node("Result", plans=[node("Sort", plans=[RELEASE]), ARTIST])])


BLANK = {"errors": [], "plan_violations": []}


class BenchTest(unittest.TestCase):
    def test_admission_matches_the_worker(self):
        self.assertEqual([bench.admitted(q) for q in (" ab ", "a\tb", "a" * 100 + "  ", "a  " * 40, "a\x1cb")], [True, False, True, False, False])

    def test_env_refuses_service_files_and_forces_verified_tls(self):
        with mock.patch.dict(os.environ, {"PATH": "/usr/bin", "PGSERVICE": "other"}, clear=True), self.assertRaises(SystemExit):
            bench.pg_env()
        with mock.patch.dict(os.environ, {"PATH": "/usr/bin", "PGHOST": "db.example", "PGSSLMODE": "disable", "PGOPTIONS": "-c x=1"}, clear=True):
            env = bench.pg_env()
        self.assertEqual((env["PGSSLMODE"], env["PGSSLROOTCERT"], env["PGGSSENCMODE"]), ("verify-full", "system", "disable"))
        self.assertIn("default_transaction_read_only=on", env["PGOPTIONS"])
        with mock.patch.dict(os.environ, {"PATH": "/usr/bin", "PGHOST": "/run/postgresql,db.example", "PGSSLMODE": "disable"}, clear=True):
            self.assertEqual(bench.pg_env()["PGSSLMODE"], "verify-full")

if __name__ == "__main__":
    unittest.main()
