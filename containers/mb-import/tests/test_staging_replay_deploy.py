import hashlib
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


if __name__ == "__main__":
    unittest.main()
