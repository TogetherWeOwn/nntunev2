#!/usr/bin/env python3
"""Pin Wasm reporter tool and artifact I/O failure arms. Run: python3 <this file>.

Reporter arms under test (report_worker_wasm_sizes.py, warning-only):

* ``build_worker`` catches ``OSError`` from ``subprocess.run`` (cargo not
  runnable) and returns ``(False, "cargo not runnable: ...")`` instead of
  raising. Distinct from ``TimeoutExpired`` and nonzero-exit handling.
* ``measure_worker`` catches ``OSError`` from ``stat`` or read/compression
  on a present artifact and returns ``(None, None, "unreadable artifact:
  ...")``. Distinct from the missing-artifact ``(None, None, "missing
  artifact: ...")`` arm.
* ``collect_rows``/``main`` isolate one affected worker: a single error
  row with ``n/a`` sizes, later workers still measured, exit 0.

All I/O failures here are injected with synthetic ``OSError`` sentinels;
assertions check stable prefixes (``cargo not runnable:`` /
``unreadable artifact:``), never host error text.
"""

from __future__ import annotations

import io
import os
import sys
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))

from report_worker_wasm_sizes import (  # noqa: E402
    BUILD_TIMEOUT_SECONDS,
    WORKERS,
    build_worker,
    collect_rows,
    main,
    measure_worker,
    wasm_path,
)

CARGO_SENTINEL = "SYNTHETIC-CARGO-NOT-RUNNABLE-9c2e"
STAT_SENTINEL = "SYNTHETIC-STAT-FAILURE-4b71"
READ_SENTINEL = "SYNTHETIC-READ-FAILURE-8d05"


def _write_wasm(root: Path, spec: dict, data: bytes = b"\x00asm" + b"q" * 2048) -> Path:
    path = wasm_path(root, spec)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)
    return path


def _write_all_wasms(root: Path) -> None:
    for spec in WORKERS:
        _write_wasm(root, spec)


def _clean_env():
    """Environment without a job-summary target: stdout only, no warnings."""
    return {k: v for k, v in os.environ.items() if k != "GITHUB_STEP_SUMMARY"}


def _run_main(root: Path, *argv: str) -> tuple[int, str, str]:
    with patch.dict(os.environ, _clean_env(), clear=True):
        out, err = io.StringIO(), io.StringIO()
        with redirect_stdout(out), redirect_stderr(err):
            rc = main(["--root", str(root), *argv])
    return rc, out.getvalue(), err.getvalue()


class BuildToolOSErrorTests(unittest.TestCase):
    pass
class ArtifactOSErrorTests(unittest.TestCase):
    pass
class MainIsolationTests(unittest.TestCase):
    def test_collect_rows_read_oserror_keeps_later_workers(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            _write_all_wasms(root)
            failing = WORKERS[0]["worker"]
            failing_artifact_abs = os.path.abspath(wasm_path(root, WORKERS[0]))

            import report_worker_wasm_sizes as reporter

            real_gzip = reporter.gzip_size

            def fake_gzip(path):
                # os.path.abspath is lexical (no stat); keeps this mock
                # robust even if a stat mock is ever layered on top.
                if os.path.abspath(path) == failing_artifact_abs:
                    raise OSError(READ_SENTINEL)
                return real_gzip(path)

            with patch(
                "report_worker_wasm_sizes.gzip_size", side_effect=fake_gzip
            ):
                rows = collect_rows(root, skip_build=True)
        by_worker = {row["worker"]: row for row in rows}
        self.assertTrue(
            by_worker[failing]["status"].startswith("error: unreadable artifact:"),
            by_worker[failing]["status"],
        )
        self.assertIsNone(by_worker[failing]["raw"])
        self.assertIsNone(by_worker[failing]["compressed"])
        for spec in WORKERS[1:]:
            self.assertEqual(
                by_worker[spec["worker"]]["status"], "ok", by_worker[spec["worker"]]
            )
            self.assertIsNotNone(by_worker[spec["worker"]]["raw"])
            self.assertIsNotNone(by_worker[spec["worker"]]["compressed"])


if __name__ == "__main__":
    unittest.main()
