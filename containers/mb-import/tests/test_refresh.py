import hashlib
import io
import json
import os
import subprocess
import sys
import tempfile
import time
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from unittest import mock

IMPORT = Path(__file__).resolve().parents[1]
ROOT = IMPORT.parents[1]
sys.path.insert(0, str(IMPORT))
import placement
import refresh

FIXTURE_TS = "2025-02-03T04:05:06Z"
NEXT_TS = "2025-02-06T04:05:06Z"
BASE = 190836
NEXT = 190904


def snapshot(spool, sequence, timestamp, schema=31, changed=False):
    directory = spool / str(sequence)
    directory.mkdir()
    hashes = []
    for table in refresh.TABLES:
        name = f"mbdump-{table}.tsv"
        content = (IMPORT / "tests" / "expected" / name).read_text().replace(FIXTURE_TS, timestamp)
        if changed and table == "track":
            content = content.split("\n", 1)[1]
        if changed and table == "recording":
            content = content.replace("A recording", "New recording title")
        if changed and table == "recording_isrc":
            content += f"88888888-8888-4888-8888-888888888888\tUSABC2400099\t{timestamp}\n"
        (directory / name).write_text(content)
        hashes.append(f"{hashlib.sha256(content.encode()).hexdigest()}  {name}\n")
    (directory / "curated.sha256").write_text("".join(hashes))
    (directory / "dump-meta.json").write_text(json.dumps({"meta": {
        "REPLICATION_SEQUENCE": str(sequence), "SCHEMA_SEQUENCE": str(schema), "TIMESTAMP": timestamp,
    }}))
    return directory


def sql(text, **kwargs):
    return subprocess.run(["psql", "-XqAt", "-v", "ON_ERROR_STOP=1"], input=text,
                          text=True, check=True, capture_output=True, timeout=20, **kwargs).stdout.strip()


def install_gate():
    sql((IMPORT / "tests/placement_fixture.sql").read_text())
    sql((IMPORT / "tests/placement_local.sql").read_text())
    sql("UPDATE public.nntune_placement_gate_v1 SET offline=false")


class RefreshTest(unittest.TestCase):
    def test_refresh_is_atomic_and_replay_is_a_noop(self):
        self.assertEqual(os.environ.get("MB_REFRESH_TEST_POSTGRES"), "disposable-ci")
        port = int(os.environ.get("MB_REFRESH_TEST_PORT", "5432"))
        self.assertTrue(1024 <= port <= 65535)
        admin = {"PATH": os.environ["PATH"], "PGHOST": "127.0.0.1", "PGHOSTADDR": "127.0.0.1",
                 "PGPORT": str(port), "PGUSER": "postgres", "PGDATABASE": "nntune_mb_import_ci",
                 "PGPASSWORD": "synthetic-fixture-only"}
        self.enterContext(mock.patch.dict(os.environ, admin, clear=True))
        self.assertEqual(sql("SELECT current_database(), current_user, pg_is_in_recovery()"),
                         "nntune_mb_import_ci|postgres|f")
        db = f"mb_refresh_fixture_{os.getpid()}"
        sql(f"CREATE DATABASE {db}")
        self.addCleanup(sql, f"DROP DATABASE {db}", env=admin)
        os.environ["PGDATABASE"] = db
        for migration in ("0001_mb_mirror.sql", "0014_mb_import_resume_dlq.sql", "0016_mb_track.sql",
                          "0030_mb_mirror_w6b.sql", "0064_mb_cc0_refresh_state.sql",
                          "0065_mb_mirror_slim.sql", "0077_mb_search_views.sql", "0105_mb_track_title.sql"):
            sql((ROOT / "migrations" / migration).read_text())
        sql((ROOT / "migrations" / "0064_mb_cc0_refresh_state.sql").read_text())
        self.assertEqual(sql("SELECT count(*) FROM pg_catalog.pg_class WHERE relname IN "
                             "('mb_recording_release_idx', 'mb_artist_sort_name_trgm_idx')"), "0")
        self.assertEqual(sql("SELECT count(*) FROM pg_catalog.pg_constraint "
                             "WHERE conname = 'mb_recording_release_mbid_fkey'"), "0")
        self.assertEqual(sql(f"SELECT count(*) FROM {refresh.STATE}"), "0")

        with tempfile.TemporaryDirectory() as directory:
            work = Path(directory)
            spool = work / "spool"
            spool.mkdir()
            baseline = refresh.Snapshot.read(snapshot(spool, BASE, FIXTURE_TS))
            for table, (column_string, _, _) in refresh.TABLES.items():
                rows = (baseline.directory / f"mbdump-{table}.tsv").read_text()
                sql(f"COPY mb_{table} ({column_string.replace(' ', ',')},updated_at) FROM STDIN;\n{rows}\\.\n")
            sql(f"INSERT INTO {refresh.STATE} VALUES (true,{BASE},31,'{FIXTURE_TS}','{baseline.digest}')")
            latest = snapshot(spool, NEXT, NEXT_TS, changed=True)

            with self.assertRaises(refresh.MirrorSqlError):
                refresh.cycle(spool, work)
            self.assertEqual(sql("SELECT sequence FROM mb_cc0_refresh_state"), str(BASE))
            install_gate()
            gate = placement.GATE
            sql(f"UPDATE {gate} SET installed=false")
            with self.assertRaises(refresh.MirrorSqlError):
                refresh.cycle(spool, work)
            self.assertEqual(sql(f"SELECT writer IS NULL FROM {gate}"), "t")
            sql(f"UPDATE {gate} SET installed=true")
            sql(f"ALTER TABLE {gate} SET UNLOGGED")
            with self.assertRaises(refresh.MirrorSqlError):
                refresh.cycle(spool, work)
            self.assertEqual(sql(f"SELECT writer IS NULL FROM {gate}"), "t")
            sql(f"ALTER TABLE {gate} SET LOGGED")
            for remove, restore in (
                (f"ALTER TABLE {placement.CLAIMS} SET UNLOGGED", f"ALTER TABLE {placement.CLAIMS} SET LOGGED"),
                (f"ALTER FUNCTION {placement.STATUS}(uuid,text[],xid8[]) RENAME TO unavailable",
                 "ALTER FUNCTION public.unavailable(uuid,text[],xid8[]) RENAME TO nntune_placement_ready_v2"),
                (f"ALTER FUNCTION {placement.DISCONNECT}(uuid) RENAME TO unavailable",
                 "ALTER FUNCTION public.unavailable(uuid) RENAME TO nntune_placement_disconnect_v2"),
            ):
                sql(remove)
                with self.assertRaises(refresh.MirrorSqlError):
                    refresh.cycle(spool, work)
                self.assertEqual(sql(f"SELECT writer IS NULL FROM {gate}"), "t")
                self.assertEqual(sql("SELECT sequence FROM mb_cc0_refresh_state"), str(BASE))
                sql(restore)
            previous = (BASE, baseline.digest)
            target = (NEXT, refresh.Snapshot.read(latest).digest)
            first, stale, finish = placement.claim("snapshot", previous, target)
            refresh.psql(statement=first)
            competing, _, _ = placement.claim("packet", previous, (BASE + 1, "b" * 64))
            with self.assertRaises(refresh.MirrorSqlError):
                refresh.psql(statement=competing)
            self.assertEqual(sql("SELECT sequence FROM mb_cc0_refresh_state"), str(BASE))
            # The same operation may resume, but a delayed transaction from the first process
            # must then be unable to write a row or release its successor's gate.
            retry, _, premature = placement.claim("snapshot", previous, target)
            refresh.psql(statement=retry)
            for late in (f"BEGIN; {stale} DELETE FROM mb_track; COMMIT;", finish, premature):
                with self.assertRaises(refresh.MirrorSqlError):
                    refresh.psql(statement=late)
            self.assertEqual(sql("SELECT count(*) FROM mb_track"), "4")
            sql("CREATE FUNCTION abort_refresh() RETURNS trigger LANGUAGE plpgsql AS $$ "
                "BEGIN RAISE EXCEPTION 'fixture failure at commit'; END $$; "
                "CREATE CONSTRAINT TRIGGER abort_refresh AFTER UPDATE ON mb_cc0_refresh_state "
                "DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION abort_refresh();")
            with self.assertRaisesRegex(refresh.MirrorSqlError, "mirror transaction") as failed:
                refresh.cycle(spool, work)
            self.assertEqual(failed.exception.sqlstate, "P0001")
            self.assertEqual(sql("SELECT sequence FROM mb_cc0_refresh_state"), str(BASE))
            self.assertEqual(sql("SELECT count(*) FROM mb_track"), "4")
            self.assertEqual(sql("SELECT count(*) FROM mb_recording_isrc"), "2")
            self.assertEqual(sql("SELECT title FROM mb_recording WHERE title = 'A recording'"), "A recording")
            sql("DROP TRIGGER abort_refresh ON mb_cc0_refresh_state")

            changed_file = latest / "mbdump-recording.tsv"
            original = changed_file.read_bytes()
            changed_file.write_bytes(original.replace(b"New recording title", b"Corrupt title"))
            with self.assertRaisesRegex(refresh.RefreshError, "curated_checksum_mismatch"):
                refresh.cycle(spool, work)
            self.assertEqual(sql("SELECT sequence FROM mb_cc0_refresh_state"), str(BASE))
            changed_file.write_bytes(original)

            unchanged_artist = sql("SELECT xmin FROM mb_artist ORDER BY mbid")
            self.assertEqual(refresh.cycle(spool, work).sequence, NEXT)
            with self.assertRaises(refresh.MirrorSqlError):
                refresh.psql(statement=competing)
            self.assertEqual(sql(f"SELECT writer IS NULL FROM {gate}"), "t")
            self.assertEqual(sql("SELECT title FROM mb_recording WHERE title LIKE 'New %'"), "New recording title")
            self.assertEqual(sql("SELECT count(*) FROM mb_track"), "3")
            self.assertEqual(sql("SELECT count(*) FROM mb_recording_isrc"), "3")
            self.assertEqual(sql("SELECT xmin FROM mb_artist ORDER BY mbid"), unchanged_artist)
            checkpoint = sql("SELECT xmin,sequence FROM mb_cc0_refresh_state")
            self.assertEqual(refresh.cycle(spool, work).sequence, NEXT)
            self.assertEqual(sql("SELECT xmin,sequence FROM mb_cc0_refresh_state"), checkpoint)

            hook = work / "alert"
            delivered = work / "delivered.json"
            hook.write_text(f"#!{sys.executable}\nimport os, sys\nassert not any(k.startswith('PG') for k in os.environ)\n"
                            f"with open({str(delivered)!r}, 'w') as report:\n"
                            "    report.write(sys.stdin.read())\n")
            hook.chmod(0o700)
            args = ["--spool", str(spool), "--work", str(work), "--alert-command", str(hook)]
            with mock.patch.object(refresh, "require_verified_transport"):
                for event, status in (("lag", 0), ("schema_sequence_change", 1)):
                    with self.subTest(event=event), redirect_stdout(io.StringIO()) as output:
                        self.assertEqual(refresh.main(args), status)
                        self.assertEqual(json.loads(output.getvalue())["event"], event)
                        self.assertEqual(delivered.read_text(), output.getvalue())
                    if event == "lag":
                        snapshot(spool, NEXT + 1, "2025-02-09T04:05:06Z", schema=32)
            self.assertEqual(sql("SELECT xmin,sequence FROM mb_cc0_refresh_state"), checkpoint)


class SearchViewsTest(unittest.TestCase):
    def test_rebuild_runs_at_most_daily(self):
        with tempfile.TemporaryDirectory() as directory, mock.patch.object(refresh, "psql", return_value="t") as psql:
            work = Path(directory)
            self.assertTrue(refresh.refresh_search_views(work))
            self.assertFalse(refresh.refresh_search_views(work))
            old = time.time() - refresh.SEARCH_VIEWS_INTERVAL - 1
            os.utime(work / "search-views.refreshed", (old, old))
            self.assertTrue(refresh.refresh_search_views(work))
            self.assertEqual([call.kwargs["statement"].split()[0] for call in psql.call_args_list],
                             ["SELECT", "SELECT", "VACUUM"] * 2)

    def test_missing_vacuum_grant_fails_loudly_without_a_second_rebuild(self):
        with tempfile.TemporaryDirectory() as directory, mock.patch.object(refresh, "psql", side_effect=["", "f"]) as psql:
            work = Path(directory)
            with self.assertRaisesRegex(refresh.RefreshError, "search_views_vacuum_not_granted"):
                refresh.refresh_search_views(work)
            self.assertEqual(psql.call_count, 2)
            self.assertFalse(refresh.refresh_search_views(work))


if __name__ == "__main__":
    unittest.main()
