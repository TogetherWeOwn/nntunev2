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
    def test_tiers_and_page_come_from_the_worker_source(self):
        self.assertEqual(bench.tiers(), ["0.7", "0.5", "0.4", "0.3"])
        self.assertEqual(bench.page_sql(bench.RELEASE_SQL, 25), f"SELECT to_json(p) FROM ({bench.RELEASE_SQL} LIMIT 25 OFFSET 0) p")

    def test_plan_checks(self):
        self.assertEqual(bench.plan_violations(GOOD, 25, True), [])
        self.assertEqual(bench.plan_violations(node("Limit", plans=[node("Seq Scan", "mb_release"), ARTIST]), 25, False),
                         ["sequential scan on mb_release", "mb_release is not read through the title trigram index"])
        self.assertIn("mb_release is not read through the title trigram index", bench.plan_violations(node("Limit", plans=[node("Index Scan", "mb_release", "mb_release_pkey"), ARTIST]), 25, False))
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
            path.write_text(json.dumps({"searches": ["", "x", " ", "a\tb"]}), encoding="utf-8")
            self.assertRaises(SystemExit, bench.load_sample, [str(path)], 0, 157)

    def test_every_failure_path_fails_the_run(self):
        self.assertFalse(bench.record_failed(BLANK))
        self.assertTrue(bench.record_failed({**BLANK, "baseline_errors": ["ERROR: canceling"]}))
        self.assertTrue(bench.record_failed({**BLANK, "parity": False}))
        for reply in (([], [], []), ([], [], ["ERROR: canceling statement"])):
            record = {"errors": [], "plan_violations": []}
            self.assertIsNone(bench.explain(mock.Mock(**{"send.return_value": reply}), "0.3", "ANALYZE, ", "x", record))
            self.assertEqual(record["plan_violations"], ["no plan at floor 0.3"])
            self.assertTrue(bench.record_failed(record))

    def test_bench_exit_status_covers_setup_and_cleanup(self):
        replies = {"SHOW": ["on"], "SELECT": ["1", "Time: 0.1 ms"], "BEGIN": ["on"], "EXPLAIN": json.dumps(
            [{"Plan": GOOD}], indent=2).splitlines(), "EXECUTE": ['{"mbid": "x\\nFEHLER"}'] * 25 + ["Time: 5.0 ms"]}

        def fake(fail_on):  # raw psql output through the real reply parser; errors are localized
            psql = bench.Psql.__new__(bench.Psql)
            psql.lines = queue.Queue()

            def write(text):
                *sql, echo = text.splitlines()
                self.assertEqual((sql.pop(0), echo), ("\\set LAST_ERROR_SQLSTATE 00000", f"\\echo {bench.MARK} :LAST_ERROR_SQLSTATE"))
                step = "BEGIN" if sql[0].startswith("BEGIN") else sql[-1].split(" ")[0]
                state = "57014" if step == fail_on else "00000"  # psql interpolates its own SQLSTATE
                for line in replies.get(step, []) + ["FEHLER:  abgebrochen"] * (step == fail_on) + [
                        echo.removeprefix("\\echo ").replace(":LAST_ERROR_SQLSTATE", state)]:
                    psql.lines.put(line + "\n")
            psql.proc = mock.Mock(stdin=mock.Mock(write=write))
            return psql
        args = mock.Mock(limit=25, baseline=True, analyze=1)
        with tempfile.TemporaryDirectory() as tmp:
            self.assertEqual(bench.bench(fake(None), ["0.7"], ["the hunter"], args, Path(tmp)), 0)
            for step in ("DEALLOCATE", "SET", "EXECUTE"):
                self.assertEqual(bench.bench(fake(step), ["0.7"], ["the hunter"], args, Path(tmp)), 1)
            self.assertEqual(json.loads((Path(tmp) / "queries.jsonl").read_text())["rows"], 0)  # no phantom hits
            with mock.patch.object(bench.time, "monotonic", side_effect=[0, 0, 61]), self.assertRaises(SystemExit):
                fake(None).send("SELECT 1;")  # a marker queued after the deadline is refused
            with self.assertRaises(SystemExit):
                bench.bench(fake("SELECT"), ["0.7"], ["the hunter"], args, Path(tmp))

    def test_admission_matches_the_worker(self):
        self.assertEqual([bench.admitted(q) for q in (" ab ", "a\tb", "a" * 100 + "  ", "a  " * 40, "a\x1cb")], [True, False, True, False, False])

    def test_nearest_rank_percentiles(self):
        self.assertEqual([bench.pct(range(1, 1001), p) for p in (0.5, 0.95, 0.99)], [500, 950, 990])
        self.assertEqual((bench.pct([7], 0.99), bench.pct([], 0.95)), (7, None))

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
