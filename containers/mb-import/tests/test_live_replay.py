import hashlib
import json
import os
import sqlite3
import subprocess
import time
import sys
import tempfile
import unittest
from contextlib import closing
from datetime import timedelta
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import ANY, patch

TESTS = Path(__file__).resolve().parent
sys.path.insert(0, str(TESTS.parent))
import live_replay as replay
import staging_replay_deploy as deploy
from live_projection import title_rows
from live_source import BASELINE, TITLE_FORMAT, connect, fill_track_names
from recording_credit_load import load as load_credits
from recording_display_title_load import load as load_display_titles
from refresh import RefreshError, TABLES
from test_live_source import seed_fixture
from test_refresh import sql


TITLES = ("SELECT string_agg(concat_ws(':', medium_no, track_no, title), ',' "
          "ORDER BY release_mbid, medium_no, track_no) FROM mb_track")
GRANT = replay.grant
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
        # These tests cover publishing; test_titles_publish_only_under_a_matching_grant covers the grant.
        self.enterContext(patch.object(replay, "grant", return_value={"title_digest": ANY, "titles": ANY,
                                                                      "title_bytes": ANY}))
        self.packet = packet(BASELINE + 1, self.base[1] + timedelta(hours=1), "a" * 64, (
            change("medium", "u", {"id": "60", "release": "30"}, {"position": "3"}),
            change("track", "d", {"id": "73", "medium": "62", "recording": "50"}, {}),
        ))

    def untitled(self):
        with patch.object(replay, "psql", return_value="f") as probe:
            self.assertEqual(replay.backfill_titles(self.db, self.work), 0)
        return probe

    def test_gap_and_failed_change_leave_no_checkpoint_or_source_mutation(self):
        self.untitled()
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
        self.untitled()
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
        self.untitled()
        unused = packet(self.packet.sequence, self.packet.timestamp, self.packet.digest, (
            change("artist_type", "u", {"id": "1"}, {"description": "Unretained field"}),
        ))
        self.assertTrue(replay.stage_packet(self.db, unused, self.work))
        checkpoint, _, outbox = replay.local_state(self.db)
        self.assertEqual(checkpoint[0], unused.sequence)
        self.assertEqual(self.db.execute("SELECT kind, id FROM dirty").fetchall(), [])
        self.assertNotIn(b"LOCK TABLE", outbox)

    def test_track_names_come_only_from_a_dump_inside_the_unnamed_window(self):
        self.assertEqual(self.db.execute("PRAGMA user_version").fetchone()[0], TITLE_FORMAT)
        self.assertEqual(self.db.execute("SELECT since, state FROM track_title").fetchall(), [(BASELINE, "unchecked")])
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

    def test_unnamed_store_replays_only_after_finding_no_mirror_titles(self):
        with self.assertRaisesRegex(RefreshError, "track_titles_unchecked"):
            replay.stage_packet(self.db, self.packet, self.work)
        failed = RefreshError("mirror transaction or connection failed")
        for answers, reason in (([failed], "connection"), (["f", failed], "connection"),
                                (["t"], "replay_still_writing"), (["f", "t"], "track_titles_unnamed")):
            with patch.object(replay, "psql", side_effect=answers), self.assertRaisesRegex(RefreshError, reason):
                replay.backfill_titles(self.db, self.work)
            self.assertEqual(self.db.execute("SELECT state FROM track_title").fetchone(), ("unchecked",))
        self.assertEqual(replay.local_state(self.db), self.base)
        self.untitled()
        with patch.object(replay, "psql") as probe:
            self.assertEqual(replay.backfill_titles(self.db, self.work), 0)
        probe.assert_not_called()
        self.assertTrue(replay.stage_packet(self.db, self.packet, self.work))

    def test_titles_publish_only_under_a_matching_grant(self):
        self.untitled()
        fill_track_names(self.db, self.work / "dump")
        (sequence, digest), timestamp, _ = self.base
        lines = list(title_rows(self.db, timestamp))
        exact = {"title_digest": hashlib.sha256(f"{sequence}|31|{digest}".encode() + b"".join(lines)).hexdigest(),
                 "titles": len(lines), "title_bytes": sum(map(len, lines)), "target": ["mirror", "postgres"],
                 "expires": int(time.time()) + 60}
        grant = self.work / "title-release.json"
        scripts, checks = [], []
        def sent(script):
            scripts.append(script.read())
        def publish(content, psql=sent):
            if content is None:
                grant.unlink(missing_ok=True)
            else:
                grant.write_text(content)
            with patch.object(replay, "GRANT", grant), patch.object(replay, "grant", GRANT), \
                    patch.object(replay, "mirror_state", side_effect=lambda: checks.append(1) or self.base[0]), \
                    patch.object(replay, "psql", side_effect=psql), \
                    patch.dict(os.environ, {"PGHOST": "mirror", "PGDATABASE": "postgres"}):
                return replay.backfill_titles(self.db, self.work)
        for content in (None, "{", json.dumps({**exact, "expires": int(time.time()) - 1}),
                        json.dumps({**exact, "expires": str(exact["expires"])}),
                        json.dumps({**exact, "target": ["other", "postgres"]}), json.dumps({**exact, "checkpoint": "x"})):
            self.assertEqual(publish(content), 0, content)
        # Without a usable grant, a run does no title work at all.
        self.assertEqual(checks, [])
        for content in (json.dumps({**exact, "title_digest": "0" * 64}), json.dumps({**exact, "titles": 0}),
                        json.dumps({**exact, "title_bytes": 0})):
            self.assertEqual(publish(content), 0, content)
        self.assertEqual((scripts, self.db.execute("SELECT state FROM track_title").fetchone()), ([], ("untitled",)))
        self.assertEqual(publish(json.dumps(exact)), len(lines))
        self.assertEqual(len(scripts), 1)
        self.assertEqual(self.db.execute("SELECT state FROM track_title").fetchone(), ("published",))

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

    def postgres_mirror(self, legacy=False, titles="named", dbname=f"mb_live_fixture_{os.getpid()}"):
        admin = {"PATH": os.environ["PATH"], "PGHOST": "127.0.0.1", "PGHOSTADDR": "127.0.0.1",
                 "PGPORT": os.environ.get("PGPORT", "5432"), "PGUSER": "postgres", "PGDATABASE": "nntune_mb_import_ci",
                 "PGPASSWORD": "synthetic-fixture-only"}
        self.enterContext(patch.dict(os.environ, admin, clear=True))
        self.assertEqual(sql("SELECT current_database(), current_user, pg_is_in_recovery()"),
                         "nntune_mb_import_ci|postgres|f")
        sql(f"CREATE DATABASE {dbname}")
        self.addCleanup(sql, f"DROP DATABASE {dbname}", env=admin)
        os.environ["PGDATABASE"] = dbname
        for migration in ("0001_mb_mirror.sql", "0014_mb_import_resume_dlq.sql", "0016_mb_track.sql",
                          "0030_mb_mirror_w6b.sql", "0064_mb_cc0_refresh_state.sql",
                          "0065_mb_mirror_slim.sql", "0105_mb_track_title.sql"):
            sql((TESTS.parents[2] / "migrations" / migration).read_text())
        for migration in ("0086_mb_recording_credit.sql", "0088_mb_recording_display_title.sql"):
            # The grants copy those of a search view this fixture lacks.
            sql((TESTS.parents[2] / "migrations" / migration).read_text().partition("DO $$")[0])
        for table, (names, _, _) in TABLES.items():
            contents = (TESTS / "expected" / f"mbdump-{table}.tsv").read_text()
            if legacy:
                contents = "".join(line for line in contents.splitlines(keepends=True)
                                   if not any(new in line for new in LEGACY_ABSENT))
            sql(f"COPY mb_{table} ({names.replace(' ', ',')},updated_at) FROM STDIN;\n{contents}\\.\n")
        (sequence, digest), timestamp, _ = self.base
        sql(f"INSERT INTO {replay.STATE} VALUES (true,{sequence},31,'{timestamp.isoformat()}','{digest}')")
        if titles == "named":
            fill_track_names(self.db, self.work / "dump")
            self.assertEqual(replay.backfill_titles(self.db, self.work), 1)
        elif titles == "absent":
            sql("UPDATE mb_track SET title=NULL")

    @unittest.skipUnless(os.environ.get("MB_REFRESH_TEST_POSTGRES") == "disposable-ci", "disposable CI PostgreSQL")
    def test_postgres_compact_replay_shows_what_changed(self):
        self.postgres_mirror(titles="absent", dbname="nntune_mb_prune_rehearsal")
        self.assertEqual(replay.backfill_titles(self.db, self.work), 0)
        sql("CREATE EXTENSION roaringbitmap")
        steady, first, added = "88888888-8888-4888-8888-888888888888", "dddddddd-dddd-4ddd-8ddd-dddddddddddd", "abababab-abab-4bab-8bab-abababababab"
        sql(f"""INSERT INTO mb_recording_credit SELECT mbid, n, mbid, 'Old', '' FROM mb_recording, generate_series(0, 2, 2) n;
            INSERT INTO mb_recording_display_title SELECT mbid, 'Old' FROM mb_recording""")
        for script in ("prune-mirror.sql", "compact-delta.sql"):
            sql((TESTS.parent / script).read_text())
        self.db.execute("VACUUM INTO ?", (str(self.work / "rows.sqlite"),))
        rows_store = connect(self.work / "rows.sqlite")
        self.addCleanup(rows_store.close)
        renamed, video = "https://renamed.example/", {"link": "204", "attribute_type": "600"}
        steps = (
            (change("l_recording_url", "d", {"id": "310"}, {}), ""),  # Leaves the URL one audio-only link.
            (change("url", "u", {"id": "92"}, {"url": renamed}), ""),
            (change("link_attribute", "i", {}, video), renamed),
            (change("track", "u", {"id": "71"}, {"recording": "51"}), renamed),
            (change("link_attribute", "d", video, {}), ""),
        )
        packets = [packet(BASELINE + n, self.base[1] + timedelta(hours=n), f"{n}" * 64, (edit,))
                   for n, (edit, _) in enumerate(steps, 1)]
        for step, (_, shown) in zip(packets, steps):
            self.assertTrue(replay.stage_packet(self.db, step, self.work, True))
            self.assertEqual(replay.publish(self.db, self.work, True)[0], step.sequence)
            self.assertEqual(sql("SELECT mb_pruned.mb_url_lookup('cccccccc-cccc-4ccc-8ccc-cccccccccccc')"), shown)
        self.assertEqual(sql("SELECT medium_no, track_no FROM mb_pruned.mb_tracks_for_release("
                             "'55555555-5555-4555-8555-555555555555') "
                             "WHERE recording_mbid = 'dddddddd-dddd-4ddd-8ddd-dddddddddddd'"), "1|2")

        # Replay carries no credits or display titles. A load gives them to recordings only this layout holds.
        credits, titles = self.work / "credits.tsv", self.work / "titles.tsv"

        def load(titled, *names):
            credits.write_text("".join(f"{gid}\t{position}\t{first}\t{name}\t\n" for gid in (steady, added, first)
                                       for position, name in enumerate(names)))
            titles.write_text("".join(f"{gid}\t{names[0]}\n" for gid in titled))
            load_credits(credits, 1, 0)
            load_display_titles(titles, True, 1, 0)

        def shown(layout="mb_pruned"):
            return sql(f"""SELECT string_agg(left(recording_mbid::text, 2) || credited_name, ' ' ORDER BY recording_mbid, position)
                    FROM {layout}.mb_recording_credit;
                SELECT string_agg(left(recording_mbid::text, 2) || title, ' ' ORDER BY recording_mbid)
                FROM {layout}.mb_recording_display_title""")
        load((steady, first), "One", "Two")
        before_switch = "88One 88Two ddOne ddTwo\n88One ddOne"
        self.assertEqual((shown(), shown("public")), (before_switch, before_switch))
        sql("CREATE TABLE mb_pruned.mb_cutover_active ()")
        everything, without_added, without_first = ("88New abNew ddNew\nabNew ddNew", "88New ddNew\nddNew",
                                                    "88New abNew\nabNew")
        new = {"id": "59", "gid": added, "name": "\U0001f534", "length": None}
        for step, (edits, replayed, loaded) in enumerate((
            ((change("recording", "i", {}, new),), before_switch, everything),
            ((change("recording", "d", {"id": "59"}, {}),), without_added, without_added),
            ((change("recording", "i", {}, new),), without_added, everything),
            (tuple(change(table, "d", {"id": row}, {}) for table, row in (("track", "71"), ("isrc", "402"),
                                                                          ("recording", "51"))), without_first, without_first),
        ), 1):
            before = replay.local_state(self.db)
            packets.append(packet(before[0][0] + 1, before[1] + timedelta(hours=1), f"{step}" * 64, edits))
            replay.stage_packet(self.db, packets[-1], self.work, True)
            replay.publish(self.db, self.work, True)
            self.assertEqual(shown(), replayed)
            load((added, first), "New")
            self.assertEqual((shown(), shown("public")), (loaded, before_switch))

        # After an undo the rows replay the same packets, and end with what was loaded here meanwhile.
        sql("DROP TABLE mb_pruned.mb_cutover_active")
        for step in packets:
            self.assertNotEqual(shown("public"), without_first)
            replay.stage_packet(rows_store, step, self.work)
            replay.publish(rows_store, self.work)
        self.assertEqual(shown("public"), without_first)

        with self.db:
            self.db.execute("UPDATE track_title SET state='published'")
        before = replay.local_state(self.db)
        titled = packet(before[0][0] + 1, before[1] + timedelta(hours=1), "9" * 64, ())
        with self.assertRaisesRegex(RefreshError, "compact_track_titles_unsupported"):
            replay.stage_packet(self.db, titled, self.work, True)
        self.assertEqual(replay.local_state(self.db), before)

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
    def test_postgres_compact_rollback_retry_and_replay_noop(self):
        self.postgres_mirror(titles="absent", dbname="nntune_mb_prune_rehearsal")
        self.assertEqual(replay.backfill_titles(self.db, self.work), 0)
        sql((TESTS.parents[2] / "migrations/0070_mb_recording_credits.sql").read_text())
        admin = os.environ.copy()
        self.enterContext(patch.object(deploy, "DEPLOY", self.work))
        (self.work / deploy.ARMED).touch()
        roles = '"compact-reader", "api-login", compact_replay'
        sql('CREATE EXTENSION roaringbitmap; CREATE ROLE "compact-reader" LOGIN; CREATE ROLE "api-login" LOGIN;'
            'CREATE ROLE compact_replay LOGIN;')
        self.addCleanup(sql, f"DROP OWNED BY {roles}; DROP ROLE {roles};", env=admin)
        (sequence, digest), _, _ = self.base
        for name in deploy.COMPACT_SQL:
            deploy.compact_sql(admin, (TESTS.parent / name).read_bytes(), f"{sequence}|31|{digest}", "a" * 64)
        role_tables = ", ".join(f"public.mb_{name}" for name in TABLES)
        sql(f'GRANT SELECT ON {role_tables} TO "compact-reader", "api-login";'
            ' GRANT SELECT ON public.mb_recording_credit, public.mb_recording_display_title TO "api-login";')
        api = {**admin, "PGUSER": "api-login"}
        self.assertTrue(deploy.compact_artifact(admin, "a" * 64))
        deploy.activate_compact(admin, "compact_replay", "api-login")
        self.assertEqual(sql("""SELECT has_schema_privilege('compact-reader','mb_pruned','USAGE'),
            has_table_privilege('compact-reader','mb_pruned.mb_track_pages','SELECT'),
            has_table_privilege('compact-reader','mb_pruned.delta_track','INSERT'),
            has_table_privilege('compact-reader','mb_pruned.mb_cc0_refresh_state','SELECT')"""), "t|t|f|f")
        self.assertEqual(sql("SELECT name FROM mb_pruned.mb_artist_like('%irst Art%')", env=api), "First Artist")
        self.assertEqual(sql("SELECT * FROM mb_pruned.mb_release_like('%econd rel%')", env=api),
                         "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb")
        deploy.undo_compact(admin)
        self.assertEqual(sql("""SELECT to_regclass('mb_pruned.mb_cutover_active') IS NULL,
            has_schema_privilege('compact-reader','mb_pruned','USAGE'),
            has_schema_privilege('api-login','mb_pruned','USAGE')"""), "t|f|f")
        self.assertEqual(sql("SELECT name FROM mb_artist WHERE name ILIKE '%irst Art%'", env=api), "First Artist")
        deploy.activate_compact(admin, "compact_replay", "api-login")
        compact_state = replay.COMPACT_STATE
        sql(f"""CREATE FUNCTION refuse_checkpoint() RETURNS trigger LANGUAGE plpgsql
            AS $$ BEGIN RAISE EXCEPTION 'fixture rollback'; END $$;
            CREATE TRIGGER reject_refresh BEFORE UPDATE ON {compact_state}
                FOR EACH ROW EXECUTE FUNCTION refuse_checkpoint();""")
        release = "55555555-5555-4555-8555-555555555555"
        recording = "88888888-8888-4888-8888-888888888888"
        change_packet = packet(self.packet.sequence, self.packet.timestamp, self.packet.digest,
                               (*self.packet.changes,
                                change("recording", "u", {"id": "50"}, {"name": "New title"})))
        self.assertTrue(replay.stage_packet(self.db, change_packet, self.work, compact=True))
        with self.assertRaisesRegex(RefreshError, "outbox_mirror_layout_changed"):
            replay.publish(self.db, self.work)
        with patch.dict(os.environ, {"PGUSER": "compact_replay"}):
            with self.assertRaisesRegex(RefreshError, "mirror transaction or connection failed"):
                replay.publish(self.db, self.work, compact=True)
        self.assertEqual(replay.mirror_state(compact=True), self.base[0])
        self.assertEqual(sql("SELECT count(*) FROM mb_pruned.delta_recording"), "0")
        self.assertEqual(sql("SELECT count(*) FROM mb_pruned.delta_track"), "0")

        sql(f"DROP TRIGGER reject_refresh ON {compact_state}")
        with patch.dict(os.environ, {"PGUSER": "compact_replay"}):
            self.assertEqual(replay.publish(self.db, self.work, compact=True)[0], change_packet.sequence)
        self.assertEqual(sql(f"SELECT title FROM mb_pruned.mb_recording_lookup(ARRAY['{recording}'::uuid])"),
                         "New title")
        self.assertEqual(sql("SELECT count(*) FROM mb_pruned.mb_recording_search('A recording',25,0)"
                             f" WHERE mbid='{recording}'"), "0")
        self.assertEqual(sql("SELECT label FROM mb_pruned.mb_recording_search('New title',1,0)"), "New title")
        self.assertEqual(sql(f"SELECT string_agg(medium_no::text, ',' ORDER BY medium_no)"
                             f" FROM mb_pruned.mb_tracks_for_release('{release}')"), "3,3")
        witness = sql(f"SELECT xmin,sequence FROM {compact_state}")
        self.assertFalse(replay.stage_packet(self.db, change_packet, self.work, compact=True))
        self.assertEqual(replay.publish(self.db, self.work, compact=True)[0], change_packet.sequence)
        self.assertEqual(sql(f"SELECT xmin,sequence FROM {compact_state}"), witness)
        with self.assertRaisesRegex(deploy.Refused, "psql_failed"):
            deploy.retire_row_layout(admin)
        self.assertEqual(sql("SELECT count(*) FROM mb_track"), "4")
        sql("""ALTER TABLE public.mb_recording_credit DROP CONSTRAINT mb_recording_credit_recording_mbid_fkey;
            ALTER TABLE public.mb_recording_display_title
                DROP CONSTRAINT mb_recording_display_title_recording_mbid_fkey""")
        views = "mb_search_album mb_search_artist mb_search_track"
        sql((TESTS.parents[2] / "migrations/0077_mb_search_views.sql").read_text())
        self.assertEqual(deploy.row_views(admin), views)
        with self.assertRaisesRegex(deploy.Refused, "psql_failed"):
            deploy.retire_row_layout(admin)
        self.assertEqual(sql("SELECT count(*) FROM mb_track"), "4")
        sql(f"DROP MATERIALIZED VIEW {views.replace(' ', ', ')}")
        self.assertEqual(deploy.row_views(admin), "")
        deploy.retire_row_layout(admin)
        self.assertEqual(sql("SELECT to_regclass('public.mb_track') IS NULL"), "t")
        self.assertEqual(sql("SELECT label FROM mb_pruned.mb_recording_search('New title',1,0)",
                             env={**admin, "PGUSER": "compact-reader"}), "New title")

    @unittest.skipUnless(os.environ.get("MB_REFRESH_TEST_POSTGRES") == "disposable-ci", "disposable CI PostgreSQL")
    def test_postgres_titles_reach_a_store_seeded_without_names(self):
        self.postgres_mirror(titles="absent")
        track = {"id": "73", "recording": "50", "medium": "62", "position": "1"}
        renamed = packet(self.packet.sequence, self.packet.timestamp, self.packet.digest, (
            change("track", "u", {**track, "name": "A recording"}, {**track, "name": "Edition title"}),
        ))
        self.assertEqual(replay.backfill_titles(self.db, self.work), 0)
        self.assertTrue(replay.stage_packet(self.db, renamed, self.work))
        replay.publish(self.db, self.work)
        self.assertEqual(replay.backfill_titles(self.db, self.work), 0)
        self.assertEqual(sql(TITLES), "1:1,1:2,2:1,1:1")
        fill_track_names(self.db, self.work / "dump")
        self.assertEqual(replay.backfill_titles(self.db, self.work), 2)
        self.assertEqual(sql(TITLES), "1:1,1:2:A recording (live),2:1:Edition title,1:1")

        retitled = packet(renamed.sequence + 1, renamed.timestamp + timedelta(hours=1), "b" * 64, (
            change("recording", "u", {"id": "50", "name": "A recording"}, {"id": "50", "name": "A recording (live)"}),
        ))
        self.assertTrue(replay.stage_packet(self.db, retitled, self.work))
        replay.publish(self.db, self.work)
        self.assertEqual(sql(TITLES), "1:1:A recording,1:2,2:1:Edition title,1:1:A recording")

        witness = sql("SELECT string_agg(xmin::text, ',' ORDER BY release_mbid, medium_no, track_no) FROM mb_track")
        with self.db:
            self.db.execute("UPDATE track_title SET state='untitled'")
        self.assertEqual(replay.backfill_titles(self.db, self.work), 3)
        self.assertEqual(sql("SELECT string_agg(xmin::text, ',' ORDER BY release_mbid, medium_no, track_no) "
                             "FROM mb_track"), witness)
        with self.db:
            self.db.execute("UPDATE track_title SET state='untitled'")
        for stale, restore in (("title='Other' WHERE title='Edition title'", "title='Edition title' WHERE title='Other'"),
                               ("title='Stale' WHERE title IS NULL", "title=NULL WHERE title='Stale'")):
            sql(f"UPDATE mb_track SET {stale}")
            with self.assertRaisesRegex(RefreshError, "mirror transaction or connection failed"):
                replay.backfill_titles(self.db, self.work)
            self.assertEqual(self.db.execute("SELECT state FROM track_title").fetchone(), ("unchecked",))
            sql(f"UPDATE mb_track SET {restore}")

    @unittest.skipUnless(os.environ.get("MB_REFRESH_TEST_POSTGRES") == "disposable-ci", "disposable CI PostgreSQL")
    def test_postgres_replay_stops_only_while_the_mirror_may_hold_unconfirmed_titles(self):
        self.postgres_mirror(titles="absent")
        fill_track_names(self.db, self.work / "dump")
        renamed = {"id": "71", "recording": "50", "medium": "60", "position": "2"}
        later = [packet(self.packet.sequence + n, self.packet.timestamp + timedelta(hours=n), f"{n}" * 64, changes)
                 for n, changes in ((1, (change("track", "u", {**renamed, "name": "A recording (live)"},
                                                {**renamed, "name": "Corrected edition"}),)), (2, ()))]
        real = replay.psql
        writers = []

        def cut(send):
            # The job loses its connection while publishing; `send` decides what becomes of the script.
            def psql(*, script=None, **query):
                if script is None:
                    return real(**query)
                send(script)
                raise RefreshError("mirror transaction or connection failed")
            return patch.object(replay, "psql", psql)

        def late(script):
            # A publish the job gave up on keeps running and commits a second later.
            head, commit, tail = script.read().rpartition(b"COMMIT;")
            writer = subprocess.Popen(["psql", "-XAtq", "-v", "ON_ERROR_STOP=1"], stdin=subprocess.PIPE,
                                      stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            self.addCleanup(writer.wait)
            writer.stdin.write(head + b"SELECT pg_sleep(1);\n" + commit + tail)
            writer.stdin.close()
            writers.append(writer)

        def held(*, statement, **options):
            # Each check statement keeps its snapshot until no other session of this role is left on the mirror,
            # as a slow backend can while that publish commits and leaves.
            wait = """CREATE FUNCTION pg_temp.alone() RETURNS int LANGUAGE plpgsql AS $$ BEGIN
                FOR i IN 1..500 LOOP
                    EXIT WHEN NOT EXISTS (SELECT FROM pg_stat_activity WHERE usename = current_user
                        AND datname = current_database() AND pid <> pg_backend_pid());
                    PERFORM pg_sleep(0.02), pg_stat_clear_snapshot();
                END LOOP; RETURN 0; END $$;"""
            return real(statement=f"{wait} WITH pause AS MATERIALIZED (SELECT pg_temp.alone()) "
                        f"SELECT ({statement}) FROM pause", **options)

        def ordinary(step):
            # No grant, and a backfill over any cap: titles prepared early or a publish that never committed
            # must not hold the catalogue back.
            with patch.object(replay, "grant", return_value=None), patch.object(replay, "MAX_BACKFILL", 1):
                self.assertEqual(replay.backfill_titles(self.db, self.work), 0)
                self.assertTrue(replay.stage_packet(self.db, step, self.work))
                self.assertEqual(replay.publish(self.db, self.work)[0], step.sequence)

        ordinary(self.packet)
        with cut(lambda script: None), self.assertRaises(RefreshError):
            replay.backfill_titles(self.db, self.work)
        ordinary(later[0])
        self.assertEqual(sql("SELECT count(title) FROM mb_track"), "0")
        with cut(late), self.assertRaises(RefreshError):
            replay.backfill_titles(self.db, self.work)
        with patch.object(replay, "grant", return_value=None):
            with patch.object(replay, "psql", held):
                self.assertEqual(replay.backfill_titles(self.db, self.work), 0)
            self.assertEqual(writers[0].wait(), 0)
            with self.assertRaisesRegex(RefreshError, "track_titles_unchecked"):
                replay.stage_packet(self.db, later[1], self.work)
        titled = sql(TITLES)
        self.assertIn("Corrected edition", titled)
        witness = sql("SELECT string_agg(xmin::text, ',' ORDER BY release_mbid, medium_no, track_no) FROM mb_track")
        # A cut-short publish's session can still commit, so while one is open nothing is decided.
        sleeping = "FROM pg_stat_activity WHERE query = 'SELECT pg_sleep(60)'"
        session = subprocess.Popen(["psql", "-XAtq", "-c", "SELECT pg_sleep(60)"], stdout=subprocess.DEVNULL,
                                   stderr=subprocess.DEVNULL)
        self.addCleanup(session.wait)
        self.addCleanup(session.kill)
        for _ in range(200):
            if sql(f"SELECT count(*) {sleeping}") == "1":
                break
            time.sleep(0.05)
        with self.assertRaisesRegex(RefreshError, "replay_still_writing"):
            replay.backfill_titles(self.db, self.work)
        sql(f"SELECT pg_terminate_backend(pid, 5000) {sleeping}")
        session.wait()
        self.assertEqual((replay.local_state(self.db)[0], replay.mirror_state()), ((later[0].sequence, "1" * 64),) * 2)
        # The approved retry finds its rows in place and rewrites none.
        self.assertGreater(replay.backfill_titles(self.db, self.work), 0)
        self.assertEqual(sql("SELECT string_agg(xmin::text, ',' ORDER BY release_mbid, medium_no, track_no) "
                             "FROM mb_track"), witness)
        self.assertEqual(sql(TITLES), titled)
        self.assertTrue(replay.stage_packet(self.db, later[1], self.work))
        self.assertEqual(replay.publish(self.db, self.work)[0], later[1].sequence)

    @unittest.skipUnless(os.environ.get("MB_REFRESH_TEST_POSTGRES") == "disposable-ci", "disposable CI PostgreSQL")
    def test_postgres_imported_titles_wait_for_track_names(self):
        self.postgres_mirror(titles="imported")
        imported = sql(TITLES)
        self.assertEqual(imported, "1:1,1:2:A recording (live),2:1,1:1")
        renamed = {"id": "71", "recording": "50", "medium": "60", "position": "2"}
        moved = {"id": "73", "recording": "50", "medium": "62", "position": "1"}
        early = packet(self.packet.sequence, self.packet.timestamp, self.packet.digest, (
            change("track", "u", {**renamed, "name": "A recording (live)"}, {**renamed, "name": "Corrected edition"}),
            change("track", "u", {**moved, "name": "A recording"}, {**moved, "recording": "51", "name": "A recording"}),
        ))
        with self.assertRaisesRegex(RefreshError, "track_titles_unnamed"):
            replay.backfill_titles(self.db, self.work)
        with self.assertRaisesRegex(RefreshError, "track_titles_unchecked"):
            replay.stage_packet(self.db, early, self.work)
        self.assertEqual((replay.local_state(self.db)[0], replay.mirror_state()), (self.base[0], self.base[0]))
        self.assertEqual(sql(TITLES), imported)
        fill_track_names(self.db, self.work / "dump")
        self.assertEqual(replay.backfill_titles(self.db, self.work), 1)
        self.assertEqual(sql(TITLES), imported)
        self.assertTrue(replay.stage_packet(self.db, early, self.work))
        self.assertEqual(replay.publish(self.db, self.work)[0], early.sequence)
        self.assertEqual(sql(TITLES), "1:1,1:2:Corrected edition,2:1:A recording,1:1")


if __name__ == "__main__":
    unittest.main()
