#!/usr/bin/env python3
"""Offline tests for `search_bench.py`'s pure checks. No database."""

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import search_bench as bench  # noqa: E402


def node(kind, relation=None, index=None, loops=1, plans=()):
    out = {"Node Type": kind, "Actual Loops": loops, "Plans": list(plans)}
    if relation:
        out["Relation Name"] = relation
    if index:
        out["Index Name"] = index
    return out


ARTIST = node("Index Scan", "mb_artist", "mb_artist_pkey", loops=25)
RELEASE = node("Bitmap Heap Scan", "mb_release", plans=[
    node("Bitmap Index Scan", index="mb_release_title_trgm_idx"),
])
GOOD = node("Limit", plans=[node("Result", plans=[node("Sort", plans=[RELEASE]), ARTIST])])


class TiersTest(unittest.TestCase):
    def test_tiers_come_from_the_worker_source_and_end_on_the_default(self):
        floors = bench.tiers()
        self.assertEqual(floors[-1], "0.3")
        self.assertEqual(floors, sorted(floors, key=float, reverse=True))

    def test_bench_pages_the_worker_release_sql(self):
        self.assertTrue(bench.page_sql(25, 0).startswith(bench.RELEASE_SQL))
        self.assertTrue(bench.page_sql(25, 0).endswith("LIMIT 25 OFFSET 0"))


class PlanTest(unittest.TestCase):
    def test_indexed_plan_passes(self):
        self.assertEqual(bench.plan_violations(GOOD, 25, True), [])

    def test_sequential_scan_fails(self):
        plan = node("Limit", plans=[node("Seq Scan", "mb_release"), ARTIST])
        problems = bench.plan_violations(plan, 25, False)
        self.assertIn("sequential scan on mb_release", problems)
        self.assertIn("mb_release is not read through an index", problems)

    def test_unindexed_artist_fails(self):
        plan = node("Limit", plans=[RELEASE, node("Hash", plans=[node("Seq Scan", "mb_artist")])])
        problems = bench.plan_violations(plan, 25, False)
        self.assertIn("mb_artist is not read through an index", problems)

    def test_artist_probe_per_match_fails_when_analyzed(self):
        join = node("Nested Loop", plans=[RELEASE, node("Index Scan", "mb_artist", "mb_artist_pkey", loops=5631)])
        self.assertEqual(bench.plan_violations(join, 25, False), [])
        self.assertEqual(
            bench.plan_violations(join, 25, True),
            ["artist lookup ran 5631 times, over limit 25"],
        )


class InputTest(unittest.TestCase):
    def test_literal_cannot_close_the_string(self):
        sql = bench.literal("it's'; DROP TABLE x; --")
        self.assertNotIn("'; DROP", sql)
        self.assertTrue(sql.startswith("convert_from(decode('"))

    def test_normalize_matches_the_worker(self):
        self.assertEqual(bench.normalize("  The   Hunter \t"), "the hunter")


if __name__ == "__main__":
    unittest.main()
