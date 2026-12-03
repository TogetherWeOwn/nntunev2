import hashlib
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

    def test_mirror_plan_maps_schema_and_receipts(self):
        entries = [("0001_a.sql", "1" * 64), ("0064_mb_cc0_refresh_state.sql", "2" * 64),
                   ("0065_mb_mirror_slim.sql", "3" * 64)]
        base = deploy.MIRROR_SCHEMA["0064_mb_cc0_refresh_state.sql"]
        def plan(schema, rows=None, size="1|1"):
            replies = [f"{'f' if rows is None else 't'}|{schema}|{size}"] + ([] if rows is None else [rows])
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
        with self.assertRaisesRegex(deploy.Refused, "insufficient_disk_headroom"):
            plan(base, size=f"{deploy.DISK_CAP}|1")
        with patch.dict(deploy.MIRROR_SCHEMA, clear=True, values={"0064_mb_cc0_refresh_state.sql": base}):
            with self.assertRaisesRegex(deploy.Refused, "unpinned_mirror_migration"):
                plan(base)

    def test_mirror_steps_need_a_fresh_plan_and_stay_separate(self):
        entries = [("0064_mb_cc0_refresh_state.sql", "2" * 64), ("0065_mb_mirror_slim.sql", "3" * 64)]
        pending = {"schema": entries[0][0], "recorded": [], "record": entries[:1], "apply": entries[1:],
                   "database_bytes": 1, "largest_table_bytes": 1}
        work = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, work)
        with (
            patch.object(deploy, "DEPLOY", Path(work)), patch.object(deploy, "mirror_entries", return_value=entries),
            patch.object(deploy, "unit_off", return_value=True), patch.object(deploy, "mirror_state", return_value="x"),
            patch.object(deploy, "sql", return_value="migrator"),
            patch.object(deploy, "mirror_plan", return_value=pending),
            patch.object(deploy, "apply_migration") as runner,
        ):
            with self.assertRaisesRegex(deploy.Refused, "stale_plan"):
                deploy.mirror("mirror-apply", "a" * 40, "b" * 64, None, {})
            deploy.mirror("mirror-plan", "a" * 40, None, None, {})
            digest = (Path(work) / "mirror-plan.sha256").read_text()
            with self.assertRaisesRegex(deploy.Refused, "stale_plan"):
                deploy.mirror("mirror-record", "c" * 40, digest, None, {})
            with self.assertRaisesRegex(deploy.Refused, "nothing_to_do_in_this_step"):
                deploy.mirror("mirror-apply", "a" * 40, digest, None, {})
            runner.assert_not_called()
            with patch.object(deploy, "unit_off", return_value=False):
                with self.assertRaisesRegex(deploy.Refused, "competing_service_active"):
                    deploy.mirror("mirror-record", "a" * 40, digest, None, {})
            self.assertEqual(deploy.parse(f"mirror-plan {'a' * 40}"), ("mirror-plan", "a" * 40, None))
            with self.assertRaisesRegex(deploy.Refused, "incorrect_plan_argument"):
                deploy.parse(f"mirror-apply {'a' * 40}")


if __name__ == "__main__":
    unittest.main()
