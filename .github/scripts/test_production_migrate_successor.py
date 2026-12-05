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
LAUNCH = [row[0] for row in LEDGER].index(production_migrate.LAUNCH_HEAD) + 1


def backup(**changes):
    return {"id": "bk_0123456789", "created_at": NOW - 120, "completed_at": NOW - 90, "state": "success",
            "branch_id": BRANCH, "expires_at": NOW + 1800 + 86400, **changes}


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
    def run_successor(self, env, *, guard="t", rows=(LEDGER, LEDGER), observed="16384:nntunev2_production"):
        calls = self.calls = []
        ledgers = iter(rows)

        def query(connection, sql):
            calls.append(sql)
            if sql in (production_migrate.LEDGER_GUARD, production_migrate.LAUNCH_ANCHORS):
                return guard
            if sql == production_migrate.LEDGER_ROWS:
                return json.dumps(next(ledgers))
            return observed

        def apply(root, env, url, deadline, now):
            calls.append(("apply", deadline))

        production_migrate.migrate_successor(env, now=lambda: NOW, query=query, apply=apply)
        return calls

    def test_refuses_admission_mismatches_before_connecting(self):
        cases = {
            "other sha": admission(sha="b" * 40),
            "other manifest": admission(manifest_sha256="0" * 64),
            "first-launch baseline": admission(baseline="empty"), "bad backup id": admission(backup=backup(id="x")),
            "backup after window": admission(backup=backup(created_at=NOW)),
            "backup completes after window start": admission(backup=backup(completed_at=NOW - 30)),
            "window not open": admission(window={"start": NOW + 10, "end": NOW + 1000}, backup=backup(created_at=NOW)),
            "window past its kill reserve": admission(window={"start": NOW - 60, "end": NOW + 60}),
            "stale backup": admission(backup=backup(created_at=NOW - 60 - 901)),
            "unfinished backup": admission(backup=backup(state="pending")),
            "other branch backup": admission(backup=backup(branch_id="zzzzzzzzzz")),
            "backup expires too soon": admission(backup=backup(expires_at=NOW + 1800)),
            "window too long": admission(window={"start": NOW - 60, "end": NOW + 3600}),
            "float stamp": admission(window={"start": NOW - 60.0, "end": NOW + 1800}),
            "owner promotion receipt": admission(phase="owner-bootstrap"),
            "owner restore receipt": admission(phase="owner-bootstrap-restore"),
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

    def test_requires_a_launch_prefix_before_and_the_full_ledger_after_applying(self):
        calls = self.run_successor(environment(admission()), rows=(LEDGER[:LAUNCH], LEDGER))
        applied = calls.index(("apply", NOW + 1800 - production_migrate.KILL_RESERVE))
        self.assertEqual(calls[applied + 1:].count(production_migrate.LEDGER_ROWS), 1)
        self.assertTrue(production_migrate.LEDGER_ROWS.startswith("SET row_security = off;"))
        self.run_successor(environment(admission()), rows=(LEDGER[:LAUNCH + 1], LEDGER))  # retry after one commit
        extra = [["9999_x.sql", "0" * 64]]
        for label, before, guard in (("short of the launch", LEDGER[:LAUNCH - 1], "t"), ("writable", LEDGER, "f"),
                                     ("gap", LEDGER[:1] + LEDGER[2:LAUNCH], "t"), ("twice", LEDGER + LEDGER[-1:], "t"),
                                     ("unknown row", LEDGER[:LAUNCH] + extra, "t")):
            with self.subTest(before=label), self.assertRaises(ValueError):
                self.run_successor(environment(admission()), rows=(before, LEDGER), guard=guard)
            self.assertFalse(any(isinstance(call, tuple) for call in self.calls))
        for label, after in {"missing": LEDGER[:-1], "extra": LEDGER + extra}.items():
            with self.subTest(after=label), self.assertRaises(ValueError):
                self.run_successor(environment(admission()), rows=(LEDGER, after))

    def test_owner_bootstrap_requires_its_phase_and_the_complete_ledger(self):
        roles, original = [], production_migrate.set_bootstrap_owner_role
        production_migrate.set_bootstrap_owner_role = lambda *args, **kwargs: roles.append((args[2:], kwargs["restore"]))
        self.addCleanup(setattr, production_migrate, "set_bootstrap_owner_role", original)

        def run(phase, *, restore=False, ledger=LEDGER):
            env = environment(admission(phase=phase), PRODUCTION_OWNER_BOOTSTRAP_INVITE_SHA256="f" * 64)
            query = lambda connection, sql: (json.dumps(ledger) if sql == production_migrate.LEDGER_ROWS else
                                             "t" if sql in (production_migrate.LEDGER_GUARD,
                                                            production_migrate.LAUNCH_ANCHORS)
                                             else "16384:nntunev2_production")
            production_migrate.bootstrap_owner(env, restore=restore, now=lambda: NOW, query=query)

        for label, phase, restore, ledger in (("restore receipt", "owner-bootstrap-restore", False, LEDGER),
                                              ("promotion receipt", "owner-bootstrap", True, LEDGER),
                                              ("migration receipt", None, False, LEDGER),
                                              ("pending migration", "owner-bootstrap", False, LEDGER[:-1])):
            with self.subTest(label), self.assertRaises(ValueError):
                run(phase, restore=restore, ledger=ledger)
        self.assertEqual(roles, [])
        run("owner-bootstrap")
        run("owner-bootstrap-restore", restore=True)
        expected = (NOW + 1800 - production_migrate.KILL_RESERVE, NOW - 120)
        self.assertEqual(roles, [(expected, False), (expected, True)])

    def test_accepts_an_app_migrate_receipt_with_or_without_its_phase(self):
        self.run_successor(environment(admission(phase="app-migrate")))
        self.run_successor(environment(admission()))

    def test_refuses_duplicate_admission_fields(self):
        with self.assertRaises(ValueError):
            self.run_successor(dict(environment(admission()), PRODUCTION_DATABASE_ADMISSION='{"sha": 1, "sha": 2}'))


def alive(pid):  # a zombie has already exited
    try:
        return Path(f"/proc/{pid}/stat").read_text().split(") ")[1][0] != "Z"
    except OSError:  # the process exited while being read
        return False


class BoundedApply(unittest.TestCase):
    def assert_group_reaped(self, exit_code, reason, deadline):
        with tempfile.TemporaryDirectory() as tmp:
            marker = Path(tmp) / "grandchild"
            # The runner's psql is a grandchild: it must die with the runner on every exit path.
            script = ("import subprocess, sys, time; p = subprocess.Popen(['sleep', '30']); "
                      f"open(sys.argv[1], 'w').write(str(p.pid)); time.sleep({exit_code is None} * 30); "
                      f"sys.exit({exit_code or 0})")
            with self.assertRaisesRegex(ValueError, reason):
                production_migrate.bounded_apply(ROOT, {"PATH": os.environ["PATH"]}, "url", time.time() + deadline,
                                                 command=[sys.executable, "-c", script, str(marker)])
            grandchild = int(marker.read_text())
            until = time.time() + 5
            while time.time() < until and alive(grandchild):
                time.sleep(0.1)
            self.assertFalse(alive(grandchild), "the grandchild survived")

    def test_kills_the_whole_process_group_at_the_deadline(self):
        self.assert_group_reaped(None, "unresolved", 3)

    def test_a_runner_failure_refuses_and_reaps_its_group(self):
        self.assert_group_reaped(1, "refused", 30)

    def test_never_starts_the_runner_after_the_deadline(self):
        with self.assertRaisesRegex(ValueError, "before the runner started"):
            production_migrate.bounded_apply(ROOT, {}, "url", time.time() - 1, command=["false"])

    def test_the_real_successor_apply_entry_refuses_with_a_fixed_message(self):
        with self.assertRaisesRegex(ValueError, "refused"):
            production_migrate.bounded_apply(ROOT, {"PATH": os.environ["PATH"], "GITHUB_RUN_ID": "1"},
                                             "postgresql://u:p@localhost:5432/other", time.time() + 30)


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
    def test_database_custody_is_limited_to_the_admitted_phase(self):
        block = step("Recheck protected authorization under the mutation lock")
        self.assertIn("HAS_MIGRATOR: ${{ secrets.PRODUCTION_MIGRATOR_URL != '' }}\n"
                      "          HAS_ADMISSION: ${{ secrets.PRODUCTION_DATABASE_ADMISSION != '' }}", block)
        self.assertIn("HAS_MUSIC_ADMISSION: ${{ secrets.PRODUCTION_MUSIC_P1_ADMISSION != '' }}", block)
        probe = step("Require no repository or organization release custody")
        for secret in ("PRODUCTION_MUSIC_P1_ADMISSION", "PRODUCTION_MUSIC_P1_FIXTURE_PLAN",
                       "PRODUCTION_PRIVATE_LISTENING_COHORT"):
            self.assertIn(f"secrets.{secret} != ''", probe)
        base = {"ACCEPTED_SHA": SHA, "DEPLOY_SHA": SHA, "GITHUB_RUN_ATTEMPT": "1", "GITHUB_ENV": os.devnull}
        cases = (
            ("app-migrate", "true", "true", "false", True),
            ("app-migrate", "false", "true", "false", False),
            ("app-migrate", "true", "true", "true", False),
            ("owner-bootstrap", "true", "true", "true", True),
            ("owner-bootstrap", "true", "true", "false", False),
            ("owner-bootstrap-restore", "true", "true", "true", True),
            ("owner-invite-reissue", "true", "true", "false", True),
            ("owner-invite-reissue", "true", "true", "true", False),
            ("owner-invite-revoke", "true", "true", "false", True),
            ("owner-invite-revoke", "true", "false", "false", False),
            ("api-disarm", "false", "false", "false", True),
            ("api-disarm", "true", "false", "false", False),
            ("ingest-database", "false", "true", "false", False),
            ("music-fixture-scope", "true", "true", "false", True),
            ("music-fixture-admit", "true", "true", "false", True),
            ("music-fixture-admit", "true", "false", "false", False),
            ("music-fixture-admit", "true", "true", "true", False),
        )
        for phase, migrator, admitted, invite, ok in cases:
            music = phase == "music-fixture-admit"
            rotation = phase in {"owner-invite-reissue", "owner-invite-revoke"}
            env = {**base, "PHASE": phase, "ACCEPTED_MODE": phase, "HAS_MIGRATOR": migrator,
                   "HAS_ADMISSION": admitted, "HAS_OWNER_INVITE": invite,
                   "HAS_MUSIC_ADMISSION": str(music).lower(), "HAS_INVITE_ROTATION": str(rotation).lower()}
            with self.subTest(**env), tempfile.TemporaryDirectory() as tmp:
                self.assertEqual(run_script(block, env, tmp).returncode == 0, ok)
                if ok:
                    wrong_invite = {**env, "HAS_OWNER_INVITE": "false" if invite == "true" else "true"}
                    self.assertNotEqual(run_script(block, wrong_invite, tmp).returncode, 0)
                self.assertNotEqual(run_script(block, env | {"HAS_MUSIC_ADMISSION": str(not music).lower()}, tmp).returncode, 0)
                self.assertNotEqual(run_script(block, env | {"HAS_INVITE_ROTATION": str(not rotation).lower()}, tmp).returncode, 0)

    def test_database_change_runs_only_the_admitted_operation(self):
        block = step("Apply the authorized app database change inside the reviewed backup window")
        commands = {
            "app-migrate": "production_migrate.py successor",
            "owner-bootstrap": "production_migrate.py owner-bootstrap",
            "owner-bootstrap-restore": "production_migrate.py owner-bootstrap-restore",
            "owner-invite-reissue": "production_migrate.py owner-invite",
            "owner-invite-revoke": "production_migrate.py owner-invite",
            "music-fixture-scope": "production_music_fixture.py",
            "music-fixture-admit": "production_music_fixture.py",
        }
        condition = block.splitlines()[0].strip()
        self.assertTrue(condition.startswith("if: contains(fromJSON('") and condition.endswith("'), inputs.phase)"))
        self.assertCountEqual(json.loads(condition.split("'", 2)[1]), commands)
        for phase, command in commands.items():
            with self.subTest(phase=phase), tempfile.TemporaryDirectory() as tmp:
                (Path(tmp) / "node").symlink_to(Path(tmp) / "python3")
                self.assertEqual(run_script(block, {"PHASE": phase}, tmp).returncode, 0)
                self.assertEqual((Path(tmp) / "calls").read_text(), "ci/production-feature-arm.mjs verify:off\n"
                                 f"-EsB .github/scripts/{command}\n")


if __name__ == "__main__":
    unittest.main()
