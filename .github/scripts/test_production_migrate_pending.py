"""Offline checks for applying every pending production migration (no database)."""

import json
from pathlib import Path
import unittest

import production_migrate

ROOT = Path(__file__).resolve().parents[2]
HOST = "aws.connect.psdb.cloud"
BRANCH = "abcdefghij"
LEDGER = [[file, sha] for file, sha, _ in production_migrate.load_expected(ROOT / "migrations/manifest.toml")]


def environment(*, user=f"migrator.{BRANCH}", runtime=f"nntune_runtime.{BRANCH}", **overrides):
    return {
        "GITHUB_RUN_ID": "1",
        "PRODUCTION_MIGRATOR_URL": f"postgresql://{user}:pw@{HOST}:5432/nntunev2_production?sslmode=verify-full",
        "PRODUCTION_DB_HOST": HOST, "PRODUCTION_DATABASE_OID": "16384",
        "PRODUCTION_DB_RUNTIME_LOGIN": runtime,
        **overrides,
    }


class MigratePending(unittest.TestCase):
    def run_pending(self, env, *, guard="t", rows=(LEDGER[:-1], LEDGER), observed="16384:nntunev2_production"):
        calls = self.calls = []
        ledgers = iter(rows)

        def query(connection, sql):
            calls.append(sql)
            if sql in (production_migrate.LEDGER_GUARD, production_migrate.LAUNCH_ANCHORS):
                return guard
            if sql == production_migrate.LEDGER_ROWS:
                return json.dumps(next(ledgers))
            return observed

        def apply(*args):
            calls.append(("apply", args))

        production_migrate.migrate_pending(env, query=query, apply=apply)
        return calls

    def test_applies_pending_migrations_and_checks_the_ledger_before_and_after(self):
        calls = self.run_pending(environment())
        self.assertEqual(sum(1 for call in calls if isinstance(call, tuple) and call[0] == "apply"), 1)
        applied = next(i for i, call in enumerate(calls) if isinstance(call, tuple))
        self.assertEqual(calls[:applied].count(production_migrate.LEDGER_ROWS), 1)
        self.assertEqual(calls[applied + 1:].count(production_migrate.LEDGER_ROWS), 1)

    def test_already_complete_ledger_still_applies_and_reverifies(self):
        calls = self.run_pending(environment(), rows=(LEDGER, LEDGER))
        self.assertEqual(sum(1 for call in calls if isinstance(call, tuple) and call[0] == "apply"), 1)

    def test_refuses_a_writable_or_short_ledger_before_applying(self):
        for label, before, guard in (
            ("writable", LEDGER[:-1], "f"),
            ("gap", LEDGER[:1] + LEDGER[2:], "t"),
            ("twice", LEDGER + LEDGER[-1:], "t"),
        ):
            with self.subTest(before=label), self.assertRaises(ValueError):
                self.run_pending(environment(), rows=(before, LEDGER), guard=guard)
            self.assertFalse(any(isinstance(call, tuple) for call in self.calls))

    def test_refuses_a_mismatched_ledger_after_applying(self):
        extra = [["9999_x.sql", "0" * 64]]
        with self.assertRaises(ValueError):
            self.run_pending(environment(), rows=(LEDGER[:-1], LEDGER + extra))

    def test_refuses_an_unapproved_migrator_target(self):
        clone = "zyxwvutsrq"
        cases = {
            "other branch runtime": environment(runtime=f"nntune_runtime.{clone}"),
            "other host": environment() | {"PRODUCTION_DB_HOST": "other.connect.psdb.cloud"},
            "other oid": environment() | {"PRODUCTION_DATABASE_OID": "99"},
            "other migrator login": environment(user=f"migrator.{clone}"),
        }
        for label, env in cases.items():
            with self.subTest(label), self.assertRaises(ValueError):
                self.run_pending(env)

    def test_refuses_a_self_consistent_target_for_another_database(self):
        with self.assertRaises(ValueError):
            self.run_pending(environment(), observed="99:nntunev2_production")


if __name__ == "__main__":
    unittest.main()
