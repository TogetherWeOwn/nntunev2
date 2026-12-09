#!/usr/bin/env python3
"""release_barcode_load.py extract: padding, free text, and the real barcodes of three releases.

Run from the repository root: python3 containers/mb-import/tests/test_release_barcode_load.py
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
LOADER = ROOT / "release_barcode_load.py"

ZAMA = "9d8af356-6948-48a7-bf49-5a20a3bc6afc"
ATAKE = "e8146c19-187a-476e-bf9f-f51b94c7395e"
NEXT = "aaaaaaaa-0000-4000-8000-000000000001"
NONE_, TEXT, SHORT = ("bbbbbbbb-0000-4000-8000-00000000000%d" % n for n in (1, 2, 3))


def row(gid, barcode):
    fields = ["1", gid, "Title", "2", "3", "1", "\\N", "120", "28", barcode, "\\N", "0", "-1", "\\N"]
    return "\t".join(fields) + "\n"


DUMP = {
    "release": (row(ZAMA, "193436474290") + row(ATAKE, "075679820310") + row(NEXT, "0602577497452")
                + row(NONE_, "\\N") + row(TEXT, "none 12") + row(SHORT, "123")),
}
# UPC-A and EAN-13 spellings of one product pad to the same 14 digits.
EXPECTED = (f"{ZAMA}\t00193436474290\n{ATAKE}\t00075679820310\n{NEXT}\t00602577497452\n")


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

    def extract(self, dump):
        return subprocess.run([sys.executable, "-I", str(LOADER), "extract", str(dump), str(self.tmp / "out.tsv")],
                              capture_output=True, text=True)

    def test_streams_a_bz2_tar_and_pads_barcodes(self):
        archive = self.tmp / "mbdump.tar.bz2"
        archive.write_bytes(bz2.compress(tar_bytes({"mbdump/artist": "x\n", "mbdump/release": DUMP["release"]})))
        result = self.extract(archive)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((self.tmp / "out.tsv").read_text(), EXPECTED)

    def test_reads_an_extracted_directory(self):
        root = self.tmp / "dump"
        root.mkdir()
        (root / "release.gz").write_bytes(gzip.compress(DUMP["release"].encode()))
        result = self.extract(root)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((self.tmp / "out.tsv").read_text(), EXPECTED)

    def test_a_dump_without_the_table_or_with_a_repeat_fails(self):
        archive = self.tmp / "partial.tar"
        archive.write_bytes(tar_bytes({"mbdump/artist": "x\n"}))
        self.assertNotEqual(self.extract(archive).returncode, 0)
        root = self.tmp / "dump"
        root.mkdir()
        (root / "release").write_text(row(ZAMA, "193436474290") * 2)
        result = self.extract(root)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("twice", result.stderr)

    def test_a_short_line_fails(self):
        root = self.tmp / "dump"
        root.mkdir()
        (root / "release").write_text("1\t" + ZAMA + "\n")
        self.assertNotEqual(self.extract(root).returncode, 0)


class ChunkTest(unittest.TestCase):
    def test_chunks_split_rows(self):
        path = Path(tempfile.mkdtemp()) / "in.tsv"
        path.write_text(EXPECTED)
        sys.path.insert(0, str(ROOT))
        try:
            import release_barcode_load as loader
        finally:
            sys.path.remove(str(ROOT))
        self.assertEqual([len(c) for c in loader.chunks(path, 2)], [2, 1])


if __name__ == "__main__":
    unittest.main()
