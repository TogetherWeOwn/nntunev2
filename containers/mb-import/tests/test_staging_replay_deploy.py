import hashlib
import json
import shutil
import sys
import tempfile
import unittest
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

    def test_approvals_reject_duplicate_keys(self):
        document = b'{"approvals": [{"mode": "mirror-apply"}], "approvals": []}'
        with self.assertRaisesRegex(deploy.Refused, "invalid_approvals"):
            deploy.approved(lambda path: document, "mirror-apply", "0" * 64, "a" * 40)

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
            # record-only writes a receipt; an apply also changes the schema in the same commit.
            if not record_only:
                db["schema"] = deploy.MIRROR_SCHEMA[file]
            db["ledger"].append(next(entry for entry in entries if entry[0] == file))
            if db["fail"] == file:
                raise deploy.Refused("client_lost_after_commit")
        def plan():
            deploy.mirror("mirror-plan", "a" * 40, None, read, env)
            return json.loads((Path(work) / "mirror-plan.json").read_text())["plan"]
        def approve(mode, digest, ref="a" * 40):
            approvals.append({"mode": mode, "plan": digest, "ref": ref, "verdict": "approve",
                              "model": "m", "reference": "r"})
        env = {"PGHOST": "mirror", "PGUSER": "migrator"}
        work = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, work)
        lock = Path(work) / "replay.lock"
        with (
            patch.object(deploy, "DEPLOY", Path(work)), patch.object(deploy, "mirror_entries", return_value=entries),
            patch.object(deploy, "unit_off", return_value=True), patch.object(deploy, "mirror_state", return_value="x"),
            patch.object(deploy, "sql", side_effect=sql), patch.object(deploy, "apply_migration", side_effect=runner),
            patch.object(deploy, "APPLIER_LOCKS", (lock, Path(work) / "absent" / "refresh.lock")),
        ):
            with self.assertRaisesRegex(deploy.Refused, "stale_plan"):
                deploy.mirror("mirror-record", "a" * 40, "b" * 64, read, env)
            digest = plan()
            self.assertNotEqual(plan(), digest, "every issuance is unique")
            digest = plan()
            with self.assertRaisesRegex(deploy.Refused, "plan_not_approved_on_main"):
                deploy.mirror("mirror-record", "c" * 40, digest, read, env)
            approve("mirror-apply", digest)
            approve("mirror-record", digest, ref="c" * 40)
            with self.assertRaisesRegex(deploy.Refused, "plan_not_approved_on_main"):
                deploy.mirror("mirror-record", "c" * 40, digest, read, env)
            approvals.append({"mode": "mirror-record", "plan": digest, "verdict": "approve"})
            with self.assertRaisesRegex(deploy.Refused, "invalid_approvals"):
                deploy.mirror("mirror-record", "c" * 40, digest, read, env)
            approvals.pop()
            with lock.open("a") as held:
                deploy.fcntl.flock(held, deploy.fcntl.LOCK_EX)
                with self.assertRaisesRegex(deploy.Refused, "applier_running"):
                    deploy.mirror("mirror-record", "c" * 40, digest, read, env)
            with self.assertRaisesRegex(deploy.Refused, "nothing_to_do_in_this_step"):
                deploy.mirror("mirror-apply", "c" * 40, digest, read, env)
            approve("mirror-record", digest)
            files[deploy.RUNNER[0]] = b"changed runner"
            with self.assertRaisesRegex(deploy.Refused, "stale_plan"):
                deploy.mirror("mirror-record", "c" * 40, digest, read, env)
            files[deploy.RUNNER[0]] = b"runner"
            for change, reason in (({"unit_off": False}, "competing_service_active"),
                                   ({"mirror_state": ["x", "moved"]}, "replay_checkpoint_moved")):
                key, value = next(iter(change.items()))
                mock = {"side_effect": value} if isinstance(value, list) else {"return_value": value}
                with patch.object(deploy, key, **mock), self.assertRaisesRegex(deploy.Refused, reason):
                    deploy.mirror("mirror-record", "c" * 40, digest, read, env)
            # The checkpoint check after the plan is consumed: retrying needs a new approval.
            digest = plan()
            approve("mirror-record", digest)
            db["fail"] = "silent"
            with self.assertRaisesRegex(deploy.Refused, "readback_mismatch"):
                deploy.mirror("mirror-record", "c" * 40, digest, read, env)
            digest = plan()
            approve("mirror-record", digest)
            # An interrupted backfill resumes from the receipts it left.
            db["fail"] = entries[0][0]
            with self.assertRaisesRegex(deploy.Refused, "client_lost_after_commit"):
                deploy.mirror("mirror-record", "c" * 40, digest, read, env)
            with self.assertRaisesRegex(deploy.Refused, "stale_plan"):
                deploy.mirror("mirror-record", "c" * 40, digest, read, env)
            digest = plan()
            approve("mirror-record", digest)
            deploy.mirror("mirror-record", "c" * 40, digest, read, env)
            self.assertEqual((db["ledger"], db["schema"]), (entries[:2], deploy.MIRROR_SCHEMA[entries[1][0]]))
            # A lost response after the 0065 commit leaves nothing pending.
            digest = plan()
            approve("mirror-apply", digest)
            db["fail"] = entries[2][0]
            with self.assertRaisesRegex(deploy.Refused, "client_lost_after_commit"):
                deploy.mirror("mirror-apply", "c" * 40, digest, read, env)
            with patch("builtins.print") as printed:
                plan()
            final = json.loads(printed.call_args.args[0])
            self.assertEqual((final["schema"], final["record"], final["apply"]), (entries[2][0], [], []))
            self.assertEqual(deploy.parse(f"mirror-plan {'a' * 40}"), ("mirror-plan", "a" * 40, None))
            with self.assertRaisesRegex(deploy.Refused, "incorrect_plan_argument"):
                deploy.parse(f"mirror-apply {'a' * 40}")

if __name__ == "__main__":
    unittest.main()
