import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import textwrap
import unittest
from unittest import mock

from ci_coverage import BACKEND, CI_READERS, EARLY_START, FAST_GATED, NEEDS, SELECTABLE, WEB, WEB_SUPPORT, plan
from test_ci_pnpm_retry import job_level_field, split_jobs, split_steps, step_field

ROOT = Path(__file__).resolve().parents[2]
WORKFLOW = ROOT / ".github/workflows/ci.yml"


def run_block(step):
    """The literal `run: |` script of one step."""
    body = re.search(r"^(?:      - |        )run: \|\n((?:(?: {10}[^\n]*)?\n)*)", step + "\n", re.MULTILINE)
    return textwrap.dedent(body.group(1))


SYNTHETIC_CI = """name: ci
on: pull_request
jobs:
  ci-commits:
    runs-on: ubuntu-latest
  nzb-guard:
    runs-on: &runner ubuntu-latest
  web-build:
    runs-on: *runner
  web-e2e:
    needs: [ci-commits, nzb-guard, web-build]
  billing-pool-fixture:
    runs-on: ubuntu-latest
  static-checks:
    runs-on: *runner
  ci-ok:
    needs: [ci-commits, web-e2e]
"""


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
            write(".github/workflows/ci.yml", SYNTHETIC_CI)
            git("add", ".")
            git("commit", "-qm", "Base")
            base = git("rev-parse", "HEAD")
            ci = SYNTHETIC_CI.replace
            # Any ci.yml change also runs the suites whose tests read ci.yml.
            # The release-build legs also select the job that prepares their tools.
            READ = CI_READERS | NEEDS["worker-release-builds"]
            for files, includes, excludes, *change in (
                (["docs/safe.md", "LICENSE"], [], SELECTABLE),
                (["workers/stream/src/api_error.rs"], ["rust-wasm", "rust-test", "rust-mb"], WEB),
                (["workers/repair/src/runtime.rs"], ["rust-repair", "rust-ingest", "api-migrations"], WEB),
                (["workers/youtube/src/lib.rs"], ["worker-wasm-budget", "rust-wasm"], WEB),
                (["workers/api/src/api_error.rs", "workers/api/tests/cross_worker.rs"],
                 {"api", "api-migrations", "rust-test", "rust-wasm", "rust-mb", "rust-ingest",
                  "worker-release-builds", "worker-wasm-budget"},
                 WEB | {"billing-pool-fixture", "mb-import", "mb-import-etl",
                        "repair-container", "rust-repair", "transcode-container", "rust-transcode"}),
                (["apps/web/tests/new.spec.ts", "apps/web/src/routes/(app)/[id]/+page.svelte"], WEB, BACKEND),
                (["apps/web/package.json", "apps/web/pnpm-lock.yaml"], WEB | {"worker-release-builds", "worker-tools"},
                 (BACKEND - {"worker-release-builds", "worker-tools"}) | {"billing-pool-fixture"}),
                (["migrations/9999_synthetic.sql"], ["api-migrations", "mb-import", "worker-release-builds"], WEB),
                (["workers/ingest/src/new.rs", "apps/web/src/new.ts"],
                 ["api", "api-migrations", "rust-ingest", "rust-test", "rust-mb", "web-checks"], []),
                *[([path], BACKEND, WEB) for path in
                  (".github/workflows/new.yml", ".github/scripts/new.py", "Cargo.lock", "ops/new.sh",
                   "workers/api/Cargo.toml", "crates/shared/src/lib.rs", "config/new.json")],
                ([".github/scripts/check_web_bundle_budget.py"], WEB | BACKEND, {"billing-pool-fixture"}),
                (["e2e/tests/staging.spec.ts"], [], SELECTABLE),
                *[([path], WEB, BACKEND) for path in
                  ("e2e/helpers/shared.ts", "e2e/package.json", "e2e/tsconfig.json", "e2e/data/set/a.json",
                   "e2e/one/item1.json", "e2e/helpers/journey.jsx")],
                (["workers/api/tests/fixtures/contract.json"], WEB | BACKEND, {"billing-pool-fixture"}),
                # A selected heavy suite also selects its fast gate (FAST_GATED).
                ([".github/workflows/ci.yml"], {"web-e2e", "web-build", "web-checks"} | READ,
                 SELECTABLE - {"web-e2e", "web-build", "web-checks"} - READ,
                 ci("needs: [ci-commits, nzb-guard, web-build]", "needs: [web-build, ci-commits, nzb-guard]")),
                ([".github/workflows/ci.yml"], READ, SELECTABLE - READ,
                 ci("  static-checks:\n", "  static-checks:\n    if: true\n")),
                ([".github/workflows/ci.yml"], {"web-build"} | READ, SELECTABLE - {"web-build"} - READ,
                 ci("  web-build:\n    runs-on: *runner", "  web-build: # build\n    runs-on: *runner\n    timeout-minutes: 5")),
                ([".github/workflows/ci.yml"], {"billing-pool-fixture"} | READ,
                 SELECTABLE - {"billing-pool-fixture"} - READ,
                 ci("ubuntu-latest\n  static-checks:", "ubuntu-26.04\n  static-checks:")),
                *[([path], SELECTABLE, []) for path in
                  ("apps/web/pnpm-workspace.yaml", "docs/synthetic.json", "fixtures/synthetic.sql",
                   "docs/nested/pnpm-lock.yaml", "new-area/code.ts", ".github/scripts/ci_coverage.py",
                   *input_docs)],
                *[([".github/workflows/ci.yml"], SELECTABLE, [], change) for change in (
                    ci("on: pull_request", "on: [pull_request]"),
                    ci("  ci-ok:\n    needs: [ci-commits, web-e2e]", "  ci-ok:\n    needs: [web-e2e]"),
                    ci("    runs-on: &runner ubuntu-latest", "    runs-on: &runner ubuntu-24.04"),
                    ci("  static-checks:\n    runs-on: *runner", "  static-checks:\n    runs-on: &own x"),
                    ci("  static-checks:\n    runs-on: *runner", "  static-checks:\n    runs-on: *runner\n    env: {A: [&x 1]}"),
                    ci("  static-checks:\n    runs-on: *runner", "  static-checks:\n    runs-on: &-shared x"),
                )],
            ):
                with self.subTest(files=files, includes=includes):
                    git("reset", "--hard", base)
                    for path in files:
                        write(path, change[0] if change else "changed\n")
                    git("add", ".")
                    git("commit", "-qm", "Test path")
                    tested = git("rev-parse", "HEAD")
                    # Use the committed trees, including with a dirty checkout.
                    write("uncommitted")
                    complete, _, skip, mode = plan("pull_request", base, tested, root)
                    (root / "uncommitted").unlink()
                    self.assertEqual((complete, mode), (True, "pr"))
                    self.assertTrue(set(includes).isdisjoint(skip), skip)
                    self.assertTrue(set(excludes) <= set(skip), skip)
                    self.assertEqual(plan("schedule", base, tested, root), (True, {"full"}, [], "full"))

            # Deleting a helper the web tree still imports must run the web suites.
            git("reset", "--hard", base)
            git("rm", "-q", "e2e/helpers/shared.ts")
            git("commit", "-qm", "Delete reached helper")
            skip = plan("pull_request", base, git("rev-parse", "HEAD"), root)[2]
            self.assertTrue(WEB.isdisjoint(skip) and BACKEND <= set(skip), skip)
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
            # Drafts defer every suite; a nightly skips only after a recent pass.
            self.assertEqual(plan("pull_request", base, moved, root, draft=True)[2:],
                             (sorted(SELECTABLE), "draft"))
            self.assertEqual(plan("schedule", base, moved, root, main_green=True)[2:],
                             (sorted(SELECTABLE), "redundant"))
            self.assertEqual(plan("push", base, moved, root, main_green=True)[2:], ([], "full"))
            for workflow in ("name: ci\njobs:\n  bad\n", SYNTHETIC_CI + "defaults:\n  run:\n    shell: sh\n"):
                write(".github/workflows/ci.yml", workflow)
                git("commit", "-qam", "Unreadable or workflow-wide change")
                self.assertFalse(plan("pull_request", base, git("rev-parse", "HEAD"), root)[0])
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
                gates = {"ci-commits"} if job in EARLY_START else {"ci-commits", "public-text"}
                self.assertEqual(needs, gates | NEEDS.get(job, set()))
        # Early starters feed only jobs that still wait on public-text.
        for job in EARLY_START:
            for user in (j for j, n in NEEDS.items() if job in n):
                self.assertIn("public-text", re.findall(r"[\w-]+", job_level_field(jobs[user], "needs")))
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

    def test_ci_readers_cover_suites_that_read_ci_yml(self):
        jobs = split_jobs(WORKFLOW.read_text(encoding="utf-8"))
        tracked = subprocess.check_output(["git", "ls-files"], cwd=ROOT, text=True).split()
        reads = re.compile(r"workflows/ci\.yml|[\"']ci\.yml[\"']")
        readers = {path for path in tracked if path.endswith((".py", ".rs", ".mjs", ".cjs", ".ts"))
                   and reads.search((ROOT / path).read_text(encoding="utf-8", errors="replace"))}
        expected = {"rust-test"} if any(p.endswith(".rs") for p in readers) else set()
        for job in SELECTABLE:
            body = re.sub(r"(?m)^\s*#.*$", "", jobs[job])
            if any(Path(p).name in body for p in readers if not p.endswith(".rs")):
                expected.add(job)
        self.assertEqual(expected, CI_READERS)

    def test_web_jobs_name_only_web_inputs(self):
        # Every repository path a web job names is web input, a full-coverage
        # area, or listed in WEB_SUPPORT so changes to it select the web suites.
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
        self.assertEqual({p for p in outside if not (p + "/").startswith(WEB_SUPPORT)}, set())

    def test_aggregate_draft_and_redundant_nightly(self):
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

        skipped = {job: "skipped" for job in SELECTABLE | {"public-pr-security"}}
        self.assertEqual(verdict("schedule", "redundant", skipped), 0)
        self.assertEqual(verdict("schedule", "redundant", {**skipped, "public-text": "failure"}), 1)
        self.assertEqual(verdict("schedule", "redundant", {**skipped, "api": "success"}), 1)
        self.assertEqual(verdict("schedule", "redundant", {**skipped, "release-checks": "skipped"}), 1)
        self.assertEqual(verdict("push", "redundant", skipped), 1)
        self.assertEqual(verdict("pull_request", "draft", skipped), 1)
        self.assertEqual(verdict("pull_request", "pr", {}, draft="true", skip=[]), 1)
        self.assertEqual(verdict("pull_request", "pr", {}, skip=[]), 0)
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

    def test_nightly_counts_only_recent_initial_dispatch_passes(self):
        jobs = split_jobs(WORKFLOW.read_text(encoding="utf-8"))
        step = next(s for s in split_steps(jobs["ci-commits"]) if step_field(s, "id") == "nightly")
        self.assertEqual(step_field(step, "if"), "github.event_name == 'schedule'")
        script, sha = run_block(step), "a" * 40
        recent = subprocess.check_output(["date", "-u", "-d", "1 hour ago", "+%Y-%m-%dT%H:%M:%SZ"], text=True)
        run = {"head_sha": sha, "head_branch": "main", "conclusion": "success",
               "event": "workflow_dispatch", "run_attempt": 1,
               "created_at": recent.strip()}
        with tempfile.TemporaryDirectory() as directory:
            fake = Path(directory) / "gh"
            for runs, expected in (
                ([run], "true"), ([{**run, "event": "push"}], "false"),
                ([{**run, "run_attempt": 2}], "false"),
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
