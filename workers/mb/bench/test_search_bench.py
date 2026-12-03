#!/usr/bin/env python3
"""Offline tests for `search_bench.py`'s pure checks. No database."""

import json
import os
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


def blank():
    return {"errors": [], "plan_violations": []}


class BenchTest(unittest.TestCase):
    def test_tiers_and_page_come_from_the_worker_source(self):
        floors = bench.tiers()
        self.assertEqual(floors[-1], "0.3")
        self.assertEqual(floors, sorted(floors, key=float, reverse=True))
        self.assertEqual(bench.page_sql(25, 0), f"{bench.RELEASE_SQL} LIMIT 25 OFFSET 0")

    def test_plan_checks(self):
        self.assertEqual(bench.plan_violations(GOOD, 25, True), [])
        seq = bench.plan_violations(node("Limit", plans=[node("Seq Scan", "mb_release"), ARTIST]), 25, False)
        self.assertEqual(seq, ["sequential scan on mb_release", "mb_release is not read through an index"])
        hashed = node("Limit", plans=[RELEASE, node("Hash", plans=[node("Seq Scan", "mb_artist")])])
        self.assertIn("mb_artist is not read through an index", bench.plan_violations(hashed, 25, False))
        join = node("Nested Loop", plans=[RELEASE, node("Index Scan", "mb_artist", "mb_artist_pkey", loops=5631)])
        self.assertEqual(bench.plan_violations(join, 25, False), [])
        self.assertEqual(bench.plan_violations(join, 25, True), ["artist lookup ran 5631 times, over limit 25"])

    def test_inputs(self):
        self.assertNotIn("'; DROP", bench.literal("it's'; DROP TABLE x; --"))
        self.assertEqual(bench.normalize("  The   Hunter \t"), "the hunter")
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "q.json"
            path.write_text(json.dumps({"searches": ["", "x", " "]}), encoding="utf-8")
            with self.assertRaises(SystemExit):
                bench.load_sample([str(path)], 0, 157)

    def test_every_failure_path_fails_the_run(self):
        self.assertFalse(bench.record_failed(blank()))
        self.assertTrue(bench.record_failed({**blank(), "baseline_errors": ["ERROR: canceling"]}))
        self.assertTrue(bench.record_failed({**blank(), "parity": False}))
        for reply in (([], [], []), ([], [], ["ERROR: canceling statement"])):
            record = blank()
            self.assertIsNone(bench.explain(mock.Mock(**{"send.return_value": reply}), "0.3", "ANALYZE, ", "x", record))
            self.assertEqual(record["plan_violations"], ["no plan at floor 0.3"])
            self.assertTrue(bench.record_failed(record))

    def test_nearest_rank_percentiles(self):
        self.assertEqual([bench.pct(range(1, 1001), p) for p in (0.5, 0.95, 0.99)], [500, 950, 990])
        self.assertEqual((bench.pct([7], 0.99), bench.pct([], 0.95)), (7, None))

    def test_dsn_file_ignores_inherited_routing(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "dsn"
            path.write_text("postgresql://u:p@db.example:6432/mb?sslmode=require", encoding="utf-8")
            with mock.patch.dict(os.environ, {"PGSERVICE": "other", "PGHOST": "other"}):
                env = bench.dsn_env(str(path))
        self.assertNotIn("PGSERVICE", env)
        self.assertEqual((env["PGHOST"], env["PGPORT"], env["PGSSLMODE"]), ("db.example", "6432", "require"))


if __name__ == "__main__":
    unittest.main()
