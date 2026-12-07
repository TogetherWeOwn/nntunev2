#!/usr/bin/env python3
"""Unit tests for check_web_bundle_budget.py. Run: python3 <this file>."""

from __future__ import annotations

import contextlib
import io
import os
import re
import sys
import tempfile
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))

from check_web_bundle_budget import (
    BUDGET_CLIENT_JS_BYTES,
    TOP_FILES_ON_REPORT,
    BudgetError,
    BudgetExceeded,
    check,
    default_client_dir,
    measure,
)
from check_web_bundle_budget import (
    main as budget_main,
)


def main(args: list[str]) -> int:
    # Ordinary fixtures must not publish synthetic overages to the real job.
    with patch.dict(os.environ):
        os.environ.pop("GITHUB_ACTIONS", None)
        os.environ.pop("GITHUB_STEP_SUMMARY", None)
        return budget_main(args)


def _client_dir_with(sizes: dict[str, int]) -> Path:
    tmp = Path(tempfile.mkdtemp())
    for name, size in sizes.items():
        path = tmp / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(b"x" * size)
    return tmp


def test_under_budget_passes() -> None:
    client = _client_dir_with({"a.js": 100, "nested/b.js": 50})
    total, sized = check(client, 1_000)
    assert total == 150, total
    assert [size for _, size in sized] == [100, 50], sized
    assert main(["--client-dir", str(client), "--budget", "1000"]) == 0


def test_missing_dir_fails_closed() -> None:
    missing = Path(tempfile.mkdtemp()) / "no-such-client"
    try:
        check(missing, 1_000)
    except BudgetError as exc:
        assert "missing" in str(exc), exc
    else:
        raise AssertionError("missing client dir must raise BudgetError")
    assert main(["--client-dir", str(missing), "--budget", "1000"]) == 1


def test_empty_bundle_fails_closed() -> None:
    client = Path(tempfile.mkdtemp())
    (client / "style.css").write_text("body {}", encoding="utf-8")
    try:
        check(client, 1_000)
    except BudgetError as exc:
        assert "empty bundle" in str(exc), exc
    else:
        raise AssertionError("empty bundle must raise BudgetError")
    assert main(["--client-dir", str(client), "--budget", "1000"]) == 1


def test_symlinked_bundle_entries_fail_closed() -> None:
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        client = root / "client"
        client.mkdir()
        (client / "valid.js").write_bytes(b"ok")
        for link, target in (("missing.js", root / "missing"), ("assets", root)):
            path = client / link
            path.symlink_to(target)
            assert main(["--client-dir", str(client)]) == 1
            path.unlink()


def test_exact_budget_passes_and_one_byte_over_fails() -> None:
    client = _client_dir_with({"a.js": 600, "nested/b.js": 400})
    total, _ = check(client, 1_000)
    assert total == 1_000, total
    assert main(["--client-dir", str(client), "--budget", "1000"]) == 0
    # A one-byte increase must report an overage of exactly 1 B (advisory).
    (client / "a.js").write_bytes(b"x" * 601)
    try:
        check(client, 1_000)
    except BudgetExceeded as exc:
        assert "over by 1 B" in str(exc), exc
    else:
        raise AssertionError("budget + 1 byte must raise BudgetExceeded")
    assert main(["--client-dir", str(client), "--budget", "1000"]) == 0


def test_only_js_counts_toward_total() -> None:
    client = _client_dir_with(
        {
            "a.js": 100,
            "nested/deep/c.js": 50,
            "style.css": 10_000,
            "a.js.map": 10_000,
            "notes.txt": 10_000,
            "data.json": 10_000,
            "image.png": 10_000,
        }
    )
    total, sized = check(client, 1_000)
    assert total == 150, total
    assert sorted(path.name for path, _ in sized) == ["a.js", "c.js"], sized
    assert main(["--client-dir", str(client), "--budget", "1000"]) == 0


def test_cli_refuses_to_pass_an_empty_measurement() -> None:
    """No code path may print a PASS for 0 B or 0 files (the old false pass)."""
    import check_web_bundle_budget as mod

    orig_check = mod.check
    for result in ((0, []), (0, [(Path("a.js"), 0)]), (10, []), (5, [(Path("a.js"), 10)])):
        mod.check = lambda client_dir, budget, result=result: result  # type: ignore[assignment]
        buf = io.StringIO()
        try:
            with contextlib.redirect_stdout(buf):
                assert mod.main([]) == 1, result
        finally:
            mod.check = orig_check
        assert "PASS" not in buf.getvalue(), buf.getvalue()
        assert "bundle budget: FAIL:" in buf.getvalue(), buf.getvalue()


def test_zero_byte_bundle_fails_closed() -> None:
    client = _client_dir_with({"a.js": 0, "nested/b.js": 0})
    try:
        check(client, 1_000)
    except BudgetError as exc:
        assert "totals 0 B" in str(exc), exc
    else:
        raise AssertionError("a 0 B bundle must raise BudgetError")
    buf = io.StringIO()
    with contextlib.redirect_stdout(buf):
        assert main(["--client-dir", str(client), "--budget", "1000"]) == 1
    assert "PASS" not in buf.getvalue(), buf.getvalue()


def test_overage_with_unwritable_summary_remains_advisory() -> None:
    client = _client_dir_with({"a.js": 1_001})
    summary_dir = Path(tempfile.mkdtemp())
    for summary in (summary_dir, summary_dir / "missing" / "summary.md"):
        with patch.dict(
            os.environ, {"GITHUB_ACTIONS": "true", "GITHUB_STEP_SUMMARY": str(summary)}
        ):
            buf = io.StringIO()
            with contextlib.redirect_stdout(buf):
                assert (
                    budget_main(["--client-dir", str(client), "--budget", "1000"]) == 0
                )
        output = buf.getvalue()
        assert "bundle budget: WARNING" in output, output
        assert "::warning::" in output, output
        assert "over by 1 B" in output, output


def _repo_root() -> Path:
    return Path(__file__).resolve().parent.parent.parent


def _parse_byte_number(text: str) -> int:
    return int(text.replace(",", "").replace("_", "").strip())


def main_test() -> int:
    cases = (
        test_under_budget_passes,
        test_missing_dir_fails_closed,
        test_empty_bundle_fails_closed,
        test_symlinked_bundle_entries_fail_closed,
        test_exact_budget_passes_and_one_byte_over_fails,
        test_only_js_counts_toward_total,
        test_overage_with_unwritable_summary_remains_advisory,
        test_cli_refuses_to_pass_an_empty_measurement,
        test_zero_byte_bundle_fails_closed,
    )
    for case in cases:
        case()
        print(f"bundle-budget self-test: {case.__name__} ok")
    print(f"bundle-budget self-test: {len(cases)}/{len(cases)} passed")
    return 0


if __name__ == "__main__":
    sys.exit(main_test())
