import os
import sys
import tempfile
import unittest
from datetime import timedelta
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

TESTS = Path(__file__).resolve().parent
sys.path.insert(0, str(TESTS.parent))
import live_replay as replay
from live_source import BASELINE, connect
from refresh import RefreshError, TABLES
from test_live_source import seed_fixture
from test_refresh import sql


def packet(sequence, timestamp, digest, changes):
    return SimpleNamespace(sequence=sequence, timestamp=timestamp, digest=digest, changes=changes)


def change(table, operation, key, values):
    return SimpleNamespace(table=table, operation=operation, key=key, values=values)


class ReplayTest(unittest.TestCase):
    def setUp(self):
        self.work = Path(self.enterContext(tempfile.TemporaryDirectory()))
        seed_fixture(self.work)
        self.db = connect(self.work / "source.sqlite")
        self.addCleanup(self.db.close)
        self.base = replay.local_state(self.db)
        self.packet = packet(BASELINE + 1, self.base[1] + timedelta(hours=1), "a" * 64, (
            change("medium", "u", {"id": "60", "release": "30"}, {"position": "3"}),
            change("track", "d", {"id": "73", "medium": "62", "recording": "50"}, {}),
        ))

    def test_gap_and_failed_change_leave_no_checkpoint_or_source_mutation(self):
        gap = packet(self.packet.sequence + 1, self.packet.timestamp, self.packet.digest, ())
        with self.assertRaisesRegex(RefreshError, "sequence_gap"):
            replay.stage_packet(self.db, gap, self.work)
        failure = packet(self.packet.sequence, self.packet.timestamp, self.packet.digest, (
            self.packet.changes[0], change("track", "d", {"id": "999"}, {}),
        ))
        with self.assertRaisesRegex(RefreshError, "source_row_missing"):
            replay.stage_packet(self.db, failure, self.work)
        self.assertEqual(replay.local_state(self.db), self.base)
        self.assertEqual(self.db.execute("SELECT position FROM medium WHERE id=60").fetchone(), (1,))

    def test_medium_delete_and_move_replay_and_commit_ack_recovery(self):
        self.assertTrue(replay.stage_packet(self.db, self.packet, self.work))
        checkpoint, _, outbox = replay.local_state(self.db)
        self.assertIn(b"88888888-8888-4888-8888-888888888888\t3\t1\n", outbox)
        self.assertIn(b"88888888-8888-4888-8888-888888888888\t2\t1\n", outbox)
        self.assertFalse(replay.stage_packet(self.db, self.packet, self.work))
        self.assertEqual(replay.local_state(self.db)[0], checkpoint)
        with patch.object(replay, "mirror_state", return_value=self.base[0]), patch.object(
            replay, "psql", side_effect=RefreshError("mirror transaction or connection failed")
        ):
            with self.assertRaises(RefreshError):
                replay.publish(self.db, self.work)
        self.assertEqual(replay.local_state(self.db)[2], outbox)
        with patch.object(replay, "mirror_state", return_value=checkpoint), patch.object(replay, "psql") as sql:
            self.assertEqual(replay.publish(self.db, self.work)[0], self.packet.sequence)
            sql.assert_not_called()

    def test_unretained_lookup_update_advances_without_expanding_scope(self):
        unused = packet(self.packet.sequence, self.packet.timestamp, self.packet.digest, (
            change("artist_type", "u", {"id": "1"}, {"description": "Unretained field"}),
        ))
        self.assertTrue(replay.stage_packet(self.db, unused, self.work))
        checkpoint, _, outbox = replay.local_state(self.db)
        self.assertEqual(checkpoint[0], unused.sequence)
        self.assertEqual(self.db.execute("SELECT kind, id FROM dirty").fetchall(), [])
        self.assertNotIn(b"LOCK TABLE", outbox)

    @unittest.skipUnless(os.environ.get("MB_REFRESH_TEST_POSTGRES") == "disposable-ci", "disposable CI PostgreSQL")
    def test_postgres_rollback_retry_and_replay_noop(self):
        admin = {"PATH": os.environ["PATH"], "PGHOST": "127.0.0.1", "PGHOSTADDR": "127.0.0.1",
                 "PGPORT": "5432", "PGUSER": "postgres", "PGDATABASE": "nntune_mb_import_ci",
                 "PGPASSWORD": "synthetic-fixture-only"}
        self.enterContext(patch.dict(os.environ, admin, clear=True))
        self.assertEqual(sql("SELECT current_database(), current_user, pg_is_in_recovery()"),
                         "nntune_mb_import_ci|postgres|f")
        dbname = f"mb_live_fixture_{os.getpid()}"
        sql(f"CREATE DATABASE {dbname}")
        self.addCleanup(sql, f"DROP DATABASE {dbname}", env=admin)
        os.environ["PGDATABASE"] = dbname
        for migration in ("0001_mb_mirror.sql", "0014_mb_import_resume_dlq.sql", "0016_mb_track.sql",
                          "0030_mb_mirror_w6b.sql", "0064_mb_cc0_refresh_state.sql",
                          "0065_mb_mirror_slim.sql"):
            sql((TESTS.parents[2] / "migrations" / migration).read_text())
        for table, (names, _, _) in TABLES.items():
            contents = (TESTS / "expected" / f"mbdump-{table}.tsv").read_text()
            sql(f"COPY mb_{table} ({names.replace(' ', ',')},updated_at) FROM STDIN;\n{contents}\\.\n")
        (sequence, digest), timestamp, _ = self.base
        sql(f"INSERT INTO {replay.STATE} VALUES (true,{sequence},31,'{timestamp.isoformat()}','{digest}')")
        sql(f"""CREATE FUNCTION refuse_checkpoint() RETURNS trigger LANGUAGE plpgsql
            AS $$ BEGIN RAISE EXCEPTION 'fixture rollback'; END $$;
            CREATE TRIGGER reject_refresh BEFORE UPDATE ON {replay.STATE}
                FOR EACH ROW EXECUTE FUNCTION refuse_checkpoint();""")
        self.assertTrue(replay.stage_packet(self.db, self.packet, self.work))
        with self.assertRaisesRegex(RefreshError, "mirror transaction or connection failed"):
            replay.publish(self.db, self.work)
        self.assertEqual(replay.mirror_state(), self.base[0])
        self.assertEqual(sql("SELECT count(*) FROM mb_track"), "4")
        sql(f"DROP TRIGGER reject_refresh ON {replay.STATE}")
        self.assertEqual(replay.publish(self.db, self.work)[0], self.packet.sequence)
        self.assertEqual(sql("SELECT count(*) FROM mb_track"), "3")
        witness = sql(f"SELECT xmin,sequence FROM {replay.STATE}")
        self.assertFalse(replay.stage_packet(self.db, self.packet, self.work))
        self.assertEqual(replay.publish(self.db, self.work)[0], self.packet.sequence)
        self.assertEqual(sql(f"SELECT xmin,sequence FROM {replay.STATE}"), witness)


if __name__ == "__main__":
    unittest.main()
