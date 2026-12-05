"""Exercise Git's hook dispatch in a disposable repository."""

import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]


class PrePushTests(unittest.TestCase):
    def test_tracked_executables_and_dispatch(self):
        for file in (".githooks/pre-push", "scripts/prepush", "scripts/setup"):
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
            args = ("push", "./remote.git", "topic")
            self.assertIn(ref + "prior\n", git(*args).stdout)
            entry.write_text("#!/bin/sh\nexit 42\n")
            self.assertNotEqual(git("push", "./remote.git", "topic:blocked", check=False).returncode, 0)
            self.assertEqual(git("--git-dir=remote.git", "for-each-ref", "--format=%(refname)").stdout,
                             "refs/heads/topic\n")


if __name__ == "__main__":
    unittest.main()
