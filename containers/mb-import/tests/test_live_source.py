import json
import shutil
import sys
import tempfile
import unittest
from datetime import datetime, timezone
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

TESTS = Path(__file__).resolve().parent
sys.path.insert(0, str(TESTS.parent))
import live_source
from live_projection import project, scopes
from refresh import RefreshError, TABLES, normalized_row


def seed_fixture(work):
    dump = shutil.copytree(TESTS / "fixtures" / "mbdump", work / "dump")
    (dump / "dump-meta.json").write_text(json.dumps({"meta": {
        "REPLICATION_SEQUENCE": "190836", "SCHEMA_SEQUENCE": "31",
        "TIMESTAMP": "2026-11-28 00:22:06.607977+00",
    }}))
    with patch.object(live_source.shutil, "disk_usage", return_value=SimpleNamespace(free=100_000_000_000)):
        live_source.seed(dump, work / "source.sqlite")


class SourceTest(unittest.TestCase):
    def setUp(self):
        work = Path(self.enterContext(tempfile.TemporaryDirectory()))
        seed_fixture(work)
        self.db = live_source.connect(work / "source.sqlite")
        self.addCleanup(self.db.close)

    def test_scoped_projection_matches_rank157_output(self):
        owners = {
            "artist": "artist", "release_group": "release_group", "release": "release",
            "recording": "recording", "track": "track", "video": "recording",
            "isrc": "recording", "url": "url",
        }
        scope = {(kind, ident) for kind, table in owners.items()
                 for ident, in self.db.execute(f"SELECT id FROM {table}")}
        timestamp = datetime(2025, 2, 3, 4, 5, 6, tzinfo=timezone.utc)
        for table, actual in project(self.db, scope, timestamp).items():
            columns, _, nullable = TABLES[table]
            with (TESTS / "expected" / f"mbdump-{table}.tsv").open("rb") as rows:
                expected = {b"\t".join(normalized_row(row, columns.split(), nullable, timestamp)) + b"\n"
                            for row in rows}
            with self.subTest(table=table):
                self.assertEqual(set(actual.values()), expected)

    def test_source_checks_old_foreign_key_and_marks_track_dependants(self):
        change = SimpleNamespace(table="medium", operation="u", key={"id": "60", "release": "31"},
                                 values={"position": "3"})
        with self.assertRaisesRegex(RefreshError, "source_row_missing"):
            live_source.mutate(self.db, change)
        change.key["release"] = "30"
        live_source.mutate(self.db, change)
        self.assertEqual(scopes(self.db), {("track", 70), ("track", 71), ("recording", 50)})

    def test_full_update_payload_marks_only_changed_projection_owners(self):
        for table in ("artist", "release_group", "release", "recording"):
            with self.subTest(table=table):
                ident, gid, name = self.db.execute(f"SELECT id,gid,name FROM {table} ORDER BY id LIMIT 1").fetchone()
                change = SimpleNamespace(table=table, operation="u", key={"id": str(ident)},
                                         values={"id": str(ident), "gid": gid, "name": name})
                self.db.execute("DELETE FROM dirty")
                live_source.mutate(self.db, change)
                self.assertEqual(scopes(self.db), set())
                change.values["name"] = "New name"
                live_source.mutate(self.db, change)
                self.assertEqual(scopes(self.db), {(table, ident)})

    def test_retained_identity_and_group_type_changes_mark_dependants(self):
        artist = SimpleNamespace(table="artist", operation="u", key={"id": "10"},
                                 values={"gid": "aaaaaaaa-2222-4222-8222-222222222222"})
        live_source.mutate(self.db, artist)
        self.assertIn(("release_group", 40), scopes(self.db))
        self.assertIn(("release", 30), scopes(self.db))

        self.db.execute("DELETE FROM dirty")
        group = SimpleNamespace(table="release_group", operation="u", key={"id": "40"}, values={"type": None})
        live_source.mutate(self.db, group)
        self.assertIn(("release", 30), scopes(self.db))


if __name__ == "__main__":
    unittest.main()
