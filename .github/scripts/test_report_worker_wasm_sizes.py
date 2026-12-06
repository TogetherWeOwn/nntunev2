#!/usr/bin/env python3
"""Unit tests for report_worker_wasm_sizes.py. Run: python3 <this file>."""

from __future__ import annotations

import subprocess
import sys
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))

from report_worker_wasm_sizes import (
    BUILD_TIMEOUT_SECONDS,
    TARGET,
    WORKERS,
    build_worker,
    cargo_args,
    collect_rows,
    format_bytes,
    gzip_size,
    main,
    measure_worker,
    publish,
    render_table,
    summarize_failure,
    wasm_path,
)


class FormatBytesTests(unittest.TestCase):
    pass
class WorkerTableTests(unittest.TestCase):
    pass
class MeasureTests(unittest.TestCase):
    def _write_wasm(self, root: Path, spec: dict, data: bytes) -> Path:
        path = wasm_path(root, spec)
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
        return path

class SummarizeFailureTests(unittest.TestCase):
    pass
class RenderTests(unittest.TestCase):
    def test_pipe_status_does_not_split_cells(self):
        rows = [
            {"worker": "mb", "raw": None, "compressed": None,
             "status": "error: build failed (exit 101:    | expected due to this)"},
        ]
        table = render_table(rows)
        header = next(ln for ln in table.splitlines() if ln.startswith("| Worker"))
        worker_lines = [ln for ln in table.splitlines() if "`mb`" in ln]
        self.assertEqual(len(worker_lines), 1)
        self.assertIn("\\|", worker_lines[0])
        # Escaped pipes are not cell separators: the row must carry the
        # same number of real pipes as the header.
        self.assertEqual(
            worker_lines[0].replace("\\|", "").count("|"),
            header.count("|"),
        )

class CollectRowsFailureIsolationTests(unittest.TestCase):
    def _write_wasm(self, root: Path, spec: dict, data: bytes) -> Path:
        path = wasm_path(root, spec)
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
        return path

    def test_one_build_failure_isolated_remaining_measured(self):
        import tempfile

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for spec in WORKERS:
                self._write_wasm(root, spec, b"\x00asm" + b"q" * 2048)
            failing = "ingest"

            def fake_build(root_arg, spec):
                if spec["worker"] == failing:
                    return False, "exit 101: boom"
                return True, "ok"

            with patch(
                "report_worker_wasm_sizes.build_worker",
                side_effect=fake_build,
            ) as mock_build:
                rows = collect_rows(root, skip_build=False)
            self.assertEqual(len(rows), len(WORKERS))
            self.assertEqual(mock_build.call_count, len(WORKERS))
            by_worker = {row["worker"]: row for row in rows}
            self.assertTrue(
                by_worker[failing]["status"].startswith("error: build failed ("),
                by_worker[failing]["status"],
            )
            self.assertIn("exit 101: boom", by_worker[failing]["status"])
            self.assertIsNone(by_worker[failing]["raw"])
            self.assertIsNone(by_worker[failing]["compressed"])
            for spec in WORKERS:
                if spec["worker"] == failing:
                    continue
                self.assertEqual(
                    by_worker[spec["worker"]]["status"],
                    "ok",
                    by_worker[spec["worker"]],
                )
                self.assertIsNotNone(by_worker[spec["worker"]]["raw"])
                self.assertIsNotNone(by_worker[spec["worker"]]["compressed"])

class PublishSummaryTests(unittest.TestCase):
    pass
class MainWarningOnlyTests(unittest.TestCase):
    def _write_wasm(self, root: Path, spec: dict, data: bytes) -> Path:
        path = wasm_path(root, spec)
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
        return path

    def test_main_returns_zero_when_summary_append_fails(self):
        import io
        import os
        import tempfile
        from contextlib import redirect_stderr, redirect_stdout

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for spec in WORKERS:
                self._write_wasm(root, spec, b"\x00asm" + b"z" * 1024)
            with patch.dict(
                os.environ, {"GITHUB_STEP_SUMMARY": str(Path(tmp) / "s.md")}
            ):
                with patch(
                    "builtins.open", side_effect=OSError("boom")
                ):
                    out, err = io.StringIO(), io.StringIO()
                    with redirect_stdout(out), redirect_stderr(err):
                        rc = main(["--root", str(root), "--skip-build"])
            self.assertEqual(rc, 0)
            self.assertIn("Worker", out.getvalue())
            self.assertIn("warning: could not append job summary", err.getvalue())
            self.assertIn("boom", err.getvalue())


class BuildWorkerTimeoutTests(unittest.TestCase):
    def test_timeout_becomes_error_detail(self):
        api = next(s for s in WORKERS if s["worker"] == "api")
        with patch(
            "report_worker_wasm_sizes.subprocess.run",
            side_effect=subprocess.TimeoutExpired(cmd=["cargo"], timeout=1),
        ) as run:
            ok, detail = build_worker(Path("/repo"), api)
        self.assertFalse(ok)
        self.assertIn("timed out", detail)
        self.assertEqual(run.call_args.kwargs["timeout"], BUILD_TIMEOUT_SECONDS)


if __name__ == "__main__":
    unittest.main()
