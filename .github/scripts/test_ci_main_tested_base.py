"""Replay the shared main CI slot's comparison base with real Git history."""

import os
from pathlib import Path
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest

from ci_main_tested_base import tested_base
from migrations_base import BaseError, git
from test_ci_pnpm_retry import split_jobs, split_steps


REPO = "example/repo"
ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / ".github/scripts/ci_main_tested_base.py"
WORKFLOW = ".github/workflows/ci.yml"


def run(sha, **over):
    return {**dict(path=WORKFLOW, head_branch="main", event="push", status="completed", conclusion="success",
                   head_sha=sha, head_repository=dict(full_name=REPO)), **over}


class TestedBaseTests(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.git = lambda *args: git(self.root, *args)
        self.git("init", "--quiet")
        self.git("config", "user.name", "CI fixture")
        self.git("config", "user.email", "fixture@example.test")
        self.chain = []
        for n in range(4):
            (self.root / "f.txt").write_text(f"{n}\n")
            self.git("add", ".")
            self.git("commit", "-qm", f"main {n}")
            self.chain.append(self.git("rev-parse", "HEAD"))
        # A side branch commit that is not on the first-parent chain.
        self.git("checkout", "-q", "-b", "side", self.chain[1])
        (self.root / "g.txt").write_text("side\n")
        self.git("add", ".")
        self.git("commit", "-qm", "side")
        self.side = self.git("rev-parse", "HEAD")

    def base(self, pages):
        def read(path):
            page = int(path.rsplit("page=", 1)[1])
            return dict(workflow_runs=pages[page - 1] if page <= len(pages) else [])
        return tested_base(REPO, self.chain[-1], read, self.git)

    def test_green_before_is_the_base(self):
        self.assertEqual(self.base([[run(self.chain[3]), run(self.chain[0])]]), self.chain[3])

    def test_replaced_pushes_fall_back_to_the_newest_green_ancestor(self):
        # chain[3] and chain[2] were replaced in the shared slot or failed.
        runs = [run(self.chain[3], conclusion="cancelled"), run(self.chain[2], conclusion="failure"),
                run(self.chain[1]), run(self.chain[0])]
        self.assertEqual(self.base([runs]), self.chain[1])

    def test_green_runs_on_later_pages_are_found(self):
        filler = [run(self.side, event="push")] * 100
        self.assertEqual(self.base([filler, [run(self.chain[2])]]), self.chain[2])

    def test_only_trusted_main_runs_count(self):
        sha = self.chain[3]
        for label, foreign in (
            ("pull request", run(sha, event="pull_request")),
            ("schedule", run(sha, event="schedule")),
            ("dispatch", run(sha, event="workflow_dispatch")),
            ("other branch", run(sha, head_branch="feature")),
            ("fork", run(sha, head_repository=dict(full_name="fork/repo"))),
            ("other workflow", run(sha, path=".github/workflows/deploy.yml")),
            ("in progress", run(sha, status="in_progress")),
            ("off chain", run(self.side)),
        ):
            with self.subTest(label):
                self.assertEqual(self.base([[foreign, run(self.chain[0])]]), self.chain[0])

    def test_no_green_commit_or_bad_listing_fails_closed(self):
        with self.assertRaises(BaseError):
            self.base([[run(self.chain[3], conclusion="failure")]])
        for listing in ({"workflow_runs": None}, {"workflow_runs": ["not a run"]},
                        {"workflow_runs": [run(self.chain[3], head_repository="x")]}):
            with self.subTest(listing=listing), self.assertRaises(ValueError):
                tested_base(REPO, self.chain[-1], lambda _: listing, self.git)
        with self.assertRaises(BaseError):
            tested_base(REPO, "not-a-sha", lambda _: {"workflow_runs": []}, self.git)

    def test_api_failure_emits_no_base(self):
        env = {k: v for k, v in os.environ.items() if not k.startswith(("GITHUB_", "GH_", "CI_"))}
        # git is on PATH and gh is not, so the API call itself fails.
        bin_dir = self.root / "bin"
        bin_dir.mkdir()
        (bin_dir / "git").symlink_to(shutil.which("git"))
        env.update(GITHUB_REPOSITORY=REPO, CI_PUSH_BEFORE=self.chain[-1], PATH=str(bin_dir))
        result = subprocess.run([sys.executable, "-B", str(SCRIPT)], cwd=self.root, env=env,
                                capture_output=True, text=True, timeout=60)
        self.assertEqual(2, result.returncode, result.stderr)
        self.assertEqual("", result.stdout)
        self.assertIn("re-run the newest cancelled or failed main ci run", result.stderr)
        self.assertIn("'gh'", result.stderr)  # Reached the API call, not a git failure.
        env["CI_PUSH_BEFORE"] = "0" * 40
        result = subprocess.run([sys.executable, "-B", str(SCRIPT)], cwd=self.root, env=env,
                                capture_output=True, text=True, timeout=60)
        self.assertEqual((0, ""), (result.returncode, result.stdout))


class WorkflowWiringTests(unittest.TestCase):
    def setUp(self):
        self.text = (ROOT / WORKFLOW).read_text()
        self.steps = split_steps(split_jobs(self.text)["ci-commits"])

    def step(self, name):
        found = [s for s in self.steps if f"- name: {name}\n" in s]
        self.assertEqual(len(found), 1, name)
        return found[0]

    def test_only_first_attempt_main_pushes_share_the_slot(self):
        group = next(line for line in self.text.splitlines() if line.startswith("  group: "))
        self.assertIn("github.event_name == 'push' && github.ref == 'refs/heads/main'", group)
        self.assertIn("github.run_attempt == 1", group)
        self.assertIn("vars.CI_MAIN_PUSH_SHARING != 'off'", group)
        self.assertIn("format('{0}-{1}', github.event.pull_request.number || github.run_id, github.sha)", group)
        self.assertIn("\n  cancel-in-progress: false\n", self.text)

    def test_tested_base_feeds_the_range_and_main_evidence(self):
        base = self.step("Find the last green-tested main commit")
        self.assertIn("id: main-base", base)
        # The variable controls only the slot: the base is always the last green push.
        self.assertNotIn("CI_MAIN_PUSH_SHARING", base)
        self.assertIn("python3 -B .github/scripts/ci_main_tested_base.py", base)
        names = [s.split("- name: ", 1)[1].split("\n", 1)[0] for s in self.steps if "- name: " in s]
        self.assertLess(names.index("Find the last green-tested main commit"),
                        names.index("Resolve tested commit and comparison range"))
        for name in ("Resolve tested commit and comparison range", "Find full PR CI evidence for this squash"):
            with self.subTest(name):
                self.assertIn("CI_MAIN_TESTED_BASE: ${{ steps.main-base.outputs.base }}", self.step(name))


if __name__ == "__main__":
    unittest.main()
