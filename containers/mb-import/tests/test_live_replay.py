import hashlib
import json
import os
import select
import sqlite3
import subprocess
import time
import sys
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from datetime import timedelta
from pathlib import Path
from unittest.mock import ANY, Mock, patch

TESTS = Path(__file__).resolve().parent
sys.path.insert(0, str(TESTS.parent))
import live_replay as replay
import staging_replay_deploy as deploy
from live_feed import Packet as packet, Change as change
from live_projection import title_rows
from live_source import BASELINE, TITLE_FORMAT, connect, fill_track_names
from recording_credit_load import load as load_credits
from recording_display_title_load import load as load_display_titles
from refresh import MirrorSqlError, RefreshError, TABLES, psql
from test_live_source import seed_fixture
from test_refresh import install_gate, sql


TITLES = ("SELECT string_agg(concat_ws(':', medium_no, track_no, title), ',' "
          "ORDER BY release_mbid, medium_no, track_no) FROM mb_track")
GRANT = replay.grant
LEGACY_ABSENT = ("96969696-9696-4969-8969-969696969696", "97979797-9797-4979-8979-979797979797")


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
            sql.assert_called_once_with(statement=replay.placement.recover("packet", *checkpoint))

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
        self.assertEqual(self.db.execute("SELECT state FROM track_title").fetchone(), ("published",))
        self.assertEqual(publish(json.dumps({**exact, "title_digest": "0" * 64})), 0)
        self.assertEqual(len(scripts), 1)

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

        with patch.object(self, "db", Interrupt()), self.assertRaises(KeyboardInterrupt):
            self.backfill()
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

    def postgres_mirror(self, legacy=False, titles="named", gate=True, dbname=f"mb_live_fixture_{os.getpid()}"):
        admin = {"PATH": os.environ["PATH"], "PGHOST": "127.0.0.1", "PGHOSTADDR": "127.0.0.1",
                 "PGPORT": os.environ.get("PGPORT", "5432"), "PGUSER": "postgres", "PGDATABASE": "nntune_mb_import_ci",
                 "PGPASSWORD": "synthetic-fixture-only"}
        self.enterContext(patch.dict(os.environ, admin, clear=True))
        self.assertEqual(sql("SELECT current_database(), current_user, pg_is_in_recovery()"),
                         "nntune_mb_import_ci|postgres|f")
        sql(f"CREATE DATABASE {dbname}")
        self.addCleanup(sql, f"DROP DATABASE {dbname}", env=admin)
        os.environ["PGDATABASE"] = dbname
        for migration in deploy.MIRROR_SCHEMA:
            sql((TESTS.parents[2] / "migrations" / migration).read_text())
        for table, (names, _, _) in TABLES.items():
            contents = (TESTS / "expected" / f"mbdump-{table}.tsv").read_text()
            if legacy:
                contents = "".join(line for line in contents.splitlines(keepends=True)
                                   if not any(new in line for new in LEGACY_ABSENT))
            sql(f"COPY mb_{table} ({names.replace(' ', ',')},updated_at) FROM STDIN;\n{contents}\\.\n")
        (sequence, digest), timestamp, _ = self.base
        sql(f"INSERT INTO {replay.STATE} VALUES (true,{sequence},31,'{timestamp.isoformat()}','{digest}')")
        if gate:
            install_gate()
        if titles == "named":
            fill_track_names(self.db, self.work / "dump")
            self.assertEqual(replay.backfill_titles(self.db, self.work), 1)
        elif titles == "absent":
            sql("UPDATE mb_track SET title=NULL")

    def packed_mirror(self, *, links=True, confirmed=True):
        self.postgres_mirror(legacy=True, dbname="nntune_mb_prune_rehearsal")
        root = TESTS.parents[2]

        def read(path: str):
            return (root / path).read_bytes()

        if links:
            replay.backfill_links(self.db, self.work)
        self.enterContext(patch.multiple(deploy, WORK=self.work, DEPLOY=self.work,
                                         APPLIER_LOCKS=[self.work / "replay.lock", self.work / "refresh.lock"],
                                         unit_off=Mock(return_value=True), install=Mock(), check_credentials=Mock(),
                                         live_mirror=Mock(return_value=dict(archiver_failing=False, inactive_slots=0))))
        (self.work / deploy.ARMED).touch()
        self.env = dict(os.environ)
        self.enterContext(patch.object(deploy, "check_compact_identity"))
        self.enterContext(patch("builtins.print"))
        ref = "a" * 40
        self.reader = f"packed_reader_{os.getpid()}"
        writer = f"packed_writer_{os.getpid()}"
        def drop_role(role: str):
            sql(f"DROP OWNED BY {role}; DROP ROLE {role}")


        sql(f"CREATE ROLE {self.reader} LOGIN PASSWORD 'synthetic-fixture-only'; CREATE ROLE {writer} LOGIN")
        for role in (self.reader, writer):
            self.addCleanup(drop_role, role)
        sql("GRANT SELECT ON " + ",".join("mb_" + name for name in deploy.TABLES) + " TO " + self.reader)

        sql(f"GRANT SELECT ON mb_recording_credit, mb_recording_display_title, mb_release_barcode TO {self.reader}")

        def step(mode: str):
            receipt = deploy.compact_receipt(ref, *deploy.compact_status(self.env), self.env)
            deploy.compact(mode, ref, receipt, read, self.env, dict(self.env, PGUSER=writer), self.reader)
        if not confirmed:  # Migration 0121 over an already published store.
            sql(f"UPDATE {replay.STATE} SET titles_sequence=NULL, revision=0")
        step("compact-build")
        return step

    def delete_packed_link(self):
        x = self.packet
        update = packet(x.sequence, x.timestamp, x.digest, (change("l_artist_url", "d", {"id": "340"}, {}),))
        replay.stage_packet(self.db, update, self.work, True)
        for _ in range(2):
            self.assertEqual(replay.publish(self.db, self.work, True)[0], x.sequence)
        self.assertEqual(sql(f"SET ROLE {self.reader}; SELECT count(*) FROM mb_pruned.mb_artist_urls("
                             "'11111111-1111-4111-8111-111111111111')"), "3")

    @unittest.skipUnless(os.environ.get("MB_REFRESH_TEST_POSTGRES") == "disposable-ci", "disposable CI PostgreSQL")
    def test_postgres_compact_title_recheck_invalidates_build(self):
        step = self.packed_mirror(confirmed=False)
        self.assertEqual(deploy.title_state(), "published")
        self.assertEqual(replay.backfill_titles(self.db, self.work), 1)
        self.assertEqual(sql(f"SELECT titles_sequence=sequence,revision FROM {replay.STATE}"), "t|1")
        self.assertEqual(sql(f"SELECT titles_sequence,revision FROM {deploy.COMPACT_STATE}"), "|0")
        # The recheck alone, then both layouts agreeing on a new proof, then each packed field alone.
        for row, packed in (("", ""), ("sequence,1", "sequence,1"),
                            ("NULL,0", "sequence,0"), ("NULL,0", "NULL,1")):
            with self.subTest(row=row, packed=packed):
                if row:
                    sql(f"""UPDATE {replay.STATE} SET (titles_sequence,revision)=({row});
                        UPDATE {deploy.COMPACT_STATE} SET (titles_sequence,revision)=({packed})""")
                with self.assertRaisesRegex(deploy.Refused, "compact_build_artifact_mismatch"):
                    step("compact-activate")
                self.assertFalse(deploy.compact_status(self.env)[0])
                self.assertEqual(sql(f"SELECT has_schema_privilege('{self.reader}', 'mb_pruned', 'USAGE')"), "f")

    @unittest.skipUnless(os.environ.get("MB_REFRESH_TEST_POSTGRES") == "disposable-ci", "disposable CI PostgreSQL")
    def test_postgres_compact_link_backfill_invalidates_build(self):
        step = self.packed_mirror(links=False)
        with self.assertRaisesRegex(deploy.Refused, "compact_link_backfill_required"):
            step("compact-activate")
        replay.backfill_links(self.db, self.work)
        with self.assertRaisesRegex(deploy.Refused, "compact_build_artifact_mismatch"):
            step("compact-activate")
        self.assertFalse(deploy.compact_status(self.env)[0])
        sql("DROP SCHEMA mb_pruned CASCADE")
        step("compact-build")
        step("compact-activate")
        self.delete_packed_link()

    @unittest.skipUnless(os.environ.get("MB_REFRESH_TEST_POSTGRES") == "disposable-ci", "disposable CI PostgreSQL")
    def test_postgres_compact_rebuild_after_title_clear(self):
        step = self.packed_mirror()
        deploy.clear_titles(self.env, deploy.source_state(deploy.BASELINE))
        with self.assertRaisesRegex(deploy.Refused, "compact_build_artifact_mismatch"):
            step("compact-activate")
        sql("DROP SCHEMA mb_pruned CASCADE")
        step("compact-build")
        step("compact-activate")
        self.db.close()
        self.db = connect(self.work / "source.sqlite")
        self.addCleanup(self.db.close)
        self.delete_packed_link()

    @unittest.skipUnless(os.environ.get("MB_REFRESH_TEST_POSTGRES") == "disposable-ci", "disposable CI PostgreSQL")
    def test_postgres_compact_clear_withdraws_active_titles(self):
        step = self.packed_mirror()
        step("compact-activate")
        expected = sql(f"SELECT titles_sequence,revision FROM {replay.STATE}")
        self.assertEqual(expected, f"{BASELINE}|2")
        reader = dict(self.env, PGUSER=self.reader)
        self.assertEqual(sql(f"""SELECT has_table_privilege('{deploy.COMPACT_STATE}', 'SELECT'),
            has_table_privilege('{deploy.COMPACT_STATE}', 'UPDATE'),
            has_table_privilege('{deploy.COMPACT_ARTIFACT}', 'SELECT')""", env=reader), "t|f|f")
        self.assertEqual(sql("""SELECT s.sequence, (j ->> 'revision')::bigint
            FROM mb_pruned.mb_cc0_refresh_state s, to_jsonb(s) j
            WHERE s.singleton AND j ->> 'titles_sequence' = s.sequence::text
              AND j ->> 'revision' IS NOT NULL""", env=reader), expected)
        query = (f"SET ROLE {self.reader}; SELECT count(title) FROM mb_pruned.mb_tracks_for_release("
                 "'55555555-5555-4555-8555-555555555555')")
        self.assertEqual(sql(query), "1")
        deploy.clear_titles(self.env, deploy.source_state(deploy.BASELINE))
        self.assertEqual(sql("SELECT count(title) FROM public.mb_track"), "0")
        self.assertEqual(sql(query), "0")
        self.assertEqual(sql("SELECT titles_sequence IS NULL FROM mb_pruned.mb_cc0_refresh_state"), "t")
        self.db.close()
        with closing(connect(self.work / "source.sqlite")) as db:
            with self.assertRaisesRegex(RefreshError, "track_titles_unchecked"):
                replay.stage_packet(db, self.packet, self.work, True)

    @unittest.skipUnless(os.environ.get("MB_REFRESH_TEST_POSTGRES") == "disposable-ci", "disposable CI PostgreSQL")
    def test_postgres_compact_replay_shows_what_changed(self):
        self.postgres_mirror(dbname="nntune_mb_prune_rehearsal")
        sql("CREATE EXTENSION roaringbitmap; UPDATE mb_release SET disambiguation='clean'")
        steady, first, added = "88888888-8888-4888-8888-888888888888", "dddddddd-dddd-4ddd-8ddd-dddddddddddd", "abababab-abab-4bab-8bab-abababababab"
        sql("""INSERT INTO mb_recording_credit SELECT mbid, n, mbid, 'Old', '' FROM mb_recording, generate_series(0, 2, 2) n;
            INSERT INTO mb_recording_display_title SELECT mbid, 'Old' FROM mb_recording""")
        packed = "55555555-5555-4555-8555-555555555555"
        sql(f"INSERT INTO mb_release_barcode VALUES ('{packed}', '{9:014}')")
        # Neither login is a superuser or owns the rows, and only the migrator may write barcodes.
        migrator, runtime = (f"mb_{name}_{os.getpid()}" for name in ("migrator", "runtime"))
        catalogue = ",".join(f"mb_{table}" for table in TABLES)
        sql(f"""CREATE ROLE {migrator} LOGIN PASSWORD 'synthetic-fixture-only';
            CREATE ROLE {runtime} LOGIN PASSWORD 'synthetic-fixture-only';
            GRANT CREATE ON DATABASE nntune_mb_prune_rehearsal TO {migrator};
            GRANT SELECT ON {catalogue} TO {migrator};
            GRANT SELECT, TRIGGER, UPDATE ON {replay.STATE} TO {migrator};
            GRANT SELECT, INSERT, UPDATE ON mb_release_barcode TO {migrator};
            GRANT SELECT, INSERT, UPDATE, DELETE ON mb_recording_credit, mb_recording_display_title TO {migrator};
            GRANT SELECT, INSERT, UPDATE, DELETE ON {catalogue} TO {runtime};
            GRANT SELECT, UPDATE (writer, operation) ON public.nntune_placement_gate_v1 TO {runtime};
            GRANT SELECT ON public.nntune_placement_claims_v1 TO {runtime};
            GRANT SELECT, UPDATE ON {replay.STATE} TO {runtime};""")
        self.addCleanup(lambda: sql(f"DROP OWNED BY {migrator}, {runtime} CASCADE; DROP ROLE {migrator}, {runtime}"))

        def login(role):
            return patch.dict(os.environ, PGUSER=role)

        def build():
            with login(migrator):
                for script in ("prune-mirror.sql", "compact-delta.sql"):
                    sql((TESTS.parent / script).read_text())
        build()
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
            (change("release", "u", {"id": "30"}, {"name": "Renamed release"}), ""),
            (change("track", "u", {"id": "73"}, {"name": "A recording (radio edit)"}), ""),
            (change("artist_credit_name", "i", {}, {"artist_credit": "301", "position": "0", "artist": "20"}), ""),
            (change("release", "u", {"id": "31"}, {"artist_credit": "301"}), ""),
            (change("release", "u", {"id": "31"}, {"artist_credit": "300"}), ""),
            (change("track", "d", {"id": "72", "medium": "61", "recording": "50"}, {}), ""),
        )
        packets = [packet(BASELINE + n, self.base[1] + timedelta(hours=n), f"{n:x}" * 64, (edit,))
                   for n, (edit, _) in enumerate(steps, 1)]
        second: list[list[str]] = []
        for step, (_, expected_url) in zip(packets, steps):
            self.assertTrue(replay.stage_packet(self.db, step, self.work, True))
            self.assertEqual(replay.publish(self.db, self.work, True)[0], step.sequence)
            self.assertEqual(sql("SELECT mb_pruned.mb_url_lookup('cccccccc-cccc-4ccc-8ccc-cccccccccccc')"), expected_url)
            credits, looked_up = (sql(
                f"SELECT rec.mbid, c.* FROM mb_pruned.mb_recording rec CROSS JOIN LATERAL ({source}) c ORDER BY 1, 2, 3, 4"
            ) for source in (
                "SELECT * FROM mb_pruned.mb_credits_for_recording(rec.mbid)",
                "SELECT t.release_mbid, t.medium_no, t.track_no, r.artist_mbid, r.year, r.release_group_mbid "
                "FROM mb_pruned.mb_tracks_for_recording(rec.mbid) t "
                "CROSS JOIN LATERAL mb_pruned.mb_release_lookup(ARRAY[t.release_mbid]) r"))
            self.assertEqual(credits, looked_up)
            second.append([line.split("|")[4][:8] for line in credits.splitlines() if "|bbbbbbbb-" in line])
        self.assertEqual(second, [["11111111"]] * 8 + [["22222222"], ["11111111"], []])
        self.assertEqual(sql("SELECT title, disambiguation FROM mb_pruned.mb_release_lookup("
                             "ARRAY['55555555-5555-4555-8555-555555555555']::uuid[])"), "Renamed release|clean")
        self.assertEqual(sql("SELECT medium_no, track_no FROM mb_pruned.mb_tracks_for_release("
                             "'55555555-5555-4555-8555-555555555555') "
                             "WHERE recording_mbid = 'dddddddd-dddd-4ddd-8ddd-dddddddddddd'"), "1|2")

        recording, moved = "88888888-8888-4888-8888-888888888888", "dddddddd-dddd-4ddd-8ddd-dddddddddddd"
        self.assertEqual(sql("SELECT medium_no, track_no, recording_mbid, title FROM mb_pruned.mb_tracks_for_release("
                             "'55555555-5555-4555-8555-555555555555') ORDER BY 1, 2"),
                         f"1|1|{recording}|\n1|2|{moved}|A recording (live)\n2|1|{recording}|A recording (radio edit)")
        self.assertEqual(sql(f"SELECT title, track_no FROM mb_pruned.mb_tracks_for_recording('{moved}')"),
                         "A recording (live)|2")
        self.assertEqual(sql(f"SELECT title FROM mb_pruned.mb_recording_lookup(ARRAY['{recording}'::uuid])"),
                         "A recording")

        self.assertEqual(sql("SELECT titles_sequence = sequence FROM mb_pruned.mb_cc0_refresh_state"), "t")

        # Replay carries no credits or display titles. A load gives them to recordings only this layout holds.
        credits, titles = self.work / "credits.tsv", self.work / "titles.tsv"

        def load(titled: tuple[str, ...], *names: str):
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
        new: dict[str, str | None] = {"id": "59", "gid": added, "name": "\U0001f534", "length": None}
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
            if step == 1:
                # The actual mirror migrations leave readers and cascading FKs on the row layout.
                sql("SELECT mb_refresh_search()")
                env = dict(os.environ)
                original, candidate = (sql(f"SELECT sequence,schema_sequence,snapshot_sha256 FROM {table}")
                                       for table in (deploy.CHECKPOINT, deploy.COMPACT_STATE))
                ref = "a" * 40
                receipt = deploy.compact_receipt(ref, True, original, candidate, env)
                with (patch.object(deploy, "applier_locks"), patch.object(deploy, "quiet"),
                      patch.object(deploy, "compact_status", return_value=(True, original, candidate)),
                      patch.object(deploy, "source_state", return_value=candidate),
                      self.assertRaisesRegex(deploy.Refused, "compact_retire_requires_dependent_migrations")):
                    deploy.compact("compact-retire", ref, receipt, lambda path: (TESTS.parents[2] / path).read_bytes(),
                                   env, None)
                sql("SELECT mb_refresh_search(); SELECT count(*) FROM mb_search_track")
            load((added, first), "New")
            self.assertEqual((shown(), shown("public")), (loaded, before_switch))

            # Check the Worker's packed credits and the title overlay for a compact-only recording.
            api = TESTS.parents[2] / "workers/api/src"
            wanted = f"ARRAY['{added}', '{first}']"
            visible = (first,) if loaded == without_added else (added,) if loaded == without_first else (added, first)
            self.assertEqual(sql(f"""PREPARE credits(text[]) AS {(api / 'compact_credits.sql').read_text()};
                EXECUTE credits({wanted})"""),
                "\n".join(f"{gid}|{first}|New|" for gid in visible))
            titles_result = sql(f"""SELECT rec.mbid, coalesce(dt.title, rec.title)
                FROM mb_pruned.mb_recording_lookup({wanted}::uuid[]) rec
                LEFT JOIN mb_pruned.mb_recording_display_title dt ON dt.recording_mbid = rec.mbid""")
            self.assertEqual(sorted(row.split("|") for row in titles_result.splitlines()),
                             [[gid, "New"] for gid in visible])

        # Catch up the row recordings before exercising barcode hand-back.
        for step in packets:
            self.assertNotEqual(shown("public"), without_first)
            replay.stage_packet(rows_store, step, self.work)
            replay.publish(rows_store, self.work)
        self.assertEqual(shown("public"), without_first)

        source = self.work / "barcodes.tsv"
        source.write_text(f"{packed}\t{1:014}\n{added}\t{2:014}\n")
        new_release = {"id": "39", "gid": added, "name": "Added", "artist_credit": "300", "release_group": "40"}
        barcodes = "SELECT string_agg(ltrim(barcode, '0'), ',' ORDER BY barcode) FROM mb_pruned.mb_release_barcode"
        rows = barcodes.replace("mb_pruned", "public")
        def load_barcodes():
            return subprocess.run([sys.executable, "-I", "-B", str(TESTS.parent / "release_barcode_load.py"),
                                   "load", str(source), "--pause", "0"], capture_output=True, timeout=30)

        for right in (f"UPDATE ON {replay.STATE}", "INSERT ON mb_release_barcode", "UPDATE ON mb_release_barcode"):
            with self.subTest(f"a load without {right}"):
                sql(f"REVOKE {right} FROM {migrator}")
                with login(migrator):
                    self.assertNotEqual(load_barcodes().returncode, 0)
                self.assertEqual((sql(rows), sql(barcodes)), ("9", "9"))
                sql(f"GRANT {right} TO {migrator}")
        barcode_packets: list[packet] = []
        for step, (edit, replayed, loaded) in enumerate((
            (change("release", "i", {}, new_release), "9", "1,2"),
            (change("release", "d", {"id": "39"}, {}), "1", "1"),
            (change("release", "i", {}, new_release), "1", "1,2"),
            (change("release", "d", {"id": "30"}, {}), "2", "2"),
        ), 1):
            before = replay.local_state(self.db)
            barcode_packets.append(packet(before[0][0] + 1, before[1] + timedelta(hours=1), f"{step}" * 64, (edit,)))
            replay.stage_packet(self.db, barcode_packets[-1], self.work, True)
            replay.publish(self.db, self.work, True)
            self.assertEqual(sql(barcodes), replayed)
            with login(migrator):
                result = load_barcodes()
                self.assertEqual(result.returncode, 0, result.stderr.decode())
            self.assertEqual(sql(barcodes), loaded)
            # The size cap leaves room only for what the rows cannot hold, here the added release.
            self.assertEqual(sql("SELECT count(barcode) FROM mb_pruned.delta_release_barcode"), str(loaded.count("2")))
        with self.assertRaises(subprocess.CalledProcessError):
            sql(f"UPDATE mb_pruned.delta_release_barcode SET barcode = '{3:014}' WHERE release_mbid = '{packed}'")

        # After an undo the rows replay the same barcode_packets as a login that cannot write barcodes.
        sql("DROP TABLE mb_pruned.mb_cutover_active")
        self.assertEqual(sql(f"SELECT has_any_column_privilege('{runtime}', 'mb_release_barcode', 'INSERT')"), "f")
        sql(f"""CREATE FUNCTION lose_commit() RETURNS trigger LANGUAGE plpgsql
            AS $$ BEGIN RAISE EXCEPTION 'fixture rollback'; END $$;
            CREATE CONSTRAINT TRIGGER lose_commit AFTER UPDATE ON {replay.STATE} DEFERRABLE INITIALLY DEFERRED
                FOR EACH ROW WHEN (NEW.sequence = {barcode_packets[-1].sequence}) EXECUTE FUNCTION lose_commit();""")
        for step in barcode_packets:
            replay.stage_packet(rows_store, step, self.work)
            if step is barcode_packets[-1]:
                with login(runtime), self.assertRaisesRegex(RefreshError, "mirror transaction or connection failed"):
                    replay.publish(rows_store, self.work)
                self.assertEqual((sql(rows), replay.mirror_state()[0]), ("1", step.sequence - 1))
                sql("DROP FUNCTION lose_commit() CASCADE")
            with login(runtime):
                replay.publish(rows_store, self.work)
        self.assertEqual(sql("TABLE mb_release_barcode"), f"{added}|{2:014}")
        self.assertEqual(replay.mirror_state(), (barcode_packets[-1].sequence, barcode_packets[-1].digest))
        sql("DROP SCHEMA mb_pruned CASCADE")
        build()
        self.assertEqual(sql(barcodes), "2")
        for edit in (change("release", "d", {"id": "39"}, {}), change("release", "i", {}, new_release)):
            before = replay.local_state(rows_store)
            replay.stage_packet(rows_store, packet(before[0][0] + 1, before[1] + timedelta(hours=1), "8" * 64, (edit,)),
                                self.work)
            with login(runtime):
                replay.publish(rows_store, self.work)
            self.assertEqual(sql(rows), "")

        sql("ALTER TABLE mb_pruned.delta_track DROP COLUMN title")
        before = replay.local_state(self.db)
        later = packet(before[0][0] + 1, before[1] + timedelta(hours=1), "9" * 64, ())
        with self.assertRaisesRegex(RefreshError, "compact_track_titles_unsupported"):
            replay.stage_packet(self.db, later, self.work, True)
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
        self.assertEqual(sql(f"SELECT revision FROM {replay.STATE}"), "2")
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
    def test_postgres_waits_for_publication_and_blocks_new_admission(self):
        self.postgres_mirror()
        self.assertTrue(replay.stage_packet(self.db, self.packet, self.work))
        gate = replay.placement.GATE
        ledger = replay.placement.CLAIMS
        self.register_publisher()

        def admit(xid="pg_current_xact_id()"):
            return sql(f"""WITH counted AS (UPDATE {gate} SET in_flight=in_flight+1
                    WHERE singleton AND installed AND NOT offline AND writer IS NULL AND operation IS NULL
                    RETURNING 1)
            INSERT INTO {ledger}(claim,publisher,app_xid,created_at)
            SELECT gen_random_uuid(),'fixture',{xid},now()-interval '1 day' FROM counted
            RETURNING app_xid""")

        def deliver():
            with closing(connect(self.work / "source.sqlite")) as db:
                return replay.publish(db, self.work)

        # The old, bound claim must survive the writer timeout. Its application
        # transaction ends later without the publisher calling settle.
        with subprocess.Popen(["psql", "-XqAt", "-v", "ON_ERROR_STOP=1"], text=True,
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE) as app:
            app.stdin.write("BEGIN; SELECT pg_current_xact_id();\n")
            app.stdin.flush()
            xid = int(app.stdout.readline())
            self.assertEqual(admit(f"'{xid}'"), str(xid))
            with patch.object(replay.placement, "WAIT_MS", 150), self.assertRaises(MirrorSqlError) as error:
                replay.publish(self.db, self.work)
            self.assertEqual(error.exception.sqlstate, "57014")
            self.assertEqual(sql(f"SELECT in_flight FROM {gate}"), "1")
            old = sql(f"SELECT writer FROM {gate}")
            self.assertTrue(old)
            with ThreadPoolExecutor(max_workers=1) as pool:
                result = pool.submit(deliver)
                try:
                    deadline = time.monotonic() + 5
                    while sql(f"SELECT writer FROM {gate}") == old:
                        self.assertLess(time.monotonic(), deadline)
                        time.sleep(0.02)
                    self.assertEqual(admit(), "")
                    self.assertFalse(result.done())
                    self.assertEqual(replay.mirror_state(), self.base[0])
                finally:
                    app.communicate("COMMIT;\n", timeout=5)
                self.assertEqual(result.result(timeout=10)[0], self.packet.sequence)
        self.assertEqual(sql(f"SELECT count(*) FROM {ledger} WHERE retired_at IS NULL"), "0")
        self.assertEqual(sql(f"SELECT in_flight FROM {gate}"), "0")
        self.assertTrue(admit())

    def register_publisher(self):
        self.assertEqual(sql("SELECT host(inet_server_addr())"), "127.0.0.1")
        sql("""INSERT INTO public.nntune_placement_local_app_v1
            SELECT 'fixture', (pg_control_system()).system_identifier, pg_postmaster_start_time(), datname, oid
            FROM pg_database WHERE datname=current_database()""")

    def check_recovery_authority(self):
        """Leave three interrupted claims for the retry that fails inside the mirror transaction."""
        gate, ledger = replay.placement.GATE, replay.placement.CLAIMS
        authority = "public.nntune_placement_local_app_v1"
        aborted = sql("BEGIN; SELECT pg_current_xact_id(); ROLLBACK;")
        sql(f"""BEGIN;
            UPDATE {gate} SET in_flight=3;
            INSERT INTO {ledger}(claim,publisher,app_xid) VALUES
                (gen_random_uuid(),'fixture',NULL),
                (gen_random_uuid(),'fixture',pg_current_xact_id()),
                (gen_random_uuid(),'fixture','{int(aborted)}');
            COMMIT""")
        self.register_publisher()
        for field in ("system_id=0", "app_oid=0", "started_at='epoch'", "publisher='unrelated'"):
            sql(f"UPDATE {authority} SET {field}")
            with self.subTest(field=field), patch.object(replay.placement, "WAIT_MS", 150), \
                    self.assertRaises(MirrorSqlError) as error:
                replay.publish(self.db, self.work)
            self.assertEqual(error.exception.sqlstate, "57014")
            self.assertEqual(sql(f"SELECT in_flight,writer IS NOT NULL FROM {gate}"), "3|t")
            self.assertEqual(sql(f"SELECT count(*) FROM {ledger} WHERE retired_at IS NULL"), "3")
            self.assertEqual(replay.mirror_state(), self.base[0])
            sql(f"DELETE FROM {authority}")
            self.register_publisher()

    def check_recovered_once(self):
        gate, ledger = replay.placement.GATE, replay.placement.CLAIMS
        self.assertEqual(sql(f"SELECT count(*) FROM {ledger} WHERE retired_at IS NOT NULL"), "3")
        # A late binder and a publisher repeating its retire cannot win after recovery.
        self.assertEqual(sql(f"UPDATE {ledger} SET app_xid=pg_current_xact_id() "
                             "WHERE retired_at IS NULL AND app_xid IS NULL RETURNING 1"), "")
        self.assertEqual(sql(f"UPDATE {ledger} SET retired_at=now() WHERE retired_at IS NULL RETURNING 1"), "")
        self.assertEqual(sql(f"SELECT in_flight,writer IS NOT NULL FROM {gate}"), "0|t")

    @unittest.skipUnless(os.environ.get("MB_REFRESH_TEST_POSTGRES") == "disposable-ci", "disposable CI PostgreSQL")
    def test_postgres_rollback_retry_and_replay_noop(self):
        self.postgres_mirror(gate=False)
        self.assertTrue(replay.stage_packet(self.db, self.packet, self.work))
        outbox = replay.local_state(self.db)[2]
        with self.assertRaises(RefreshError):
            replay.publish(self.db, self.work)
        self.assertEqual(replay.mirror_state(), self.base[0])
        install_gate()
        gate = replay.placement.GATE
        sql(f"UPDATE {gate} SET in_flight=1")
        # A damaged count cannot be cleared from the ledger alone.
        with self.assertRaises(MirrorSqlError) as error:
            replay.publish(self.db, self.work)
        self.assertEqual(error.exception.sqlstate, "P0001")
        self.assertEqual(replay.local_state(self.db)[2], outbox)
        self.assertEqual(sql(f"SELECT writer IS NOT NULL, in_flight FROM {gate}"), "t|1")
        self.assertEqual(replay.mirror_state(), self.base[0])
        self.assertEqual(sql(f"UPDATE {gate} SET offline=false WHERE writer IS NULL RETURNING singleton"), "")
        sql(f"UPDATE {gate} SET in_flight=0")
        self.check_recovery_authority()
        sql(f"""CREATE FUNCTION refuse_checkpoint() RETURNS trigger LANGUAGE plpgsql
            AS $$ BEGIN RAISE EXCEPTION 'fixture rollback'; END $$;
            CREATE TRIGGER reject_refresh BEFORE UPDATE ON {replay.STATE}
                FOR EACH ROW EXECUTE FUNCTION refuse_checkpoint();""")
        with self.assertRaisesRegex(RefreshError, "mirror transaction or connection failed"):
            replay.publish(self.db, self.work)
        self.assertEqual(replay.mirror_state(), self.base[0])
        proof = f"SELECT revision,titles_sequence=sequence FROM {replay.STATE}"
        self.assertEqual(sql(proof), "1|t")
        self.assertEqual(sql("SELECT count(*) FROM mb_track"), "4")
        self.check_recovered_once()
        sql(f"DROP TRIGGER reject_refresh ON {replay.STATE}")
        # A retry cannot reopen on a lost response, even if the server committed.
        send = replay.psql

        def lose_reply(*, script=None, **options):
            result = send(script=script, **options)
            if script is not None:
                raise RefreshError("acknowledgement lost")
            return result

        with patch.object(replay, "psql", lose_reply), self.assertRaisesRegex(RefreshError, "lost"):
            replay.publish(self.db, self.work)
        self.assertEqual(sql(f"SELECT writer IS NOT NULL FROM {gate}"), "t")
        # A committed checkpoint alone cannot clear a claim missing from the count.
        ledger = replay.placement.CLAIMS
        sql(f"INSERT INTO {ledger}(claim,publisher) VALUES (gen_random_uuid(),'fixture')")
        with self.assertRaises(MirrorSqlError):
            replay.publish(self.db, self.work)
        self.assertEqual(sql(f"SELECT writer IS NOT NULL FROM {gate}"), "t")
        sql(f"DELETE FROM {ledger} WHERE publisher='fixture' AND retired_at IS NULL")
        with closing(connect(self.work / "source.sqlite")) as restarted:
            self.assertEqual(replay.publish(restarted, self.work)[0], self.packet.sequence)
        self.assertEqual(sql(f"SELECT writer IS NULL FROM {gate}"), "t")
        self.assertEqual(sql("SELECT count(*) FROM mb_track"), "3")
        self.assertEqual(sql(proof), "2|t")
        witness = sql(f"SELECT xmin,sequence FROM {replay.STATE}")
        self.assertFalse(replay.stage_packet(self.db, self.packet, self.work))
        self.assertEqual(replay.publish(self.db, self.work)[0], self.packet.sequence)
        self.assertEqual(sql(f"SELECT xmin,sequence FROM {replay.STATE}"), witness)


    @unittest.skipUnless(os.environ.get("MB_REFRESH_TEST_POSTGRES") == "disposable-ci", "disposable CI PostgreSQL")
    def test_postgres_recheck_requires_a_matching_publication(self):
        self.postgres_mirror()
        sql(f"UPDATE {replay.STATE} SET titles_sequence=NULL, revision=0")
        proof = f"SELECT revision,titles_sequence=sequence FROM {replay.STATE}"
        with patch.object(replay, "grant", return_value=None):
            self.assertEqual(replay.backfill_titles(self.db, self.work), 0)
        self.assertEqual(sql(proof), "0|")
        # A first publication can fill the gap. A recheck must refuse it.
        sql("UPDATE mb_track SET title=NULL")
        with self.assertRaisesRegex(RefreshError, "mirror transaction or connection failed"):
            replay.backfill_titles(self.db, self.work)
        self.assertEqual(sql(proof), "0|")
        self.assertEqual(self.db.execute("SELECT state FROM track_title").fetchone(), ("published",))
        sql("UPDATE mb_track SET title='A recording (live)' WHERE track_no=2")
        witness = "SELECT xmin FROM mb_track WHERE title IS NOT NULL"
        before = sql(witness)
        for _ in range(2):
            self.assertEqual(replay.backfill_titles(self.db, self.work), 1)
            self.assertEqual(sql(proof), "1|t")
            self.assertEqual(sql(witness), before)
        # A delta alone cannot confirm a store restored over an unconfirmed mirror.
        sql(f"UPDATE {replay.STATE} SET titles_sequence=NULL")
        self.assertTrue(replay.stage_packet(self.db, self.packet, self.work))
        replay.publish(self.db, self.work)
        self.assertEqual(sql(proof), "2|")
        # Conversely a store from before publication cannot carry the mirror's proof forward.
        with self.db:
            self.db.execute("UPDATE track_title SET state='untitled'")
        sql(f"UPDATE {replay.STATE} SET titles_sequence=sequence")
        quiet = packet(self.packet.sequence + 1, self.packet.timestamp + timedelta(hours=1), "b" * 64, ())
        self.assertTrue(replay.stage_packet(self.db, quiet, self.work))
        replay.publish(self.db, self.work)
        self.assertEqual(sql(proof), "3|")

    @unittest.skipUnless(os.environ.get("MB_REFRESH_TEST_POSTGRES") == "disposable-ci", "disposable CI PostgreSQL")
    def test_postgres_replay_keeps_each_release_disambiguation(self):
        """Replay rewrites a release's own columns and leaves 0114's, which only the loader writes."""
        self.postgres_mirror()
        sql("UPDATE mb_release SET disambiguation='clean'")
        renamed = packet(self.packet.sequence, self.packet.timestamp, self.packet.digest, (
            change("release", "u", {"id": "30"}, {"name": "Renamed release"}),
        ))
        self.assertTrue(replay.stage_packet(self.db, renamed, self.work))
        self.assertEqual(replay.publish(self.db, self.work)[0], renamed.sequence)
        self.assertEqual(sql("SELECT string_agg(title || ':' || coalesce(disambiguation, '-'), ',' ORDER BY title) "
                             "FROM mb_release"), "Renamed release:clean,Second release:clean")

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
        self.assertEqual(sql(f"SELECT titles_sequence=sequence FROM {replay.STATE}"), "t")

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
        writer = None

        def cut(send):
            # The job loses its connection while publishing; `send` decides what becomes of the script.
            def interrupted(*, script=None, **query):
                nonlocal writer
                if script is None:
                    return psql(**query)
                writer = send(script.read())
                raise RefreshError("mirror transaction or connection failed")
            return patch.object(replay, "psql", interrupted)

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
        with cut(self.late), self.assertRaises(RefreshError):
            replay.backfill_titles(self.db, self.work)
        with patch.object(replay, "grant", return_value=None):
            with patch.object(replay, "psql", self.held):
                self.assertEqual(replay.backfill_titles(self.db, self.work), 0)
            self.assertEqual(writer.wait(), 0)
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

    def late(self, script):
        # Wait for this psql's reply. A separate session probe can miss a short-lived writer.
        head, commit, tail = script.rpartition(b"COMMIT;")
        writer = subprocess.Popen(["psql", "-XAtq", "-v", "ON_ERROR_STOP=1"], stdin=subprocess.PIPE,
                                  stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                                  env={**os.environ, "PGAPPNAME": "late_publish"})
        self.addCleanup(writer.wait)
        with writer.stdin, writer.stdout:
            writer.stdin.write(b"SHOW application_name;\n")
            writer.stdin.flush()
            ready, _, _ = select.select([writer.stdout], [], [], 10)
            self.assertTrue(ready, "the late publish never reached the mirror")
            name = writer.stdout.readline()
            if not name:
                return writer  # The caller checks the exit status.
            self.assertEqual(name, b"late_publish\n")
            # Commit only after the first check has taken its snapshot.
            writer.stdin.write(head + b"""
                SET LOCAL statement_timeout = '20s';
                DO $$ BEGIN
                    WHILE NOT EXISTS (SELECT FROM pg_stat_activity WHERE datname = current_database()
                            AND application_name = 'replay_check') LOOP
                        PERFORM pg_sleep(0.02), pg_stat_clear_snapshot();
                    END LOOP;
                END $$;
                """ + commit + tail)
        return writer

    def held(self, *, statement, **options):
        # Each check statement keeps its snapshot until no other session of this role is left on the mirror,
        # as a slow backend can while that publish commits and leaves.
        wait = """CREATE FUNCTION pg_temp.alone() RETURNS int LANGUAGE plpgsql AS $$ BEGIN
            PERFORM set_config('application_name', 'replay_check', true);
            FOR i IN 1..500 LOOP
                EXIT WHEN NOT EXISTS (SELECT FROM pg_stat_activity WHERE usename = current_user
                    AND datname = current_database() AND pid <> pg_backend_pid());
                PERFORM pg_sleep(0.02), pg_stat_clear_snapshot();
            END LOOP; RETURN 0; END $$;"""
        return psql(statement=f"{wait} WITH pause AS MATERIALIZED (SELECT pg_temp.alone()) "
                    f"SELECT ({statement}) FROM pause", **options)

    @unittest.skipUnless(os.environ.get("MB_REFRESH_TEST_POSTGRES") == "disposable-ci", "disposable CI PostgreSQL")
    def test_postgres_slow_replay_check_keeps_the_pre_commit_snapshot(self):
        self.postgres_mirror(titles="absent")
        writer = self.late(b"BEGIN; UPDATE mb_track SET title='late'; COMMIT;")
        time.sleep(1.1)
        self.assertEqual(self.held(statement="SELECT count(title) FROM mb_track"), "0")
        self.assertEqual(writer.wait(), 0)
        self.assertEqual(sql("SELECT count(title) FROM mb_track"), "4")

    @unittest.skipUnless(os.environ.get("MB_REFRESH_TEST_POSTGRES") == "disposable-ci", "disposable CI PostgreSQL")
    def test_postgres_slow_session_query_does_not_hide_a_late_publish(self):
        self.postgres_mirror(titles="absent")
        query = sql

        def slow_query(*args, **kwargs):
            time.sleep(12)
            return query(*args, **kwargs)

        with patch(f"{__name__}.sql", slow_query):
            writer = self.late(b"BEGIN; UPDATE mb_track SET title='late'; COMMIT;")
        self.held(statement="SELECT 1")
        self.assertEqual(writer.wait(), 0)
        self.assertEqual(sql("SELECT count(title) FROM mb_track"), "4")

    @unittest.skipUnless(os.environ.get("MB_REFRESH_TEST_POSTGRES") == "disposable-ci", "disposable CI PostgreSQL")
    def test_postgres_imported_titles_wait_for_track_names(self):
        self.postgres_mirror(titles="imported")
        editions = ("SELECT release_mbid, recording_mbid, medium_no, track_no, title FROM mb_search_edition "
                    "WHERE lower(title) LIKE 'a recording%' OR 'corrected edition' <% title ORDER BY medium_no")
        live = "55555555-5555-4555-8555-555555555555|88888888-8888-4888-8888-888888888888|1|2|"
        moved_title = "55555555-5555-4555-8555-555555555555|dddddddd-dddd-4ddd-8ddd-dddddddddddd|2|1|"
        self.assertEqual(sql(editions), "")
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
        self.assertEqual(sql(editions), live + "A recording (live)")
        self.assertTrue(replay.stage_packet(self.db, early, self.work))
        self.assertEqual(replay.publish(self.db, self.work)[0], early.sequence)
        self.assertEqual(sql(TITLES), "1:1,1:2:Corrected edition,2:1:A recording,1:1")
        self.assertEqual(sql(editions), live + "Corrected edition\n" + moved_title + "A recording")


if __name__ == "__main__":
    unittest.main()
