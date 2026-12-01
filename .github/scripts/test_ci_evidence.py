import base64
import contextlib
import hashlib
import io
import json
import zipfile
from pathlib import Path
import unittest
from unittest import mock

import ci_evidence
from test_ci_pnpm_retry import job_level_field, split_jobs, split_steps, step_field

REPO, MAIN, TESTED, TREE = "o/r", "a" * 40, "b" * 40, "c" * 40
WORKFLOW = Path(__file__).resolve().parents[1] / "workflows/ci.yml"
# A synthetic RSA key from two Mersenne primes; nothing secret is committed.
P, Q, E = 2**521 - 1, 2**607 - 1, 65537
N, D = P * Q, pow(E, -1, (P - 1) * (Q - 1))
KEYS = [{"kid": "k1", "kty": "RSA", "n": base64.urlsafe_b64encode(N.to_bytes(141, "big")).decode().rstrip("="),
         "e": "AQAB"}]
CLAIMS = {"iss": ci_evidence.ISSUER, "aud": ci_evidence.AUDIENCE, "repository": REPO, "run_id": "9",
          "run_attempt": "1", "sha": TESTED, "workflow_sha": TESTED, "event_name": "pull_request",
          "ref": "refs/pull/7/merge", "workflow_ref": f"{REPO}/.github/workflows/ci.yml@refs/pull/7/merge"}


def b64(data):
    return base64.urlsafe_b64encode(data).decode().rstrip("=")


def sign(claims, header=None, key=D):
    head = b64(json.dumps(header or {"alg": "RS256", "kid": "k1"}).encode())
    body = b64(json.dumps(claims).encode())
    digest = ci_evidence.SHA256_INFO + hashlib.sha256(f"{head}.{body}".encode()).digest()
    block = b"\x00\x01" + b"\xff" * (141 - len(digest) - 3) + b"\x00" + digest
    return f"{head}.{body}.{b64(pow(int.from_bytes(block, 'big'), key, N).to_bytes(141, 'big'))}"


def archive(text):
    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, "w") as handle:
        handle.writestr("ci-evidence.jwt", text)
    return buffer.getvalue()


def responses(token=None, artifacts=None, run=None, tested_tree=TREE):
    base_run = {"id": 9, "path": ".github/workflows/ci.yml", "conclusion": "success", "run_attempt": 1,
                "event": "pull_request", "head_repository": {"full_name": REPO}}
    table = {
        f"repos/{REPO}/actions/artifacts?name=ci-evidence-{TREE}&per_page=10": {"artifacts": [
            {"id": 4, "name": f"ci-evidence-{TREE}", "expired": False, "workflow_run": {"id": 9}}]}
        if artifacts is None else {"artifacts": artifacts},
        f"repos/{REPO}/actions/artifacts/4/zip": archive(sign(CLAIMS) if token is None else token),
        f"repos/{REPO}/git/commits/{TESTED}": {"tree": {"sha": tested_tree}},
        f"repos/{REPO}/actions/runs/9": {**base_run, **(run or {})},
    }
    return lambda path, raw=False: table[path]


class EvidenceTests(unittest.TestCase):
    def run_mode(self, api):
        out = io.StringIO()
        with mock.patch.object(ci_evidence, "api", api), mock.patch.object(ci_evidence, "tree", lambda sha: TREE), \
                mock.patch.object(ci_evidence, "jwks", lambda: KEYS), \
                mock.patch("sys.argv", ["ci_evidence.py", REPO, MAIN]), contextlib.redirect_stdout(out), \
                contextlib.redirect_stderr(io.StringIO()):
            ci_evidence.main()
        return out.getvalue().strip()

    def test_reuse_requires_a_signed_full_pass_of_the_same_tree(self):
        self.assertEqual(self.run_mode(responses()),
                         f'reuse={{"source_run":9,"source_event":"pull_request","source_ref":"refs/pull/7/merge",'
                         f'"source_tested":"{TESTED}","tree":"{TREE}"}}')
        head, body, signature = sign(CLAIMS).split(".")
        forged_body = b64(json.dumps({**CLAIMS, "sha": "d" * 40}).encode())
        for label, api in {
            # A same-head PR against another base checks out another merge commit.
            "other base's merge commit": responses(tested_tree="e" * 40),
            "forged claims": responses(token=f"{head}.{forged_body}.{signature}"),
            "other signing key": responses(token=sign(CLAIMS, key=3)),
            "unsigned token": responses(token=sign(CLAIMS, header={"alg": "none", "kid": "k1"})),
            "unknown key id": responses(token=sign(CLAIMS, header={"alg": "RS256", "kid": "k2"})),
            "other audience": responses(token=sign({**CLAIMS, "aud": "sts.amazonaws.com"})),
            "other issuer": responses(token=sign({**CLAIMS, "iss": "https://example.test"})),
            "other repository": responses(token=sign({**CLAIMS, "repository": "fork/r"})),
            "token from another run": responses(token=sign({**CLAIMS, "run_id": "8"})),
            "token from a re-run": responses(token=sign({**CLAIMS, "run_attempt": "2"})),
            "other workflow": responses(token=sign({**CLAIMS, "workflow_ref": f"{REPO}/.github/workflows/x.yml@m"})),
            "workflow from another commit": responses(token=sign({**CLAIMS, "workflow_sha": "d" * 40})),
            "failed run": responses(run={"conclusion": "failure"}),
            "partial re-run": responses(run={"run_attempt": 2}),
            "fork run": responses(run={"head_repository": {"full_name": "fork/r"}}),
            "expired evidence": responses(artifacts=[{"id": 4, "name": f"ci-evidence-{TREE}", "expired": True,
                                                      "workflow_run": {"id": 9}}]),
            "unreadable evidence": responses(token="garbage"),
            "no evidence": responses(artifacts=[]),
            "lookup error": mock.Mock(side_effect=OSError),
        }.items():
            with self.subTest(label):
                self.assertEqual(self.run_mode(api), "reuse=")

    def test_workflow_records_and_reads_evidence(self):
        jobs = split_jobs(WORKFLOW.read_text(encoding="utf-8"))
        lookup = next(s for s in split_steps(jobs["ci-commits"]) if step_field(s, "id") == "evidence")
        self.assertNotIn("schedule", lookup)
        self.assertIn('"$GITHUB_EVENT_NAME" == push && "$GITHUB_REF" == refs/heads/main', lookup)
        self.assertNotIn("pull-requests:", jobs["ci-commits"])
        self.assertIn("id-token: write", jobs["ci-ok"])
        record = next(s for s in split_steps(jobs["ci-ok"]) if step_field(s, "id") == "evidence")
        for condition in ("github.run_attempt == 1", "coverage_complete == 'true'", "skip == '[]'",
                          """'["pr", "full"]'""", f"audience={ci_evidence.AUDIENCE}"):
            self.assertIn(condition, record)
        self.assertEqual("true", step_field(record, "continue-on-error"))
        upload = split_steps(jobs["ci-ok"])[-1]
        self.assertIn("name: ci-evidence-${{ needs.ci-commits.outputs.tree }}", upload)
        self.assertIn("path: ${{ runner.temp }}/ci-evidence.jwt", upload)
        self.assertIn("steps.evidence.outcome == 'success'", upload)
        self.assertEqual("true", step_field(upload, "continue-on-error"))
        self.assertIn("'reused'", job_level_field(jobs["early"], "if"))


if __name__ == "__main__":
    unittest.main()
