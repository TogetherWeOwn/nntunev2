#!/usr/bin/env python3
import contextlib
import io
import os
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from check_traceability import TraceabilityError, check, main, parse_list_output

LIST_TWO_FILES = """\
Listing tests:
  [staging] › alpha.spec.ts:10:3 › group › first title
  [staging] › alpha.spec.ts:20:3 › group › second title
  [staging] › beta.spec.ts:5:3 › solo title
Total: 3 tests in 2 files
"""

MATRIX_COVERING_BOTH = """\
# Matrix

| step | spec |
|---|---|
| one | `e2e/tests/alpha.spec.ts:10` "first title" |
| two | `e2e/tests/beta.spec.ts:5` |

Other refs: `e2e/helpers/util.ts`, the `e2e/README.md` "Evidence" section.
"""

EMPTY_LIST = ""

GARBAGE_LIST = """\
nothing looking like a list here
just some log noise
"""


def write_tree(root, matrix, listed):
    root = Path(root)
    (root / "docs").mkdir(parents=True, exist_ok=True)
    (root / "e2e" / "helpers").mkdir(parents=True, exist_ok=True)
    (root / "e2e" / "helpers" / "util.ts").write_text("util\n", encoding="utf-8")
    matrix_path = root / "docs" / "matrix.md"
    matrix_path.write_text(matrix, encoding="utf-8")
    list_path = root / "list.txt"
    list_path.write_text(listed, encoding="utf-8")
    return matrix_path


class ListFormatGuardTest(unittest.TestCase):
    def test_total_tests_mismatch_raises_total_line_says(self):
        listed = LIST_TWO_FILES.replace("3 tests", "99 tests")
        with self.assertRaisesRegex(
            TraceabilityError, r"Total line says"
        ) as ctx:
            parse_list_output(listed)
        self.assertIn("--list format may have changed", str(ctx.exception))

    def test_main_zero_test_list_is_exit_2_not_zero(self):
        with tempfile.TemporaryDirectory() as tmp:
            matrix_path = write_tree(tmp, MATRIX_COVERING_BOTH, EMPTY_LIST)
            list_path = os.path.join(tmp, "list.txt")
            with contextlib.redirect_stdout(
                io.StringIO()
            ) as out, contextlib.redirect_stderr(io.StringIO()) as err:
                code = main(
                    [
                        "--root",
                        tmp,
                        "--matrix",
                        str(matrix_path),
                        "--list-output",
                        list_path,
                    ]
                )
            self.assertEqual(2, code)
            self.assertNotEqual(0, code)
            self.assertNotEqual(1, code)
            combined = out.getvalue() + err.getvalue()
            self.assertIn("::error::traceability:", combined)
            self.assertIn("parsed zero tests", combined)
            self.assertNotIn("Traceback", combined)


if __name__ == "__main__":
    unittest.main()
