from contextlib import redirect_stdout
import io
import json
import os
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import unittest
from unittest import mock
from unittest.mock import patch

import production_migrate
from apply_migration import ApplyError

ROOT = Path(__file__).resolve().parents[2]
HOST = "aws.connect.psdb.cloud"
BRANCH = "abcdefghij"
LEDGER: list[list[str]]
LEDGER = [[file, sha] for file, sha, _ in production_migrate.load_expected(ROOT / "migrations/manifest.toml")]
RUNTIME_OK = "runtime\nt|t|t|t\n"


def environment(*, user=f"migrator.{BRANCH}", runtime=f"nntune_runtime.{BRANCH}", **overrides: str):
    return {
        "GITHUB_RUN_ID": "1",
        "PRODUCTION_MIGRATOR_URL": f"postgresql://{user}:pw@{HOST}:5432/nntunev2_production?sslmode=verify-full",
        "PRODUCTION_DB_HOST": HOST, "PRODUCTION_DATABASE_OID": "16384",
        "PRODUCTION_DB_RUNTIME_LOGIN": runtime,
        "PRODUCTION_DB_RUNTIME_PASSWORD": "runtime-fixture",
        **overrides,
    }


class MigratePending(unittest.TestCase):
    def run_pending(self, env: dict[str, str], *, guard="t", rows: tuple[list[list[str]], ...] = (LEDGER[:-1], LEDGER),
                    observed="16384:nntunev2_production", runtime=RUNTIME_OK, apply_error: ApplyError | None = None):
        calls: list[str | tuple[str, tuple[object, ...]]] = []
        self.calls = calls
        ledgers = iter(rows)

        def query(connection: dict[str, str], sql: str):
            calls.append(sql)
            if "return_path" in sql:
                self.assertEqual(connection["PGUSER"], env["PRODUCTION_DB_RUNTIME_LOGIN"])
                self.assertEqual(connection["PGPASSWORD"], env["PRODUCTION_DB_RUNTIME_PASSWORD"])
                self.assertEqual(connection["PGSSLMODE"], "verify-full")
                return runtime
            if sql in (production_migrate.LEDGER_GUARD, production_migrate.LAUNCH_ANCHORS):
                return guard
            if sql == production_migrate.LEDGER_ROWS:
                return json.dumps(next(ledgers))
            return observed

        def apply(*args: object):
            calls.append(("apply", args))
            if apply_error:
                raise apply_error

        production_migrate.migrate_pending(env, query=query, apply=apply)
        return calls

    def test_applies_pending_migrations_and_checks_the_ledger_before_and_after(self):
        calls = self.run_pending(environment())
        self.assertEqual(sum(1 for call in calls if isinstance(call, tuple) and call[0] == "apply"), 1)
        applied = next(i for i, call in enumerate(calls) if isinstance(call, tuple))
        self.assertEqual(calls[:applied].count(production_migrate.LEDGER_ROWS), 1)
        self.assertEqual(calls[applied + 1:].count(production_migrate.LEDGER_ROWS), 1)
        self.assertEqual(calls[-2], production_migrate.LEDGER_ROWS)
        sql = calls[-1]
        self.assertIn("BEGIN READ ONLY", sql)
        self.assertIn("has_table_privilege(current_user, 'public.users'", sql)
        self.assertIn("attrelid = 'public.magic_link_tokens'::regclass", sql)
        self.assertIn("attname = 'return_path'", sql)
        self.assertIn("AND attgenerated = ''", sql)
        self.assertIn("atttypid = 'pg_catalog.text'::regtype, NOT attnotnull", sql)
        for privilege in ("SELECT", "INSERT"):
            self.assertIn(f"has_column_privilege(current_user, attrelid, attnum, '{privilege}')", sql)

    def test_already_complete_ledger_applies_nothing(self):
        calls = self.run_pending(environment(), rows=(LEDGER, LEDGER))
        self.assertEqual(sum(1 for call in calls if isinstance(call, tuple) and call[0] == "apply"), 0)
        self.assertIn("return_path", calls[-1])

    def test_refuses_unusable_return_path_even_if_already_applied(self):
        for label, runtime in (
            ("missing column", "runtime"),
            ("wrong type", "runtime\nf|t|t|t"),
            ("not nullable", "runtime\nt|f|t|t"),
            ("no SELECT", "runtime\nt|t|f|t"),
            ("no INSERT", "runtime\nt|t|t|f"),
            ("unknown privilege", "runtime\nt|t||t"),
            ("identity check failed", "t|t|t|t"),
            ("extra output", RUNTIME_OK + "unexpected"),
        ):
            for before in (LEDGER[:-1], LEDGER):
                with self.subTest(label, applied=len(before)), self.assertRaisesRegex(ValueError, "return_path"):
                    self.run_pending(environment(), rows=(before, LEDGER), runtime=runtime)

    def test_failed_apply_stops_before_readback_and_runtime(self):
        with self.assertRaises(ApplyError):
            self.run_pending(environment(), apply_error=ApplyError("apply failed"))
        self.assertEqual(self.calls[-1][0], "apply")

    def test_apply_command_exits_before_deploy_without_printing_database_output(self):
        def psql(args: list[str], *, input: str, **kwargs: object):
            if "return_path" in input:
                return subprocess.CompletedProcess(args, 1, "", "private database error")
            if input == production_migrate.LEDGER_ROWS:
                result = json.dumps(LEDGER)
            elif input in (production_migrate.LEDGER_GUARD, production_migrate.LAUNCH_ANCHORS):
                result = "t"
            else:
                result = "16384:nntunev2_production"
            return subprocess.CompletedProcess(args, 0, result, "")

        output = io.StringIO()
        with (
            patch.dict(os.environ, environment()),
            patch.object(sys, "argv", ["production_migrate.py", "apply"]),
            patch.object(subprocess, "run", psql), redirect_stdout(output),
            self.assertRaisesRegex(SystemExit, r"runtime return_path check \[sql-error\]") as refused,
        ):
            runpy.run_path(production_migrate.__file__, run_name="__main__")
        for private in ("private database error", "runtime-fixture", HOST):
            self.assertNotIn(private, output.getvalue() + str(refused.exception))

    def write(self, rows: list[list[str]], *, guard="t", observed="16384:nntunev2_production"):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder, "ledger.json")
            with mock.patch.object(production_migrate, "migrate_pending", lambda env, *, query, apply:
                                   production_migrate.write_ledger(env, path, query=query)):
                self.run_pending(environment(), rows=(rows,), guard=guard, observed=observed)
            self.assertFalse(any(isinstance(call, tuple) for call in self.calls), "reading the ledger applied something")
            return json.loads(path.read_text())

    def test_the_ledger_file_names_what_production_has_and_lacks(self):
        self.assertEqual(self.write(LEDGER[:-2]), {"applied": [row[:2] for row in LEDGER[:-2]], "pending": [row[0] for row in LEDGER[-2:]]})
        self.assertEqual(self.write(LEDGER), {"applied": [row[:2] for row in LEDGER], "pending": []})

    def test_ledger_normalizes_a_recorded_rename_before_replay(self):
        rows = [row.copy() for row in LEDGER]
        row = next(row for row in rows if row[0] == "0066_track_requests.sql")
        row[0] = "0065_track_requests.sql"
        self.assertEqual(self.write(rows), self.write(LEDGER))
        row[1] = "0" * 64
        with self.assertRaises(ValueError):
            self.write(rows)

    def test_the_ledger_file_needs_a_valid_production_ledger(self):
        for rows, over in ((LEDGER[:1] + LEDGER[2:], {}), (LEDGER[:-1], {"guard": "f"}), (LEDGER, {"observed": "99:nntunev2_production"})):
            with self.subTest(rows=len(rows), **over), self.assertRaises(ValueError):
                self.write(rows, **over)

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
        self.assertEqual(self.calls[-1], production_migrate.LEDGER_ROWS)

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



def refusal(reason="connect-too-many-connections"):
    error = ApplyError("redacted")
    error.reason = reason
    return error


class WaitForSlot(unittest.TestCase):
    def setUp(self):
        self.now = 0.0
        self.pauses, self.tries = [], []
        self.enterContext(patch.object(production_migrate.time, "monotonic", lambda: self.now))
        self.enterContext(patch.object(production_migrate.time, "sleep", self.sleep))
        self.log = self.enterContext(patch.object(production_migrate, "log"))

    def sleep(self, seconds):
        self.pauses.append(seconds)
        self.now += seconds

    def query(self, *outcomes):
        remaining = iter(outcomes)

        def run(connection, sql):
            self.tries.append(self.now)
            outcome = next(remaining)
            if isinstance(outcome, Exception):
                raise outcome
            return outcome

        return production_migrate.wait_for_slot(run, 240, "runtime login check")

    def test_waits_for_a_free_session_and_logs_each_attempt(self):
        self.assertEqual(self.query(refusal(), refusal(), "runtime")({}, "SELECT 1"), "runtime")
        self.assertEqual(self.pauses, [5, 10])
        self.assertEqual([call.args[0].split(": ")[1].split(" [")[0] for call in self.log.call_args_list],
                         ["attempt 1 refused", "attempt 2 refused", "attempt 3 connected"])

    def test_any_other_failure_is_not_retried(self):
        for reason in ("connect-auth", "connect-timeout", "connection-lost", "sql-error", None):
            with self.subTest(reason=reason), self.assertRaises(ApplyError):
                self.query(refusal(reason), "runtime")({}, "SELECT 1")
        self.assertEqual(self.pauses, [])

    def test_stops_when_the_time_is_spent_across_every_query(self):
        run = self.query(*[refusal()] * 4, "ok", *[refusal()] * 20)
        self.assertEqual(run({}, "first"), "ok")
        with self.assertRaises(ApplyError):
            run({}, "second")
        self.assertEqual(sum(self.pauses), 240)
        self.assertLessEqual(max(self.pauses), 60)

    def test_a_sleep_that_ends_late_leaves_exactly_one_more_attempt(self):
        self.enterContext(patch.object(production_migrate.time, "sleep", lambda seconds: self.sleep(seconds + 3600)))
        self.assertEqual(self.query(refusal(), "last", "third")({}, "SELECT 1"), "last")
        self.assertEqual(self.tries, [0, 3605])
        self.tries.clear()
        with self.assertRaises(ApplyError):
            self.query(refusal(), refusal(), "third")({}, "SELECT 1")
        self.assertEqual(self.tries, [3605, 7210])

    def test_every_check_before_the_first_migration_waits_for_a_free_session(self):
        ledgers, refused, applied = iter((LEDGER[:-1], LEDGER)), [], []

        def query(connection: dict[str, str], sql: str):
            if not applied and sql not in refused:
                refused.append(sql)
                raise refusal()
            if "return_path" in sql:
                return RUNTIME_OK
            if sql in (production_migrate.LEDGER_GUARD, production_migrate.LAUNCH_ANCHORS):
                return "t"
            return json.dumps(next(ledgers)) if sql == production_migrate.LEDGER_ROWS else "16384:nntunev2_production"

        production_migrate.migrate_pending(environment(), query=query, apply=lambda *args: applied.append(args))
        self.assertEqual((len(refused), self.pauses, len(applied)), (4, [5] * 4, 1))

    def verify_runtime_step(self, failure, *, until):
        """Run the deploy's own command against a psql that fails like the real one until the given second."""
        def psql(args, **_):
            if self.now >= until:
                return subprocess.CompletedProcess(args, 0, "runtime\n", "")
            return subprocess.CompletedProcess(
                args, 2, "", f'psql: error: connection to server at "{HOST}", port 5432 failed: FATAL:  {failure}\n')

        output = io.StringIO()
        with (
            patch.dict(os.environ, environment() | {"PRODUCTION_DB_RUNTIME_PASSWORD": "pw"}),
            patch.object(sys, "argv", ["production_migrate.py", "verify-runtime"]),
            patch.object(subprocess, "run", psql), redirect_stdout(output),
        ):
            runpy.run_path(production_migrate.__file__, run_name="__main__")
        return output.getvalue()

    def test_the_runtime_login_check_waits_for_a_free_session(self):
        self.assertIn("scoped grants verified", self.verify_runtime_step("sorry, too many clients already", until=30))
        self.assertEqual(self.pauses, [5, 10, 20])

    def test_the_runtime_login_check_stops_at_once_on_a_wrong_password(self):
        with self.assertRaisesRegex(SystemExit, r"runtime login check \[connect-auth\]"):
            self.verify_runtime_step("password authentication failed for user", until=30)
        self.assertEqual(self.pauses, [])

    def test_a_refusal_once_migrations_start_is_not_retried(self):
        for failing in ("apply", "readback", "runtime"):
            applied, reads = [], iter((json.dumps(LEDGER[:-1]),))

            def query(connection: dict[str, str], sql: str):
                if "return_path" in sql:
                    self.assertEqual(failing, "runtime")
                    raise refusal()
                if sql in (production_migrate.LEDGER_GUARD, production_migrate.LAUNCH_ANCHORS):
                    return "t"
                if sql != production_migrate.LEDGER_ROWS:
                    return "16384:nntunev2_production"
                rows = next(reads, None)
                if rows is None:
                    if failing == "runtime":
                        return json.dumps(LEDGER)
                    raise refusal()
                return rows

            def apply(*args: object):
                applied.append(args)
                if failing == "apply":
                    raise refusal()

            with self.subTest(failing=failing), self.assertRaises(ApplyError):
                production_migrate.migrate_pending(environment(), query=query, apply=apply)
            self.assertEqual((len(applied), self.pauses), (1, []))

if __name__ == "__main__":
    unittest.main()
