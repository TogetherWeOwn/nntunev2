from datetime import datetime, timedelta, timezone
import contextlib
import io
from pathlib import Path
import unittest
from unittest import mock

import ci_evidence
from test_ci_pnpm_retry import job_level_field, split_jobs, split_steps, step_field

REPO, MAIN, HEAD, TREE = "o/r", "a" * 40, "b" * 40, "c" * 40
WORKFLOW = Path(__file__).resolve().parents[1] / "workflows/ci.yml"
NOW = datetime(2026, 12, 2, tzinfo=timezone.utc)


def responses(pulls=None, artifacts=None, run=None):
    pr = {"number": 7, "merge_commit_sha": MAIN, "merged_at": "x", "base": {"ref": "main"},
          "head": {"sha": HEAD, "repo": {"full_name": REPO}}}
    base_run = {"id": 9, "path": ".github/workflows/ci.yml", "conclusion": "success", "run_attempt": 1,
                "event": "pull_request", "head_sha": HEAD, "head_branch": "topic",
                "created_at": (NOW - timedelta(hours=1)).isoformat(),
                "repository": {"full_name": REPO}, "head_repository": {"full_name": REPO}}
    table = {
        f"repos/{REPO}/commits/{MAIN}/pulls": [pr] if pulls is None else pulls,
        f"repos/{REPO}/actions/artifacts?name=ci-evidence-{TREE}&per_page=100": {"artifacts": [
            {"name": f"ci-evidence-{TREE}", "expired": False, "workflow_run": {"id": 9}}]}
        if artifacts is None else {"artifacts": artifacts},
        f"repos/{REPO}/actions/runs/9": {**base_run, **(run or {})},
    }
    return lambda path: table[path]


class EvidenceTests(unittest.TestCase):
    def run_mode(self, mode, api):
        out = io.StringIO()
        with mock.patch.object(ci_evidence, "api", api), mock.patch.object(ci_evidence, "tree", lambda sha: TREE), \
                mock.patch.object(ci_evidence, "datetime", mock.Mock(now=lambda tz: NOW, fromisoformat=datetime.fromisoformat)), \
                mock.patch("sys.argv", ["ci_evidence.py", mode, REPO, MAIN]), contextlib.redirect_stdout(out), \
                contextlib.redirect_stderr(io.StringIO()):
            ci_evidence.main()
        return out.getvalue().strip()

    def test_reuse_requires_the_merged_pr_final_head_full_pass(self):
        self.assertEqual(self.run_mode("reuse", responses()),
                         f'reuse={{"source_head":"{HEAD}","source_run":9,"pr":7,'
                         f'"main_tree":"{TREE}","source_tree":"{TREE}"}}')
        other_pr = {"number": 8, "merge_commit_sha": "d" * 40, "merged_at": "x"}
        for label, api in {
            "failed run": responses(run={"conclusion": "failure"}),
            "partial re-run": responses(run={"run_attempt": 2}),
            "other head": responses(run={"head_sha": "e" * 40}),
            "push event": responses(run={"event": "push"}),
            "other workflow": responses(run={"path": ".github/workflows/deploy.yml"}),
            "fork run": responses(run={"head_repository": {"full_name": "fork/r"}}),
            "expired evidence": responses(artifacts=[{"name": f"ci-evidence-{TREE}", "expired": True,
                                                      "workflow_run": {"id": 9}}]),
            "no evidence": responses(artifacts=[]),
            "no merged pr": responses(pulls=[other_pr]),
            "lookup error": mock.Mock(side_effect=OSError),
        }.items():
            with self.subTest(label):
                self.assertEqual(self.run_mode("reuse", api), "reuse=")

    def test_nightly_counts_only_a_recent_full_main_run(self):
        main_run = {"event": "push", "head_sha": MAIN, "head_branch": "main"}
        self.assertEqual(self.run_mode("nightly", responses(run=main_run)), "main_green=true")
        self.assertEqual(self.run_mode("nightly", responses(run={**main_run, "event": "workflow_dispatch"})),
                         "main_green=true")
        for label, run in {
            "pr run": {}, "nightly": {**main_run, "event": "schedule"},
            "old": {**main_run, "created_at": (NOW - timedelta(hours=25)).isoformat()},
            "other commit": {**main_run, "head_sha": HEAD}, "re-run": {**main_run, "run_attempt": 2},
        }.items():
            with self.subTest(label):
                self.assertEqual(self.run_mode("nightly", responses(run=run)), "main_green=false")
        self.assertEqual(self.run_mode("nightly", mock.Mock(side_effect=ValueError)), "main_green=false")

    def test_workflow_records_and_reads_evidence(self):
        jobs = split_jobs(WORKFLOW.read_text(encoding="utf-8"))
        lookup = next(s for s in split_steps(jobs["ci-commits"]) if step_field(s, "id") == "evidence")
        self.assertIn("ci_evidence.py nightly", lookup)
        self.assertIn('"$GITHUB_EVENT_NAME" == push && "$GITHUB_REF" == refs/heads/main', lookup)
        self.assertIn("pull-requests: read", jobs["ci-commits"])
        record = next(s for s in split_steps(jobs["ci-ok"]) if step_field(s, "id") == "evidence")
        for condition in ("github.run_attempt == 1", "coverage_complete == 'true'", "skip == '[]'",
                          """'["pr", "full"]'"""):
            self.assertIn(condition, record)
        upload = split_steps(jobs["ci-ok"])[-1]
        self.assertIn("name: ci-evidence-${{ needs.ci-commits.outputs.tree }}", upload)
        self.assertIn("steps.evidence.outcome == 'success'", upload)
        self.assertIn("'reused'", job_level_field(jobs["early"], "if"))


if __name__ == "__main__":
    unittest.main()
