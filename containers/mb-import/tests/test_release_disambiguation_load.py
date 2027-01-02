#!/usr/bin/env python3

import bz2
import io
import os
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
LOADER = ROOT / "release_disambiguation_load.py"

CLEAN = "732e896d-d401-5d57-bdf4-ec8dc546dd84"
FIRST = "d8a2b2d3-2e25-54b1-98aa-6d2f9dfbf2ef"
DELUXE = "aaaaaaaa-0000-4000-8000-000000000001"
NONE_, EMPTY = ("bbbbbbbb-0000-4000-8000-00000000000%d" % n for n in (1, 2))


def row(gid, comment):
    fields = ["1", gid, "Small Hours", "2", "3", "1", "\\N", "120", "28", "\\N", comment, "0", "-1", "\\N"]
    return "\t".join(fields) + "\n"


RELEASE = (row(CLEAN, "clean") + row(FIRST, "\\N") + row(DELUXE, "deluxe \\\\ tab\\there")
           + row(NONE_, "\\N") + row(EMPTY, ""))
EXPECTED = f"{CLEAN}\tclean\n{DELUXE}\tdeluxe \\\\ tab\\there\n"


def tar_bytes(members):
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w") as archive:
        for name, text in members.items():
            data = text.encode()
            info = tarfile.TarInfo(name)
            info.size = len(data)
            archive.addfile(info, io.BytesIO(data))
    return buffer.getvalue()


def loader(*args, env=None):
    return subprocess.run([sys.executable, "-I", str(LOADER), *map(str, args)], capture_output=True, text=True,
                          env=env)


class ExtractTest(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)

    def test_keeps_only_releases_with_a_disambiguation_still_copy_escaped(self):
        archive = self.tmp / "mbdump.tar.bz2"
        archive.write_bytes(bz2.compress(tar_bytes({"mbdump/artist": "x\n", "mbdump/release": RELEASE})))
        result = loader("extract", archive, self.tmp / "out.tsv")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((self.tmp / "out.tsv").read_text(), EXPECTED)

    def test_a_repeat_or_a_short_line_fails(self):
        for text in (row(CLEAN, "clean") * 2, f"1\t{CLEAN}\n"):
            root = self.tmp / "dump"
            root.mkdir(exist_ok=True)
            (root / "release").write_text(text)
            self.assertNotEqual(loader("extract", root, self.tmp / "out.tsv").returncode, 0)


@unittest.skipUnless(os.environ.get("PGDATABASE"), "needs PG* settings for a scratch database")
class LoadTest(unittest.TestCase):
    """Run against a scratch database: the test creates and drops its own mb_release."""

    def sql(self, text):
        return subprocess.run(["psql", "-XqAt", "-v", "ON_ERROR_STOP=1"], input=text, text=True, check=True,
                              capture_output=True).stdout.strip()

    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)
        self.sql("CREATE TABLE public.mb_release (mbid uuid PRIMARY KEY, "
                 "title text NOT NULL, disambiguation text);"
                 f"INSERT INTO public.mb_release VALUES ('{CLEAN}', 'Small Hours', NULL), "
                 f"('{FIRST}', 'Small Hours', 'explicit'), ('{DELUXE}', 'Small Hours', 'old');")
        self.addCleanup(self.sql, "DROP TABLE public.mb_release")

    def shown(self):
        return self.sql("SELECT string_agg(mbid || '=' || coalesce(disambiguation, '-'), ' ' ORDER BY mbid) "
                        "FROM public.mb_release")

    def test_sets_updates_and_clears_to_match_the_dump_and_reruns_unchanged(self):
        tsv = self.tmp / "in.tsv"
        tsv.write_text(EXPECTED + "cccccccc-0000-4000-8000-000000000001\tnot in the mirror\n")
        for _ in range(2):
            result = loader("load", tsv)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(self.shown(), f"{CLEAN}=clean {DELUXE}=deluxe \\ tab\there {FIRST}=-")

    def test_an_empty_or_malformed_file_changes_nothing(self):
        before = self.shown()
        for text in ("", f"{CLEAN}\n", f"{CLEAN}\t\\N\n"):
            (self.tmp / "in.tsv").write_text(text)
            self.assertNotEqual(loader("load", self.tmp / "in.tsv").returncode, 0)
        self.assertEqual(self.shown(), before)


if __name__ == "__main__":
    unittest.main()
