import io
import json
import os
import shutil
import sys
import tempfile
import unittest
from contextlib import redirect_stdout
from datetime import datetime, timedelta, timezone
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

TESTS = Path(__file__).resolve().parent
sys.path.insert(0, str(TESTS.parent))
import live_alert
import live_projection
import live_replay as replay
import live_source
from check_feed_access import read_token
from live_feed import Change, Packet
from refresh import RefreshError, TABLES, normalized_row
from test_refresh import sql


class ReplayTest(unittest.TestCase):
    def setUp(self):
        work = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.work = work
        dump = shutil.copytree(TESTS / "fixtures" / "mbdump", work / "dump")
        base = live_source.BASELINE
        (dump / "dump-meta.json").write_text(json.dumps({"meta": {
            "REPLICATION_SEQUENCE": str(base), "SCHEMA_SEQUENCE": "31",
            "TIMESTAMP": "2026-11-28 00:22:06.607977+00",
        }}))
        with patch.object(live_source.shutil, "disk_usage", return_value=SimpleNamespace(free=100_000_000_000)):
            live_source.seed(dump, work / "source.sqlite")
        self.db = replay.connect(work / "source.sqlite")
        self.addCleanup(self.db.close)
        self.base = replay.local_state(self.db)
        self.packet = Packet(base + 1, self.base[1] + timedelta(hours=1), "a" * 64, (
            Change("medium", "u", {"id": "60", "release": "30"}, {"position": "3"}),
            Change("track", "d", {"id": "73", "medium": "62", "recording": "50"}, {}),
        ))

    def test_scoped_projection_matches_rank157_output(self):
        owners = {
            "artist": "artist", "release_group": "release_group", "release": "release",
            "recording": "recording", "track": "track", "video": "recording",
            "isrc": "recording", "url": "url",
        }
        scope = {(kind, ident) for kind, table in owners.items()
                 for ident, in self.db.execute(f"SELECT id FROM {table}")}
        fixture_timestamp = datetime(2025, 2, 3, 4, 5, 6, tzinfo=timezone.utc)
        projected = live_projection.project(self.db, scope, fixture_timestamp)
        for table, actual in projected.items():
            columns, _, nullable = TABLES[table]
            with (TESTS / "expected" / f"mbdump-{table}.tsv").open("rb") as rows:
                expected = {b"\t".join(normalized_row(row, columns.split(), nullable, fixture_timestamp)) + b"\n"
                            for row in rows}
            with self.subTest(table=table):
                self.assertEqual(set(actual.values()), expected)

    def test_gap_and_failed_change_leave_no_checkpoint_or_source_mutation(self):
        gap = Packet(self.packet.sequence + 1, self.packet.timestamp, self.packet.digest, ())
        with self.assertRaisesRegex(RefreshError, "sequence_gap"):
            replay.stage_packet(self.db, gap, self.work)
        failure = Packet(self.packet.sequence, self.packet.timestamp, self.packet.digest, (
            self.packet.changes[0], Change("track", "d", {"id": "999"}, {}),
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

    def test_lag_alert_uses_fixed_destination_and_no_mentions(self):
        credential = self.work / "credential"
        credential.write_text("https://discord.com/api/webhooks/123/synthetic-only")
        with patch.object(live_alert.http.client, "HTTPSConnection") as connect:
            client = connect.return_value
            client.getresponse.return_value.status = 204
            self.assertEqual(live_alert.main(io.StringIO('{"event":"lag","lag_seconds":21601}'), credential), 0)
            connect.assert_called_once_with("discord.com", timeout=5)
            method, _ = client.request.call_args.args
            self.assertEqual(method, "POST")
            body = json.loads(client.request.call_args.kwargs["body"])
            self.assertEqual(body["allowed_mentions"], {"parse": []})
            self.assertIn("21601", body["content"])

    def test_cycle_reports_lag_and_mirror_failures_to_alert_command(self):
        argv = ["--work", str(self.work), "run", "--keyring", "fixture", "--signer", "A" * 40,
                "--alert-command", "fixture-alert"]

        def stale_cycle(_args, report):
            report["published_at"] = (datetime.now(timezone.utc) - timedelta(hours=7)).isoformat()

        for expected, status, cycle in (
            ("lag", 0, patch.object(replay, "cycle", side_effect=stale_cycle)),
            ("mirror_replay_failed", 1, patch.object(
                replay, "cycle", side_effect=RefreshError("mirror transaction or connection failed"))),
        ):
            with self.subTest(event=expected), cycle, redirect_stdout(io.StringIO()) as output, patch.object(
                replay.subprocess, "run"
            ) as alert:
                self.assertEqual(replay.main(argv), status)
                self.assertEqual(json.loads(output.getvalue())["event"], expected)
                self.assertEqual(alert.call_args.kwargs["input"], output.getvalue())
                self.assertEqual(alert.call_args.kwargs["env"], {})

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
                          "0030_mb_mirror_w6b.sql", "0064_mb_cc0_refresh_state.sql"):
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

    def test_systemd_read_only_token_credential(self):
        credential = self.work / "token"
        credential.write_text("METABRAINZ_TOKEN=synthetic-only\n")
        credential.chmod(0o400)
        with patch.dict("os.environ", {}, clear=True):
            self.assertEqual(read_token(credential), "synthetic-only")


if __name__ == "__main__":
    unittest.main()
