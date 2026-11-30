"""Offline checks for the refresh planner's COPY and identity semantics."""

import hashlib
import io
import os
import sys
import tempfile
import unittest
from datetime import datetime, timezone
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import refresh

STAMP = datetime(2026, 11, 28, tzinfo=timezone.utc)


class RefreshDeltaTest(unittest.TestCase):
    def test_copy_aliases_and_timestamps_do_not_rewrite_existing_rows(self):
        with tempfile.TemporaryDirectory() as directory:
            work = Path(directory)
            before, after = work / "old", work / "new"
            before.mkdir()
            after.mkdir()
            # The escaped position still resolves to the original track key.
            old = (b"AAAAAAAA-AAAA-4AAA-8AAA-AAAAAAAAAAAA\t"
                   b"BBBBBBBB-BBBB-4BBB-8BBB-BBBBBBBBBBBB\t1\t2\t2026-11-28T00:00:00Z\n")
            next_stamp = datetime(2026, 12, 1, tzinfo=timezone.utc)
            new = old.lower().replace(b"\t1\t2\t2026-11-28t00:00:00z", b"\t01\t\\062\t2026-12-01T00:00:00Z")
            sources = []
            for path, content, timestamp in ((before, old, STAMP), (after, new, next_stamp)):
                (path / "mbdump-track.tsv").write_bytes(content)
                snapshot = refresh.Snapshot(path, 1, 31, timestamp, {"track": hashlib.sha256(content).hexdigest()}, "")
                sources.append(refresh.sort_snapshot(snapshot, "track", work, path.name + ".sorted"))
            delta = io.BytesIO()
            refresh.write_delta("track", *sources, delta)
            self.assertEqual(delta.getvalue().count(b"FROM STDIN;\n\\.\n"), 2)
            self.assertNotIn(b"bbbbbbbb", delta.getvalue())

    def test_duplicate_canonical_keys_refuse_a_delta(self):
        rows = io.BytesIO(b"a\tb\t1\t2\na\tc\t1\t2\n")
        with self.assertRaisesRegex(refresh.RefreshError, "duplicate"):
            list(refresh.keyed_rows(rows, (0, 2, 3)))

    def test_transport_requires_explicit_database_and_verified_tls(self):
        config = {"PGHOST": "mirror.example.invalid", "PGDATABASE": "mirror", "PGSSLMODE": "verify-full"}
        with mock.patch.dict(os.environ, config, clear=True):
            refresh.require_verified_transport()
            for name, value in (("PGSSLMODE", "prefer"), ("PGSERVICE", "inherited"),
                                ("PGHOST", "/tmp/socket"), ("PGDATABASE", "sslmode=disable")):
                with self.subTest(parameter=name), mock.patch.dict(os.environ, {name: value}):
                    with self.assertRaisesRegex(refresh.RefreshError, "TLS verify-full"):
                        refresh.require_verified_transport()


if __name__ == "__main__":
    unittest.main()
