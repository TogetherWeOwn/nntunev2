"""Offline checks for the post-launch successor migration admission (no database)."""

import json
from pathlib import Path
import unittest

import production_migrate

ROOT = Path(__file__).resolve().parents[2]
SHA = "a" * 40
NOW = 1_800_000_000
BRANCH = "abcdefghij"
HOST = "aws.connect.psdb.cloud"
APP = [e["file"] for e in production_migrate.load_entries(ROOT) if e["target"] == "app"]
HEAD, PENDING = APP[-3], APP[-2:]


def backup(**changes):
    return {"id": "bk_0123456789", "created_at": NOW - 120, "state": "success", "branch_id": BRANCH,
            "expires_at": NOW + 1800 + 86400, **changes}


def admission(**changes):
    receipt = {
        "sha": SHA,
        "manifest_sha256": production_migrate.manifest_digest(ROOT),
        "baseline": "backup",
        "backup": backup(),
        "window": {"start": NOW - 60, "end": NOW + 1800},
        "branch_id": BRANCH,
        "direct_host": HOST,
        "migrator_login": f"migrator.{BRANCH}",
        "database_oid": "16384",
        "ledger_head": HEAD,
    }
    receipt.update(changes)
    return receipt


def environment(receipt, *, user=f"migrator.{BRANCH}"):
    return {
        "DEPLOY_SHA": SHA,
        "GITHUB_RUN_ID": "1",
        "PRODUCTION_DATABASE_ADMISSION": json.dumps(receipt),
        "PRODUCTION_MIGRATOR_URL": f"postgresql://{user}:pw@{HOST}:5432/nntunev2_production?sslmode=verify-full",
    }


class SuccessorMigration(unittest.TestCase):
    def run_successor(self, env, *, observed="16384:nntunev2_production", ledger=None, clock=None):
        calls = {"queries": [], "applied": []}
        ledger = str(APP.index(HEAD) + 1) if ledger is None else ledger
        clock = iter(clock) if clock is not None else None

        def query(connection, sql):
            calls["queries"].append(sql)
            return ledger if "schema_migrations\n        WHERE" in sql else observed

        def apply(*args):
            calls["applied"].append(args)
            return [args[2]]

        def now():
            return next(clock) if clock is not None else NOW

        completed = production_migrate.migrate_successor(env, now=now, query=query, apply=apply)
        return completed, calls

    def test_applies_pending_app_migrations_inside_the_window(self):
        completed, calls = self.run_successor(environment(admission()))
        self.assertEqual(completed, PENDING)
        self.assertEqual([a[4] for a in calls["applied"]], ["single", "single"])
        self.assertIn(f"('{HEAD}', ", calls["queries"][1])
        # A successor requires the recorded ledger; it never accepts an empty schema.
        self.assertIn("to_regclass('public.schema_migrations') IS NOT NULL)", calls["queries"][0])
        self.assertNotIn("NOT EXISTS", calls["queries"][0])

    def test_refuses_admission_mismatches_before_connecting(self):
        cases = {
            "other sha": admission(sha="b" * 40),
            "other manifest": admission(manifest_sha256="0" * 64),
            "first-launch baseline": admission(baseline="empty"),
            "bad backup id": admission(backup=backup(id="x")),
            "backup after window": admission(backup=backup(created_at=NOW)),
            "window not open": admission(window={"start": NOW + 10, "end": NOW + 1000},
                                         backup=backup(created_at=NOW)),
            "window closes too soon": admission(window={"start": NOW - 60, "end": NOW + 100}),
            "stale backup": admission(backup=backup(created_at=NOW - 60 - 901)),
            "unfinished backup": admission(backup=backup(state="pending")),
            "other branch backup": admission(backup=backup(branch_id="zzzzzzzzzz")),
            "backup expires too soon": admission(backup=backup(expires_at=NOW + 1800)),
            "unknown ledger head": admission(ledger_head="0070_mb_recording_credits.sql"),
            "window closed": admission(window={"start": NOW - 100, "end": NOW - 10}),
            "window too long": admission(window={"start": NOW - 60, "end": NOW + 3600}),
            "float stamp": admission(window={"start": NOW - 60.0, "end": NOW + 1800}),
            "bad branch": admission(branch_id="BRANCH!"),
        }
        for label, receipt in cases.items():
            with self.subTest(label), self.assertRaises(ValueError):
                self.run_successor(environment(receipt))

    def test_refuses_a_different_migrator_or_database(self):
        with self.assertRaises(ValueError):
            self.run_successor(environment(admission(), user="other.abcdefghij"))
        with self.assertRaises(ValueError):
            self.run_successor(environment(admission()), observed="99:nntunev2_production")

    def test_refuses_a_ledger_without_the_launch_baseline(self):
        for ledger in ("0", str(APP.index(HEAD))):
            with self.subTest(ledger), self.assertRaises(ValueError):
                self.run_successor(environment(admission()), ledger=ledger)

    def test_never_starts_a_file_after_the_window_reserve(self):
        late = NOW + 1800 - production_migrate.FILE_RESERVE + 1
        with self.assertRaisesRegex(ValueError, "applied 1"):
            self.run_successor(environment(admission()), clock=[NOW, NOW, late])

    def test_same_sha_retry_after_a_partial_apply_resumes_from_the_recorded_ledger(self):
        # The first attempt committed one file; the retry admission pins that file as the ledger head.
        receipt = admission(ledger_head=PENDING[0])
        completed, calls = self.run_successor(environment(receipt), ledger=str(APP.index(PENDING[0]) + 1))
        self.assertEqual(completed, PENDING[1:])
        self.assertIn(f"('{PENDING[0]}', ", calls["queries"][1])

    def test_a_complete_ledger_applies_nothing(self):
        receipt = admission(ledger_head=APP[-1])
        completed, calls = self.run_successor(environment(receipt), ledger=str(len(APP)))
        self.assertEqual((completed, calls["applied"]), ([], []))

    def test_refuses_duplicate_admission_fields(self):
        env = environment(admission())
        env["PRODUCTION_DATABASE_ADMISSION"] = env["PRODUCTION_DATABASE_ADMISSION"][:-1] + ', "sha": "x"}'
        with self.assertRaises(ValueError):
            self.run_successor(env)


if __name__ == "__main__":
    unittest.main()
