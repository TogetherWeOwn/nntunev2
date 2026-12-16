import os
import sqlite3
import sys
import tempfile
import unittest
from contextlib import closing
from datetime import timedelta
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

TESTS = Path(__file__).resolve().parent
sys.path.insert(0, str(TESTS.parent))
import live_replay as replay
from live_source import BASELINE, LINK_FORMAT, TITLE_FORMAT, connect, fill_track_names
from refresh import RefreshError, TABLES
from test_live_source import seed_fixture
from test_refresh import sql


LEGACY_ABSENT = ("96969696-9696-4969-8969-969696969696", "97979797-9797-4979-8979-979797979797")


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
        self.assertIn(b"88888888-8888-4888-8888-888888888888\t3\t1\t\\N\n", outbox)
        self.assertIn(b"88888888-8888-4888-8888-888888888888\t2\t1\t\\N\n", outbox)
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

    def legacy_store(self):
        self.db.close()
        with closing(sqlite3.connect(self.work / "source.sqlite")) as old:
            old.executescript("ALTER TABLE track DROP COLUMN name; DROP TABLE track_title; "
                              f"PRAGMA user_version={LINK_FORMAT};")
        self.db = connect(self.work / "source.sqlite")
        self.addCleanup(self.db.close)

    def test_track_names_come_only_from_a_dump_inside_the_unnamed_window(self):
        self.legacy_store()
        self.assertEqual(self.db.execute("PRAGMA user_version").fetchone()[0], TITLE_FORMAT)
        self.assertEqual(self.db.execute("SELECT since, published FROM track_title").fetchall(), [(BASELINE, 0)])
        dump = self.work / "dump"
        meta = (dump / "dump-meta.json").read_text()
        (dump / "dump-meta.json").write_text(meta.replace(f'"{BASELINE}"', f'"{BASELINE - 1}"'))
        with self.assertRaisesRegex(RefreshError, "track_name_dump_out_of_range"):
            fill_track_names(self.db, dump)
        (dump / "dump-meta.json").write_text(meta)
        tracks = (dump / "track").read_text()
        (dump / "track").write_text(tracks.replace("\t62\t1\t1\t", "\t62\t2\t2\t"))
        with self.assertRaisesRegex(RefreshError, "track_names_incomplete"):
            fill_track_names(self.db, dump)
        self.assertEqual(self.db.execute("SELECT count(name) FROM track").fetchone(), (0,))
        (dump / "track").write_text(tracks)
        fill_track_names(self.db, dump)
        self.assertEqual(self.db.execute("SELECT count(name) FROM track").fetchone(), (4,))

    def backfill(self):
        scripts = []

        def psql(script):
            with closing(sqlite3.connect(self.work / "source.sqlite")) as other:
                self.assertEqual(other.execute("PRAGMA user_version").fetchone()[0], TITLE_FORMAT)
            scripts.append(script.read())

        with patch.object(replay, "mirror_state", return_value=self.base[0]), patch.object(replay, "psql", psql):
            return replay.backfill_links(self.db, self.work), scripts

    def test_link_backfill_publishes_new_link_types_once_at_the_checkpoint(self):
        rows, (script,) = self.backfill()
        self.assertEqual(rows, 4)
        self.assertTrue(script.startswith(b"BEGIN;\nSET LOCAL statement_timeout = '20min';\n"))
        (sequence, digest), _, _ = self.base
        self.assertIn(f"sequence={sequence} AND schema_sequence=31 AND snapshot_sha256='{digest}' FOR UPDATE".encode(),
                      script)
        self.assertIn(b"96969696-9696-4969-8969-969696969696\thttps://www.wikidata.org/wiki/Q42\n", script)
        self.assertIn(b"11111111-1111-4111-8111-111111111111\t97979797-9797-4979-8979-979797979797\timage\n", script)
        self.assertNotIn(b"youtube", script)
        self.assertEqual(replay.published_links(self.db), replay.LINKS)
        self.assertEqual(self.backfill(), (0, []))
        self.assertEqual(self.db.execute("PRAGMA user_version").fetchone()[0], TITLE_FORMAT)
        connect(self.work / "source.sqlite").close()

    def test_interrupted_link_marker_write_leaves_the_legacy_set(self):
        real = self.db

        class Interrupt:
            def __getattr__(self, name):
                return getattr(real, name)

            def __enter__(self):
                return real.__enter__()

            def __exit__(self, *exc):
                return real.__exit__(*exc)

            def executemany(self, *args):
                raise KeyboardInterrupt

        self.db = Interrupt()
        with self.assertRaises(KeyboardInterrupt):
            self.backfill()
        self.db = real
        self.assertEqual(replay.published_links(self.db), replay.LEGACY_LINKS)
        rows, (script,) = self.backfill()
        self.assertEqual(rows, 4)
        self.assertNotIn(b"youtube", script)

    def test_link_backfill_refuses_a_moved_checkpoint_or_narrowed_allowlist(self):
        with patch.object(replay, "mirror_state", return_value=(self.base[0][0] - 1, self.base[0][1])), \
                patch.object(replay, "psql") as sql, self.assertRaisesRegex(RefreshError, "checkpoint_diverged"):
            replay.backfill_links(self.db, self.work)
        sql.assert_not_called()
        self.assertEqual(replay.published_links(self.db), replay.LEGACY_LINKS)
        self.assertEqual(self.db.execute("PRAGMA user_version").fetchone()[0], TITLE_FORMAT)
        with patch.object(replay, "MAX_BACKFILL", 100), self.assertRaisesRegex(RefreshError, "link_backfill_too_large"):
            self.backfill()
        self.assertEqual(replay.published_links(self.db), replay.LEGACY_LINKS)
        with patch.object(replay, "mirror_state", return_value=self.base[0]), patch.object(
            replay, "psql", side_effect=RefreshError("mirror transaction or connection failed")
        ), self.assertRaises(RefreshError):
            replay.backfill_links(self.db, self.work)
        self.assertEqual(replay.published_links(self.db), replay.LEGACY_LINKS)
        self.assertEqual(self.db.execute("PRAGMA user_version").fetchone()[0], TITLE_FORMAT)
        self.db.execute("CREATE TABLE projection_link (gid TEXT PRIMARY KEY)")
        self.db.execute("INSERT INTO projection_link VALUES ('00000000-0000-4000-8000-000000000000')")
        with self.assertRaisesRegex(RefreshError, "link_allowlist_narrowed"):
            self.backfill()

    def postgres_mirror(self, legacy=False):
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
                          "0065_mb_mirror_slim.sql", "0105_mb_track_title.sql"):
            sql((TESTS.parents[2] / "migrations" / migration).read_text())
        for table, (names, _, _) in TABLES.items():
            contents = (TESTS / "expected" / f"mbdump-{table}.tsv").read_text()
            if legacy:
                contents = "".join(line for line in contents.splitlines(keepends=True)
                                   if not any(new in line for new in LEGACY_ABSENT))
            sql(f"COPY mb_{table} ({names.replace(' ', ',')},updated_at) FROM STDIN;\n{contents}\\.\n")
        (sequence, digest), timestamp, _ = self.base
        sql(f"INSERT INTO {replay.STATE} VALUES (true,{sequence},31,'{timestamp.isoformat()}','{digest}')")
        self.assertEqual(replay.backfill_titles(self.db, self.work), 1)

    @unittest.skipUnless(os.environ.get("MB_REFRESH_TEST_POSTGRES") == "disposable-ci", "disposable CI PostgreSQL")
    def test_postgres_link_backfill_lets_replay_remove_backfilled_links(self):
        self.postgres_mirror(legacy=True)
        self.assertEqual(sql("SELECT count(*) FROM mb_artist_url"), "2")
        sql("INSERT INTO mb_url (mbid,url,updated_at) VALUES "
            "('97979797-9797-4979-8979-979797979797','https://changed.example/',now())")
        with self.assertRaisesRegex(RefreshError, "mirror transaction or connection failed"):
            replay.backfill_links(self.db, self.work)
        self.assertEqual(replay.published_links(self.db), replay.LEGACY_LINKS)
        sql("DELETE FROM mb_url WHERE mbid='97979797-9797-4979-8979-979797979797'")
        self.assertEqual(replay.backfill_links(self.db, self.work), 4)
        self.assertEqual(sql("SELECT string_agg(link_name, ',' ORDER BY link_name) FROM mb_artist_url"),
                         "free streaming,image,wikidata,youtube")
        self.db.execute("DROP TABLE projection_link")
        self.assertEqual(replay.backfill_links(self.db, self.work), 4)
        self.assertEqual(sql("SELECT count(*) FROM mb_artist_url"), "4")
        removal = packet(self.packet.sequence, self.packet.timestamp, self.packet.digest, (
            change("l_artist_url", "d", {"id": "340"}, {}),
        ))
        self.assertTrue(replay.stage_packet(self.db, removal, self.work))
        self.assertEqual(replay.publish(self.db, self.work)[0], removal.sequence)
        self.assertEqual(sql("SELECT string_agg(link_name, ',' ORDER BY link_name) FROM mb_artist_url"),
                         "free streaming,image,youtube")
        self.assertEqual(sql("SELECT count(*) FROM mb_url WHERE mbid='96969696-9696-4969-8969-969696969696'"), "0")

    @unittest.skipUnless(os.environ.get("MB_REFRESH_TEST_POSTGRES") == "disposable-ci", "disposable CI PostgreSQL")
    def test_postgres_rollback_retry_and_replay_noop(self):
        self.postgres_mirror()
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


    @unittest.skipUnless(os.environ.get("MB_REFRESH_TEST_POSTGRES") == "disposable-ci", "disposable CI PostgreSQL")
    def test_postgres_titles_reach_a_store_seeded_without_names(self):
        self.postgres_mirror()
        sql("UPDATE mb_track SET title=NULL")
        self.legacy_store()
        titles = ("SELECT string_agg(concat_ws(':', medium_no, track_no, title), ',' "
                  "ORDER BY release_mbid, medium_no, track_no) FROM mb_track")
        track = {"id": "73", "recording": "50", "medium": "62", "position": "1"}
        renamed = packet(self.packet.sequence, self.packet.timestamp, self.packet.digest, (
            change("track", "u", {**track, "name": "A recording"}, {**track, "name": "Edition title"}),
        ))
        self.assertTrue(replay.stage_packet(self.db, renamed, self.work))
        replay.publish(self.db, self.work)
        self.assertEqual(replay.backfill_titles(self.db, self.work), 0)
        self.assertEqual(sql(titles), "1:1,1:2,2:1,1:1")
        fill_track_names(self.db, self.work / "dump")
        self.assertEqual(replay.backfill_titles(self.db, self.work), 2)
        self.assertEqual(sql(titles), "1:1,1:2:A recording (live),2:1:Edition title,1:1")

        retitled = packet(renamed.sequence + 1, renamed.timestamp + timedelta(hours=1), "b" * 64, (
            change("recording", "u", {"id": "50", "name": "A recording"}, {"id": "50", "name": "A recording (live)"}),
        ))
        self.assertTrue(replay.stage_packet(self.db, retitled, self.work))
        replay.publish(self.db, self.work)
        self.assertEqual(sql(titles), "1:1:A recording,1:2,2:1:Edition title,1:1:A recording")

        witness = sql("SELECT string_agg(xmin::text, ',' ORDER BY release_mbid, medium_no, track_no) FROM mb_track")
        with self.db:
            self.db.execute("UPDATE track_title SET published=0")
        self.assertEqual(replay.backfill_titles(self.db, self.work), 3)
        self.assertEqual(sql("SELECT string_agg(xmin::text, ',' ORDER BY release_mbid, medium_no, track_no) "
                             "FROM mb_track"), witness)
        with self.db:
            self.db.execute("UPDATE track_title SET published=0")
        sql("UPDATE mb_track SET title='Other' WHERE title='Edition title'")
        with self.assertRaisesRegex(RefreshError, "mirror transaction or connection failed"):
            replay.backfill_titles(self.db, self.work)
        self.assertEqual(self.db.execute("SELECT published FROM track_title").fetchone(), (0,))


if __name__ == "__main__":
    unittest.main()
