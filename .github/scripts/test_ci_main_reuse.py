"""Replay a main squash and its Actions evidence with real Git trees."""

from contextlib import redirect_stderr
from io import StringIO
import json
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
import unittest

from ci_coverage import MAIN_ALWAYS, SELECTABLE, WEB, plan
from ci_main_reuse import lookup
from migrations_base import git
from test_ci_coverage import run_block
from test_ci_pnpm_retry import job_needs, split_jobs, split_steps


REPO = "example/repo"
WORKFLOW = ".github/workflows/ci.yml"
ATTEMPT = "actions/runs/19/attempts/1"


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

    def evidence(self, main=None, mutate=lambda _, __: None):
        main = main or self.main
        repo = {"full_name": REPO}
        tested = self.git("commit-tree", self.tree, "-p", self.before, "-p", self.head, "-m", "Merge ref")
        cert = dict(sourceRepositoryDigest=tested, buildSignerDigest=tested,
                    runInvocationURI=f"https://github.com/{REPO}/{ATTEMPT}")
        answers = {
            f"commits/{main}/pulls?per_page=100": [
                dict(number=7, merged_at="2026-01-01T00:00:00Z", merge_commit_sha=main,
                     base=dict(ref="main", repo=repo), head=dict(sha=self.head, repo=repo))],
            f"git/commits/{tested}": dict(sha=tested, tree=dict(sha=self.tree),
                                         parents=[dict(sha=self.before), dict(sha=self.head)]),
            ATTEMPT: dict(id=19, head_sha=self.head, event="pull_request", path=WORKFLOW,
                          status="completed", conclusion="success", run_attempt=1),
        }
        certs = [cert]
        mutate(answers, certs)

        def verify(number, head, tree):
            self.assertEqual((number, head, tree), (7, self.head, self.tree))
            # gh serializes the signed certificate extensions as flat fields.
            return [{"verificationResult": {"signature": {"certificate": item}}}
                    for item in certs]

        return lookup(REPO, main, self.before, answers.__getitem__, verify, self.git,
                      lambda sha: self.git("cat-file", "-e", sha))

    def test_identical_tree_with_distinct_commit_reuses_full_pr_attempt(self):
        self.assertNotEqual(self.main, self.head)
        evidence = self.evidence()
        self.assertEqual(evidence, dict(mode="reuse", source_sha=self.head, source_tree=self.tree,
                                        main_tree=self.tree, run_id=19))
        self.assertEqual(plan("push", self.before, self.main, self.root, evidence=evidence)[2:],
                         (sorted(SELECTABLE - MAIN_ALWAYS), "reuse"))

    def test_mismatch_plans_lanes_against_tested_tree(self):
        for path, content in {"e2e/shared.ts": "export {};\n",
                              "apps/web/src/app.ts": "import '../../../e2e/shared.ts';\n"}.items():
            path = self.root / path
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(content)
        self.git("add", ".")
        self.git("commit", "-qm", "Wire shared Web input")
        self.head, self.tree = self.git("rev-parse", "HEAD", "HEAD^{tree}").splitlines()
        (self.root / "e2e/shared.ts").write_text("export const changed = true;\n")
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
        pulls = f"commits/{self.main}/pulls?per_page=100"
        for change in (
            lambda a, _: a[pulls].append(a[pulls][0]),
            lambda a, _: a[pulls][0]["head"].update(repo={"full_name": "fork/repo"}),
            lambda a, _: a[ATTEMPT].update(conclusion="failure"),
            lambda _, c: c.clear(),
            lambda _, c: c[0].update(buildSignerDigest="f" * 40),
            lambda _, c: c[0].update(runInvocationURI=f"https://github.com/{REPO}/actions/runs/19/attempts/2"),
            lambda a, c: a[f"git/commits/{c[0]['sourceRepositoryDigest']}"]["tree"].update(sha="f" * 40),
            lambda a, c: a[f"git/commits/{c[0]['sourceRepositoryDigest']}"]["parents"][0].update(sha=self.head),
        ):
            evidence = self.evidence(mutate=change)
            self.assertIsNone(evidence)
            self.assertEqual(plan("push", self.before, self.main, self.root, evidence=evidence)[2:],
                             ([], "full"))

    def test_pr_base_newer_than_last_tested_main_requires_full_ci(self):
        # The shared main slot skipped CI for the PR's base: its tree was never
        # tested on main, so PR evidence cannot stand in for this push.
        untested = self.git("commit-tree", self.tree, "-m", "Unrelated last tested main")
        repo = {"full_name": REPO}
        tested = self.git("commit-tree", self.tree, "-p", self.before, "-p", self.head, "-m", "Merge ref")
        answers = {
            f"commits/{self.main}/pulls?per_page=100": [
                dict(number=7, merged_at="2026-01-01T00:00:00Z", merge_commit_sha=self.main,
                     base=dict(ref="main", repo=repo), head=dict(sha=self.head, repo=repo))],
            f"git/commits/{tested}": dict(sha=tested, tree=dict(sha=self.tree),
                                         parents=[dict(sha=self.before), dict(sha=self.head)]),
            ATTEMPT: dict(id=19, head_sha=self.head, event="pull_request", path=WORKFLOW,
                          status="completed", conclusion="success", run_attempt=1),
        }
        cert = dict(sourceRepositoryDigest=tested, buildSignerDigest=tested,
                    runInvocationURI=f"https://github.com/{REPO}/{ATTEMPT}")

        def verify(*_):
            return [{"verificationResult": {"signature": {"certificate": cert}}}]

        found = lambda last: lookup(REPO, self.main, self.before, answers.__getitem__, verify, self.git,
                                    lambda sha: self.git("cat-file", "-e", sha), last)
        self.assertEqual(found(self.before)["mode"], "reuse")
        self.assertIsNone(found(untested))

    def test_api_error_reports_reason_and_returns_no_receipt(self):
        def read(_):
            raise subprocess.TimeoutExpired("synthetic API request", 12)

        log = StringIO()
        with redirect_stderr(log):
            self.assertIsNone(lookup(REPO, self.main, self.before, read, None, self.git, self.git))
        self.assertIn("lookup failed (TimeoutExpired); running full CI.", log.getvalue())

    def test_earlier_full_run_is_used_after_a_nonmatching_proof(self):
        evidence = self.evidence(mutate=lambda _, c: c.insert(0, {**c[0], "buildSignerDigest": "f" * 40}))
        self.assertEqual(evidence["run_id"], 19)

    def test_ci_ok_reports_source_receipt_and_enforces_job_results(self):
        workflow = Path(__file__).resolve().parents[2] / WORKFLOW
        gate = split_jobs(workflow.read_text())["ci-ok"]
        self.assertIn("github.actor != 'dependabot[bot]'", split_steps(gate)[-2])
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
