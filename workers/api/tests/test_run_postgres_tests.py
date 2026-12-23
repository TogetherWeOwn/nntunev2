import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import textwrap
import unittest

RUNNER = Path(__file__).with_name("run_postgres_tests.py")
ROOT = RUNNER.parents[3]
CARGO = """#!/bin/sh
printf '%s\\n' "$*" >> "$CALLS"
case "$*" in
  *api/Cargo.toml\\ --lib\\ --\\ --list) printf '%b' "$PLAIN" ;;
  *--list*) printf '%b' "$LISTED" ;;
esac
"""
RUN = "python3 workers/api/tests/run_postgres_tests.py --crate ingest store::postgres_tests::"
CALL = "env -u DATABASE_URL bash workers/api/tests/prepare_migrated_stores.sh"
QUOTED = RUN.replace("workers/api/tests/run_postgres_tests.py", '"$root/workers/api/tests/run_postgres_tests.py"')


class RunPostgresTests(unittest.TestCase):
    def runner(self, *args, listed, plain=(), path=RUNNER):
        with tempfile.TemporaryDirectory() as tmp:
            cargo, calls = Path(tmp, "cargo"), Path(tmp, "calls")
            cargo.write_text(CARGO, encoding="ascii")
            cargo.chmod(0o755)
            env = {"PATH": f"{tmp}:{os.environ['PATH']}", "GITHUB_ACTIONS": "true", "CALLS": str(calls),
                   "LISTED": "".join(f"{name}: test\\n" for name in listed),
                   "PLAIN": "".join(f"{name}: test\\n" for name in plain)}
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

    def check(self, workflow_run, script="", job="", required=""):
        """Run --check in a repository with one PostgreSQL test and these CI commands."""
        workflow = f"jobs:\n  migrations:\n{job}    steps:\n      - name: Don't skip\n        run: {workflow_run}\n"
        return self.check_repository(workflow, script, required, ["store::postgres_tests::reads"])

    def check_repository(self, text, script, required, listed, crate="ingest", plain=()):
        with tempfile.TemporaryDirectory() as root:
            runner = Path(root, "workers/api/tests/run_postgres_tests.py")
            workflow = Path(root, ".github/workflows/ci.yml")
            manifest = Path(root, f"workers/{crate}/Cargo.toml")
            for file in (runner, workflow, manifest):
                file.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(RUNNER, runner)
            workflow.write_text(text, encoding="utf-8")
            manifest.touch()
            runner.with_name("prepare_migrated_stores.sh").write_text(script, encoding="utf-8")
            runner.with_name("required_postgres_tests.txt").write_text(required, encoding="utf-8")
            return self.runner("--check", crate, listed=listed, plain=plain, path=runner)[0]

    def test_check_counts_only_the_commands_that_ci_runs(self):
        runs = {
            "plain": RUN,
            "after another command": f"set -euo pipefail\n{RUN}",
            "quoted path after variables": f'NNTUNE_TEST_PORT="$port" \\\nmarker="$marker" \\\n  {QUOTED}',
            "below a comment and a heredoc": f"# don't stop\npsql <<'EOF'\nisn't code\nEOF\n{RUN}",
            "with a trailing comment": f"{RUN} # reads",
            "with its output in a file": f"{RUN} > log 2>&1",
            "python option": RUN.replace("python3", "python3 -B"),
            "below a chain and a subshell": f"true && (echo a && true)\n{RUN}",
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
            "after exec": f"exec true\n{RUN}",
            "after exec in a function": f"stop() {{\n  exec true\n}}\nstop\n{RUN}",
            "after a skipped exec": f"false && exec true\n{RUN}",
            "after set -n": f"set -n\n{RUN}",
            "after set +e": f"set +e\n{RUN}",
            "after an unknown command": f"kill $$\n{RUN}",
            "after a command in a variable": f"$stop\n{RUN}",
            "after eval": f"eval 'exit 0'\n{RUN}",
            "after a trap that hides a failure": f"trap 'exit 0' EXIT\n{RUN}",
            "after python3 is replaced": f"python3() {{ true; }}\n{RUN}",
            "after PATH is replaced": f"PATH=/tmp\n{RUN}",
            "with a pipe that hides a failure": f"{RUN} | tee log",
            "with a failure ignored": f"{RUN} || true",
            "in the background": f"{RUN} &\ntrue",
            "after an expression GitHub fills in": f"echo ${{{{ github.head_ref }}}}\n{RUN}",
            "after an early exit 0": f'if [ -z "$port" ]; then exit 0; fi\n{RUN}',
            "after an early exit": f'if [ -z "$port" ]; then exit; fi\n{RUN}',
            "after an early exit with a variable": f'if [ -z "$port" ]; then exit "$code"; fi\n{RUN}',
            "after or": f"true || {RUN}",
            "piped after or": f"true || echo | {RUN}",
            "fed by a pipe": f"echo | {RUN}",
            "after and": f"false &&\n  {RUN}",
            "in a subshell after and": f"false && (true; {RUN})",
            "in a subshell with a case after and": f"false && (case a in b) true ;; esac; {RUN})",
            "after a subshell and and": f"(false) && {RUN}",
            "piped after and and a group": f"false && {{ true; true; }} | {RUN}",
            "python version": RUN.replace("python3", "python3 -V"),
            "python help": RUN.replace("python3", "python3 -h"),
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

    def test_check_never_passes_on_a_runner_command_that_only_prints_help(self):
        for flag in ("-h", "--help"):
            with self.subTest(flag):
                self.assertNotEqual(self.check(f"python3 workers/api/tests/run_postgres_tests.py {flag}").returncode, 0)

    def test_check_fails_when_a_required_test_is_gone(self):
        required = "# comment\napi lib another::crate\ningest lib store::postgres_tests::reads\n"
        self.assertEqual(self.check(RUN.removesuffix("::"), required=required).returncode, 0)
        done = self.check(RUN.removesuffix("::"), required=required + "ingest lib store::postgres_tests::revokes\n")
        self.assertEqual(done.returncode, 1)
        self.assertIn("::error::ingest lib store::postgres_tests::revokes is gone", done.stdout)
        self.assertEqual(done.stdout.count("::error::"), 1)

    def test_check_reads_the_real_workflow_and_fails_when_a_test_in_it_is_skipped(self):
        ci = (ROOT / ".github/workflows/ci.yml").read_text(encoding="utf-8")
        names = [line.split()[2] for line in RUNNER.with_name("required_postgres_tests.txt").read_text(encoding="utf-8").splitlines()
                 if line.startswith("ingest lib ")]
        cleanup = "          python3 workers/api/tests/run_postgres_tests.py --crate ingest cleanup_dispatch::postgres::tests::\n"
        gate = "\njobs:\n  gate:\n    if: false\n    runs-on: ubuntu-latest\n    steps: []\n"
        needs = ci.replace("\njobs:\n", gate).replace("\n  api-migrations:\n", "\n  api-migrations:\n    needs: gate\n")
        self.assertEqual(ci.count(cleanup), 1)
        edits = {
            "unchanged": (0, ci),
            "exec": (1, ci.replace(cleanup, "          exec true\n" + cleanup)),
            "set -n": (1, ci.replace(cleanup, "          set -n\n" + cleanup)),
            "skipped prerequisite": (len(names), needs),
        }
        for name, (missed, text) in edits.items():
            with self.subTest(name):
                done = self.check_repository(text, "", "", names)
                self.assertEqual((done.returncode, done.stdout.count("::error::")), (bool(missed), missed), done.stdout + done.stderr)

    def test_check_counts_the_plain_cargo_step_only_when_it_runs(self):
        ci = (ROOT / ".github/workflows/ci.yml").read_text(encoding="utf-8")
        step, = re.findall(r"      - run: cargo test .* workers/api/Cargo\.toml --all-targets .*\n", ci)
        plain = "magic_redemption::postgres_tests::fixture_connection_rejects_unsafe_config"
        off = "        if: false\n"
        prefix, inside = (re.sub("--skip '[^']+'", f"--skip '{skip}'", step)
                          for skip in ("magic_redemption::", "postgres_tests::"))
        edits = {
            "unchanged": (0, ci),
            "disabled": (1, ci.replace(step, step + off)),
            "echoed": (1, ci.replace(step, step.replace("cargo", "echo cargo", 1))),
            "removed": (1, ci.replace(step, "")),
            "skipped by a prefix": (1, ci.replace(step, prefix)),
            "skipped by text inside its name": (1, ci.replace(step, inside)),
            "skipped by one of two steps": (0, ci.replace(step, inside + step)),
            "skipped by both steps": (1, ci.replace(step, inside + prefix)),
            "kept only by a disabled step": (1, ci.replace(step, inside + step + off)),
        }
        for name, (expected, text) in edits.items():
            with self.subTest(name):
                done = self.check_repository(text, "", "", ["listen_history::postgres_tests::reads", plain],
                                             "api", [plain])
                self.assertEqual(done.returncode, expected, done.stdout + done.stderr)
                self.assertEqual(f"PostgreSQL test api lib {plain};" in done.stdout, bool(expected), done.stderr)

    def test_check_reads_the_real_script_and_fails_when_it_stops_early(self):
        script = RUNNER.with_name("prepare_migrated_stores.sh").read_text(encoding="utf-8")
        for expected, text in ((0, script + RUN + "\n"), (1, script + "exec true\n" + RUN + "\n"),
                               (1, script.replace("trap cleanup EXIT\n", "trap cleanup EXIT\nset -n\n") + RUN + "\n")):
            done = self.check(CALL, text)
            self.assertEqual(done.returncode, expected, done.stdout + done.stderr)

    def test_check_counts_the_script_only_when_the_workflow_calls_it(self):
        mount = '-v "$PWD/workers/api/tests/prepare_migrated_stores.sh:/input/script:ro"'
        workflows = {
            "called": (0, CALL),
            "called without env": (0, CALL.removeprefix("env -u DATABASE_URL ")),
            "called before a no-op step": (0, f"{CALL}\n      - run: true"),
            "removed": (1, "set -euo pipefail"),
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
            "excluded leg": (1, "matrix.leg == 'retry'", legs + "        exclude:\n          - leg: retry\n"),
            "false": (1, "false", ""),
            "false expression": (1, "${{ false }}", ""),
            "event": (1, "github.event_name == 'schedule'", ""),
            "prerequisite": (1, "matrix.leg == 'retry'", legs + "    needs: gate\n"),
            "job with ignored failures": (1, "matrix.leg == 'retry'", legs + "    continue-on-error: true\n"),
            "job with its own shell": (1, "matrix.leg == 'retry'", legs + "    defaults: {run: {shell: 'bash -n {0}'}}\n"),
            "step with its own shell": (1, "matrix.leg == 'retry'\n        shell: bash -n {0}", legs),
            "step with a startup file": (1, "matrix.leg == 'retry'\n        env: {BASH_ENV: stop.sh}", legs),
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
