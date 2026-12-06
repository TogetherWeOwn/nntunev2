"""Public-only PR caller wiring and executable ci-ok verdict tests.

Keep the caller in the existing graph. Only this job may skip on non-PR
events. PR code suites may skip only with a complete, explicit coverage plan.
Stdlib plus CI's existing jq.
"""

import json
import os
from pathlib import Path
import re
import subprocess
import textwrap
import unittest

from test_ci_pnpm_retry import (
    check_required_step,
    job_level_field,
    non_plain_key_lines,
    split_jobs,
    split_steps,
    step_level_field,
)

ROOT = Path(__file__).resolve().parents[2]
WORKFLOW = ROOT / ".github/workflows/ci.yml"
COMMAND = "python3 .github/scripts/test_ci_public_pr_security.py"
PIN = "13256cfbe1ce67607c28e5c5bb7b1133f2b16a71"
GUARD = ("github.event_name == 'pull_request' && github.event.repository.private == false"
         " && !github.event.pull_request.draft")


class PublicPrSecurityTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.text = WORKFLOW.read_text(encoding="utf-8")
        cls.jobs = split_jobs(cls.text)
        cls.aggregate = cls.jobs["ci-ok"]
        cls.script = textwrap.dedent(re.search(
            r"^      - run: \|\n(.*?)^        env:",
            cls.aggregate, re.MULTILINE | re.DOTALL,
        ).group(1))
        cls.needs = [item.strip() for item in
                     job_level_field(cls.aggregate, "needs").strip("[]").split(",")]

    def verdict(self, event, overrides=None, raw=None, skip="[]", complete="true"):
        needs = {job: {"result": "success"} for job in self.needs}
        needs["public-pr-security"]["result"] = (
            "success" if event == "pull_request" else "skipped"
        )
        for job, result in (overrides or {}).items():
            needs[job]["result"] = result
        env = {"PATH": os.environ["PATH"], "CI_EVENT_NAME": event,
               "CI_SKIP": skip, "CI_COVERAGE_COMPLETE": complete,
               "NEEDS_JSON": json.dumps(needs) if raw is None else raw}
        return subprocess.run(
            ["bash", "-euo", "pipefail", "-c", self.script], env=env,
            capture_output=True, text=True, timeout=10,
        )

    def test_pr_only_public_caller_and_nested_permissions(self):
        caller = self.jobs["public-pr-security"]
        self.assertEqual(job_level_field(caller, "if"), GUARD)
        self.assertEqual(job_level_field(caller, "uses"),
                         "TogetherWeOwn/.github/.github/workflows/public-pr-security.yml@" + PIN)
        self.assertRegex(caller, rf"(?m)^    uses: .+@{PIN} # v0\.14\.1$")
        # An exact key set prevents inherited secrets, inputs, skip/soft-fail
        # overrides or a second caller configuration from hiding in this job.
        self.assertEqual(re.findall(r"^    ([\w-]+):", caller, re.MULTILINE),
                         ["if", "permissions", "uses"])
        self.assertEqual(re.findall(r"^      ([\w-]+): (\w+)(?: +#.*)?$", caller, re.MULTILINE),
                         [("actions", "read"), ("contents", "read"),
                          ("security-events", "write")])

    def test_nontrivial_permission_reasons_are_attached_to_each_key(self):
        caller = self.jobs["public-pr-security"]
        self.assertRegex(caller, r"(?m)^      actions: read # .*OSV.*artifacts.*$")
        self.assertRegex(caller, r"(?m)^      security-events: write # .*OSV.*SARIF.*$")

    def test_existing_ci_events_and_concurrency_stay_reportable(self):
        events = re.search(r"^on:\n(.*?)^permissions:", self.text,
                           re.MULTILINE | re.DOTALL).group(1)
        self.assertEqual(re.findall(r"^  ([\w_]+):", events, re.MULTILINE),
                         ["pull_request", "merge_group", "push", "schedule", "workflow_dispatch"])
        self.assertIn("branches: [main]", events)
        concurrency = re.search(r"^concurrency:\n((?:  .+\n)+)", self.text, re.MULTILINE).group(1)
        settings = [line.strip() for line in concurrency.splitlines() if not line.strip().startswith("#")]
        self.assertEqual(
            settings,
            ["group: ${{ github.workflow }}-${{ github.event_name }}-${{ "
             "github.event_name == 'push' && github.ref == 'refs/heads/main' && "
             "github.run_attempt == 1 && vars.CI_MAIN_PUSH_SHARING != 'off' && 'main-shared' || "
             "format('{0}-{1}', github.event.pull_request.number || github.run_id, github.sha) }}",
             "cancel-in-progress: false"],
        )
        codeql = WORKFLOW.with_name("codeql.yml").read_text(encoding="utf-8")
        self.assertIn("cancel-in-progress: ${{ github.event_name == 'pull_request' }}", codeql)
        self.assertRegex(self.text, r"(?m)^permissions:\n  contents: read\n")

    def test_required_repo_workflows_do_not_repeat_on_readiness(self):
        # ci.yml defers its lanes on drafts and fails ci-ok there, so its
        # verdict depends on readiness and it runs again on each draft transition.
        for workflow, types in {
            "ci": "opened, synchronize, reopened, ready_for_review, converted_to_draft",
            "codeql": "opened, synchronize, reopened",
            "gitleaks": "opened, synchronize, reopened",
            "migrations-staging": "opened, synchronize, reopened",
        }.items():
            with self.subTest(workflow=workflow):
                text = WORKFLOW.with_name(f"{workflow}.yml").read_text(encoding="utf-8")
                self.assertIn(f"\n  pull_request:\n    types: [{types}]\n", text)

    def test_ci_ok_and_regression_suite_are_required(self):
        self.assertIn("public-pr-security", self.needs)
        self.assertEqual(job_level_field(self.aggregate, "name"), "ci-ok")
        self.assertEqual(job_level_field(self.aggregate, "if"), "${{ always() }}")
        self.assertIsNone(job_level_field(self.aggregate, "continue-on-error"))
        self.assertIn("CI_EVENT_NAME: ${{ github.event_name }}", self.aggregate)
        self.assertIn("NEEDS_JSON: ${{ toJSON(needs) }}", self.aggregate)
        self.assertEqual(check_required_step("public-text", self.jobs["public-text"], COMMAND), [])
        self.assertIn("public-text", self.needs)

    def test_every_enforcing_job_remains_in_aggregate(self):
        self.assertEqual(set(self.needs), set(self.jobs) - {"ci-ok"})
        self.assertEqual(len(self.needs), len(set(self.needs)))

    def test_wasm_budget_measures_each_worker_once_inside_the_release_legs(self):
        from check_worker_wasm_budget import WORKERS

        command = "python3 -I .github/scripts/check_worker_wasm_budget.py --measure "
        self.assertNotIn("worker-wasm-budget", self.jobs)
        self.assertNotIn("worker-wasm-sizes", self.jobs)
        self.assertEqual(self.text.count("report_worker_wasm_sizes.py"), 0)
        job = self.jobs["worker-release-builds"]
        self.assertIn("worker-release-builds", self.needs)
        self.assertIsNone(job_level_field(job, "continue-on-error"))
        self.assertEqual(non_plain_key_lines(job), [])
        legs = re.search(r"^        leg: \[(.*)\]$", job, re.MULTILINE).group(1).split(", ")
        steps = [step for step in split_steps(job) if command in step]
        self.assertEqual(self.text.count("scripts/check_worker_wasm_budget.py"), len(steps))
        def deployed(*workers):
            return command + " --measure ".join(f"{w}=workers/{w}/build/index_bg.wasm" for w in workers)

        youtube = ("set -euo pipefail cargo build --release --target wasm32-unknown-unknown --locked "
                   "-p nntune-youtube " + command
                   + "youtube=target/wasm32-unknown-unknown/release/nntune_youtube.wasm")
        # Each budget step's whole run line is pinned: the right module path per
        # Worker, and nothing that could mask the exit code (`|| true`, `;`).
        expected = {
            "Enforce the API, MusicBrainz and Ingest Wasm budget": ("bundles", deployed("api", "mb", "ingest")),
            "Enforce the Stream Wasm budget": ("bundles", deployed("stream")),
            "Enforce the Repair Wasm budget": ("s3", deployed("repair")),
            "Enforce the Transcode Wasm budget": ("ledger", deployed("transcode")),
            "Build YouTube and enforce its Wasm budget": ("boundary", youtube),
        }
        measured, seen = {}, {}
        for step in steps:
            self.assertIsNone(step_level_field(step, "continue-on-error"))
            leg = re.fullmatch(r"matrix\.leg == '(\w+)'", step_level_field(step, "if")).group(1)
            self.assertIn(leg, legs)
            # Only YAML comments after the step (indented at most 8) are dropped;
            # a `#` line inside the run scalar stays and breaks the pin.
            body = [line for line in step.split("run:", 1)[1].splitlines()
                    if not re.match(r" {0,8}#", line)]
            # Exactly name, if and run: no shell, env or working-directory override.
            self.assertEqual(re.findall(r"^        ([\w-]+):", step, re.MULTILINE), ["if", "run"])
            run = " ".join(" ".join(body).split()).removeprefix("| ").removeprefix(">- ")
            seen[step_level_field(step, "name")] = (leg, run)
            for worker in re.findall(r"--measure (\w+)=\S+", step):
                self.assertNotIn(worker, measured)
                measured[worker] = leg
        self.assertEqual(seen, expected)
        self.assertEqual(set(measured), {spec["worker"] for spec in WORKERS})

    def test_successful_public_pr(self):
        result = self.verdict("pull_request")
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_only_non_pr_events_allow_security_skip(self):
        for event in ("push", "merge_group", "schedule", "workflow_dispatch"):
            with self.subTest(event=event):
                result = self.verdict(event)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertNotEqual(self.verdict(event, {"public-pr-security": "success"}).returncode, 0)

    def test_private_or_unexpectedly_skipped_pr_fails_without_scan(self):
        self.assertNotEqual(self.verdict("pull_request", {"public-pr-security": "skipped"}).returncode, 0)

    def test_failed_cancelled_skipped_and_unknown_dependencies_fail(self):
        for event in ("pull_request", "push", "merge_group", "workflow_dispatch"):
            for job in self.needs:
                for result in ("failure", "cancelled", "skipped", "unknown", None):
                    if job == "public-pr-security" and event != "pull_request" and result == "skipped":
                        continue
                    with self.subTest(event=event, job=job, result=result):
                        self.assertNotEqual(self.verdict(event, {job: result}).returncode, 0)

    def test_missing_or_malformed_evidence_fails(self):
        for raw in ("{}", "null", "[]", "not-json", '{"rust-test":{"result":"success"}}',
                    '{"public-pr-security":{"result":"success"}}'):
            with self.subTest(raw=raw):
                self.assertNotEqual(self.verdict("pull_request", raw=raw).returncode, 0)
        for skip, complete in (("", "true"), ("null", "true"), ("[]", "false"), ("[]", "")):
            with self.subTest(skip=skip, complete=complete):
                self.assertNotEqual(self.verdict("pull_request", skip=skip, complete=complete).returncode, 0)

    def test_only_planned_pr_job_skips_pass(self):
        skip = '["web-e2e"]'
        self.assertEqual(self.verdict("pull_request", {"web-e2e": "skipped"}, skip=skip).returncode, 0)
        for event, status in (("pull_request", "cancelled"), ("pull_request", "failure"),
                              ("push", "skipped"), ("schedule", "skipped"), ("merge_group", "skipped")):
            with self.subTest(event=event, status=status):
                self.assertNotEqual(self.verdict(event, {"web-e2e": status}, skip=skip).returncode, 0)

    def test_actions_dependabot_coverage_already_present(self):
        text = (ROOT / ".github/dependabot.yml").read_text(encoding="utf-8")
        blocks = re.split(r"^  - package-ecosystem: ", text, flags=re.MULTILINE)[1:]
        actions = [block for block in blocks if block.startswith('"github-actions"\n')]
        self.assertEqual(len(actions), 1)
        self.assertIn('    directory: "/"', actions[0])
        self.assertIn('      interval: "weekly"', actions[0])


if __name__ == "__main__":
    unittest.main()
