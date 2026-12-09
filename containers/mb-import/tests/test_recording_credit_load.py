#!/usr/bin/env python3
"""recording_credit_load.py extract: credits, join phrases, keep-list and order.

Run from the repository root: python3 containers/mb-import/tests/test_recording_credit_load.py
"""

import bz2
import gzip
import io
import subprocess
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
LOADER = ROOT / "recording_credit_load.py"

A1, A2, A3 = ("11111111-0000-4000-8000-00000000000%d" % n for n in (1, 2, 3))
R_FEAT = "bbbbbbbb-0000-4000-8000-000000000001"  # sorts after R_AMP
R_AMP = "aaaaaaaa-0000-4000-8000-000000000002"
R_OTHER = "cccccccc-0000-4000-8000-000000000003"  # not in the keep-list


def row(*fields, width):
    return "\t".join([*map(str, fields), *["\\N"] * (width - len(fields))]) + "\n"


# Credit rows are deliberately out of position order.
DUMP = {
    "artist": "".join(row(i, g, n, n, width=19) for i, g, n in ((1, A1, "One"), (2, A2, "Two"), (3, A3, "Dr. Three"))),
    "artist_credit_name": (
        row(10, 1, 2, "Two", "", width=5) + row(10, 0, 1, "One", " feat. ", width=5)
        + row(11, 1, 3, "Dr. Three", "\\N", width=5) + row(11, 0, 1, "O\\tne\\\\", " & ", width=5)
        + row(12, 0, 1, "One", "", width=5)),
    "recording": (
        row(100, R_FEAT, "Song", 10, width=9) + row(101, R_AMP, "Duet", 11, width=9)
        + row(102, R_OTHER, "Dropped", 12, width=9)),
    "release": "ignored\n",
}
KEEP = f"{R_FEAT}\n{R_AMP.upper()}\n\n"
EXPECTED = (
    f"{R_AMP}\t0\t{A1}\tO\\tne\\\\\t & \n{R_AMP}\t1\t{A3}\tDr. Three\t\n"
    f"{R_FEAT}\t0\t{A1}\tOne\t feat. \n{R_FEAT}\t1\t{A2}\tTwo\t\n")


def tar_bytes(members):
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w") as archive:
        for name, text in members.items():
            data = text.encode()
            info = tarfile.TarInfo(name)
            info.size = len(data)
            archive.addfile(info, io.BytesIO(data))
    return buffer.getvalue()


class ExtractTest(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        (self.tmp / "keep.txt").write_text(KEEP)

    def extract(self, dump):
        return subprocess.run(
            [sys.executable, "-I", str(LOADER), "extract", str(dump), str(self.tmp / "keep.txt"),
             str(self.tmp / "out.tsv"), "--scratch", str(self.tmp / "scratch")],
            capture_output=True, text=True)

    def assert_credits(self, result):
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((self.tmp / "out.tsv").read_text(), EXPECTED)

    def test_streams_a_bz2_tar_with_exact_join_phrases(self):
        archive = self.tmp / "mbdump.tar.bz2"
        archive.write_bytes(bz2.compress(tar_bytes({f"mbdump/{n}": t for n, t in DUMP.items()})))
        self.assert_credits(self.extract(archive))

    def test_reads_an_extracted_directory(self):
        root = self.tmp / "dump"
        root.mkdir()
        for name, text in DUMP.items():
            (root / name).write_text(text)
        (root / "artist").unlink()
        (root / "artist.gz").write_bytes(gzip.compress(DUMP["artist"].encode()))
        self.assert_credits(self.extract(root))

    def test_a_dump_without_a_needed_table_fails(self):
        archive = self.tmp / "partial.tar"
        archive.write_bytes(tar_bytes({"mbdump/artist": DUMP["artist"]}))
        result = self.extract(archive)
        self.assertNotEqual(result.returncode, 0)

    def test_a_credit_of_an_unknown_artist_fails(self):
        root = self.tmp / "dump"
        root.mkdir()
        for name, text in DUMP.items():
            (root / name).write_text(text)
        (root / "artist").write_text(DUMP["artist"].splitlines(True)[0])
        result = self.extract(root)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("not in the dump", result.stderr)
        self.assertFalse((self.tmp / "out.tsv").exists())


class ChunkTest(unittest.TestCase):
    def test_chunks_hold_whole_recordings(self):
        path = Path(tempfile.mkdtemp()) / "in.tsv"
        path.write_text(EXPECTED)
        sys.path.insert(0, str(ROOT))
        try:
            import recording_credit_load as loader
        finally:
            sys.path.remove(str(ROOT))
        sizes = [len(chunk) for chunk in loader.chunks(path, 1)]
        self.assertEqual(sizes, [2, 2])


if __name__ == "__main__":
    unittest.main()
