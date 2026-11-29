"""Exercise the CC0 refresh against the disposable mb-import CI PostgreSQL."""

import hashlib
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

IMPORT = Path(__file__).resolve().parents[1]
ROOT = IMPORT.parents[1]
sys.path.insert(0, str(IMPORT))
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
                          text=True, check=True, capture_output=True, **kwargs).stdout.strip()


class RefreshTest(unittest.TestCase):
    def test_refresh_is_atomic_and_replay_is_a_noop(self):
        self.assertEqual(os.environ.get("MB_REFRESH_TEST_POSTGRES"), "disposable-ci")
        db = "mb_refresh_fixture"
        sql(f"CREATE DATABASE {db}")
        self.addCleanup(sql, f"DROP DATABASE {db}")
        pgdatabase = os.environ["PGDATABASE"]
        os.environ["PGDATABASE"] = db
        self.addCleanup(os.environ.__setitem__, "PGDATABASE", pgdatabase)
        for migration in ("0001_mb_mirror.sql", "0014_mb_import_resume_dlq.sql", "0016_mb_track.sql",
                          "0030_mb_mirror_w6b.sql", "0064_mb_cc0_refresh_state.sql"):
            sql((ROOT / "migrations" / migration).read_text())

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

            sql("CREATE FUNCTION abort_refresh() RETURNS trigger LANGUAGE plpgsql AS $$ "
                "BEGIN RAISE EXCEPTION 'fixture failure at commit'; END $$; "
                "CREATE CONSTRAINT TRIGGER abort_refresh AFTER UPDATE ON mb_cc0_refresh_state "
                "DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION abort_refresh();")
            with self.assertRaisesRegex(refresh.RefreshError, "mirror transaction"):
                refresh.cycle(spool, work)
            self.assertEqual(sql("SELECT sequence FROM mb_cc0_refresh_state"), str(BASE))
            self.assertEqual(sql("SELECT count(*) FROM mb_track"), "4")
            self.assertEqual(sql("SELECT count(*) FROM mb_recording_isrc"), "2")
            self.assertEqual(sql("SELECT title FROM mb_recording WHERE title = 'A recording'"), "A recording")
            sql("DROP TRIGGER abort_refresh ON mb_cc0_refresh_state")

            changed_file = latest / "mbdump-recording.tsv"
            original = changed_file.read_bytes()
            # A valid row with a changed checksum must stop before entering PostgreSQL.
            changed_file.write_bytes(original.replace(b"New recording title", b"Corrupt title"))
            with self.assertRaisesRegex(refresh.RefreshError, "curated_checksum_mismatch"):
                refresh.cycle(spool, work)
            self.assertEqual(sql("SELECT sequence FROM mb_cc0_refresh_state"), str(BASE))
            changed_file.write_bytes(original)

            unchanged_artist = sql("SELECT xmin FROM mb_artist ORDER BY mbid")
            self.assertEqual(refresh.cycle(spool, work).sequence, NEXT)
            self.assertEqual(sql("SELECT title FROM mb_recording WHERE title LIKE 'New %'"), "New recording title")
            self.assertEqual(sql("SELECT count(*) FROM mb_track"), "3")
            self.assertEqual(sql("SELECT count(*) FROM mb_recording_isrc"), "3")
            self.assertEqual(sql("SELECT xmin FROM mb_artist ORDER BY mbid"), unchanged_artist)
            checkpoint = sql("SELECT xmin,sequence FROM mb_cc0_refresh_state")
            self.assertEqual(refresh.cycle(spool, work).sequence, NEXT)
            self.assertEqual(sql("SELECT xmin,sequence FROM mb_cc0_refresh_state"), checkpoint)

            hook = work / "alert"
            delivered = work / "delivered.json"
            hook.write_text(f"#!{sys.executable}\nimport sys\nwith open({str(delivered)!r}, 'w') as report:\n"
                            "    report.write(sys.stdin.read())\n")
            hook.chmod(0o700)
            args = [sys.executable, str(IMPORT / "refresh.py"), "--spool", str(spool),
                    "--work", str(work), "--alert-command", str(hook)]
            alert = subprocess.run(args, check=True, text=True, capture_output=True)
            self.assertEqual(json.loads(alert.stdout)["event"], "lag")
            self.assertEqual(delivered.read_text(), alert.stdout)
            snapshot(spool, NEXT + 1, "2025-02-09T04:05:06Z", schema=32)
            alert = subprocess.run(args, check=False, text=True, capture_output=True)
            self.assertEqual(alert.returncode, 1)
            self.assertEqual(json.loads(alert.stdout)["event"], "schema_sequence_change")
            self.assertEqual(delivered.read_text(), alert.stdout)
            self.assertEqual(sql("SELECT xmin,sequence FROM mb_cc0_refresh_state"), checkpoint)


if __name__ == "__main__":
    unittest.main()
