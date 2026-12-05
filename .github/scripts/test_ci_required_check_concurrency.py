"""Pin PR-only replacement and the Dependabot metadata-edit exclusion."""

import os
import re
import unittest

from test_ci_pnpm_retry import check_required_step, split_jobs

REPO_ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
CI_PATH = os.path.join(REPO_ROOT, ".github", "workflows", "ci.yml")
WORKFLOW_DIR = os.path.join(REPO_ROOT, ".github", "workflows")

SELF_COMMAND = "python3 .github/scripts/test_ci_required_check_concurrency.py"
PR_CANCEL = "cancel-in-progress: ${{ github.event_name == 'pull_request' }}"
RETRY_GROUP = "${{ github.event_name == 'pull_request' && (github.run_attempt == 1 && '-event' || format('-retry-{0}', github.run_id)) || '' }}"
REQUIRED_CHECK_WORKFLOWS = {
    "pr-lint.yml": "pr-lint-${{ github.event.pull_request.number || format('{0}-{1}', github.ref, github.run_id) }}",
    "migrations-staging.yml": "migrations-staging-${{ github.event.pull_request.number || format('{0}-{1}', github.ref, github.run_id) }}",
}


def concurrency_errors(text, label, group):
    """Violations of one required-check workflow's concurrency policy."""
    block = re.search(r"^concurrency:\s*\n((?:  .*\n?)+)", text, re.MULTILINE)
    if not block:
        return [f"{label}: missing top-level concurrency"]
    body = block.group(1)
    errors = []
    if not re.search(rf"^  group: {re.escape(group + RETRY_GROUP)}\s*$", body, re.MULTILINE):
        errors.append(f"{label}: concurrency must group by PR number")
    if f"  {PR_CANCEL}" not in body.splitlines():
        errors.append(f"{label}: must cancel only PR runs")
    if "  queue:" in body:
        errors.append(f"{label}: must use the default replaceable PR queue")
    return errors


class TestRequiredCheckConcurrency(unittest.TestCase):
    def setUp(self):
        """Load ci.yml and both guarded workflows for every test."""
        with open(CI_PATH, encoding="utf-8") as handle:
            self.ci = handle.read()
        self.workflows = {}
        for name in REQUIRED_CHECK_WORKFLOWS:
            with open(os.path.join(WORKFLOW_DIR, name), encoding="utf-8") as handle:
                self.workflows[name] = handle.read()

    def test_real_workflows_are_compliant(self):
        for name, group in REQUIRED_CHECK_WORKFLOWS.items():
            with self.subTest(workflow=name):
                self.assertEqual(concurrency_errors(self.workflows[name], name, group), [])

    def test_former_queue_policy_fails(self):
        for name, group in REQUIRED_CHECK_WORKFLOWS.items():
            with self.subTest(workflow=name):
                mutated = self.workflows[name].replace(
                    PR_CANCEL, "cancel-in-progress: false", 1
                )
                self.assertNotEqual(mutated, self.workflows[name])
                self.assertIn(
                    f"{name}: must cancel only PR runs",
                    concurrency_errors(mutated, name, group),
                )

    def test_restored_queue_fails(self):
        for name, group in REQUIRED_CHECK_WORKFLOWS.items():
            with self.subTest(workflow=name):
                mutated = self.workflows[name].replace(PR_CANCEL, f"{PR_CANCEL}\n  queue: max", 1)
                self.assertNotEqual(mutated, self.workflows[name])
                self.assertIn(
                    f"{name}: must use the default replaceable PR queue",
                    concurrency_errors(mutated, name, group),
                )

    def test_widened_group_fails(self):
        """Grouping by workflow alone (no per-PR key) is caught."""
        for name, group in REQUIRED_CHECK_WORKFLOWS.items():
            with self.subTest(workflow=name):
                mutated = self.workflows[name].replace(
                    group, "${{ github.workflow }}", 1
                )
                self.assertNotEqual(mutated, self.workflows[name])
                self.assertIn(
                    f"{name}: concurrency must group by PR number",
                    concurrency_errors(mutated, name, group),
                )

    def test_removed_block_fails(self):
        """Deleting the concurrency block is caught."""
        for name, group in REQUIRED_CHECK_WORKFLOWS.items():
            with self.subTest(workflow=name):
                removed = re.sub(
                    r"^concurrency:\n(?:  .*\n)+", "", self.workflows[name], flags=re.MULTILINE
                )
                self.assertNotEqual(removed, self.workflows[name])
                self.assertEqual(
                    concurrency_errors(removed, name, group),
                    [f"{name}: missing top-level concurrency"],
                )

    def test_every_pr_workflow_cancels_only_its_pr_group(self):
        for name in sorted(os.listdir(WORKFLOW_DIR)):
            if not name.endswith(".yml"):
                continue
            with open(os.path.join(WORKFLOW_DIR, name), encoding="utf-8") as handle:
                text = handle.read()
            if name == "ci.yml":  # SHA-scoped, never cancelled (#2800); T3 cancels superseded runs
                continue
            if re.search(r"^  pull_request:", text, re.MULTILINE):
                with self.subTest(workflow=name):
                    self.assertIn(f"  {PR_CANCEL}\n", text)
                    self.assertRegex(text, rf"(?m)^  group: {name[:-4]}-.*github\.event\.pull_request\.number.*{re.escape(RETRY_GROUP)}$")

    def test_dependabot_metadata_edit_does_not_restart_required_checks(self):
        for name, text in self.workflows.items():
            with self.subTest(workflow=name):
                self.assertIn("  pull_request:\n    types: [opened, synchronize, reopened]\n", text)

    def test_public_security_suite_stays_required(self):
        jobs = split_jobs(self.ci)
        self.assertEqual(check_required_step(
            "public-text", jobs["public-text"],
            "python3 .github/scripts/test_ci_public_pr_security.py",
        ), [])

    def test_self_step_is_required_in_public_text(self):
        """This suite's public-text step stays required.

        test_ci_web_e2e_timeout.py pins the same step independently, so
        deleting it still turns CI red even though this test stops running.
        """
        jobs = split_jobs(self.ci)
        self.assertEqual(check_required_step("public-text", jobs["public-text"], SELF_COMMAND), [])


if __name__ == "__main__":
    unittest.main()
