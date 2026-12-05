"""Replay a main squash and its Actions evidence with real Git trees."""

import copy
from contextlib import redirect_stderr
from io import StringIO
import json
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
import unittest

from ci_coverage import MAIN_ALWAYS, SELECTABLE, WEB, plan
from ci_main_reuse import MARKER, lookup
from migrations_base import git
from test_ci_coverage import run_block
from test_ci_pnpm_retry import job_needs, split_jobs, split_steps


REPO = "example/repo"
WORKFLOW = ".github/workflows/ci.yml"
RUNS = "actions/workflows/ci.yml/runs?event=pull_request&head_sha={head}&status=success&per_page=5"


class MainReuseTests(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.git = lambda *args: git(self.root, *args)
        self.git("init", "--quiet")
        self.git("config", "user.name", "CI fixture")
        self.git("config", "user.email", "fixture@example.test")
        path = self.root / WORKFLOW
        path.parent.mkdir(parents=True)
        path.write_text("name: ci\njobs: {}\n")
        self.git("add", ".")
        self.git("commit", "-qm", "base")
        self.before = self.git("rev-parse", "HEAD")
        (self.root / "README.md").write_text("PR change\n")
        self.git("add", ".")
        self.git("commit", "-qm", "PR head")
        self.head = self.git("rev-parse", "HEAD")
        self.tree = self.git("rev-parse", "HEAD^{tree}")
        self.main = self.git("commit-tree", self.tree, "-p", self.before, "-m", "Squash")

    def evidence(self, main=None, mutate=lambda _: None):
        main = main or self.main
        repo = {"full_name": REPO}
        run = dict(id=19, head_sha=self.head, event="pull_request", path=WORKFLOW, repository=repo,
                   head_repository=repo, status="completed", conclusion="success", run_attempt=1)
        gate = dict(name="ci-ok", run_id=19, head_sha=self.head, status="completed",
                    conclusion="success", run_attempt=1,
                    steps=[dict(name=MARKER.format(number=7, tree=self.tree), conclusion="success")])
        answers = {
            f"commits/{main}/pulls?per_page=100": [
                dict(number=7, merged_at="2026-01-01T00:00:00Z", merge_commit_sha=main,
                     base=dict(ref="main", repo=repo), head=dict(sha=self.head, repo=repo))],
            f"git/commits/{self.head}": dict(sha=self.head, tree=dict(sha=self.tree)),
            RUNS.format(head=self.head): dict(workflow_runs=[run]),
            "actions/runs/19/attempts/1/jobs?per_page=100": dict(total_count=1, jobs=[gate]),
        }
        mutate(answers)
        return lookup(REPO, main, self.before, answers.__getitem__, self.git,
                      lambda sha: self.git("cat-file", "-e", sha))

    def test_identical_tree_with_distinct_commit_reuses_full_pr_attempt(self):
        self.assertNotEqual(self.main, self.head)
        evidence = self.evidence()
        self.assertEqual(evidence, dict(mode="reuse", source_sha=self.head, source_tree=self.tree,
                                        main_tree=self.tree, run_id=19))
        self.assertEqual(plan("push", self.before, self.main, self.root, evidence=evidence)[2:],
                         (sorted(SELECTABLE - MAIN_ALWAYS), "reuse"))
        for event in ("merge_group", "schedule", "workflow_dispatch"):
            self.assertEqual(plan(event, self.before, self.main, self.root, evidence=evidence)[2:],
                             ([], "full"))

    def test_mismatch_plans_lanes_against_tested_tree(self):
        path = self.root / "apps/web/src/app.ts"
        path.parent.mkdir(parents=True)
        path.write_text("export {};\n")
        self.git("add", ".")
        main = self.git("commit-tree", self.git("write-tree"), "-p", self.before, "-m", "Changed squash")
        evidence = self.evidence(main)
        self.assertEqual(evidence["mode"], "scoped")
        self.assertEqual(plan("push", self.before, main, self.root, evidence=evidence)[2:],
                         (sorted(SELECTABLE - WEB - MAIN_ALWAYS), "scoped"))
        self.assertEqual(plan("push", self.before, main, self.root, evidence={
            **evidence, "source_sha": "f" * 40,
        })[2:], ([], "full"))

    def test_missing_ambiguous_or_partial_source_requires_full_ci(self):
        jobs = "actions/runs/19/attempts/1/jobs?per_page=100"
        pulls = f"commits/{self.main}/pulls?per_page=100"
        runs = RUNS.format(head=self.head)
        for change in (
            lambda a: a[pulls].extend(copy.deepcopy(a[pulls])),
            lambda a: a[pulls][0]["head"].update(repo={"full_name": "fork/repo"}),
            lambda a: a[runs]["workflow_runs"][0].update(run_attempt=2),
            lambda a: a[runs]["workflow_runs"][0].update(conclusion="failure"),
            lambda a: a[jobs].update(total_count=101),
            lambda a: a[jobs]["jobs"][0].update(conclusion="skipped"),
            lambda a: a[jobs]["jobs"][0]["steps"][0].update(conclusion="skipped"),
            lambda a: a[jobs]["jobs"][0]["steps"][0].update(
                name=MARKER.format(number=7, tree="f" * 40)),
            lambda a: a[jobs]["jobs"][0]["steps"][0].update(
                name=MARKER.format(number=8, tree=self.tree)),
        ):
            evidence = self.evidence(mutate=change)
            self.assertIsNone(evidence)
            self.assertEqual(plan("push", self.before, self.main, self.root, evidence=evidence)[2:],
                             ([], "full"))

    def test_api_error_reports_reason_and_returns_no_receipt(self):
        def read(_):
            raise subprocess.TimeoutExpired("synthetic API request", 12)

        log = StringIO()
        with redirect_stderr(log):
            self.assertIsNone(lookup(REPO, self.main, self.before, read, self.git, self.git))
        self.assertIn("GitHub API read failed (TimeoutExpired); running full CI.", log.getvalue())

    def test_earlier_full_run_is_used_after_a_rerun_or_scoped_run(self):
        def prepend_unqualified_runs(answers):
            runs = answers[RUNS.format(head=self.head)]["workflow_runs"]
            original, = runs
            runs[:0] = [{**original, "id": 21, "run_attempt": 2}, {**original, "id": 20}]
            scoped = copy.deepcopy(answers["actions/runs/19/attempts/1/jobs?per_page=100"])
            scoped["jobs"][0].update(run_id=20, steps=[])
            answers["actions/runs/20/attempts/1/jobs?per_page=100"] = scoped

        self.assertEqual(self.evidence(mutate=prepend_unqualified_runs)["run_id"], 19)

    def test_ci_ok_reports_source_receipt_and_enforces_job_results(self):
        workflow = Path(__file__).resolve().parents[2] / WORKFLOW
        gate = split_jobs(workflow.read_text())["ci-ok"]
        script = run_block(split_steps(gate)[0])
        skips = SELECTABLE - MAIN_ALWAYS
        needs = {job: {"result": "skipped" if job in skips | {"public-pr-security"} else "success"}
                 for job in job_needs(gate)}
        summary = self.root / "summary"
        env = dict(os.environ, CI_EVENT_NAME="push", CI_MODE="reuse", CI_COVERAGE_COMPLETE="true",
                   CI_SKIP=json.dumps(sorted(skips)), CI_MAIN_EVIDENCE=json.dumps(self.evidence()),
                   GITHUB_REPOSITORY=REPO, GITHUB_SERVER_URL="https://github.com",
                   GITHUB_STEP_SUMMARY=str(summary))

        def verdict(**overrides):
            return subprocess.run(
                ["bash", "-euo", "pipefail", "-c", script],
                env=env | {"NEEDS_JSON": json.dumps(needs)} | overrides,
                capture_output=True, text=True, timeout=10,
            )

        result = verdict()
        self.assertEqual(result.returncode, 0, result.stderr)
        report = summary.read_text()
        for value in (self.head, self.tree, f"https://github.com/{REPO}/actions/runs/19/attempts/1"):
            self.assertIn(value, report)
        self.assertNotEqual(verdict(CI_MAIN_EVIDENCE="null").returncode, 0)
        self.assertNotEqual(verdict(CI_EVENT_NAME="merge_group").returncode, 0)
        needs["worker-release-builds"]["result"] = "skipped"
        self.assertNotEqual(verdict().returncode, 0)


if __name__ == "__main__":
    unittest.main()
