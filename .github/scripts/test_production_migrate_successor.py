"""Offline checks for the post-launch successor migration lane (no database)."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import unittest

import production_migrate

ROOT = Path(__file__).resolve().parents[2]
WORKFLOW = (ROOT / ".github/workflows/production-feature-arm.yml").read_text()
SHA = "a" * 40
NOW = 1_800_000_000
BRANCH = "abcdefghij"
HOST = "aws.connect.psdb.cloud"
LEDGER = [[file, sha] for file, sha, _ in production_migrate.load_expected(ROOT / "migrations/manifest.toml")]


def backup(**changes):
    return {"id": "bk_0123456789", "created_at": NOW - 120, "state": "success", "branch_id": BRANCH,
            "expires_at": NOW + 1800 + 86400, **changes}


def admission(**changes):
    return {"sha": SHA, "manifest_sha256": production_migrate.manifest_digest(ROOT), "baseline": "backup",
            "backup": backup(), "window": {"start": NOW - 60, "end": NOW + 1800}, "branch_id": BRANCH,
            "direct_host": HOST, "migrator_login": f"migrator.{BRANCH}", "database_oid": "16384", **changes}


def environment(receipt, *, user=f"migrator.{BRANCH}", **protected):
    return {"DEPLOY_SHA": SHA, "GITHUB_RUN_ID": "1", "PRODUCTION_DATABASE_ADMISSION": json.dumps(receipt),
            "PRODUCTION_MIGRATOR_URL": f"postgresql://{user}:pw@{HOST}:5432/nntunev2_production?sslmode=verify-full",
            "PRODUCTION_DB_HOST": HOST, "PRODUCTION_DATABASE_OID": "16384",
            "PRODUCTION_DB_RUNTIME_LOGIN": f"nntune_runtime.{BRANCH}", **protected}


class SuccessorMigration(unittest.TestCase):
    def run_successor(self, env, *, guard="t", rows=None, observed="16384:nntunev2_production"):
        calls = self.calls = []

        def query(connection, sql):
            calls.append(sql)
            if sql in (production_migrate.LEDGER_GUARD, production_migrate.LAUNCH_ANCHORS):
                return guard
            if sql == production_migrate.ROWS_SQL:
                return json.dumps(LEDGER if rows is None else rows)
            return observed

        def apply(root, env, url, deadline, now):
            calls.append(("apply", deadline))

        production_migrate.migrate_successor(env, now=lambda: NOW, query=query, apply=apply)
        return calls

    def test_guards_the_ledger_then_applies_and_requires_the_complete_ledger(self):
        calls = self.run_successor(environment(admission()))
        applied = calls.index(("apply", NOW + 1800 - production_migrate.KILL_RESERVE))
        self.assertIn(production_migrate.LEDGER_GUARD, calls[:applied])
        self.assertIn(production_migrate.LAUNCH_ANCHORS, calls[:applied])
        self.assertIn(production_migrate.ROWS_SQL, calls[applied:])
        self.assertIn("'nntunev2_production'", production_migrate.LEDGER_GUARD)

    def test_refuses_admission_mismatches_before_connecting(self):
        cases = {
            "other sha": admission(sha="b" * 40),
            "other manifest": admission(manifest_sha256="0" * 64),
            "first-launch baseline": admission(baseline="empty"),
            "bad backup id": admission(backup=backup(id="x")),
            "backup after window": admission(backup=backup(created_at=NOW)),
            "window not open": admission(window={"start": NOW + 10, "end": NOW + 1000},
                                         backup=backup(created_at=NOW)),
            "window past its kill reserve": admission(window={"start": NOW - 60, "end": NOW + 60}),
            "stale backup": admission(backup=backup(created_at=NOW - 60 - 901)),
            "unfinished backup": admission(backup=backup(state="pending")),
            "other branch backup": admission(backup=backup(branch_id="zzzzzzzzzz")),
            "backup expires too soon": admission(backup=backup(expires_at=NOW + 1800)),
            "window too long": admission(window={"start": NOW - 60, "end": NOW + 3600}),
            "float stamp": admission(window={"start": NOW - 60.0, "end": NOW + 1800}),
        }
        for label, receipt in cases.items():
            with self.subTest(label), self.assertRaises(ValueError):
                self.run_successor(environment(receipt))

    def test_refuses_a_self_consistent_admission_for_another_database(self):
        # Receipt and URL agree with each other, but not with the protected identity the runtime uses.
        clone = "zyxwvutsrq"
        receipt = admission(branch_id=clone, migrator_login=f"migrator.{clone}", backup=backup(branch_id=clone))
        cases = {
            "other branch": environment(receipt, user=f"migrator.{clone}"),
            "other host": environment(admission(direct_host="other.connect.psdb.cloud")),
            "other oid": environment(admission(database_oid="99")),
        }
        for label, env in cases.items():
            with self.subTest(label), self.assertRaises(ValueError):
                self.run_successor(env)
        with self.assertRaises(ValueError):
            self.run_successor(environment(admission()), observed="99:nntunev2_production")

    def test_refuses_a_forged_or_writable_ledger_before_applying(self):
        with self.assertRaises(ValueError):
            self.run_successor(environment(admission()), guard="f")
        self.assertIn(production_migrate.LEDGER_GUARD, self.calls)
        self.assertFalse(any(isinstance(call, tuple) for call in self.calls))

    def test_refuses_an_incomplete_or_extra_ledger_after_applying(self):
        for label, rows in {"missing": LEDGER[:-1], "extra": LEDGER + [["9999_x.sql", "0" * 64]],
                            "twice": LEDGER + LEDGER[-1:]}.items():
            with self.subTest(label), self.assertRaises(ValueError):
                self.run_successor(environment(admission()), rows=rows)

    def test_refuses_duplicate_admission_fields(self):
        env = environment(admission())
        env["PRODUCTION_DATABASE_ADMISSION"] = env["PRODUCTION_DATABASE_ADMISSION"][:-1] + ', "sha": "x"}'
        with self.assertRaises(ValueError):
            self.run_successor(env)


class BoundedApply(unittest.TestCase):
    def test_kills_the_whole_process_group_at_the_deadline(self):
        with tempfile.TemporaryDirectory() as tmp:
            marker = Path(tmp) / "grandchild"
            # The runner's psql is a grandchild: it must die with the runner, before it could commit.
            script = ("import subprocess, sys, time; "
                      "p = subprocess.Popen(['sleep', '30']); open(sys.argv[1], 'w').write(str(p.pid)); "
                      "time.sleep(30)")
            with self.assertRaisesRegex(ValueError, "killed before its commit"):
                production_migrate.bounded_apply(ROOT, {"PATH": os.environ["PATH"]}, "url", time.time() + 1,
                                                 command=[sys.executable, "-c", script, str(marker)])
            grandchild = int(marker.read_text())
            # SIGKILL to the group is immediate; the orphaned sleep is reaped by init shortly after.
            deadline = time.time() + 5
            while time.time() < deadline and os.path.exists(f"/proc/{grandchild}"):
                time.sleep(0.1)
            self.assertFalse(os.path.exists(f"/proc/{grandchild}"), "the grandchild survived the deadline")

    def test_a_runner_refusal_refuses(self):
        with self.assertRaisesRegex(ValueError, "refused"):
            production_migrate.bounded_apply(ROOT, {}, "url", time.time() + 30, command=[sys.executable, "-c", "1/0"])


def step(name):
    return WORKFLOW.split(f"      - name: {name}\n")[1].split("      - name:")[0]


def run_script(block, env, tmp):
    lines = block.split("run: |\n")[1].splitlines()
    script = "\n".join(line[10:] for line in lines[:next(
        (i for i, line in enumerate(lines) if line and not line.startswith(" " * 10)), len(lines))])
    for name in ("python3", "psql"):
        (Path(tmp) / name).write_text(f'#!/bin/sh\necho "$@" >> {tmp}/calls\n')
        (Path(tmp) / name).chmod(0o755)
    return subprocess.run(["bash", "-c", script], capture_output=True, text=True, cwd=ROOT, env={
        "PATH": f"{tmp}:{os.environ['PATH']}", "GITHUB_STEP_SUMMARY": f"{tmp}/summary", **env})


class Workflow(unittest.TestCase):
    def test_custody_is_present_only_for_app_migrate(self):
        block = step("Recheck protected authorization under the mutation lock")
        self.assertIn("HAS_MIGRATOR: ${{ secrets.PRODUCTION_MIGRATOR_URL != '' }}\n"
                      "          HAS_ADMISSION: ${{ secrets.PRODUCTION_DATABASE_ADMISSION != '' }}", block)
        base = {"ACCEPTED_SHA": SHA, "DEPLOY_SHA": SHA, "GITHUB_RUN_ATTEMPT": "1", "GITHUB_ENV": os.devnull}
        for phase, migrator, admitted, ok in (
            ("app-migrate", "true", "true", True), ("app-migrate", "false", "true", False),
            ("api-disarm", "false", "false", True), ("api-disarm", "true", "false", False),
            ("ingest-database", "false", "true", False),
        ):
            env = {**base, "PHASE": phase, "ACCEPTED_MODE": phase, "HAS_MIGRATOR": migrator, "HAS_ADMISSION": admitted}
            with self.subTest(**env), tempfile.TemporaryDirectory() as tmp:
                self.assertEqual(run_script(block, env, tmp).returncode == 0, ok)

    def test_migration_step_runs_only_the_admitted_successor_mode(self):
        block = step("Apply pending app migrations inside the reviewed backup window")
        self.assertIn("if: inputs.phase == 'app-migrate'", block)
        with tempfile.TemporaryDirectory() as tmp:
            self.assertEqual(run_script(block, {}, tmp).returncode, 0)
            self.assertEqual((Path(tmp) / "calls").read_text(),
                             "-EsB .github/scripts/production_migrate.py successor\n")


if __name__ == "__main__":
    unittest.main()
