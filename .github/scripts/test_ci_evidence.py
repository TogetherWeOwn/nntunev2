import contextlib
import io
import subprocess
from pathlib import Path
import unittest
from unittest import mock

import ci_evidence
from test_ci_pnpm_retry import job_level_field, split_jobs, split_steps, step_field

REPO, MAIN, TESTED, TREE = "o/r", "a" * 40, "b" * 40, "c" * 40
WORKFLOW = Path(__file__).resolve().parents[1] / "workflows/ci.yml"
CERT = {"sourceRepositoryDigest": TESTED, "buildSignerDigest": TESTED, "sourceRepositoryURI": f"https://github.com/{REPO}",
        "runInvocationURI": f"https://github.com/{REPO}/actions/runs/9/attempts/1", "buildTrigger": "pull_request",
        "sourceRepositoryRef": "refs/pull/7/merge"}


def responses(certs=None, run=None, tested_tree=TREE):
    base_run = {"id": 9, "path": ".github/workflows/ci.yml", "conclusion": "success", "run_attempt": 1,
                "event": "pull_request", "head_repository": {"full_name": REPO}}
    table = {f"repos/{REPO}/git/commits/{TESTED}": {"tree": {"sha": tested_tree}},
             f"repos/{REPO}/actions/runs/9": {**base_run, **(run or {})}}
    return (lambda repo, digest: [CERT] if certs is None else certs), (lambda path: table[path])


class EvidenceTests(unittest.TestCase):
    def run_mode(self, fakes):
        out = io.StringIO()
        with mock.patch.object(ci_evidence, "certificates", fakes[0]), mock.patch.object(ci_evidence, "api", fakes[1]), \
                mock.patch.object(ci_evidence, "tree", lambda sha: TREE), \
                mock.patch("sys.argv", ["ci_evidence.py", REPO, MAIN]), contextlib.redirect_stdout(out), \
                contextlib.redirect_stderr(io.StringIO()):
            ci_evidence.main()
        return out.getvalue().strip()

    def test_reuse_requires_a_signed_full_pass_of_the_same_tree(self):
        self.assertEqual(self.run_mode(responses()),
                         f'reuse={{"source_run":9,"source_event":"pull_request","source_ref":"refs/pull/7/merge",'
                         f'"source_tested":"{TESTED}","tree":"{TREE}"}}')
        broken = mock.Mock(side_effect=subprocess.CalledProcessError(1, "gh"))
        for label, fakes in {
            # A same-head PR against another base signs another merge commit.
            "other base's merge commit": responses(tested_tree="e" * 40),
            "workflow from another commit": responses(certs=[{**CERT, "buildSignerDigest": "d" * 40}]),
            "other repository": responses(certs=[{**CERT, "sourceRepositoryURI": "https://github.com/fork/r"}]),
            "attested by a re-run": responses(certs=[{**CERT, "runInvocationURI": CERT["runInvocationURI"][:-1] + "2"}]),
            "other repository's run": responses(certs=[{**CERT, "runInvocationURI": "https://github.com/x/r/actions/runs/9/attempts/1"}]),
            "malformed certificate": responses(certs=[{"sourceRepositoryDigest": None}, "garbage"]),
            "failed run": responses(run={"conclusion": "failure"}),
            "partial re-run": responses(run={"run_attempt": 2}),
            "other workflow": responses(run={"path": ".github/workflows/deploy.yml"}),
            "fork run": responses(run={"head_repository": {"full_name": "fork/r"}}),
            "no attestation": responses(certs=[]),
            "verification failed": (broken, responses()[1]),
            "deeply nested output": (mock.Mock(side_effect=RecursionError), responses()[1]),
            "lookup error": (responses()[0], mock.Mock(side_effect=OSError)),
        }.items():
            with self.subTest(label):
                self.assertEqual(self.run_mode(fakes), "reuse=")

    def test_certificates_verify_this_trees_subject_from_ci_yml(self):
        calls = []

        def gh(argv, **_):
            calls.append((argv, Path(argv[3]).read_text()))
            return subprocess.CompletedProcess(argv, 0, b'[{"verificationResult": {"signature": {"certificate": {"x": 1}}}}]')
        with mock.patch.object(ci_evidence.subprocess, "run", gh):
            self.assertEqual(ci_evidence.certificates(REPO, TREE), [{"x": 1}])
        (argv, text), = calls
        self.assertEqual(text, f"nntunev2 ci-evidence tree={TREE}\n")
        self.assertEqual(argv[argv.index("--signer-workflow") + 1], f"{REPO}/.github/workflows/ci.yml")
        self.assertEqual(argv[argv.index("--repo") + 1], REPO)

    def test_workflow_records_and_reads_evidence(self):
        jobs = split_jobs(WORKFLOW.read_text(encoding="utf-8"))
        lookup = next(s for s in split_steps(jobs["ci-commits"]) if step_field(s, "id") == "evidence")
        self.assertNotIn("schedule", lookup)
        self.assertIn('"$GITHUB_EVENT_NAME" == push && "$GITHUB_REF" == refs/heads/main', lookup)
        self.assertIn("|| reuse=reuse=", lookup)
        self.assertIn("attestations: read", jobs["ci-commits"])
        self.assertNotIn("pull-requests:", jobs["ci-commits"])
        for permission in ("attestations: write", "id-token: write"):
            self.assertIn(permission, jobs["ci-ok"])
        record = next(s for s in split_steps(jobs["ci-ok"]) if step_field(s, "id") == "evidence")
        for condition in ("github.run_attempt == 1", "coverage_complete == 'true'", "skip == '[]'",
                          """'["pr", "full"]'"""):
            self.assertIn(condition, record)
        out = subprocess.run(["bash", "-c", step_field(record, "run").replace('"$RUNNER_TEMP/ci-evidence.txt"', "/dev/stdout")],
                             env={"TREE": TREE}, capture_output=True, text=True, check=True).stdout
        self.assertEqual(out, ci_evidence.subject(TREE))
        attest = split_steps(jobs["ci-ok"])[-1]
        self.assertIn("uses: actions/attest-build-provenance@", attest)
        self.assertIn("subject-path: ${{ runner.temp }}/ci-evidence.txt", attest)
        self.assertIn("steps.evidence.outcome == 'success'", attest)
        for step in (record, attest):
            self.assertEqual("true", step_field(step, "continue-on-error"))
        self.assertNotIn("upload-artifact", "".join(split_steps(jobs["ci-ok"])))
        self.assertIn("'reused'", job_level_field(jobs["early"], "if"))


if __name__ == "__main__":
    unittest.main()
