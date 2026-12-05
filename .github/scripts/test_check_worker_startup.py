"""Exercise the startup gate as invoked by the staging deploy steps."""

from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest


SCRIPT = Path(__file__).with_name("check_worker_startup.py")


def log_entry(message: str, level: str = "log") -> str:
    return f"\n--- 2026-12-04T15:00:00.000Z {level}\n{message}\n---\n"


class WorkerStartupTests(unittest.TestCase):
    def test_staging_workflows_enable_budget_enforcement(self):
        workflows = SCRIPT.parent.parent / "workflows"
        for name in ("deploy.yml", "private-staging-comparison.yml"):
            with self.subTest(workflow=name):
                workflow = (workflows / name).read_text(encoding="utf-8")
                commands = [line for line in workflow.splitlines() if SCRIPT.name in line]
                self.assertEqual(len(commands), 1)
                self.assertNotIn("--report-only", commands[0])
                if name == "deploy.yml":
                    step = workflow.split("      - &worker-startup\n", 1)[1]
                    step = step.split("\n      - ", 1)[0]
                    env, run = step.split("        run: |\n", 1)
                    self.assertIn(
                        "ALLOW_OMITTED_STARTUP: ${{ github.job == 'staging-web' "
                        "&& steps.deploy.outcome == 'success' }}",
                        env,
                    )
                    self.assertNotIn("${{", run)
                    self.assertIn(commands[0], run)
                    self.assertIn('if [ "$ALLOW_OMITTED_STARTUP" = true ]; then', run)
                    self.assertIn("set -- --allow-omitted", run)
                    self.assertTrue(commands[0].endswith(' "$@"'))
                else:
                    self.assertTrue(commands[0].lstrip().startswith("run:"))
                    self.assertNotIn("--allow-omitted", commands[0])

    def run_gate(
        self, log: str | None, *options: str
    ) -> tuple[subprocess.CompletedProcess[str], str]:
        with TemporaryDirectory() as directory:
            path = Path(directory) / "wrangler.log"
            summary = Path(directory) / "summary.md"
            summary.write_text("Existing summary\n", encoding="utf-8")
            if log is not None:
                path.write_text(log, encoding="utf-8")
            result = subprocess.run(
                [sys.executable, "-I", str(SCRIPT), *options, "staging-api", str(path)],
                capture_output=True, text=True, timeout=5,
                env={"GITHUB_STEP_SUMMARY": str(summary)},
            )
            return result, summary.read_text(encoding="utf-8")

    def test_records_time_and_uses_inclusive_budget(self):
        for ms, exit_code in [("4", 0), ("50", 0), ("50.01", 1), ("51", 1)]:
            with self.subTest(ms=ms):
                result, summary = self.run_gate(
                    log_entry("Synthetic diagnostic payload", "debug")
                    + log_entry(f"Worker Startup Time: {ms} ms")
                )
                self.assertEqual(result.returncode, exit_code, result.stderr)
                self.assertTrue(summary.startswith("Existing summary\n"))
                self.assertIn(f"{ms} ms (budget: 50 ms)", summary)
                self.assertIn(f"staging-api Worker startup: {ms} ms", result.stdout)
                self.assertNotIn("Synthetic diagnostic payload", summary + result.stdout + result.stderr)

    def test_report_only_records_timing_and_warns_without_failing(self):
        within_budget = log_entry("Worker Startup Time: 50 ms")
        missing = "Expected one Wrangler measurement in milliseconds"
        for log, report, annotation in (
            (within_budget, "50 ms (budget: 50 ms)", ""),
            (
                log_entry("Worker Startup Time: 50.01 ms"),
                "50.01 ms (budget: 50 ms) — over budget",
                "::warning::",
            ),
            (None, missing, "::warning::"),
            (within_budget + within_budget, missing, "::warning::"),
        ):
            with self.subTest(log=log):
                result, summary = self.run_gate(log, "--report-only")
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(
                    result.stdout.strip(), f"{annotation}staging-api Worker startup: {report}"
                )
                self.assertIn(report, summary)

    def test_fails_when_measurement_is_missing_malformed_or_ambiguous(self):
        timing = log_entry("Worker Startup Time: 4 ms")
        for log in (
            None,
            "",
            log_entry("Worker Startup Time: 4 ms", "debug"),
            log_entry("Worker Startup Time: 4 ms\nSynthetic diagnostic payload"),
            log_entry("Worker Startup Time: -1 ms"),
            log_entry("Worker Startup Time: 0.004 s"),
            timing + timing,
        ):
            with self.subTest(log=log):
                result, summary = self.run_gate(log)
                self.assertEqual(result.returncode, 1, result.stderr)
                self.assertIn("Expected one Wrangler measurement in milliseconds", summary)
                self.assertNotIn("Synthetic diagnostic payload", summary + result.stdout + result.stderr)

    def test_allows_only_an_omitted_timing_after_a_confirmed_upload(self):
        version_id = "01234567-89ab-cdef-0123-456789abcdef"
        receipt = log_entry(f"Current Version ID: {version_id}")
        diagnostic = log_entry("Synthetic diagnostic payload", "debug")
        valid = log_entry("Worker Startup Time: 50 ms")
        cases = (
            (diagnostic + receipt, 0, "::warning::", "Wrangler omitted the startup time for this upload"),
            (valid + receipt, 0, "", "50 ms (budget: 50 ms)"),
            (log_entry("Worker Startup Time: 51 ms") + receipt, 1, "::error::", "over budget"),
            (log_entry("Worker Startup Time: unknown") + receipt, 1, "::error::", "Expected one"),
            (valid + valid + receipt, 1, "::error::", "Expected one"),
            (receipt + receipt, 1, "::error::", "Expected one"),
            (diagnostic, 1, "::error::", "Expected one"),
            (None, 1, "::error::", "Expected one"),
        )
        for log, exit_code, annotation, report in cases:
            with self.subTest(log=log):
                result, summary = self.run_gate(log, "--allow-omitted")
                self.assertEqual(result.returncode, exit_code, result.stderr)
                self.assertTrue(result.stdout.startswith(f"{annotation}staging-api Worker startup:"))
                self.assertIn(report, summary)
                for private_input in (version_id, "Synthetic diagnostic payload"):
                    self.assertNotIn(private_input, summary + result.stdout + result.stderr)


if __name__ == "__main__":
    unittest.main()
