import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import textwrap
import unittest
from unittest import mock

from ci_coverage import FAST_GATED, NEEDS, PR_ONLY_GATES, SELECTABLE, WEB, consumers, plan
from test_ci_pnpm_retry import job_level_field, split_jobs, split_steps, step_field

ROOT = Path(__file__).resolve().parents[2]
WORKFLOW = ROOT / ".github/workflows/ci.yml"


def run_block(step):
    """The literal `run: |` script of one step."""
    body = re.search(r"^(?:      - |        )run: \|\n((?:(?: {10}[^\n]*)?\n)*)", step + "\n", re.MULTILINE)
    return textwrap.dedent(body.group(1))


class CoverageTests(unittest.TestCase):
    # An inherited GIT_DIR would point the synthetic repository at a real one.
    @mock.patch.dict(os.environ, {key: "" for key in os.environ if key.startswith("GIT_")})
    def test_coverage_from_git_pairs(self):
        for key in [key for key in os.environ if key.startswith("GIT_")]:
            del os.environ[key]

        def git(*args):
            return subprocess.check_output(["git", *args], cwd=root, text=True).strip()

        def write(path, data="synthetic\n"):
            target = root / path
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text(data, encoding="utf-8")

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            git("init", "-q")
            git("config", "user.name", "Test")
            git("config", "user.email", "test@example.invalid")
            write("workers/api/src/old.rs")
            input_docs = ("docs/api-errors.md", "docs/adr/0004-plan-matrix.md", "docs/logging-standard.md")
            write("workers/mb/tests/doc_inputs.rs",
                  "\n".join(f'include_str!("../../../{doc}");' for doc in input_docs))
            # apps/web reaches outside its tree through imports, templates and assets.
            write("apps/web/src/lib/x.test.ts",
                  "import { a } from '../../../../e2e/helpers/journey.js';\n"
                  "import c from '../../../../workers/api/tests/fixtures/contract.json?raw';\n"
                  "const m = `../../../../fixtures/web/${name}/manifest.json`;\n"
                  "const d = import.meta.glob('../../../../e2e/data/**/*.json');\n"
                  "const q = import.meta.glob('../../../../e2e/one/item?.json');\n")
            write("e2e/helpers/journey.ts", "export { b } from './shared.js';\n")
            write("e2e/helpers/shared.ts")
            write("e2e/tests/staging.spec.ts")
            write("e2e/data/set/a.json")
            write("e2e/data/index.ts")
            write("e2e/one/item1.json")
            write("workers/api/tests/fixtures/contract.json")
            git("add", ".")
            git("commit", "-qm", "Base")
            base = git("rev-parse", "HEAD")
            cases = (
                (["docs/safe.md", "LICENSE"], set()),
                (["docs/m1-exit-traceability.md"], {"e2e-lint"}),
                (["workers/api/src/api_error.rs", "workers/api/tests/cross_worker.rs"],
                 {"api", "api-migrations", "e2e-lint", "rust-test", "rust-mb", "rust-ingest",
                  "worker-release-builds", "worker-wasm-budget"}),
                (["workers/ingest/src/new.rs", "apps/web/src/new.ts"],
                 WEB | {"api", "api-migrations", "e2e-lint", "rust-ingest", "rust-test", "rust-mb", "rust-wasm",
                        "worker-release-builds", "worker-wasm-budget"}),
                (["workers/stream/src/api_error.rs"],
                 {"api-migrations", "e2e-lint", "rust-ingest", "rust-wasm", "rust-test", "rust-mb",
                  "worker-release-builds", "worker-wasm-budget"}),
                (["workers/repair/src/runtime.rs"],
                 {"rust-repair", "rust-ingest", "rust-mb", "repair-container",
                  "worker-release-builds", "worker-wasm-budget"}),
                (["workers/transcode/src/lib.rs"],
                 {"rust-transcode", "transcode-container", "worker-release-builds", "worker-wasm-budget"}),
                (["workers/youtube/src/lib.rs"], {"rust-test", "rust-wasm", "worker-wasm-budget"}),
                (["workers/transcode/Cargo.toml"],
                 {"cargo-deny", "rust-transcode", "transcode-container",
                  "worker-release-builds", "worker-wasm-budget"}),
                (["workers/mb/src/lib.rs"],
                 {"rust-mb", "rust-test", "mb-import", "mb-import-etl",
                  "worker-release-builds", "worker-wasm-budget"}),
                (["workers/observability/runtime.mjs"], {"tail-projection"}),
                (["containers/mb-import/etl.py"],
                 {"e2e-lint", "mb-import", "mb-import-etl", "rust-test", "rust-mb"}),
                (["containers/genre-extract/extract.py"], {"mb-import-etl"}),
                (["apps/web/tests/new.spec.ts"], WEB),
                (["apps/web/src/routes/(app)/[id]/+page.svelte"], WEB | {"e2e-lint"}),
                (["apps/web/package.json"], WEB | {"e2e-lint", "worker-release-builds"}),
                (["e2e/tests/staging.spec.ts"], {"e2e-lint"}),
                *[([path], WEB | {"e2e-lint"}) for path in
                  ("e2e/helpers/shared.ts", "e2e/package.json", "e2e/tsconfig.json",
                   "e2e/data/set/a.json", "e2e/one/item1.json", "e2e/helpers/journey.jsx")],
                (["workers/api/tests/fixtures/contract.json"],
                 WEB | {"api", "api-migrations", "e2e-lint", "rust-test", "rust-mb", "rust-ingest",
                        "worker-release-builds", "worker-wasm-budget"}),
                *[([path], SELECTABLE) for path in (
                    ".github/workflows/ci.yml", ".github/workflows/new.yml",
                    ".github/scripts/check_web_bundle_budget.py", ".github/CODEOWNERS",
                    "Cargo.lock", "apps/web/pnpm-lock.yaml", "workers/api/Cargo.lock",
                    "e2e/package-lock.json", "migrations/9999_synthetic.sql",
                    "migrations/manifest.toml", "new-root.toml", "crates/shared/src/lib.rs",
                    "ops/new.sh", "config/new.json", "docs/synthetic.json", "fixtures/synthetic.sql",
                    "new-area/code.ts", *input_docs,
                )],
            )
            for files, selected in cases:
                with self.subTest(files=files):
                    git("reset", "--hard", base)
                    for path in files:
                        write(path, "changed\n")
                    git("add", ".")
                    git("commit", "-qm", "Test path")
                    tested = git("rev-parse", "HEAD")
                    # Use the committed trees, including with a dirty checkout.
                    write("uncommitted")
                    complete, _, skip, mode = plan("pull_request", base, tested, root)
                    (root / "uncommitted").unlink()
                    self.assertEqual((complete, mode), (True, "pr"))
                    self.assertEqual(set(skip), SELECTABLE - selected)
                    for event in ("schedule", "push", "merge_group", "workflow_dispatch"):
                        self.assertEqual(plan(event, base, tested, root), (True, {"full"}, [], "full"))

            # Deleting a helper the web tree still imports must run the web suites.
            git("reset", "--hard", base)
            git("rm", "-q", "e2e/helpers/shared.ts")
            git("commit", "-qm", "Delete reached helper")
            skip = plan("pull_request", base, git("rev-parse", "HEAD"), root)[2]
            self.assertEqual(set(skip), SELECTABLE - WEB - {"e2e-lint"})
            git("reset", "--hard", base)
            (root / "docs").mkdir(exist_ok=True)
            git("mv", "workers/api/src/old.rs", "docs/moved.md")
            git("commit", "-qm", "Move source to docs")
            moved = git("rev-parse", "HEAD")
            complete, _, skip, _ = plan("pull_request", base, moved, root)
            self.assertTrue(complete)
            self.assertNotIn("api-migrations", skip)
            self.assertNotIn("rust-test", skip)
            self.assertEqual(plan("pull_request", "a" * 40, base, root),
                             (False, {"incomplete (full coverage required)"}, [], "pr"))
            # Drafts defer the suites; scheduled reuse requires a recent pass.
            self.assertEqual(plan("pull_request", base, moved, root, draft=True)[2:],
                             (sorted(SELECTABLE), "draft"))
            self.assertEqual(plan("schedule", base, moved, root, main_green=True)[2:],
                             (sorted(SELECTABLE - PR_ONLY_GATES), "redundant"))
            self.assertEqual(plan("push", base, moved, root, main_green=True)[2:], ([], "full"))
            write("docs/tool.md")
            git("add", "--chmod=+x", "docs/tool.md")
            git("commit", "-qm", "Add executable docs path")
            self.assertEqual(plan("pull_request", base, git("rev-parse", "HEAD"), root),
                             (True, {"full"}, [], "pr"))

    def test_job_selection_and_dependencies(self):
        jobs = split_jobs(WORKFLOW.read_text(encoding="utf-8"))
        gated = {job for job, source in jobs.items()
                 if "fromJSON(needs.ci-commits.outputs.skip" in source}
        self.assertEqual(gated, SELECTABLE)
        for job in gated:
            with self.subTest(job=job):
                self.assertIn(f"'{job}'", job_level_field(jobs[job], "if"))
                needs = set(re.findall(r"[\w-]+", job_level_field(jobs[job], "needs")))
                expected = {"ci-commits"}
                if job not in PR_ONLY_GATES:
                    expected |= {"public-text", "nzb-guard"} | NEEDS.get(job, set())
                self.assertEqual(needs, expected)
        # A heavy suite starts only after its fast gate passed: its `if` keeps the
        # implicit success() and never overrides it with a status function.
        self.assertEqual(set().union(*FAST_GATED.values()) & set(FAST_GATED), set())
        for gate, heavy in FAST_GATED.items():
            for job in heavy:
                with self.subTest(gate=gate, job=job):
                    self.assertIn(gate, NEEDS[job])
                    # Actions matches status functions case-insensitively, with spaces before "(".
                    self.assertNotRegex(job_level_field(jobs[job], "if"),
                                        r"(?i)\b(always|cancelled|failure|success)\s*\(")

    def test_cross_area_fixture_consumers(self):
        cases = {
            # The Stream Wasm transport fixture imports the Ingest test keys.
            "workers/ingest/tests/fixtures/staging_s3_credentials.cjs": "rust-wasm",
            # The Ingest acceptance test compiles the Stream identity vectors.
            "workers/stream/tests/support/segment_identity_vectors.rs": "rust-ingest",
            # The API Postgres retry suite runs an ignored Stream test to emit meter batches.
            "workers/stream/tests/play_route_acceptance.rs": "api-migrations",
            # The E2E offline contract tests read these files directly.
            "workers/stream/src/grant.rs": "e2e-lint",
            "workers/api/src/native_rest.rs": "e2e-lint",
            "workers/api/wrangler.toml.example": "e2e-lint",
            "workers/ingest/README.md": "e2e-lint",
            "workers/ingest/scripts/search_rate_limit_burst.sh": "e2e-lint",
            "containers/mb-import/Dockerfile": "e2e-lint",
            # E2E lint verifies the smoke route inventory and Playwright version.
            "apps/web/src/routes/login/+page.svelte": "e2e-lint",
            "apps/web/package.json": "e2e-lint",
        }
        for path, job in cases.items():
            with self.subTest(path=path):
                self.assertIn(job, consumers(path)[1])

    def test_web_jobs_name_only_web_inputs(self):
        # Every repository path a web job names must select those suites.
        jobs = split_jobs(WORKFLOW.read_text(encoding="utf-8"))
        tracked = subprocess.check_output(["git", "ls-files"], cwd=ROOT, text=True).split()
        paths = set(tracked) | {str(parent) + "/" for path in tracked for parent in Path(path).parents}
        named = set()
        for job in WEB:
            text = re.sub(r"(?m)^\s*#.*$", "", jobs[job])
            text = text.replace("$GITHUB_WORKSPACE/", "").replace("${{ github.workspace }}", ".")
            for token in re.findall(r"[\w.-]*(?:/[\w.-]+)+/?", text):
                for candidate in (os.path.normpath(token), os.path.normpath("apps/web/" + token)):
                    if candidate in paths or candidate + "/" in paths:
                        named.add(candidate)
        outside = {p for p in named if not (p + "/").startswith(("apps/web/", "fixtures/"))}
        self.assertTrue(outside)
        self.assertEqual({p for p in outside if not WEB <= consumers(p)[1]}, set())

    def test_aggregate_for_changed_areas_and_other_events(self):
        aggregate = split_jobs(WORKFLOW.read_text(encoding="utf-8"))["ci-ok"]
        script = run_block(split_steps(aggregate)[0])
        needs = re.findall(r"[\w-]+", job_level_field(aggregate, "needs"))

        def verdict(event, mode, results, draft="false", skip=sorted(SELECTABLE), number="", path=""):
            env = {"PATH": path + os.environ["PATH"], "CI_EVENT_NAME": event, "CI_MODE": mode,
                   "CI_PR_NUMBER": number, "GITHUB_REPOSITORY": "synthetic/repo",
                   "CI_PR_DRAFT": draft, "CI_SKIP": json.dumps(skip), "CI_COVERAGE_COMPLETE": "true",
                   "NEEDS_JSON": json.dumps({job: {"result": results.get(job, "success")} for job in needs})}
            return subprocess.run(["bash", "-euo", "pipefail", "-c", script], env=env,
                                  capture_output=True, text=True, timeout=10).returncode

        docs_only = dict.fromkeys(SELECTABLE, "skipped")
        self.assertEqual(verdict("pull_request", "pr", docs_only), 0)
        code_skips = sorted(SELECTABLE - WEB)
        web_only = dict.fromkeys(code_skips, "skipped")
        self.assertEqual(verdict("pull_request", "pr", web_only, skip=code_skips), 0)
        for job, result in (("web-checks", "skipped"), ("web-build", "failure"), ("api", "cancelled")):
            self.assertEqual(verdict("pull_request", "pr", {**web_only, job: result}, skip=code_skips), 1)
        for event in ("push", "merge_group", "workflow_dispatch"):
            self.assertEqual(verdict(event, "full", {"public-pr-security": "skipped"}, skip=[]), 0)
            self.assertEqual(verdict(event, "full", web_only, skip=code_skips), 1)
        redundant = sorted(SELECTABLE - PR_ONLY_GATES)
        scheduled = dict.fromkeys([*redundant, "public-pr-security"], "skipped")
        self.assertEqual(verdict("schedule", "redundant", scheduled, skip=redundant), 0)
        for job, result in (("nzb-guard", "failure"), ("api", "success"), ("release-checks", "skipped")):
            self.assertEqual(verdict("schedule", "redundant", {**scheduled, job: result}, skip=redundant), 1)
        self.assertEqual(verdict("push", "redundant", scheduled, skip=redundant), 1)
        self.assertEqual(verdict("pull_request", "draft", docs_only), 1)
        self.assertEqual(verdict("pull_request", "pr", {}, draft="true", skip=[]), 1)
        self.assertEqual(verdict("pull_request", "pr", {}, skip=[]), 0)
        self.assertEqual(verdict("pull_request", "pr", {"nzb-guard": "failure"}, skip=[]), 1)
        self.assertEqual(verdict("pull_request", "pr", {"public-text": "failure"}, skip=[]), 1)
        self.assertEqual(verdict("pull_request", "pr", {"ci-commits": "failure"}, skip=[]), 1)
        self.assertEqual(verdict("push", "full", {"billing-pool-fixture": "skipped"},
                                 skip=["billing-pool-fixture"]), 1)
        # Every PR run checks the live draft state and fails closed when unreadable.
        with tempfile.TemporaryDirectory() as directory:
            fake = Path(directory) / "gh"
            for answer, expected in (("echo false", 0), ("echo true", 1), ("exit 1", 1)):
                fake.write_text(f"#!/bin/bash\n{answer}\n")
                fake.chmod(0o755)
                self.assertEqual(verdict("pull_request", "pr", {}, skip=[], number="7",
                                         path=directory + ":"), expected, answer)

    def test_nightly_counts_only_recent_push_or_dispatch_passes(self):
        jobs = split_jobs(WORKFLOW.read_text(encoding="utf-8"))
        step = next(s for s in split_steps(jobs["ci-commits"]) if step_field(s, "id") == "nightly")
        self.assertEqual(step_field(step, "if"), "github.event_name == 'schedule'")
        script, sha = run_block(step), "a" * 40
        recent = subprocess.check_output(["date", "-u", "-d", "1 hour ago", "+%Y-%m-%dT%H:%M:%SZ"], text=True)
        run = {"head_sha": sha, "head_branch": "main", "conclusion": "success", "event": "push",
               "created_at": recent.strip()}
        with tempfile.TemporaryDirectory() as directory:
            fake = Path(directory) / "gh"
            for runs, expected in (
                ([run], "true"), ([{**run, "event": "workflow_dispatch"}], "true"),
                ([{**run, "event": "schedule"}], "false"), ([{**run, "head_sha": "b" * 40}], "false"),
                ([{**run, "created_at": "2000-01-01T00:00:00Z"}], "false"),
                ([{**run, "conclusion": "failure"}], "false"), (None, "false"),
            ):
                with self.subTest(runs=runs):
                    body = f"cat <<'EOF'\n{json.dumps({'workflow_runs': runs})}\nEOF" if runs else "exit 1"
                    fake.write_text(f"#!/bin/bash\n{body}\n")
                    fake.chmod(0o755)
                    output = Path(directory) / "out"
                    output.write_text("")
                    subprocess.run(["bash", "-c", script], check=True, capture_output=True, timeout=30, env={
                        "PATH": f"{directory}:{os.environ['PATH']}", "GITHUB_SHA": sha,
                        "GITHUB_REPOSITORY": "synthetic/repo", "GITHUB_OUTPUT": str(output)})
                    self.assertEqual(output.read_text(), f"main_green={expected}\n")


if __name__ == "__main__":
    unittest.main()
