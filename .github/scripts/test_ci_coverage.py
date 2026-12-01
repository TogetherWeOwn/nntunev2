import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import textwrap
import unittest
from unittest import mock

from ci_coverage import SELECTABLE, plan
from test_ci_pnpm_retry import job_level_field, split_jobs, split_steps, step_field

WORKFLOW = Path(__file__).resolve().parents[1] / "workflows/ci.yml"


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
            git("add", ".")
            git("commit", "-qm", "Base")
            base = git("rev-parse", "HEAD")
            for files, includes, excludes in (
                (["docs/safe.md", "LICENSE"], [], SELECTABLE),
                (["workers/stream/src/api_error.rs"], ["rust-wasm", "rust-test", "rust-mb"], ["web-checks"]),
                (["workers/repair/src/runtime.rs"], ["rust-repair", "rust-ingest"], ["web-checks"]),
                (["workers/youtube/src/lib.rs"], ["worker-wasm-budget", "rust-wasm"], ["web-checks"]),
                (["apps/web/tests/new.spec.ts"], ["web-checks", "web-build", "web-e2e"],
                 ["api-migrations", "worker-release-builds"]),
                (["migrations/9999_synthetic.sql"], ["api-migrations", "mb-import", "worker-release-builds"],
                 ["web-checks"]),
                (["workers/ingest/src/new.rs", "apps/web/src/new.ts"],
                 ["api", "api-migrations", "rust-ingest", "rust-test", "rust-mb", "web-checks"], []),
                *[([path], SELECTABLE, []) for path in
                  (".github/workflows/new.yml", "Cargo.lock", "apps/web/package.json",
                   "workers/api/Cargo.toml", "crates/shared/src/lib.rs", "docs/synthetic.json",
                   "fixtures/synthetic.sql",
                   "docs/nested/pnpm-lock.yaml", "new-area/code.ts", *input_docs)],
            ):
                with self.subTest(files=files):
                    git("reset", "--hard", base)
                    for path in files:
                        write(path)
                    git("add", ".")
                    git("commit", "-qm", "Test path")
                    tested = git("rev-parse", "HEAD")
                    # Use the committed trees, including with a dirty checkout.
                    write("uncommitted")
                    complete, _, skip, mode = plan("pull_request", base, tested, root)
                    self.assertEqual((complete, mode), (True, "pr"))
                    self.assertTrue(set(includes).isdisjoint(skip), skip)
                    self.assertTrue(set(excludes) <= set(skip), skip)
                    self.assertEqual(plan("schedule", base, tested, root), (True, {"full"}, [], "full"))
                    (root / "uncommitted").unlink()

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
            write("docs/tool.md")
            git("add", "--chmod=+x", "docs/tool.md")
            git("commit", "-qm", "Add executable docs path")
            self.assertEqual(plan("pull_request", base, git("rev-parse", "HEAD"), root),
                             (True, {"full"}, [], "pr"))

    def test_job_selection_and_dependencies(self):
        jobs = split_jobs(WORKFLOW.read_text(encoding="utf-8"))
        gated = {job for job, source in jobs.items()
                 if "fromJSON(needs.early.outputs.skip" in source}
        self.assertEqual(gated, SELECTABLE)
        for job in gated:
            with self.subTest(job=job):
                self.assertIn(f"'{job}'", job_level_field(jobs[job], "if"))
                self.assertIn("early", job_level_field(jobs[job], "needs"))
        self.assertIn("web-build", job_level_field(jobs["web-e2e"], "needs"))
        self.assertIn("worker-wasm-budget", job_level_field(jobs["worker-release-builds"], "needs"))

    def test_aggregate_draft_and_redundant_nightly(self):
        aggregate = split_jobs(WORKFLOW.read_text(encoding="utf-8"))["ci-ok"]
        script = run_block(split_steps(aggregate)[0])
        needs = re.findall(r"[\w-]+", job_level_field(aggregate, "needs"))

        def verdict(event, mode, results, draft="false", skip=sorted(SELECTABLE), attempt="1", path=""):
            env = {"PATH": path + os.environ["PATH"], "CI_EVENT_NAME": event, "CI_MODE": mode,
                   "CI_RUN_ATTEMPT": attempt, "CI_PR_NUMBER": "7", "GITHUB_REPOSITORY": "synthetic/repo",
                   "CI_PR_DRAFT": draft, "CI_SKIP": json.dumps(skip), "CI_COVERAGE_COMPLETE": "true",
                   "NEEDS_JSON": json.dumps({job: {"result": results.get(job, "success")} for job in needs})}
            return subprocess.run(["bash", "-euo", "pipefail", "-c", script], env=env,
                                  capture_output=True, text=True, timeout=10).returncode

        skipped = {job: "skipped" for job in [*SELECTABLE, "early", "billing-pool-fixture",
                                              "public-pr-security"]}
        self.assertEqual(verdict("schedule", "redundant", skipped), 0)
        self.assertEqual(verdict("schedule", "redundant", {**skipped, "nzb-guard": "failure"}), 1)
        self.assertEqual(verdict("schedule", "redundant", {**skipped, "api": "success"}), 1)
        self.assertEqual(verdict("schedule", "redundant", {**skipped, "release-checks": "skipped"}), 1)
        self.assertEqual(verdict("push", "redundant", skipped), 1)
        self.assertEqual(verdict("pull_request", "draft", skipped), 1)
        self.assertEqual(verdict("pull_request", "pr", {}, draft="true", skip=[]), 1)
        self.assertEqual(verdict("pull_request", "pr", {}, skip=[]), 0)
        # A re-run checks the live draft state and fails closed when unreadable.
        with tempfile.TemporaryDirectory() as directory:
            fake = Path(directory) / "gh"
            for answer, expected in (("echo false", 0), ("echo true", 1), ("exit 1", 1)):
                fake.write_text(f"#!/bin/bash\n{answer}\n")
                fake.chmod(0o755)
                self.assertEqual(verdict("pull_request", "pr", {}, skip=[], attempt="2",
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
