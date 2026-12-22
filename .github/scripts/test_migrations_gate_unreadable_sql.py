import contextlib
import hashlib
import io
import os
import pathlib
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import migrations_gate


REPO_ROOT = pathlib.Path(__file__).resolve().parents[2]
GATE_SCRIPT = ".github/scripts/migrations_gate.py"


class UnreadableSqlTestCase(unittest.TestCase):
    def setUp(self):
        self.temp_dir = tempfile.TemporaryDirectory()
        self.root = pathlib.Path(self.temp_dir.name)
        self.migrations = self.root / "migrations"
        self.migrations.mkdir()

    def tearDown(self):
        self.temp_dir.cleanup()

    def write_migration(self, name, content="-- migration\n"):
        path = self.migrations / name
        path.write_text(content, encoding="utf-8")
        return path

    def write_manifest(self, entries):
        lines = []
        for filename, target, checksum in entries:
            lines.extend(
                [
                    "[[migration]]",
                    f'file = "{filename}"',
                    f'target = "{target}"',
                    f'sha256 = "{checksum}"',
                    "",
                ]
            )
        (self.migrations / "manifest.toml").write_text(
            "\n".join(lines), encoding="utf-8"
        )

    def manifest_entry(self, filename, target="app"):
        content = (self.migrations / filename).read_bytes()
        return filename, target, hashlib.sha256(content).hexdigest()

    def run_gate_cli(self, *args):
        return subprocess.run(
            ["python3", GATE_SCRIPT, "--root", str(self.root), *args],
            cwd=REPO_ROOT,
            text=True,
            capture_output=True,
            check=False,
        )

    def run_gate_inprocess(self, *args, read_failure=None):
        failures = read_failure or {}
        real_read_bytes = pathlib.Path.read_bytes

        def failing_read_bytes(path_self, *args, **kwargs):
            for victim, exc in failures.items():
                if pathlib.Path(os.fspath(path_self)) == pathlib.Path(
                    os.fspath(victim)
                ):
                    raise exc
            return real_read_bytes(path_self, *args, **kwargs)

        stdout_buf = io.StringIO()
        stderr_buf = io.StringIO()
        with mock.patch.object(
            pathlib.Path, "read_bytes", failing_read_bytes
        ), contextlib.redirect_stdout(stdout_buf), contextlib.redirect_stderr(
            stderr_buf
        ):
            code = migrations_gate.main(["--root", str(self.root), *args])
        return code, stdout_buf.getvalue(), stderr_buf.getvalue()


class TestUnreadableSqlExitTwo(UnreadableSqlTestCase):
    def test_unreadable_sql_exits_two_with_cannot_read(self):
        victim = self.write_migration("0001_first.sql")
        self.write_manifest([self.manifest_entry("0001_first.sql")])

        code, stdout, stderr = self.run_gate_inprocess(
            read_failure={victim: OSError("synthetic unreadable migration")}
        )

        output = stdout + stderr
        self.assertEqual(2, code, output)
        self.assertEqual("", stdout, output)
        self.assertIn("cannot read", stderr, output)
        self.assertIn("0001_first.sql", stderr, output)
        self.assertNotIn("Traceback", output)

if __name__ == "__main__":
    unittest.main()
