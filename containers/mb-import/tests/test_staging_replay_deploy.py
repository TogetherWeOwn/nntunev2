import hashlib
import json
import shutil
import sys
import tempfile
import unittest
from contextlib import nullcontext
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import staging_replay_deploy as deploy


class StagingTest(unittest.TestCase):
    def test_refuses_unpinned_endpoint_and_wrong_database(self):
        config = {"host": "other.psdb.cloud", "replay": {"user": "fixture", "password": "fixture"}}
        with self.assertRaisesRegex(deploy.Refused, "unexpected_mirror_endpoint"):
            deploy.connection(config, "replay")
        with patch.object(deploy, "MIRROR_HOST_SHA", hashlib.sha256(config["host"].encode()).hexdigest()):
            env = deploy.connection(config, "replay")
        self.assertEqual((env["PGDATABASE"], env["PGSSLMODE"]), ("postgres", "verify-full"))
        with patch.object(deploy, "sql", return_value=f"nntunev2_staging|{deploy.CURSOR_SHA}|f"):
            with self.assertRaisesRegex(deploy.Refused, "unexpected_mirror_database"):
                deploy.mirror_state(env)

    def test_plan_and_stale_apply_do_not_write_mirror_or_install(self):
        with tempfile.TemporaryDirectory() as work:
            config = Mock()
            config.lstat.return_value = SimpleNamespace(st_uid=0, st_mode=0o600)
            config.is_symlink.return_value = False
            config.read_bytes.return_value = b"{}"
            envs = [{"PGUSER": "migrator"}, {"PGUSER": "replay"}]
            with (
                patch.object(deploy, "DEPLOY", Path(work)), patch.object(deploy, "CONFIG", config),
                patch.object(deploy, "revision") as revision, patch.object(deploy, "unit_off", return_value=True),
                patch.object(deploy, "check_credentials"),
                patch.object(deploy, "connection", side_effect=envs * 2),
                patch.object(deploy, "mirror_state", return_value="absent"),
                patch.object(deploy, "source_state", return_value=deploy.BASELINE),
                patch.object(deploy, "runtime_role", return_value="replay"),
                patch.object(deploy, "sql", return_value="migrator"),
                patch.object(deploy, "migrate") as migrate, patch.object(deploy, "install") as install,
                patch.object(deploy, "stop") as stop,
            ):
                deploy.run(f"plan {'a' * 40}")
                self.assertEqual(len((Path(work) / "plan.sha256").read_text()), 64)
                with self.assertRaisesRegex(deploy.Refused, "stale_plan"):
                    deploy.run(f"apply {'a' * 40} {'b' * 64}")
                deploy.run(f"rollback {'a' * 40}")
                stop.assert_called_once_with()
                self.assertEqual(revision.call_count, 2)
                migrate.assert_not_called()
                install.assert_not_called()

    def test_first_cycle_timeout_leaves_the_service_running(self):
        def systemctl(*args, timeout=30, **_):
            if args[1] == "start":
                raise deploy.subprocess.TimeoutExpired(args, timeout)
            return b""

        with tempfile.TemporaryDirectory() as code, patch.object(deploy, "CODE", Path(code)), \
                patch.object(deploy, "publish"), patch.object(deploy, "command", side_effect=systemctl):
            with self.assertRaisesRegex(deploy.FirstCycleRunning, "first_cycle_still_running"):
                deploy.install(lambda name: b"", {})

        with tempfile.TemporaryDirectory() as work:
            config = Mock()
            config.lstat.return_value = SimpleNamespace(st_uid=0, st_mode=0o600)
            config.is_symlink.return_value = False
            config.read_bytes.return_value = b"{}"
            for failure, stopped in ((deploy.FirstCycleRunning("first_cycle_still_running"), False),
                                     (deploy.Refused("first_cycle_not_committed"), True)):
                with (
                    patch.object(deploy, "DEPLOY", Path(work)), patch.object(deploy, "CONFIG", config),
                    patch.object(deploy, "revision"), patch.object(deploy, "unit_off", return_value=True),
                    patch.object(deploy, "check_credentials"),
                    patch.object(deploy, "connection", side_effect=[{"PGUSER": "migrator"}, {"PGUSER": "replay"}] * 2),
                    patch.object(deploy, "mirror_state", return_value="190836|31|digest"),
                    patch.object(deploy, "source_state", return_value="190836|31|digest"),
                    patch.object(deploy, "runtime_role", return_value="replay"),
                    patch.object(deploy, "sql", return_value="migrator"), patch.object(deploy, "migrate"),
                    patch.object(deploy, "install", side_effect=failure), patch.object(deploy, "stop") as stop,
                    patch.object(deploy, "command") as command,
                ):
                    deploy.run(f"plan {'a' * 40}")
                    digest = (Path(work) / "plan.sha256").read_text()
                    with self.assertRaisesRegex(deploy.Refused, str(failure)):
                        deploy.run(f"apply {'a' * 40} {digest}")
                    self.assertEqual(stop.called, stopped)
                    command.assert_not_called()

    def test_unit_off_needs_inactive_disabled_and_no_queued_job(self):
        cases = (("ActiveState=failed\nUnitFileState=static\nJob=\n", True),
                 ("ActiveState=inactive\nUnitFileState=disabled\nJob=\n", True),
                 ("ActiveState=inactive\nUnitFileState=static\nJob=4242\n", False),
                 ("ActiveState=activating\nUnitFileState=static\nJob=4242\n", False),
                 ("ActiveState=inactive\nUnitFileState=enabled\nJob=\n", False))
        for shown, off in cases:
            with patch.object(deploy, "command", return_value=shown.encode()):
                self.assertEqual(deploy.unit_off(deploy.SERVICE), off, shown)

    def test_compact_activation_can_retry_without_starting_the_timer(self):
        revision = "a" * 40
        checkpoint = deploy.BASELINE
        migrator = {"PGHOST": "mirror", "PGUSER": "migrator"}
        runtime = {"PGUSER": "replay"}
        receipt = deploy.compact_receipt(revision, False, checkpoint, checkpoint, migrator)
        read = lambda path: Path(deploy.__file__).read_bytes() if path == deploy.SELF else b"fixture"
        with (
            patch.object(deploy, "applier_locks", side_effect=nullcontext),
            patch.object(deploy, "quiet"), patch.object(deploy, "check_credentials"),
            patch.object(deploy, "compact_status", return_value=(False, checkpoint, checkpoint)) as status,
            patch.object(deploy, "source_state", return_value=checkpoint),
            patch.object(deploy, "compact_artifact", return_value=True),
            patch.object(deploy, "sql", side_effect=lambda _, query: "migrator" if "current_user" in query else "100"),
            patch.object(deploy, "runtime_role", return_value="replay"),
            patch.object(deploy, "install", side_effect=[OSError, None, None]) as install,
            patch.object(deploy, "activate_compact") as activate,
            patch.object(deploy, "command") as command, patch("builtins.print"),
        ):
            with self.assertRaises(OSError):
                deploy.compact("compact-activate", revision, receipt, read, migrator, runtime)
            activate.assert_not_called()
            command.assert_not_called()
            activate.side_effect = lambda *_: setattr(status, "return_value", (True, checkpoint, checkpoint))
            deploy.compact("compact-activate", revision, receipt, read, migrator, runtime)
            activate.assert_called_once_with(migrator, "replay")
            command.assert_not_called()
            with self.assertRaisesRegex(deploy.Refused, "stale_compact_plan"):
                deploy.compact("compact-resume", revision, receipt, read, migrator, runtime)
            active_receipt = deploy.compact_receipt(revision, True, checkpoint, checkpoint, migrator)
            deploy.compact("compact-resume", revision, active_receipt, read, migrator, runtime)
            install.assert_called_with(read, runtime, compact=True, start=False)
            command.assert_called_once_with("systemctl", "enable", "--now", deploy.TIMER)

    def test_mirror_plan_maps_schema_and_receipts(self):
        entries = [("0001_a.sql", "1" * 64), ("0064_mb_cc0_refresh_state.sql", "2" * 64),
                   ("0065_mb_mirror_slim.sql", "3" * 64)]
        base = deploy.MIRROR_SCHEMA["0064_mb_cc0_refresh_state.sql"]
        def plan(schema, rows=None, size="1|1", seeded="1"):
            replies = [f"{'f' if rows is None else 't'}|{seeded}|{schema}|{size}"] + ([] if rows is None else [rows])
            with patch.object(deploy, "sql", side_effect=replies):
                return deploy.mirror_plan({}, entries)
        fresh = plan(base)
        self.assertEqual((fresh["record"], fresh["apply"]), (entries[:2], entries[2:]))
        done = plan(deploy.MIRROR_SCHEMA["0065_mb_mirror_slim.sql"], "\n".join(" ".join(e) for e in entries))
        self.assertEqual((done["record"], done["apply"]), ([], []))
        rollback = entries + [("0066_restore.sql", "4" * 64)]
        ledger = "\n".join(" ".join(entry) for entry in rollback)
        with (patch.dict(deploy.MIRROR_SCHEMA, {"0066_restore.sql": base}),
              patch.object(deploy, "sql", side_effect=[f"t|1|{base}|1|1", ledger])):
            self.assertEqual(deploy.mirror_plan({}, rollback)["schema"], "0066_restore.sql")
        for schema, rows, reason in ((base, f"0065_mb_mirror_slim.sql {'3' * 64}", "ledger_does_not_match_schema"),
                                     (base, f"0001_a.sql {'9' * 64}", "ledger_does_not_match_schema"),
                                     ("0" * 64, None, "unexpected_mirror_schema")):
            with self.assertRaisesRegex(deploy.Refused, reason):
                plan(schema, rows)
        with self.assertRaisesRegex(deploy.Refused, "import_state_singleton_missing"):
            plan(base, seeded="0")
        with self.assertRaisesRegex(deploy.Refused, "insufficient_disk_headroom"):
            plan(base, size=f"{deploy.DISK_CAP}|1")
        with patch.dict(deploy.MIRROR_SCHEMA, clear=True, values={"0064_mb_cc0_refresh_state.sql": base}):
            with self.assertRaisesRegex(deploy.Refused, "unpinned_mirror_migration"):
                plan(base)

    def test_mirror_steps_need_a_fresh_plan_and_stay_separate(self):
        entries = [("0001_mb_mirror.sql", "1" * 64), ("0064_mb_cc0_refresh_state.sql", "2" * 64),
                   ("0065_mb_mirror_slim.sql", "3" * 64)]
        db = {"schema": deploy.MIRROR_SCHEMA[entries[1][0]], "ledger": [], "fail": None}
        files = {path: b"runner" for path in deploy.RUNNER}
        files[deploy.SELF] = Path(deploy.__file__).read_bytes()
        approvals = []
        def read(path):
            return json.dumps({"approvals": approvals}).encode() if path == deploy.APPROVALS else files[path]
        def sql(env, statement, **_):
            if "current_user;" in statement:
                return "migrator"
            if "to_regclass" in statement:
                return f"{'t' if db['ledger'] else 'f'}|1|{db['schema']}|1|1"
            return "\n".join(" ".join(row) for row in db["ledger"])
        def runner(read, ref, env, file, record_only):
            if db["fail"] == "silent":
                return
            if not record_only:
                db["schema"] = deploy.MIRROR_SCHEMA[file]
            db["ledger"].append(next(entry for entry in entries if entry[0] == file))
            if db["fail"] == file:
                raise deploy.Refused("client_lost_after_commit")
        def plan(*modes, ref="a" * 40):
            with patch("builtins.print") as printed:
                deploy.mirror("mirror-plan", "a" * 40, None, read, env)
            digest = json.loads(printed.call_args.args[0])["plan"]
            approvals.extend({"mode": mode, "plan": digest, "ref": ref, "verdict": "approve",
                              "model": "m", "reference": "r"} for mode in modes)
            return digest
        def refused(mode, digest, reason):
            with self.assertRaisesRegex(deploy.Refused, reason):
                deploy.mirror(mode, "c" * 40, digest, read, env)
        env = {"PGHOST": "mirror", "PGUSER": "migrator"}
        work = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, work)
        lock = Path(work) / "replay.lock"
        with (
            patch.object(deploy, "DEPLOY", Path(work)), patch.object(deploy, "mirror_entries", return_value=entries),
            patch.object(deploy, "unit_off", return_value=True), patch.object(deploy, "mirror_state", return_value="x"),
            patch.object(deploy, "sql", side_effect=sql), patch.object(deploy, "apply_migration", side_effect=runner),
            patch.object(deploy, "APPLIER_LOCKS", (lock, Path(work) / "absent" / "refresh.lock")),
            patch.object(deploy, "command", return_value=b"LoadState=not-found\n"),
        ):
            refused("mirror-record", "b" * 64, "stale_plan")
            self.assertNotEqual(plan(), plan(), "every issuance is unique")
            refused("mirror-record", "b" * 64, "stale_plan")
            digest = plan("mirror-apply")
            refused("mirror-record", digest, "plan_not_approved_on_main")
            refused("mirror-record", digest, "stale_plan")  # consumed by the refused attempt
            refused("mirror-apply", plan("mirror-apply"), "nothing_to_do_in_this_step")
            refused("mirror-record", plan("mirror-record", ref="c" * 40), "plan_not_approved_on_main")
            digest = plan("mirror-record")
            approvals.append({"mode": "mirror-record", "plan": digest, "verdict": "approve"})
            refused("mirror-record", digest, "invalid_approvals")
            approvals.pop()
            with self.assertRaisesRegex(deploy.Refused, "invalid_approvals"):
                deploy.approved(lambda path: b'{"approvals": [], "approvals": []}', "mirror-apply", digest, "a" * 40)
            digest = plan("mirror-record")
            files[deploy.RUNNER[0]] = b"changed runner"
            refused("mirror-record", digest, "stale_plan")
            files[deploy.RUNNER[0]] = b"runner"
            digest = plan("mirror-record")
            with lock.open("a") as held:
                deploy.fcntl.flock(held, deploy.fcntl.LOCK_EX)
                refused("mirror-record", digest, "applier_running")
            refused("mirror-record", digest, "stale_plan")  # consumed before the applier locks
            digest = plan("mirror-record")
            with patch.object(deploy, "command", return_value=b"LoadState=loaded\n"):
                refused("mirror-record", digest, "applier_lock_unavailable")
            files[deploy.SELF] = b"other command"
            refused("mirror-record", "b" * 64, "installed_command_differs_from_main")
            files[deploy.SELF] = Path(deploy.__file__).read_bytes()
            digest = plan("mirror-record")
            with patch.object(deploy, "unit_off", return_value=False):
                refused("mirror-record", digest, "competing_service_active")
            digest = plan("mirror-record")
            with patch.object(deploy, "mirror_state", side_effect=["x", "moved"]):
                refused("mirror-record", digest, "replay_checkpoint_moved")
            db["fail"] = "silent"
            refused("mirror-record", plan("mirror-record"), "readback_mismatch")
            # An interrupted backfill resumes from the receipts it left.
            db["fail"] = entries[0][0]
            refused("mirror-record", plan("mirror-record"), "client_lost_after_commit")
            deploy.mirror("mirror-record", "c" * 40, plan("mirror-record"), read, env)
            self.assertEqual((db["ledger"], db["schema"]), (entries[:2], deploy.MIRROR_SCHEMA[entries[1][0]]))
            # A checkpoint that moves while 0065 commits fails the step; the next plan shows it applied.
            digest = plan("mirror-apply")
            with patch.object(deploy, "mirror_state", side_effect=["x", "x", "moved"]):
                refused("mirror-apply", digest, "replay_checkpoint_moved")
            with patch("builtins.print") as printed:
                deploy.mirror("mirror-plan", "a" * 40, None, read, env)
            final = json.loads(printed.call_args.args[0])
            self.assertEqual((final["schema"], final["record"], final["apply"]), (entries[2][0], [], []))
            self.assertEqual(deploy.parse(f"mirror-plan {'a' * 40}"), ("mirror-plan", "a" * 40, None))
            with self.assertRaisesRegex(deploy.Refused, "incorrect_plan_argument"):
                deploy.parse(f"mirror-apply {'a' * 40}")

if __name__ == "__main__":
    unittest.main()
