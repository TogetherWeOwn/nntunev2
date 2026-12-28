#!/usr/bin/env python3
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


class RenamedFromTests(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.root = pathlib.Path(self.dir.name)
        self.migrations = self.root / "migrations"
        self.migrations.mkdir()
        (self.migrations / "0003_beta.sql").write_text("-- beta\n", encoding="utf-8")
        self.sha = hashlib.sha256(b"-- beta\n").hexdigest()

    def tearDown(self):
        self.dir.cleanup()

    def run_gate(self, manifest):
        (self.migrations / "manifest.toml").write_text(manifest, encoding="utf-8")
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = migrations_gate.main(["--root", str(self.root)])
        return code, out.getvalue() + err.getvalue()

    def manifest(self, renamed_from=""):
        return ('[[migration]]\nfile = "0003_beta.sql"\ntarget = "app"\n'
                f'sha256 = "{self.sha}"\n{renamed_from}')

    def test_valid_rename_history_passes(self):
        line = f'renamed_from = [{{ file = "0001_beta_old.sql", sha256 = "{self.sha}" }}]\n'
        code, output = self.run_gate(self.manifest(line))
        self.assertEqual(code, 0, output)

    def test_alias_sha_must_equal_entry_sha(self):
        line = f'renamed_from = [{{ file = "0001_beta_old.sql", sha256 = "{"c" * 64}" }}]\n'
        code, output = self.run_gate(self.manifest(line))
        self.assertEqual(code, 1, output)
        self.assertIn("bad-rename", output)

    def test_malformed_history_is_a_shape_error(self):
        for line in ('renamed_from = "0001_beta_old.sql"\n',
                     'renamed_from = [{ file = "0001_beta_old.sql" }]\n',
                     'renamed_from = [{ file = "../0001_beta_old.sql", sha256 = "abc" }]\n'):
            code, output = self.run_gate(self.manifest(line))
            self.assertEqual(code, 2, output)

    def test_alias_colliding_with_current_file_fails(self):
        line = f'renamed_from = [{{ file = "0003_beta.sql", sha256 = "{self.sha}" }}]\n'
        code, output = self.run_gate(self.manifest(line))
        self.assertEqual(code, 1, output)
        self.assertIn("bad-rename", output)

    def test_one_old_name_cannot_satisfy_two_entries(self):
        (self.migrations / "0004_beta_copy.sql").write_bytes(b"-- beta\n")
        alias = self.alias_line("0001_beta_old.sql")
        manifest = (self.manifest(alias) + '[[migration]]\nfile = "0004_beta_copy.sql"\n'
                    f'target = "app"\nsha256 = "{self.sha}"\n{alias}')
        code, output = self.run_gate(manifest)
        self.assertEqual(code, 1, output)
        self.assertIn("already used by 0003_beta.sql", output)

    def git(self, *args):
        return subprocess.run(["git", *args], cwd=self.root, check=True,
                              text=True, capture_output=True)

    def make_base(self, renamed_from):
        (self.migrations / "manifest.toml").write_text(
            self.manifest(renamed_from), encoding="utf-8")
        self.git("init", "-q")
        self.git("config", "user.email", "migration-gate-test@example.invalid")
        self.git("config", "user.name", "Migration Gate Test")
        self.git("add", "migrations")
        self.git("commit", "-qm", "base migrations")
        return self.git("rev-parse", "HEAD").stdout.strip()

    def test_a_crash_after_a_finding_is_not_a_finding(self):
        def crash(*_):
            migrations_gate.report("applied-edited", "0001_a.sql", "changed")
            raise RuntimeError("unexpected")
        with mock.patch.object(migrations_gate, "check_manifest", side_effect=crash):
            code, output = self.run_gate("")
        self.assertEqual(code, 2, output)
        self.assertIn("RuntimeError: unexpected", output)

    def run_drift(self, base_ref, renamed_from):
        (self.migrations / "manifest.toml").write_text(
            self.manifest(renamed_from), encoding="utf-8")
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = migrations_gate.main(
                ["--root", str(self.root), "--base-ref", base_ref])
        return code, out.getvalue() + err.getvalue()

    def alias_line(self, *aliases):
        items = ", ".join(
            f'{{ file = "{name}", sha256 = "{self.sha}" }}' for name in aliases)
        return f"renamed_from = [{items}]\n"

    def test_removing_rename_history_fails_drift(self):
        base = self.make_base(self.alias_line("0001_beta_old.sql"))
        code, output = self.run_drift(base, "")
        self.assertEqual(code, 1, output)
        self.assertIn("rename-history-removed", output)

    def test_appending_rename_history_passes_drift(self):
        base = self.make_base(self.alias_line("0001_beta_old.sql"))
        code, output = self.run_drift(
            base, self.alias_line("0001_beta_old.sql", "0002_beta_older.sql"))
        self.assertEqual(code, 0, output)

if __name__ == "__main__":
    unittest.main()
