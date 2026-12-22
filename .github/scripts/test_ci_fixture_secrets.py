import os
import re
import unittest

from test_ci_pnpm_retry import split_jobs

REPO_ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
CI_PATH = os.path.join(REPO_ROOT, ".github", "workflows", "ci.yml")

FIXTURE_SECRET_NAMES = (
    "NNTUNE_FIXTURE_R2_ACCESS_KEY_ID",
    "NNTUNE_FIXTURE_R2_SECRET_ACCESS_KEY",
    "NNTUNE_FIXTURE_R2_ACCOUNT_ID",
)

FETCH_STEP = "Fetch CC0 fixture track 1 (R2, sha256-verified against the manifest)"


def _read(path):
    with open(path, encoding="utf-8") as handle:
        return handle.read()


def check_fixture_step_bindings(job_id, job):
    steps = re.split(r"(?m)(?=^      - )", job)[1:]
    command = "cargo test --locked --manifest-path workers/ingest/Cargo.toml --all-targets"
    selectors = (
        rf"^      - name: {re.escape(FETCH_STEP)}$",
        rf"^\s+(?:- )?run: {re.escape(command)}$",
    )
    errors = []
    for selector in selectors:
        matches = [step for step in steps if re.search(selector, step, re.M)]
        if len(matches) != 1:
            errors.append(f"{job_id}: expected exactly one step matching {selector}")
            continue
        for name in FIXTURE_SECRET_NAMES:
            binding = name + ": ${{ env.FIXTURE_SECRETS_ALLOWED == 'true' && secrets." + name + " || '' }}"
            if matches[0].count("          " + binding + "\n") != 1:
                errors.append(f"{job_id}: missing or duplicate {name} in {selector}")
    return errors


class TestFixtureSecretWiring(unittest.TestCase):

    def setUp(self):
        self.ci = _read(CI_PATH)
        self.jobs = split_jobs(self.ci)

    def test_fetching_jobs_receive_every_fixture_secret(self):
        for job_id in ("rust-ingest",):
            job = self.jobs[job_id]
            self.assertIn("    environment:\n      name: ci-fixtures\n      deployment: false\n", job)
            self.assertEqual(check_fixture_step_bindings(job_id, job), [])
            for name in FIXTURE_SECRET_NAMES:
                binding = name + ": ${{ env.FIXTURE_SECRETS_ALLOWED == 'true' && secrets." + name + " || '' }}"
                self.assertEqual(job.count(binding), 2, job_id)
                self.assertNotIn(name + ": ${{ secrets." + name + " }}", job, job_id)

    def test_secret_trust_guard_evaluates_real_workflow_expression(self):
        cases = [
            ("pull_request", "contributor", "own/repo", "refs/pull/1/merge", True),
            ("pull_request", "contributor", "fork/repo", "refs/pull/1/merge", False),
            ("pull_request", "dependabot[bot]", "own/repo", "refs/pull/1/merge", False),
            ("push", "contributor", "", "refs/heads/main", True),
            ("push", "contributor", "", "refs/heads/topic", False),
            ("merge_group", "contributor", "", "refs/heads/gh-readonly-queue/main/entry", True),
            ("workflow_dispatch", "contributor", "", "refs/heads/topic", True),
            ("pull_request_target", "contributor", "own/repo", "refs/heads/main", False),
            ("schedule", "contributor", "", "refs/heads/main", True),
            ("schedule", "contributor", "", "refs/heads/topic", False),
            ("schedule", "dependabot[bot]", "", "refs/heads/main", False),
            ("workflow_dispatch", "dependabot[bot]", "", "refs/heads/main", False),
        ]
        for job_id in ("rust-ingest",):
            job = self.jobs[job_id]
            self.assertNotRegex(job, r"(?m)^    if:")
            guard = re.search(r"^      FIXTURE_SECRETS_ALLOWED: \$\{\{ (.+) \}\}$", job, re.M)
            self.assertIsNotNone(guard, job_id)
            for event, actor, head_repo, ref, expected in cases:
                with self.subTest(job=job_id, event=event, actor=actor, head=head_repo):
                    expression = guard.group(1)
                    terms = {
                        "github.actor != 'dependabot[bot]'": actor != "dependabot[bot]",
                        "github.event.pull_request.head.repo.full_name == github.repository": head_repo == "own/repo",
                        "github.ref == 'refs/heads/main'": ref == "refs/heads/main",
                    }
                    for name in ("pull_request", "push", "merge_group", "schedule", "workflow_dispatch"):
                        terms[f"github.event_name == '{name}'"] = event == name
                    for term, value in terms.items():
                        expression = expression.replace(term, str(value))
                    expression = expression.replace("&&", " and ").replace("||", " or ")
                    self.assertRegex(expression, r"^(?:True|False|and|or|\s|[()])+$")
                    self.assertEqual(eval(expression, {"__builtins__": {}}), expected)

    def test_non_fetching_jobs_receive_no_fixture_secrets(self):
        for job_id in ("e2e-lint", "web-checks", "web-e2e", "rust-test", "public-text"):
            self.assertNotIn("secrets.NNTUNE_FIXTURE_R2_", self.jobs[job_id], job_id)

if __name__ == "__main__":
    unittest.main()
