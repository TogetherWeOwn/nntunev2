import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import textwrap
import unittest

RUNNER = Path(__file__).with_name("run_postgres_tests.py")
CARGO = """#!/bin/sh
printf '%s\\n' "$*" >> "$CALLS"
case "$*" in *--list*) printf '%b' "$LISTED" ;; esac
"""
RUN = "python3 workers/api/tests/run_postgres_tests.py --crate ingest store::postgres_tests::"
CALL = "env -u DATABASE_URL bash workers/api/tests/prepare_migrated_stores.sh"
QUOTED = RUN.replace("workers/api/tests/run_postgres_tests.py", '"$root/workers/api/tests/run_postgres_tests.py"')


class RunPostgresTests(unittest.TestCase):
    def runner(self, *args, listed, path=RUNNER):
        with tempfile.TemporaryDirectory() as tmp:
            cargo, calls = Path(tmp, "cargo"), Path(tmp, "calls")
            cargo.write_text(CARGO, encoding="ascii")
            cargo.chmod(0o755)
            env = {"PATH": f"{tmp}:{os.environ['PATH']}", "GITHUB_ACTIONS": "true", "CALLS": str(calls),
                   "LISTED": "".join(f"{name}: test\\n" for name in listed)}
            done = subprocess.run([sys.executable, path, *args], env=env, text=True, capture_output=True)
            ran = [call for call in calls.read_text(encoding="utf-8").splitlines() if "--list" not in call]
        return done, ran

    def test_a_module_runs_whole_however_many_tests_it_has(self):
        done, ran = self.runner("plans::postgres_tests::", listed=["plans::postgres_tests::old", "plans::postgres_tests::new"])
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(len(ran), 1)
        self.assertRegex(ran[0], r"--lib plans::postgres_tests:: -- --include-ignored")

    def test_a_filter_that_matches_nothing_fails(self):
        done, ran = self.runner("renamed::postgres_tests::", listed=[])
        self.assertIn("matches 'renamed::postgres_tests::'", done.stderr)
        self.assertEqual((done.returncode, ran), (1, []))

    def test_check_names_the_test_no_step_runs_and_the_command_to_add(self):
        done, _ = self.runner("--check", "ingest", listed=["cleanup_dispatch::postgres::tests::covered", "new_store::postgres_tests::missed"])
        self.assertEqual(done.returncode, 1)
        self.assertIn("run_postgres_tests.py --crate ingest new_store::postgres_tests::`", done.stdout)
        self.assertNotIn("PostgreSQL test ingest lib cleanup_dispatch", done.stdout)

    def check(self, workflow_run, script="", job=""):
        """Run --check in a repository with one PostgreSQL test and these CI commands."""
        with tempfile.TemporaryDirectory() as root:
            runner = Path(root, "workers/api/tests/run_postgres_tests.py")
            workflow = Path(root, ".github/workflows/ci.yml")
            manifest = Path(root, "workers/ingest/Cargo.toml")
            for file in (runner, workflow, manifest):
                file.parent.mkdir(parents=True)
            shutil.copy(RUNNER, runner)
            workflow.write_text(f"jobs:\n  migrations:\n{job}    steps:\n      - name: Don't skip\n        run: {workflow_run}\n",
                                encoding="utf-8")
            manifest.touch()
            runner.with_name("prepare_migrated_stores.sh").write_text(script, encoding="utf-8")
            return self.runner("--check", "ingest", listed=["store::postgres_tests::reads"], path=runner)[0]

    def test_check_counts_only_the_commands_that_ci_runs(self):
        runs = {
            "plain": RUN,
            "after another command": f"set -e\n{RUN}",
            "quoted path after variables": f'PORT="$port" \\\nMARKER="$marker" \\\n  {QUOTED}',
            "below a comment and a heredoc": f"# don't stop\ncat <<'EOF'\nisn't code\nEOF\n{RUN}",
            "with a trailing comment": f"{RUN} # reads",
            "piped": f"{RUN} | tee log",
            "python option": RUN.replace("python3", "python3 -B"),
            "below a guard, a loop and a function": 'stop() {\n  exit 1\n}\n[ -n "$port" ] || exit 1\n'
                f"for try in 1 2; do\n  if true; then break; fi\ndone\n{RUN}",
        }
        prints = {
            "comment": f"# {RUN}",
            "comment after a command": f"true # {RUN}",
            "comment inside a continued command": f"PORT=1 \\\n#  {QUOTED}\ntrue",
            "echo": f"echo {RUN}",
            "quoted echo": f'echo "add; {RUN}"',
            "echo over several lines": f'echo "add:\n{RUN}\n"',
            "continued echo": f"echo \\\n  {RUN}",
            "heredoc": f"cat <<EOF\n{RUN}\nEOF",
            "in a branch": f"if false; then\n  {RUN}\nfi",
            "in a branch below nested ones": f"if true; then if true; then true; fi; fi\nif false; then\n  {RUN}\nfi",
            "in a loop": f"for name in $none; do\n  {RUN}\ndone",
            "in a function": f"unused() {{\n  {RUN}\n}}",
            "after exit": f"exit 0\n{RUN}",
            "after an early exit 0": f'if [ -z "$port" ]; then exit 0; fi\n{RUN}',
            "after or": f"true || {RUN}",
            "piped after or": f"true || echo | {RUN}",
            "after and": f"false &&\n  {RUN}",
        }
        for expected, shells in ((0, runs), (1, prints)):
            for name, shell in shells.items():
                block = "|\n" + textwrap.indent(shell, " " * 10)
                for source, args in (("ci.yml", (block,)), ("prepare_migrated_stores.sh", (CALL, shell + "\n"))):
                    with self.subTest(name, source=source):
                        done = self.check(*args)
                        self.assertEqual(done.returncode, expected, done.stdout + done.stderr)
                        self.assertEqual("PostgreSQL test ingest lib store::postgres_tests::reads" in done.stdout, bool(expected))
        with self.subTest("inline run"):
            self.assertEqual(self.check(RUN.removesuffix("::")).returncode, 0)

    def test_check_counts_the_script_only_when_the_workflow_calls_it(self):
        mount = '-v "$PWD/workers/api/tests/prepare_migrated_stores.sh:/input/script:ro"'
        workflows = {
            "called": (0, CALL),
            "called without env": (0, CALL.removeprefix("env -u DATABASE_URL ")),
            "called before a no-op step": (0, f"{CALL}\n      - run: true"),
            "removed": (1, "set -e"),
            "replaced by a no-op": (1, "true"),
            "commented": (1, f"|\n          # {CALL}"),
            "echoed": (1, f"echo {CALL}"),
            "mounted in a container": (1, f"docker run --rm {mount} --entrypoint bash postgres -c 'bash /input/script'"),
        }
        for name, (expected, workflow_run) in workflows.items():
            with self.subTest(name):
                done = self.check(workflow_run, RUN + "\n")
                self.assertEqual(done.returncode, expected, done.stdout + done.stderr)
                if expected:
                    self.assertIn("PostgreSQL test ingest lib store::postgres_tests::reads", done.stdout)
                    self.assertIn(f"add `{CALL}`", done.stdout)

    def test_check_counts_a_step_only_when_the_job_or_a_matrix_leg_runs_it(self):
        legs = "    strategy:\n      matrix:\n        leg: [schema, retry]\n"
        steps = {
            "leg": (0, "matrix.leg == 'retry'", legs),
            "unknown leg": (1, "matrix.leg == 'retired'", legs),
            "false": (1, "false", ""),
            "false expression": (1, "${{ false }}", ""),
            "event": (1, "github.event_name == 'schedule'", ""),
        }
        for source, command, script in (("ci.yml", RUN.removesuffix("::"), ""), ("script call", CALL, RUN + "\n")):
            for name, (expected, condition, job) in steps.items():
                with self.subTest(name, source=source):
                    done = self.check(f"{command}\n        if: {condition}", script, job)
                    self.assertEqual(done.returncode, expected, done.stdout + done.stderr)
            with self.subTest("job", source=source):
                self.assertEqual(self.check(command, script, "    if: false\n").returncode, 1)


if __name__ == "__main__":
    unittest.main()
