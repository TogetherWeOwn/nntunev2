import contextlib
import io
import zipfile
from pathlib import Path
import unittest
from unittest import mock

import ci_evidence
from test_ci_pnpm_retry import job_level_field, split_jobs, split_steps, step_field

REPO, MAIN, HEAD, TREE = "o/r", "a" * 40, "b" * 40, "c" * 40
WORKFLOW = Path(__file__).resolve().parents[1] / "workflows/ci.yml"


def archive(text):
    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, "w") as handle:
        handle.writestr("ci-evidence.txt", text)
    return buffer.getvalue()


def responses(pulls=None, artifacts=None, run=None, steps=None, recorded=None):
    pr = {"number": 7, "merge_commit_sha": MAIN, "merged_at": "x", "base": {"ref": "main"},
          "head": {"sha": HEAD, "repo": {"full_name": REPO}}}
    base_run = {"id": 9, "path": ".github/workflows/ci.yml", "conclusion": "success", "run_attempt": 1,
                "event": "pull_request", "head_sha": HEAD, "head_branch": "topic",
                "repository": {"full_name": REPO}, "head_repository": {"full_name": REPO}}
    upload = [{"name": "Upload full-suite evidence", "conclusion": "success"}]
    table = {
        f"repos/{REPO}/commits/{MAIN}/pulls": [pr] if pulls is None else pulls,
        f"repos/{REPO}/actions/artifacts?name=ci-evidence-{TREE}&per_page=10": {"artifacts": [
            {"id": 4, "name": f"ci-evidence-{TREE}", "expired": False, "workflow_run": {"id": 9}}]}
        if artifacts is None else {"artifacts": artifacts},
        f"repos/{REPO}/actions/runs/9": {**base_run, **(run or {})},
        f"repos/{REPO}/actions/runs/9/jobs?per_page=100": {"jobs": [
            {"name": "ci-ok", "steps": upload if steps is None else steps}]},
        f"repos/{REPO}/actions/artifacts/4/zip": archive(
            recorded if recorded is not None else f"tested={'f' * 40}\ntree={TREE}\npr=7\n"),
    }
    return lambda path, raw=False: table[path]


class EvidenceTests(unittest.TestCase):
    def run_mode(self, api):
        out = io.StringIO()
        with mock.patch.object(ci_evidence, "api", api), mock.patch.object(ci_evidence, "tree", lambda sha: TREE), \
                mock.patch("sys.argv", ["ci_evidence.py", REPO, MAIN]), contextlib.redirect_stdout(out), \
                contextlib.redirect_stderr(io.StringIO()):
            ci_evidence.main()
        return out.getvalue().strip()

    def test_reuse_requires_the_merged_pr_final_head_full_pass(self):
        self.assertEqual(self.run_mode(responses()),
                         f'reuse={{"pr":7,"source_head":"{HEAD}","source_tested":"{"f" * 40}",'
                         f'"source_run":9,"main_tree":"{TREE}","source_tree":"{TREE}"}}')
        other_pr = {"number": 8, "merge_commit_sha": "d" * 40, "merged_at": "x"}
        for label, api in {
            "failed run": responses(run={"conclusion": "failure"}),
            "partial re-run": responses(run={"run_attempt": 2}),
            "other head": responses(run={"head_sha": "e" * 40}),
            "push event": responses(run={"event": "push"}),
            "other workflow": responses(run={"path": ".github/workflows/deploy.yml"}),
            "fork run": responses(run={"head_repository": {"full_name": "fork/r"}}),
            "expired evidence": responses(artifacts=[{"id": 4, "name": f"ci-evidence-{TREE}", "expired": True,
                                                      "workflow_run": {"id": 9}}]),
            "upload step not run": responses(steps=[{"name": "Upload full-suite evidence", "conclusion": "skipped"}]),
            "other PR's run": responses(recorded=f"tested={'f' * 40}\ntree={TREE}\npr=8\n"),
            "other recorded tree": responses(recorded=f"tested={'f' * 40}\ntree={'d' * 40}\npr=7\n"),
            "unreadable evidence": responses(recorded="garbage"),
            "no evidence": responses(artifacts=[]),
            "no merged pr": responses(pulls=[other_pr]),
            "lookup error": mock.Mock(side_effect=OSError),
        }.items():
            with self.subTest(label):
                self.assertEqual(self.run_mode(api), "reuse=")

    def test_workflow_records_and_reads_evidence(self):
        jobs = split_jobs(WORKFLOW.read_text(encoding="utf-8"))
        lookup = next(s for s in split_steps(jobs["ci-commits"]) if step_field(s, "id") == "evidence")
        self.assertNotIn("schedule", lookup)
        self.assertIn('"$GITHUB_EVENT_NAME" == push && "$GITHUB_REF" == refs/heads/main', lookup)
        self.assertIn("pull-requests: read", jobs["ci-commits"])
        record = next(s for s in split_steps(jobs["ci-ok"]) if step_field(s, "id") == "evidence")
        for condition in ("github.run_attempt == 1", "coverage_complete == 'true'", "skip == '[]'",
                          """'["pr", "full"]'"""):
            self.assertIn(condition, record)
        upload = split_steps(jobs["ci-ok"])[-1]
        self.assertIn("name: ci-evidence-${{ needs.ci-commits.outputs.tree }}", upload)
        self.assertIn("steps.evidence.outcome == 'success'", upload)
        self.assertEqual("true", step_field(upload, "continue-on-error"))
        self.assertEqual("Upload full-suite evidence", step_field(upload, "name"))
        self.assertIn("'reused'", job_level_field(jobs["early"], "if"))


if __name__ == "__main__":
    unittest.main()
