"""Exercise Git's hook dispatch in a disposable repository."""

import importlib.machinery
import importlib.util
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]


def load_prepush():
    loader = importlib.machinery.SourceFileLoader("nntune_prepush", str(ROOT / "scripts/prepush"))
    spec = importlib.util.spec_from_loader(loader.name, loader)
    module = importlib.util.module_from_spec(spec)
    loader.exec_module(module)
    return module


class PrePushTests(unittest.TestCase):
    def test_cargo_pool_is_queued_not_refused(self):
        prepush = load_prepush()
        env = prepush.POOL_WAIT_ENV
        self.assertEqual(prepush.pool_wait_seconds({}), prepush.POOL_WAIT_DEFAULT)
        self.assertEqual(prepush.pool_wait_seconds({env: "90"}), 90)
        for bad in ("0", "-5", "abc", "1.5", "86401", "²", "٣٠"):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                prepush.pool_wait_seconds({env: bad})
        calls = []
        with patch.object(prepush, "run", side_effect=lambda *a, **k: calls.append(a)), \
                patch.dict(os.environ, {env: "45"}):
            prepush.run_pooled("clippy", "--lib", "--", "-D", "warnings")
        self.assertEqual(calls, [("python3", "scripts/cargo_cache.py", "run", "--wait", "45", "--",
                                  "clippy", "--lib", "--", "-D", "warnings")])
        refused = subprocess.CalledProcessError(75, ["cargo_cache.py"])
        with patch.object(prepush, "run", side_effect=refused), patch.dict(os.environ, {env: "45"}):
            with self.assertRaisesRegex(RuntimeError, "busy pool is waited on for up to 45s"):
                prepush.run_pooled("clippy")
        other = subprocess.CalledProcessError(101, ["cargo_cache.py"])
        with patch.object(prepush, "run", side_effect=other):
            with self.assertRaises(subprocess.CalledProcessError):
                prepush.run_pooled("clippy")

    def test_check_rust_routes_clippy_and_tests_through_the_waiting_pool(self):
        prepush = load_prepush()
        pooled, direct = [], []
        cwd = os.getcwd()
        os.chdir(ROOT)
        try:
            with patch.object(prepush, "run_pooled", side_effect=lambda *a: pooled.append(a)), \
                    patch.object(prepush, "run", side_effect=lambda *a, **k: direct.append(a)):
                prepush.check_rust(["workers/api/src/lib.rs"])
        finally:
            os.chdir(cwd)
        self.assertEqual([a[0] for a in pooled], ["clippy", "test"])
        self.assertFalse([a for a in direct if "cargo_cache.py" in a])

    def test_tracked_executables_and_dispatch(self):
        for file in (".githooks/install", ".githooks/pre-push", "scripts/prepush", "scripts/setup"):
            mode = subprocess.check_output(["git", "ls-files", "-s", "--", file], cwd=ROOT)
            self.assertEqual(mode.split()[:1], [b"100755"], file)

        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp)
            env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}

            def git(*args, check=True):
                return subprocess.run(["git", *args], cwd=repo, env=env, check=check,
                                      capture_output=True, text=True, timeout=5)

            git("init", "--quiet", "-b", "topic")
            git("init", "--quiet", "--bare", "remote.git")
            for name in (".githooks", "installed", "prior", "scripts"):
                (repo / name).mkdir()
            for name in (".githooks", "installed"):
                shutil.copy2(ROOT / ".githooks/pre-push", repo / name / "pre-push")
            entry = repo / "scripts/prepush"
            entry.write_text('#!/bin/sh\n[ "$1" = --hook ] && cat\n')
            entry.chmod(0o755)
            prior = repo / "prior/pre-push"
            prior.write_text('#!/bin/sh\necho prior\nexec .githooks/pre-push "$@"\n')
            prior.chmod(0o755)
            git("config", "nntune.previousHooksPath", "prior")
            git("config", "core.hooksPath", "installed")
            git("-c", "user.name=Hook Test", "-c", "user.email=hook@example.com",
                "commit", "--quiet", "--allow-empty", "-m", "fixture")
            oid = git("rev-parse", "HEAD").stdout.strip()
            ref = f"refs/heads/topic {oid} refs/heads/topic {'0' * len(oid)}\n"
            self.assertIn(ref + "prior\n", git("push", "./remote.git", "topic").stdout)
            entry.write_text("#!/bin/sh\nexit 42\n")
            self.assertNotEqual(git("push", "./remote.git", "topic:blocked", check=False).returncode, 0)
            self.assertEqual(git("--git-dir=remote.git", "for-each-ref", "--format=%(refname)").stdout,
                             "refs/heads/topic\n")


if __name__ == "__main__":
    unittest.main()
