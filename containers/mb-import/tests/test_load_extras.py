"""Exercise load_extras.py: file checks offline, loading against a disposable PostgreSQL."""

import gzip
import hashlib
import os
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

IMPORT = Path(__file__).resolve().parents[1]
ROOT = IMPORT.parents[1]
sys.path.insert(0, str(IMPORT))
import load_extras

MIGRATION = "0087_mb_mirror_extras.sql"
MIRROR_CHAIN = ("0001_mb_mirror.sql", "0014_mb_import_resume_dlq.sql", "0016_mb_track.sql",
                "0017_mb_replication_packet_ledger.sql", "0030_mb_mirror_w6b.sql", "0065_mb_mirror_slim.sql",
                "0070_mb_recording_credits.sql", "0071_mb_url_link_indexes.sql", "0077_mb_search_views.sql",
                "0078_mb_suggest_indexes.sql", "0079_mb_drop_narrow_prefix_indexes.sql",
                "0080_mb_release_artist_covering_index.sql", "0081_mb_search_track_next.sql",
                "0083_mb_search_track_swap.sql", MIGRATION)
TS = "2026-12-05T00:00:00Z"
A, B = ("11111111-1111-4111-8111-11111111111%d" % i for i in (1, 2))
REC, WORK, REL, LABEL, LABEL2, AREA, GENRE, RG = (f"{i}{i}" * 4 + "-0000-4000-8000-000000000000"
                                                       for i in "abcdef12")
NULL = "\\N"

# Rows in sidecar shape, trailing timestamp included. A few per sidecar.
FIXTURE = {
    "mb_area": [[AREA, "Austria", "AT"], [A, "Vienna", NULL]],
    "mb_artist_info": [[A, AREA, NULL, "1990-01-01", "4", NULL, NULL, "f"],
                       [B, NULL, AREA, "1980-05-01", "7", "2010-06-07", "10", "t"]],
    "mb_artist_alias": [[A, "Caf\\303\\251", "", "t"], [A, "Jazz\\tQuartet", "en", "f"]],
    "mb_genre": [[GENRE, "jazz"], [REC, "rock"]],
    "mb_artist_genre": [[A, GENRE], [B, GENRE]],
    "mb_release_group_info": [[RG, "2001-01-01", "4", "5"], [REL, NULL, NULL, "0"]],
    "mb_release_info": [[REL, "2001-02-03", "10", "AT"], [RG, NULL, NULL, NULL]],
    "mb_label": [[LABEL, "Quartz\\tRecords"], [LABEL2, "Untyped"]],
    "mb_release_label": [[REL, LABEL, "QZ-1"], [REL, LABEL2, ""]],
    "mb_link_type": [["1", "artist-recording", "producer"], ["2", "artist-work", "composer"]],
    "mb_artist_recording": [[A, REC, "1", "additional"], [B, REC, "1", NULL]],
    "mb_work": [[WORK, "A\\tSong", "Song"], [RG, "Untyped", NULL]],
    "mb_recording_work": [[REC, WORK]],
    "mb_artist_work": [[A, WORK, "2"]],
    "mb_artist_relation": [[A, B, "3"], [B, A, "3"]],
    "mb_artist_link": [[A, "official_site", "https://example.test/a"], [B, "official_site", "https://example.test/b"]],
}


def write_fixture(directory, gzipped=("mb_area", "mb_artist_link")):
    for table, (sidecar, spec) in load_extras.SIDECARS.items():
        columns = spec.split()
        # Ignored mid-row columns carry a marker the loader must drop.
        lines = []
        for row in FIXTURE[table]:
            kept = iter(row)
            stamped = columns[-1] == "-"
            fields = [next(kept) if name != "-" else "ignored" for name in (columns[:-1] if stamped else columns)]
            lines.append("\t".join([*fields, TS] if stamped else fields) + "\n")
        text = "".join(lines)
        path = directory / f"mbdump-{sidecar}.tsv"
        if table in gzipped:
            path = path.with_name(path.name + ".gz")
            path.write_bytes(gzip.compress(text.encode(), mtime=0))
        else:
            path.write_text(text)


def run(directory, *args, env=None):
    return subprocess.run([sys.executable, "-I", str(IMPORT / "load_extras.py"), *args, str(directory)],
                          capture_output=True, text=True, env=env, timeout=60)


class OfflineTest(unittest.TestCase):
    def setUp(self):
        self.dir = Path(self.enterContext(tempfile.TemporaryDirectory()))
        write_fixture(self.dir)

    def test_spec_covers_exactly_the_migrations_tables(self):
        sql = (ROOT / "migrations" / MIGRATION).read_text()
        created = set(re.findall(r"CREATE TABLE IF NOT EXISTS public\.(\w+)", sql))
        self.assertEqual(created - {"mb_extras_load"}, set(load_extras.SIDECARS))
        for table, (_, spec) in load_extras.SIDECARS.items():
            if table != "mb_artist_genre":  # wikidata_genres.py writes no timestamp
                self.assertEqual(spec.split()[-1], "-", f"{table} sidecar must end with the dump timestamp")

    def test_dry_run_counts_rows_and_hashes_decoded_bytes(self):
        result = run(self.dir, "--dry-run")
        self.assertEqual(result.returncode, 0, result.stderr)
        text = (self.dir / "mbdump-area.tsv.gz").read_bytes()
        digest = hashlib.sha256(gzip.decompress(text)).hexdigest()[:16]
        self.assertIn(f"mb_area: 2 rows, sha256 {digest}", result.stdout)
        self.assertIn("mb_artist_link: 2 rows", result.stdout)

    def test_dry_run_refuses_bad_files_naming_the_table(self):
        for name, edit, message in (
            ("mbdump-genre.tsv", lambda t: t.replace("\t" + TS, "\textra\t" + TS, 1), "mb_genre"),
            ("mbdump-genre.tsv", lambda t: t.rstrip("\n"), "mb_genre"),
        ):
            path = self.dir / name
            original = path.read_text()
            path.write_text(edit(original))
            result = run(self.dir, "--dry-run")
            self.assertEqual(result.returncode, 1)
            self.assertIn(f"load_extras: {message}:", result.stderr)
            path.write_text(original)
        (self.dir / "mbdump-work.tsv").unlink()
        result = run(self.dir, "--dry-run")
        self.assertEqual((result.returncode, "mb_work" in result.stderr), (1, True))
        (self.dir / "mbdump-work.tsv").write_text("")
        (self.dir / "mbdump-work.tsv.gz").write_bytes(gzip.compress(b""))
        self.assertIn("exactly one", run(self.dir, "--dry-run").stderr)

    def test_only_checks_just_that_table(self):
        (self.dir / "mbdump-work.tsv").unlink()
        result = run(self.dir, "--dry-run", "--only", "mb_genre")
        self.assertEqual((result.returncode, result.stdout.splitlines()[0][:8]), (0, "mb_genre"))
        self.assertEqual(run(self.dir, "--dry-run", "--only", "nope").returncode, 2)


@unittest.skipUnless(os.environ.get("MB_EXTRAS_TEST_POSTGRES") == "disposable-ci", "needs a disposable PostgreSQL")
class PostgresTest(unittest.TestCase):
    def sql(self, text, **extra):
        return subprocess.run(["psql", "-XqAt", "-v", "ON_ERROR_STOP=1"], input=text, text=True, check=True,
                              capture_output=True, timeout=30, env={**self.env, **extra}).stdout.strip()

    def setUp(self):
        port = os.environ.get("MB_EXTRAS_TEST_PORT", "5432")
        self.assertTrue(port.isdigit() and 1024 <= int(port) <= 65535)
        self.env = {"PATH": os.environ["PATH"], "PGHOST": "127.0.0.1", "PGHOSTADDR": "127.0.0.1", "PGPORT": port,
                    "PGUSER": "postgres", "PGDATABASE": "postgres", "PGPASSWORD": "synthetic-fixture-only"}
        db = f"mb_extras_fixture_{os.getpid()}_{id(self) % 100000}"
        self.sql(f"CREATE DATABASE {db}")
        self.addCleanup(self.sql, f"DROP DATABASE {db}", PGDATABASE="postgres")
        self.env["PGDATABASE"] = db
        for migration in MIRROR_CHAIN:
            self.sql((ROOT / "migrations" / migration).read_text(), PGOPTIONS="-c search_path=public,pg_catalog")
        self.dir = Path(self.enterContext(tempfile.TemporaryDirectory()))
        write_fixture(self.dir)

    def count(self, table):
        return int(self.sql(f"SELECT count(*) FROM public.{table}"))

    def test_spec_columns_are_the_tables_columns(self):
        for table, (_, spec) in load_extras.SIDECARS.items():
            kept = [name for name in spec.split() if name != "-"]
            columns = self.sql(f"SELECT string_agg(attname, ' ' ORDER BY attname) FROM pg_attribute "
                               f"WHERE attrelid = 'public.{table}'::regclass AND attnum > 0 AND NOT attisdropped")
            self.assertEqual(columns.split(), sorted(kept), table)

    def test_loads_the_etl_expected_sidecars(self):
        # The loader's column order must match what etl.py writes, not only the hand-made fixture.
        expected = IMPORT / "tests" / "expected" / "extras"
        for table, (sidecar, _) in load_extras.SIDECARS.items():
            if not (expected / f"mbdump-{sidecar}.tsv").is_file():
                continue
            result = run(expected, "--only", table, env=self.env)
            self.assertEqual(result.returncode, 0, f"{table}: {result.stderr}")
            lines = (expected / f"mbdump-{sidecar}.tsv").read_text().count("\n")
            self.assertEqual(self.count(table), lines, table)

    def test_load_skip_refuse_and_roll_back(self):
        result = run(self.dir, env=self.env)
        self.assertEqual(result.returncode, 0, result.stderr)
        for table in load_extras.SIDECARS:
            self.assertEqual(self.count(table), len(FIXTURE[table]), table)
        self.assertEqual(self.count("mb_extras_load"), len(load_extras.SIDECARS))
        # Ignored columns dropped, escapes decoded, NULL spelled \N, padded dates and times kept.
        self.assertEqual(self.sql("SELECT name FROM mb_artist_alias WHERE locale = ''"), "Café")
        self.assertEqual(self.sql("SELECT name FROM mb_artist_alias WHERE locale = 'en'"), "Jazz\tQuartet")
        self.assertEqual(self.sql("SELECT begin_date, begin_prec, end_date IS NULL FROM mb_artist_info "
                                  f"WHERE artist_mbid = '{A}'"), "1990-01-01|4|t")
        self.assertEqual(self.sql(f"SELECT first_release_date, first_release_prec, secondary_types "
                                  f"FROM mb_release_group_info WHERE release_group_mbid = '{RG}'"), "2001-01-01|4|5")
        self.assertEqual(self.sql("SELECT catalogue_number FROM mb_release_label WHERE catalogue_number = ''"), "")
        self.assertEqual(self.sql(f"SELECT detail IS NULL FROM mb_artist_recording WHERE artist_mbid = '{B}'"), "t")
        self.assertEqual(self.sql(f"SELECT source_sha256, rows FROM mb_extras_load WHERE table_name = 'mb_genre'"),
                         hashlib.sha256((self.dir / "mbdump-genre.tsv").read_bytes()).hexdigest() + "|2")
        self.assertNotIn("synthetic-fixture-only", result.stdout + result.stderr)

        # Same sidecars again: every table skipped, nothing rewritten.
        before = self.sql("SELECT string_agg(xmin::text, ',') FROM mb_genre")
        again = run(self.dir, env=self.env)
        self.assertEqual(again.returncode, 0, again.stderr)
        self.assertEqual(again.stdout.count("already loaded, skipped"), len(load_extras.SIDECARS))
        self.assertEqual(self.sql("SELECT string_agg(xmin::text, ',') FROM mb_genre"), before)

        # A different sidecar for a loaded table is refused before anything loads.
        self.sql("TRUNCATE mb_area; DELETE FROM mb_extras_load WHERE table_name = 'mb_area'")
        (self.dir / "mbdump-genre.tsv").write_text(f"{GENRE}\tjazz fusion\t{TS}\n")
        refused = run(self.dir, env=self.env)
        self.assertEqual(refused.returncode, 1)
        self.assertIn("load_extras: mb_genre: loaded from a different sidecar", refused.stderr)
        self.assertEqual((self.count("mb_area"), self.count("mb_genre")), (0, 2))

    def test_failed_copy_rolls_back_the_table_and_its_ledger_row(self):
        (self.dir / "mbdump-genre.tsv").write_text(f"{GENRE}\tjazz\t{TS}\nnot-a-uuid\tbad\t{TS}\n")
        result = run(self.dir, "--only", "mb_genre", env=self.env)
        self.assertEqual(result.returncode, 1)
        self.assertIn("load_extras: mb_genre: database refused (SQLSTATE 22P02)", result.stderr)
        self.assertEqual((self.count("mb_genre"), self.count("mb_extras_load")), (0, 0))

    def test_refuses_a_table_that_holds_rows_without_a_ledger_row(self):
        self.sql(f"INSERT INTO mb_genre VALUES ('{GENRE}', 'jazz')")
        result = run(self.dir, "--only", "mb_genre", env=self.env)
        self.assertEqual(result.returncode, 1)
        self.assertIn("load_extras: mb_genre: database refused", result.stderr)
        self.assertEqual((self.count("mb_genre"), self.count("mb_extras_load")), (1, 0))

    def test_only_loads_one_table(self):
        self.assertEqual(run(self.dir, "--only", "mb_label", env=self.env).returncode, 0)
        self.assertEqual((self.count("mb_label"), self.count("mb_area"), self.count("mb_extras_load")), (2, 0, 1))

    def test_psql_argv_carries_no_connection_settings(self):
        with mock.patch.object(load_extras.subprocess, "Popen") as popen:
            load_extras.psql()
        argv = popen.call_args.args[0]
        self.assertEqual(argv[0], "psql")
        self.assertFalse([a for a in argv if "=" in a and a.split("=")[0] in ("host", "password", "dbname", "user")])
        self.assertNotIn("DATABASE_URL", popen.call_args.kwargs["env"])


if __name__ == "__main__":
    unittest.main()
