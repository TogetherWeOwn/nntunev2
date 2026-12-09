#!/usr/bin/env python3
"""recording_display_title_load.py: the symbol-only rule and the alias choice.

Run from the repository root: python3 containers/mb-import/tests/test_recording_display_title_load.py
"""

import bz2
import io
import subprocess
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
LOADER = ROOT / "recording_display_title_load.py"

R_PRIMARY = "aaaaaaaa-0000-4000-8000-000000000002"  # sorts before R_LOWEST, ids run the other way
R_LOWEST = "bbbbbbbb-0000-4000-8000-000000000001"
R_ESCAPED = "cccccccc-0000-4000-8000-000000000004"
R_NO_ALIAS = "dddddddd-0000-4000-8000-000000000003"
R_HINT, R_ENDED = "ffffffff-0000-4000-8000-000000000008", "ffffffff-0000-4000-8000-000000000009"
R_DIGITS, R_LETTER, R_NULL = (f"eeeeeeee-0000-4000-8000-00000000000{n}" for n in (5, 6, 7))


def recording(id, gid, name):
    return "\t".join([str(id), gid, name, *["\\N"] * 6]) + "\n"


def alias(id, recording_id, name, primary, type="1", ended=False):
    fields = ["\\N"] * 16
    fields[0], fields[1], fields[2], fields[14] = str(id), str(recording_id), name, "t" if primary else "f"
    fields[6], fields[15] = type, "t" if ended else "f"
    return "\t".join(fields) + "\n"


DUMP = {
    "recording": (
        recording(1, R_LOWEST, "\U0001F534") + recording(2, R_PRIMARY, "???")
        + recording(3, R_NO_ALIAS, "…")
        + recording(4, R_ESCAPED, "\\xf0\\x9f\\x94\\xb4")  # the red circle, as COPY writes bytes
        + recording(5, R_DIGITS, "1999") + recording(6, R_LETTER, "Ω") + recording(7, R_NULL, "\\N")
        + recording(8, R_HINT, "♡") + recording(9, R_ENDED, "♢")),
    "recording_alias": (
        alias(20, 1, "★", True)  # symbol-only alias: never a candidate, even as primary
        + alias(22, 1, "Red Bar", False) + alias(21, 1, "Crimson", False)
        + alias(32, 2, "Second primary", True) + alias(30, 2, "Not primary", False)
        + alias(31, 2, "First primary", True)
        + alias(40, 3, "★", False)
        + alias(70, 8, "heart", False, type="2") + alias(71, 8, "Love", False)  # a search hint is not preferred
        + alias(72, 9, "Gone", True, ended=True)  # an ended alias is never a candidate
        + alias(50, 4, "Red\\tBar", False)
        + alias(60, 5, "Nope", True) + alias(61, 6, "Omega", True) + alias(62, 7, "Never", True)),
}
EXPECTED = (f"{R_PRIMARY}\tFirst primary\n{R_LOWEST}\tCrimson\n{R_ESCAPED}\tRed\\tBar\n"
            f"{R_HINT}\tLove\n")


def tar_bytes(members):
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w") as archive:
        for name, text in members.items():
            data = text.encode()
            info = tarfile.TarInfo(name)
            info.size = len(data)
            archive.addfile(info, io.BytesIO(data))
    return buffer.getvalue()


class SymbolOnlyTest(unittest.TestCase):
    def test_a_title_without_a_letter_or_number_is_symbol_only(self):
        sys.path.insert(0, str(ROOT))
        try:
            import recording_display_title_load as loader
        finally:
            sys.path.remove(str(ROOT))
        for title in ("\U0001F534", "???", "…", " ", "★★"):
            self.assertTrue(loader.is_symbol_only(title), title)
        for title in ("", "1999", "Ω", "Red Bar", "\U0001F534 2", "中"):
            self.assertFalse(loader.is_symbol_only(title), title)


class ExtractTest(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())

    def extract(self, dump):
        return subprocess.run(
            [sys.executable, "-I", str(LOADER), "extract", str(dump), str(self.tmp / "out.tsv"),
             "--scratch", str(self.tmp / "scratch")], capture_output=True, text=True)

    def test_streams_a_tar_that_lists_aliases_first(self):
        archive = self.tmp / "mbdump.tar.bz2"
        members = {f"mbdump/{name}": DUMP[name] for name in ("recording_alias", "recording")}
        archive.write_bytes(bz2.compress(tar_bytes(members)))
        result = self.extract(archive)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((self.tmp / "out.tsv").read_text(encoding="utf-8"), EXPECTED)

    def test_reads_an_extracted_directory(self):
        root = self.tmp / "dump"
        root.mkdir()
        for name, text in DUMP.items():
            (root / name).write_text(text, encoding="utf-8")
        result = self.extract(root)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((self.tmp / "out.tsv").read_text(encoding="utf-8"), EXPECTED)

    def test_a_dump_without_the_alias_table_fails(self):
        root = self.tmp / "dump"
        root.mkdir()
        (root / "recording").write_text(DUMP["recording"], encoding="utf-8")
        self.assertNotEqual(self.extract(root).returncode, 0)


if __name__ == "__main__":
    unittest.main()
