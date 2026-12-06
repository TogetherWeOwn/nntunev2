"""CI demand policy fixtures and required pr-lint execution checks."""

import os
from pathlib import Path
import shutil
import subprocess
import tempfile
from textwrap import dedent
import unittest

import yaml

from ci_workflow_guard import WorkflowLoader, findings, workflows


ROOT = Path(__file__).resolve().parents[1]
ACTIONS = ROOT / ".github/workflows"


class GuardFixtures(unittest.TestCase):
    def test_supported_triggers_and_guards(self):
        fixtures = (
            "on: workflow_dispatch",
            "on: [schedule, workflow_dispatch]",
            "# guards: required:ci-ok\non: pull_request",
            '# guards: paths\n"on": {pull_request: {paths: [src/**]}}',
            "# guards: paths\non: {push: {branches: [main], paths: [src/**]}}",
            "# guards: release:exact staging SHA\non: [pull_request, push]",
            "# guards: required:ci-ok\non: {pull_request: {}, push: {branches: [release]}}",
            "# guards: required:ci-ok\non: {pull_request: {}, push: {branches: ['release/v[0-9]+']}}",
            "# guards: required:ci-ok\non: {pull_request: {}, push: {branches: ['**', '!main']}}",
            "# guards: required:proof\non: {workflow_run: {workflows: [CI], types: [completed]}}",
            "# guards: required:proof\non: {workflow_run: {workflows: [CI], types: completed}}",
        )
        for fixture in fixtures:
            with self.subTest(fixture=fixture):
                self.assertEqual([], list(findings(fixture)))

    def test_rejects_redundant_or_unscoped_runs(self):
        fixtures = (
            ("on: pull_request", "exactly one"),
            ("# guards: paths-other\non: push", "exactly one"),
            ("# guards: required:\non: push", "exactly one"),
            ("# guards: paths\n# guards: required:foo\non: push", "exactly one"),
            ("# guards: paths\non: {pull_request: {paths: [src/**]}, push: {branches: [dev]}}",
             "push declares guards: paths"),
            ("# guards: required:pr-lint\non: {pull_request: {types: [opened, edited]}}", "edited"),
            ("# guards: required:pr-lint\non: {pull_request_target: {types: [edited]}}", "edited"),
            ("# guards: release:staging\non: {workflow_run: {types: [requested, in_progress]}}",
             "types: [completed]"),
            ("# guards: release:staging\non: {workflow_run: {workflows: [ci]}}", "types: [completed]"),
            ("# guards: required:ci-ok\non: [push, pull_request]", "PR and main-push"),
            ("# guards: required:ci-ok\non: {pull_request: {}, push: {branches: ['m*']}}",
             "PR and main-push"),
            ("# guards: required:ci-ok\non: {pull_request: {}, push: {branches-ignore: [dev]}}",
             "PR and main-push"),
        )
        for fixture, expected in fixtures:
            with self.subTest(fixture=fixture):
                self.assertTrue(any(expected in error for error in findings(fixture)))

    def test_ambiguous_triggers_fail_closed(self):
        with self.assertRaisesRegex(yaml.YAMLError, "duplicate"):
            list(findings("on: pull_request\n'on': workflow_dispatch"))
        with self.assertRaisesRegex(yaml.YAMLError, "merge keys"):
            list(findings("on: {pull_request: {<<: {types: [edited]}}}"))

    def test_malformed_filters_fail_closed(self):
        for trigger in (
            "[]", "[push, push]", '{"": {}, push: {paths: [src/**]}}',
            "{push: {paths: src/**}}", "{push: {paths: [[], src/**]}}",
            "{push: {branches: [main], branches-ignore: [main], paths: [src/**]}}",
            "{pull_request: {types: {opened: yes}, paths: [src/**]}}",
        ):
            with self.subTest(trigger=trigger), self.assertRaises(ValueError):
                list(findings(f"# guards: paths\non: {trigger}"))


class CompilerCacheTests(unittest.TestCase):
    def test_sccache_requires_fallback_and_nonfatal_stats(self):
        workflow = (ACTIONS / "ci.yml").read_text()
        self.assertEqual([], list(findings(workflow)))
        no_fallback = workflow.replace("      SCCACHE_IGNORE_SERVER_IO_ERROR: '1'\n", "")
        errors = list(findings(no_fallback))
        self.assertEqual(len(errors), 5)
        self.assertTrue(all("requires SCCACHE_IGNORE_SERVER_IO_ERROR=1" in error for error in errors))

        fatal_stats = workflow.replace(
            "        continue-on-error: true\n        env:\n          FIXTURE_COMPILER:",
            "        env:\n          FIXTURE_COMPILER:",
        )
        self.assertEqual(list(findings(fatal_stats)), [
            "worker-release-builds / Report Wasm fixture compiler cache usage: "
            "--show-stats requires step-level continue-on-error: true",
        ])

    def test_inline_wrapper_honors_step_env_overrides(self):
        workflow = dedent('''\
            on: workflow_dispatch
            env:
              SCCACHE_IGNORE_SERVER_IO_ERROR: '1'
            jobs:
              compile:
                steps:
                  - run: RUSTC_WRAPPER=sccache cargo build
                    env:
                      SCCACHE_IGNORE_SERVER_IO_ERROR: '0'
            ''')
        self.assertEqual(list(findings(workflow)), [
            "compile / step 1: compiler wrapper requires SCCACHE_IGNORE_SERVER_IO_ERROR=1",
        ])
        self.assertEqual([], list(findings(workflow.replace("'0'", "'1'"))))

        inline_override = workflow.replace("'0'", "'1'").replace(
            "run: RUSTC_WRAPPER=", "run: SCCACHE_IGNORE_SERVER_IO_ERROR=0 RUSTC_WRAPPER=",
        )
        self.assertEqual(list(findings(inline_override)), [
            "compile / step 1: compiler wrapper requires SCCACHE_IGNORE_SERVER_IO_ERROR=1",
        ])
        self.assertEqual([], list(findings(inline_override.replace("ERROR=0", 'ERROR="1"'))))

    def test_client_error_retries_rustc_and_preserves_its_status(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = Path(temp)
            wrapper = directory / "fixture-rustc-wrapper"
            shutil.copyfile(ROOT / ".github/scripts/fixture-rustc-wrapper.sh", wrapper)
            sccache = directory / "sccache"
            sccache.write_text('#!/bin/sh\nexit "$CACHE_STATUS"\n')
            sccache.chmod(0o755)
            rustc = directory / "rustc"
            rustc.write_text('#!/bin/sh\nprintf "%s\\n" "$@"\nexit "$RUSTC_STATUS"\n')
            rustc.chmod(0o755)
            for cache_status, rustc_status, want in ((0, 1, 0), (1, 0, 1), (2, 0, 0), (2, 1, 1)):
                with self.subTest(cache_status=cache_status, rustc_status=rustc_status):
                    result = subprocess.run(
                        ["bash", str(wrapper), str(rustc), "--crate-name", "fixture with spaces"],
                        env={**os.environ, "CACHE_STATUS": str(cache_status), "RUSTC_STATUS": str(rustc_status)},
                        capture_output=True, text=True, check=False,
                    )
                    self.assertEqual(want, result.returncode)
                    self.assertEqual("--crate-name\nfixture with spaces\n" if cache_status == 2 else "", result.stdout)


class TrustedPRRunnerTests(unittest.TestCase):
    boat_accounts = """fromJSON('["Rick7C2", "togetherweown[bot]", "two-ops-nntunev2[bot]"]')"""
    boat_events = """contains(fromJSON('["push", "schedule", "workflow_dispatch"]'), github.event_name)"""
    boat_actors = f"contains({boat_accounts}, github.actor) && contains({boat_accounts}, github.triggering_actor)"
    boat_pr = (
        "github.event_name == 'pull_request'"
        " && github.event.pull_request.head.repo.full_name == github.repository"
        f" && contains({boat_accounts}, github.event.pull_request.user.login)"
    )
    boat_guard = f"{boat_events} && {boat_actors}"
    boat_switch = "vars.CI_HEAVY_RUNNER == 'boat' && 'boat'"
    # Trusted push/schedule/dispatch events and same-repo PRs by trusted authors.
    trusted_guard = f"({boat_events} || ({boat_pr})) && {boat_actors}"
    non_pr = f"{trusted_guard} && {boat_switch}"
    arm_boat = f"{boat_guard} && {boat_switch}"

    def test_planner_pins_scanner_wheels_for_both_runner_architectures(self):
        jobs = yaml.load((ACTIONS / "ci.yml").read_text(), Loader=WorkflowLoader)["jobs"]
        scanner = next(step["run"] for step in jobs["ci-commits"]["steps"]
                       if step.get("name") == "Install the pinned workflow YAML scanner")
        self.assertIn("--no-deps --only-binary=:all: --require-hashes", scanner)
        self.assertIn("PyYAML==6.0.3", scanner)
        for arch, digest in {
            "x86_64": "ba1cc08a7ccde2d2ec775841541641e4548226580ab850948cbfda66a1befcdc",
            "aarch64": "9149cad251584d5fb4981be1ecde53a1ca46c891a79788c0df828d2f166bda28",
        }.items():
            with self.subTest(arch=arch):
                self.assertIn(f"--hash=sha256:{digest}", scanner)

    def test_runner_selection_stays_scoped_to_trusted_prs(self):
        accounts = "fromJSON('[\"Rick7C2\", \"togetherweown[bot]\"]')"
        guard = (
            "github.event_name == 'pull_request' && github.run_attempt == 1"
            " && github.event.pull_request.head.repo.full_name == github.repository"
            f" && contains({accounts}, github.actor)"
            f" && contains({accounts}, github.triggering_actor)"
            f" && contains({accounts}, github.event.pull_request.user.login)"
            " && vars.CI_BLACKSMITH_2VCPU == 'blacksmith-2vcpu-ubuntu-2404'"
            " && vars.CI_BLACKSMITH_2VCPU"
        )
        latest = guard + " || 'ubuntu-latest'"
        pinned = guard + " || 'ubuntu-24.04'"
        pr_arm = f"{self.arm_boat} || {guard} || (github.event_name == 'pull_request' && 'ubuntu-24.04-arm')"
        expected = {
            "ci": dict.fromkeys((
                "rust-wasm", "cargo-deny", "public-text",
                "migrations-gate", "mb-import-etl", "rust-mb",
                "rust-repair", "rust-transcode", "release-checks", "web-checks",
                "web-build", "history-fixture",
                "changed-lines-mutation",
            ), f"{self.non_pr} || {latest}") | {
                "ci-commits": pr_arm + " || 'ubuntu-24.04'",
                "ci-ok": pr_arm + " || 'ubuntu-latest'",
                "worker-wasm-budget": (
                    f"{self.non_pr} || github.event_name == 'pull_request'"
                    " && github.event.pull_request.head.repo.full_name == github.repository"
                    " && vars.CI_BLACKSMITH_2VCPU || 'ubuntu-latest'"
                ),
            },
            "gitleaks": {"gitleaks": f"{self.non_pr} || {latest}"},
            "migrations-staging": {"migrations-staging": latest},
            "pr-lint": {"pr-lint": f"{self.non_pr} || {pinned}"},
            "pr-size": {"pr-size-gate": f"toJSON({self.non_pr} || {latest})"},
        }
        for workflow, jobs in expected.items():
            doc = yaml.load((ACTIONS / f"{workflow}.yml").read_text(), Loader=WorkflowLoader)
            selectors = {}
            for job_id, job in doc["jobs"].items():
                runner = job.get("runs-on", job.get("with", {}).get("runs-on", ""))
                if "CI_BLACKSMITH_2VCPU" in runner:
                    selectors[job_id] = runner
            with self.subTest(workflow=workflow):
                self.assertEqual(selectors, {
                    job_id: "${{ " + expression + " }}" for job_id, expression in jobs.items()
                })

    def test_ci_uses_boat_for_trusted_events_without_exposing_fixture_secrets(self):
        source = (ACTIONS / "ci.yml").read_text()
        self.assertEqual(
            {"pull_request", "push", "merge_group", "schedule", "workflow_dispatch"},
            set(workflows(source)),
        )
        self.assertEqual(["main"], workflows(source)["push"]["branches"])
        jobs = yaml.load(source, Loader=WorkflowLoader)["jobs"]
        native = (
            f"({self.boat_events} || (github.event_name == 'pull_request'"
            " && github.event.pull_request.head.repo.full_name == github.repository"
            f" && contains({self.boat_accounts}, github.event.pull_request.user.login)))"
            f" && {self.boat_actors}"
            f" && {self.boat_switch} || 'ubuntu-latest'"
        )
        for job_id, job in jobs.items():
            with self.subTest(job=job_id):
                if job_id == "public-pr-security":
                    self.assertIn("uses", job)
                    self.assertTrue(job["if"].startswith("github.event_name == 'pull_request' && "))
                    continue
                runner = job["runs-on"]
                if self.boat_switch in runner:
                    self.assertNotIn("environment", job)
                    self.assertNotRegex(str(job), r"\$\{\{[^}]*\bsecrets(?:\.|\[)")
                if job_id == "billing-pool-fixture":
                    self.assertEqual("ubuntu-26.04", runner)
                elif "environment" in job or job_id in {
                    "api-migrations", "mb-import", "worker-release-builds",
                }:
                    self.assertEqual("ubuntu-latest", runner)
                elif job_id == "rust-test":
                    self.assertEqual("${{ " + native + " }}", runner)
                elif job_id == "database-bootstrap-fixture":
                    self.assertEqual("${{ " + self.non_pr + " || 'ubuntu-24.04' }}", runner)
                elif "CI_BLACKSMITH_2VCPU" not in runner:
                    self.assertEqual("${{ " + self.non_pr + " || 'ubuntu-latest' }}", runner)

    def test_boat_routing_is_limited_to_trusted_secretless_jobs(self):
        boat_workflows = {}
        for path in sorted(ACTIONS.glob("*.yml")):
            doc = yaml.load(path.read_text(), Loader=WorkflowLoader)
            for job_id, job in doc["jobs"].items():
                runner = job.get("runs-on", job.get("with", {}).get("runs-on", ""))
                if "'boat'" not in str(runner):
                    continue
                boat_workflows.setdefault(path.stem, set()).add(job_id)
                with self.subTest(workflow=path.stem, job=job_id):
                    # The whole guard, closed by `||`, pins the PR-author check
                    # and the && / || grouping in every Boat route.
                    # ci-commits and ci-ok keep the event-only route (never PRs).
                    guard = self.arm_boat if job_id in {"ci-commits", "ci-ok"} else self.non_pr
                    self.assertIn(f"{guard} ||", runner)
                    self.assertNotIn("environment", job)
                    # Any use of the secrets context, plus `secrets:` passing to a
                    # reusable workflow (including `secrets: inherit`).
                    self.assertNotIn("secrets", job)
                    self.assertNotRegex(str(job), r"\$\{\{[^}]*\bsecrets\b")
                    # Workflow-level env and defaults reach every job of the workflow.
                    self.assertNotRegex(str(doc.get("env", {})), r"\$\{\{[^}]*\bsecrets\b")
        self.assertEqual({"ci", "gitleaks", "pr-lint", "pr-size", "test-site-sweep"}, set(boat_workflows))
        self.assertEqual({"tests"}, boat_workflows["test-site-sweep"])
        # No other test pins this runner exactly, so a stray `|| 'boat'` route
        # ahead of the guard would pass the prefix check above.
        sweep = yaml.load((ACTIONS / "test-site-sweep.yml").read_text(), Loader=WorkflowLoader)
        self.assertEqual(
            "${{ " + self.non_pr + " || 'ubuntu-latest' }}",
            sweep["jobs"]["tests"]["runs-on"],
        )

    def test_protected_deploy_and_release_chains_stay_on_hosted_runners(self):
        for workflow in ("deploy", "deploy-production", "e2e-staging", "release"):
            source = (ACTIONS / f"{workflow}.yml").read_text()
            for job_id, job in yaml.load(source, Loader=WorkflowLoader)["jobs"].items():
                if "uses" in job:
                    continue
                with self.subTest(workflow=workflow, job=job_id):
                    self.assertNotIn("CI_HEAVY_RUNNER", job["runs-on"])
                    self.assertNotIn("boat", job["runs-on"])

    def test_deploy_and_fixture_jobs_use_no_shared_build_caches(self):
        workflows_to_check = ("ci", "deploy", "deploy-production", "staging-trial-provider-preflight", "release")
        for workflow in workflows_to_check:
            jobs = yaml.load((ACTIONS / f"{workflow}.yml").read_text(), Loader=WorkflowLoader)["jobs"]
            for job_id, job in jobs.items():
                if workflow == "ci" and "environment" not in job:
                    continue
                for step in job.get("steps", []):
                    action = step.get("uses", "").split("@", 1)[0].lower()
                    inputs = step.get("with", {})
                    with self.subTest(workflow=workflow, job=job_id, step=action or step.get("name")):
                        self.assertNotIn(action, {
                            "actions/cache", "actions/cache/restore", "actions/cache/save", "swatinem/rust-cache",
                        })
                        if action == "actions/setup-node":
                            self.assertEqual("false", inputs.get("package-manager-cache"))
                            self.assertNotIn("cache", inputs)
                        elif action == "pnpm/action-setup":
                            self.assertEqual("false", inputs.get("cache", "false"))


class SharedGuardTests(unittest.TestCase):
    def test_shared_guards_and_runtime_rehearsals_remain_required(self):
        jobs = yaml.load((ACTIONS / "ci.yml").read_text(), Loader=WorkflowLoader)["jobs"]
        guards = {
            "public-text": ("Fail on any tracked NZB fixture", "Validate golden fixtures and exercise synthetic DNS"),
            "migrations-gate": ("Check staging/prod parity against schema", "Check Dependabot covers every manifest directory"),
            "release-checks": ("Assert frozen staging alert runtime bytes", "Run Tail projection acceptance tests"),
        }
        for job_id, step_names in guards.items():
            with self.subTest(job=job_id):
                self.assertIn(job_id, jobs["ci-ok"]["needs"])
                job = jobs[job_id]
                self.assertNotIn("if", job)
                self.assertNotIn("continue-on-error", job)
                for name in step_names:
                    step = next(step for step in job["steps"] if step.get("name") == name)
                    self.assertNotIn("if", step)
                    self.assertNotIn("continue-on-error", step)

        self.assertIn("database-bootstrap-fixture", jobs["ci-ok"]["needs"])
        fixtures = jobs["database-bootstrap-fixture"]
        self.assertNotIn("if", fixtures)
        self.assertNotIn("continue-on-error", fixtures)
        rehearsal = "python3 -I scripts/test-subsonic-actions-cleanup.py"
        steps = [step for step in fixtures["steps"] if rehearsal in step.get("run", "")]
        self.assertEqual(5, len(steps))
        self.assertEqual(f"{rehearsal} rehearse-process-loss", steps[4]["run"])
        self.assertEqual("1", steps[2]["timeout-minutes"])
        for index, reason in ((0, "failure"), (2, "timeout")):
            arm, finalizer = steps[index:index + 2]
            receipt = f'"$RUNNER_TEMP/subsonic-{reason}.json"'
            self.assertEqual(f"exec {rehearsal} arm {reason} {receipt}", arm["run"])
            self.assertEqual(f'{rehearsal} finalize {reason} {receipt} --outcome "$STEP_OUTCOME"', finalizer["run"])
            self.assertEqual(f"subsonic_{reason}", arm["id"])
            self.assertEqual("true", arm["continue-on-error"])
            self.assertEqual("${{ always() }}", finalizer["if"])
            self.assertEqual("${{ steps.subsonic_" + reason + ".outcome }}", finalizer["env"]["STEP_OUTCOME"])
            self.assertNotIn("continue-on-error", finalizer)


class RequiredLintTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.text = (ACTIONS / "pr-lint.yml").read_text()
        cls.doc = yaml.load(cls.text, Loader=WorkflowLoader)
        cls.job = cls.doc["jobs"]["pr-lint"]
        cls.title_command = cls.job["steps"][0]["run"]

    def test_guard_runs_on_pinned_tree_in_existing_required_job(self):
        title, checkout, guard = self.job["steps"]
        self.assertEqual("Check PR title convention", title["name"])
        self.assertIn("github.event_name == 'workflow_dispatch'", title["env"]["GH_TOKEN"])
        self.assertEqual("pr-lint", self.job["name"])
        self.assertEqual({"contents": "read", "pull-requests": "read"}, self.doc["permissions"])
        self.assertEqual("${{ github.sha }}", checkout["with"]["ref"])
        self.assertEqual("false", checkout["with"]["persist-credentials"])
        self.assertNotIn("if", guard)
        self.assertNotIn("continue-on-error", guard)
        self.assertIn("-I ci/ci_workflow_guard.py .", guard["run"])
        self.assertIn("--require-hashes", guard["run"])

    def test_supported_events_preserve_reopen_sync_main_and_merge_group(self):
        for name in ("migrations-staging", "pr-lint"):
            events = workflows((ACTIONS / f"{name}.yml").read_text())
            self.assertEqual({"types": ["opened", "synchronize", "reopened"], "branches": ["main"]},
                             events["pull_request"])
            self.assertIn("merge_group", events)
        events = workflows(self.text)
        self.assertEqual(["main"], events["push"]["branches"])
        self.assertEqual("true", events["workflow_dispatch"]["inputs"]["pr_number"]["required"])
        codeql = workflows((ACTIONS / "codeql.yml").read_text())
        self.assertEqual({"pull_request", "merge_group", "schedule", "workflow_dispatch"}, set(codeql))
        self.assertNotIn("paths", codeql["pull_request"])
        coverage = workflows((ACTIONS / "coverage.yml").read_text())
        self.assertEqual({"schedule", "workflow_dispatch"}, set(coverage))

    def test_title_event_dispatch_input_push_and_merge_group(self):
        cases = (
            ("pull_request", {"EVENT_TITLE": "ci: refresh after metadata correction"}, 0),
            ("pull_request", {"EVENT_TITLE": "Bad title."}, 1),
            ("workflow_dispatch", {"INPUT_PR": "42"}, 0),
            ("workflow_dispatch", {"INPUT_PR": "43"}, 71),
            ("push", {"EVENT_COMMITS": '[{"message":"ci: validate release squash"}]'}, 0),
            ("push", {"EVENT_COMMITS": '[{"message":"Bad squash."}]'}, 1),
            ("merge_group", {"EVENT_COMMITS": "null"}, 0),
        )
        gh = '''gh() {
          [ "$*" = "api repos/synthetic/repo/pulls/42 --jq .title" ] || return 71
          echo "ci: validate selected PR"
        }
        '''
        for event, payload, code in cases:
            with self.subTest(event=event, payload=payload):
                result = subprocess.run(
                    ["bash", "-euo", "pipefail", "-c", gh + self.title_command],
                    env={"PATH": os.environ["PATH"], "REPO": "synthetic/repo",
                         "EVENT_NAME": event, **payload},
                    capture_output=True, text=True, timeout=10,
                )
                self.assertEqual(code, result.returncode, result.stdout + result.stderr)


class MigrationMatrixTests(unittest.TestCase):
    def test_migration_regressions_run_once_and_all_legs_apply_migrations(self):
        jobs = yaml.load((ACTIONS / "ci.yml").read_text(), Loader=WorkflowLoader)["jobs"]
        migration = jobs["api-migrations"]
        self.assertIn("api-migrations", jobs["ci-ok"]["needs"])
        self.assertEqual(migration["strategy"]["matrix"]["leg"], ["schema", "retry", "mutants", "mutation"])
        steps = {step["name"]: step for step in migration["steps"] if "name" in step}
        regression = steps["Run migration tests and verify the scoped reservation fixture"]
        self.assertEqual(regression["if"], "matrix.leg == 'schema'")
        reservation_passed = "test (hosted): ingest_session_reserve passed"
        for output, status, expected in (
            (reservation_passed, 0, 0),
            ("migration tests passed", 0, 1),
            (reservation_passed, 2, 2),
        ):
            with self.subTest(output=output, status=status), tempfile.TemporaryDirectory() as root:
                fixture = Path(root) / "workers/api/tests/run_migration_tests.sh"
                fixture.parent.mkdir(parents=True)
                fixture.write_text(f"printf '%s\\n' '{output}'\nexit {status}\n", encoding="utf-8")
                result = subprocess.run(
                    ["bash", "-e", "-c", regression["run"]], cwd=root,
                    env={**os.environ, "RUNNER_TEMP": root}, capture_output=True, text=True, timeout=5,
                )
                self.assertEqual(expected, result.returncode, result.stdout + result.stderr)
        apply = steps["Apply migrations for native acceptance and mutation tests"]
        self.assertEqual(apply["if"], "matrix.leg != 'schema'")
        self.assertEqual(apply["run"], "bash workers/api/tests/run_migration_tests.sh --migrate-only")
        for step in (regression, apply):
            self.assertEqual(step["env"]["DATABASE_URL"], "postgresql://postgres:ci-throwaway@localhost:5432/nntune_ci")
            self.assertLess(migration["steps"].index(step), migration["steps"].index(steps["Install Rust stable"]))


class ConsolidatedPreflightTests(unittest.TestCase):
    def test_advisory_scanner_runs_for_code_or_unavailable_diff(self):
        source = (ACTIONS / "migrations-staging.yml").read_text()
        jobs = yaml.load(source, Loader=WorkflowLoader)["jobs"]
        migration, advisory = jobs["migrations-staging"], jobs["review-rules"]
        self.assertEqual("migrations-staging", migration["name"])
        self.assertNotIn("if", migration)
        self.assertEqual("${{ steps.review-paths.outputs.required }}", migration["outputs"]["review_rules"])
        self.assertEqual("migrations-staging", advisory["needs"])
        self.assertIn("needs.migrations-staging.outputs.review_rules != 'false'", advisory["if"])
        self.assertIn("github.event_name == 'merge_group'", advisory["if"])
        self.assertEqual({"contents": "read"}, advisory["permissions"])
        selector = next(step["run"] for step in migration["steps"] if step.get("id") == "review-paths")
        with tempfile.TemporaryDirectory() as tmp:
            fixture = Path(tmp)
            data = fixture / "pr-data"
            data.mkdir()

            def git(*args):
                return subprocess.check_output(["git", "-C", data, *args], text=True).strip()

            git("init", "--quiet")
            git("config", "user.email", "fixture@example.invalid")
            git("config", "user.name", "Fixture")
            git("commit", "--quiet", "--allow-empty", "-m", "base")
            base = git("rev-parse", "HEAD")
            cases = [("missing", base, "missing", "")]
            for name, expected in (
                ("README.md", "required=false\n"),
                ("example.rs", ""),
                ("root.sql", ""),
                ("nested/path/change.sql", ""),
            ):
                path = data / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text("fixture\n")
                git("add", name)
                git("commit", "--quiet", "-m", name)
                head = git("rev-parse", "HEAD")
                cases.append((name, base, head, expected))
                base = head
            output = fixture / "output"
            for name, base, head, expected in cases:
                with self.subTest(path=name):
                    output.write_text("")
                    subprocess.run(["bash", "-euo", "pipefail", "-c", selector],
                                   env={**os.environ, "GITHUB_WORKSPACE": str(fixture), "BASE_SHA": base,
                                        "GITHUB_SHA": head, "GITHUB_OUTPUT": str(output)},
                                   check=True, capture_output=True)
                    self.assertEqual(expected, output.read_text())

    def test_site_checks_remain_required_when_unlabeled_pr_skips_site_runner(self):
        ci = yaml.load((ACTIONS / "ci.yml").read_text(), Loader=WorkflowLoader)["jobs"]
        self.assertIn("release-checks", ci["ci-ok"]["needs"])
        release = ci["release-checks"]
        self.assertNotIn("if", release)
        step = next(step for step in release["steps"]
                    if step.get("name") == "Test isolated test-site configuration and smoke")
        self.assertNotIn("if", step)
        self.assertNotIn("continue-on-error", step)
        site = yaml.load((ACTIONS / "deploy-test-site.yml").read_text(), Loader=WorkflowLoader)["jobs"]
        checks = [step["run"] for step in site["tests"]["steps"] if "run" in step]
        for check in checks[1:]:
            for command in check.replace("'test_deploy_test_site.py'", "test_deploy_test_site.py").split(" && "):
                self.assertIn(command, step["run"])
        self.assertIn("github.event_name == 'workflow_dispatch'", site["tests"]["if"])
        self.assertIn("contains(github.event.pull_request.labels.*.name, 'test-site-build')", site["tests"]["if"])
        self.assertEqual("tests", site["build"]["needs"])


if __name__ == "__main__":
    unittest.main()
