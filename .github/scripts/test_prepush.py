"""Exercise the tracked hook with temporary Git repositories."""

from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[2]


class PrePushTests(unittest.TestCase):
    def test_tracked_executables_and_dispatch(self):
        for relative in (".githooks/pre-push", "scripts/prepush", "scripts/setup"):
            mode = subprocess.check_output(
                ["git", "ls-files", "-s", "--", relative], cwd=ROOT, text=True,
            ).split()
            self.assertEqual(mode[:1], ["100755"], relative)

        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp)
            subprocess.run(["git", "init", "--quiet", tmp], check=True)
            hook = repo / ".githooks/pre-push"
            hook.parent.mkdir()
            shutil.copy2(ROOT / ".githooks/pre-push", hook)
            entry = repo / "scripts/prepush"
            entry.parent.mkdir()
            entry.write_text('#!/bin/sh\n[ "$1" = --hook ] && cat\n')
            entry.chmod(0o755)
            update = f"refs/heads/topic {'1' * 40} refs/heads/topic {'0' * 40}\n"
            result = subprocess.run(
                [str(hook), "origin", "remote"], input=update,
                cwd=repo, capture_output=True, text=True,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout, update)

            installed = repo / "installed-pre-push"
            shutil.copy2(hook, installed)
            prior = repo / "prior-hooks"
            prior.mkdir()
            prior_hook = prior / "pre-push"
            prior_hook.write_text('#!/bin/sh\nexec .githooks/pre-push "$@"\n')
            prior_hook.chmod(0o755)
            subprocess.run(
                ["git", "config", "nntune.previousHooksPath", str(prior)], cwd=repo, check=True,
            )
            result = subprocess.run(
                [str(installed), "origin", "remote"], input=update,
                cwd=repo, capture_output=True, text=True, timeout=5,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout, update)

            entry.write_text("#!/bin/sh\nexit 42\n")
            result = subprocess.run(
                [str(hook), "origin", "remote"], input=update,
                cwd=repo, capture_output=True, text=True,
            )
            self.assertEqual(result.returncode, 42, result.stderr)


if __name__ == "__main__":
    unittest.main()
