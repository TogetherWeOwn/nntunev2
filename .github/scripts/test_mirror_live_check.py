import subprocess
import tempfile
import unittest
from pathlib import Path

import app_live_check
import mirror_live_check as live


class MirrorLiveCheckTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.git("init", "-q")
        self.entries = ""
        self.write("workers/mb/src/lib.rs", "SELECT sort_name FROM mb_artist")
        self.migration("0001_mirror.sql", "mirror", "CREATE TABLE mb_artist(sort_name text);")
        self.live = self.commit()
        self.write("workers/mb/src/lib.rs", "SELECT 1")
        self.unused = self.commit()

    def git(self, *args):
        return subprocess.run(["git", "-C", str(self.root), "-c", "user.name=test", "-c", "user.email=test@example.invalid", *args],
                              check=True, capture_output=True, text=True).stdout.strip()

    def write(self, name, text):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def migration(self, name, target, sql):
        self.write(f"migrations/{name}", sql)
        self.entries += f'[[migration]]\nfile = "{name}"\ntarget = "{target}"\n'
        self.write("migrations/manifest.toml", self.entries)

    def commit(self):
        self.git("add", "-A")
        self.git("commit", "-qm", "change")
        return self.git("rev-parse", "HEAD")

    def check(self, mb, api=None, tag=None, versions=("v",)):
        def read(path):
            worker, _, rest = path.partition("/")
            commit = mb if worker == "nntune-mb-production" else api or mb
            if rest == "deployments":
                return {"deployments": [{"versions": [{"version_id": version} for version in versions]}, {"versions": []}]}
            return {"annotations": {"workers/tag": tag or commit},
                    "resources": {"bindings": [{"type": "plain_text", "name": "RELEASE_SHA", "text": commit}]}}
        return live.problems(self.root, read)

    def drop(self, target="mirror"):
        self.migration("0002_drop.sql", target, "ALTER TABLE mb_artist DROP COLUMN sort_name;")
        self.commit()

    def test_a_drop_is_compared_with_the_code_that_serves_and_not_with_main(self):
        self.drop()
        self.assertEqual(self.check(self.unused), [])
        for commits in ((self.live, self.unused), (self.unused, self.live)):
            self.assertRegex("\n".join(self.check(*commits)), r"0002_drop\.sql: DROP COLUMN \(sort_name is still used")

    def test_a_migration_of_the_app_database_does_not_stop_the_mirror(self):
        self.drop("app")
        self.assertEqual(self.check(self.live), [])

    def test_app_preflight_ignores_a_mirror_drop_but_checks_an_app_drop(self):
        self.drop()
        app = self.root / "migrations/0003_app.sql"
        app.write_text("SELECT 1;")
        self.commit()
        app_live_check.check_app(self.root, {self.live}, [app])
        app.write_text("ALTER TABLE users DROP COLUMN sort_name;")
        self.commit()
        with self.assertRaisesRegex(SystemExit, "0003_app.sql: DROP COLUMN"):
            app_live_check.check_app(self.root, {self.live, self.unused}, [app])

    def test_no_clear_answer_stops(self):
        self.drop()
        other = self.git("commit-tree", "HEAD^{tree}", "-p", self.unused, "-m", "not on main")
        for case in ({"mb": "main"}, {"mb": self.unused, "tag": self.live}, {"mb": self.unused, "versions": ()}):
            with self.subTest(case), self.assertRaises(ValueError):
                self.check(**case)
        with self.assertRaises(subprocess.CalledProcessError):
            self.check(other)


if __name__ == "__main__":
    unittest.main()
