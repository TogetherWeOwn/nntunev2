"""Check the pre-push rebase hint for lockfiles that main changed after the branch base."""

import contextlib
import importlib.machinery
import importlib.util
import io
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]


def load_prepush():
    loader = importlib.machinery.SourceFileLoader("prepush_under_test", str(ROOT / "scripts/prepush"))
    spec = importlib.util.spec_from_loader(loader.name, loader)
    module = importlib.util.module_from_spec(spec)
    loader.exec_module(module)
    return module


class LockfileHintTests(unittest.TestCase):
    def setUp(self):
        self.prepush = load_prepush()
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.repo = Path(self.tmp.name)
        self.env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
        self.git("init", "--quiet", "-b", "main")
        self.commit({"Cargo.lock": "a\n", "workers/api/Cargo.lock": "a\n", "README.md": "a\n"})
        self.base = self.git("rev-parse", "HEAD")
        self.git("branch", "origin/main")  # a local stand-in for the remote-tracking ref
        self.git("switch", "--quiet", "-c", "topic")
        previous = Path.cwd()
        os.chdir(self.repo)
        self.addCleanup(os.chdir, previous)

    def git(self, *args):
        return subprocess.run(["git", *args], cwd=self.repo, env=self.env, check=True,
                              capture_output=True, text=True, timeout=10).stdout.strip()

    def commit(self, files):
        for name, text in files.items():
            path = self.repo / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)
        self.git("add", "--all")
        self.git("-c", "user.name=Hook Test", "-c", "user.email=hook@example.com",
                 "commit", "--quiet", "-m", "fixture")

    def advance_main(self, files):
        self.git("switch", "--quiet", "origin/main")
        self.commit(files)
        self.git("switch", "--quiet", "topic")

    def hint(self):
        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            changed = self.prepush.hint_rebase_for_lockfiles(self.base, "origin/main")
        return changed, err.getvalue()

    def test_silent_when_main_has_not_moved(self):
        self.assertEqual(self.hint(), ([], ""))

    def test_silent_when_main_moved_without_lockfiles(self):
        self.advance_main({"README.md": "b\n"})
        self.assertEqual(self.hint(), ([], ""))

    def test_hints_for_root_and_nested_lockfiles(self):
        self.advance_main({"Cargo.lock": "b\n", "workers/api/Cargo.lock": "b\n"})
        changed, text = self.hint()
        self.assertEqual(sorted(changed), ["Cargo.lock", "workers/api/Cargo.lock"])
        self.assertIn("pre-push: hint: rebase on origin/main", text)
        self.assertIn("git rebase origin/main", text)
        self.assertIn("workers/api/Cargo.lock", text)

    def test_ignores_lockfile_changes_made_on_the_branch(self):
        self.commit({"Cargo.lock": "topic\n"})
        self.assertEqual(self.hint(), ([], ""))


if __name__ == "__main__":
    unittest.main()
